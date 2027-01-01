//! macOS GPU video path: libmpv's OpenGL render API draws into a BGRA
//! IOSurface-backed CGL FBO on the render thread. GPUI's Metal compositor
//! imports the IOSurface directly, so no full-size frame is read back to the
//! CPU or uploaded to the sprite atlas. Direct VideoToolbox is requested and
//! verified separately by the mpv event thread.
use super::*;
use anyhow::{Result, ensure};
use gpui_kit::{MacOSImage, RenderImage};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

type GLenum = u32;
type GLuint = u32;
type GLint = i32;
type GLsizei = i32;

type CGLContextObj = *mut c_void;
type CGLPixelFormatObj = *mut c_void;

const K_CGL_PFA_OPENGL_PROFILE: u32 = 99;
const K_CGL_OGL_VERSION_3_2_CORE: u32 = 0x3200;
const K_CGL_PFA_ACCELERATED: u32 = 73;

const GL_TEXTURE_RECTANGLE: GLenum = 0x84F5;
const GL_TEXTURE_2D: GLenum = 0x0DE1;
const GL_RGBA8: GLint = 0x8058;
const GL_BGRA: GLenum = 0x80E1;
const GL_RGBA: GLenum = 0x1908;
const GL_UNSIGNED_INT_8_8_8_8_REV: GLenum = 0x8367;
const GL_UNSIGNED_BYTE: GLenum = 0x1401;
const GL_FRAMEBUFFER: GLenum = 0x8D40;
const GL_READ_FRAMEBUFFER: GLenum = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: GLenum = 0x8CA9;
const GL_COLOR_ATTACHMENT0: GLenum = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: GLenum = 0x8CD5;
const GL_COLOR_BUFFER_BIT: GLenum = 0x00004000;
const GL_LINEAR: GLenum = 0x2601;
const GL_RENDERER: GLenum = 0x1F01;
const GL_VERSION: GLenum = 0x1F02;
const GL_NO_ERROR: GLenum = 0;

const RP_OPENGL_INIT_PARAMS: c_int = 2;
const RP_OPENGL_FBO: c_int = 3;
const RP_FLIP_Y: c_int = 4;
const RP_SKIP_RENDERING: c_int = 13;

const MAX_SLOTS: usize = 8;
const MAX_SAMPLE_EDGE: u32 = 256;
const RTLD_DEFAULT: isize = -2;

#[repr(C)]
struct MpvOpenglInitParams {
    get_proc_address: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void>,
    get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
struct MpvOpenglFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

#[link(name = "OpenGL", kind = "framework")]
unsafe extern "C" {
    fn CGLChoosePixelFormat(
        attribs: *const u32,
        pix: *mut CGLPixelFormatObj,
        npix: *mut c_int,
    ) -> c_int;
    fn CGLReleasePixelFormat(pix: CGLPixelFormatObj);
    fn CGLCreateContext(
        pix: CGLPixelFormatObj,
        share: CGLContextObj,
        ctx: *mut CGLContextObj,
    ) -> c_int;
    fn CGLSetCurrentContext(ctx: CGLContextObj) -> c_int;
    fn CGLReleaseContext(ctx: CGLContextObj);
    fn CGLTexImageIOSurface2D(
        ctx: CGLContextObj,
        target: GLenum,
        internal_format: GLint,
        width: GLsizei,
        height: GLsizei,
        format: GLenum,
        type_: GLenum,
        surface: *const c_void,
        plane: GLuint,
    ) -> c_int;
    fn CGLErrorString(error: c_int) -> *const c_char;

    fn glGetString(name: GLenum) -> *const c_char;
    fn glGetError() -> GLenum;
    fn glGenTextures(n: GLsizei, textures: *mut GLuint);
    fn glBindTexture(target: GLenum, texture: GLuint);
    fn glDeleteTextures(n: GLsizei, textures: *const GLuint);
    fn glTexImage2D(
        target: GLenum,
        level: GLint,
        internal_format: GLint,
        width: GLsizei,
        height: GLsizei,
        border: GLint,
        format: GLenum,
        type_: GLenum,
        pixels: *const c_void,
    );
    fn glGenFramebuffers(n: GLsizei, ids: *mut GLuint);
    fn glBindFramebuffer(target: GLenum, fbo: GLuint);
    fn glFramebufferTexture2D(
        target: GLenum,
        attachment: GLenum,
        textarget: GLenum,
        texture: GLuint,
        level: GLint,
    );
    fn glCheckFramebufferStatus(target: GLenum) -> GLenum;
    fn glDeleteFramebuffers(n: GLsizei, ids: *const GLuint);
    fn glBlitFramebuffer(
        src_x0: GLint,
        src_y0: GLint,
        src_x1: GLint,
        src_y1: GLint,
        dst_x0: GLint,
        dst_y0: GLint,
        dst_x1: GLint,
        dst_y1: GLint,
        mask: GLenum,
        filter: GLenum,
    );
    fn glReadPixels(
        x: GLint,
        y: GLint,
        width: GLsizei,
        height: GLsizei,
        format: GLenum,
        type_: GLenum,
        pixels: *mut c_void,
    );
    fn glFinish();
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

unsafe extern "C" fn get_proc_address(_ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { dlsym(RTLD_DEFAULT as *mut c_void, name) }
}

fn cgl_error(error: c_int) -> String {
    if error == 0 {
        return "no error".into();
    }
    let p = unsafe { CGLErrorString(error) };
    if p.is_null() {
        format!("CGL error {error}")
    } else {
        unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}

struct CglContext {
    ctx: CGLContextObj,
}

impl CglContext {
    fn new() -> Result<Self> {
        let attributes = [
            K_CGL_PFA_OPENGL_PROFILE,
            K_CGL_OGL_VERSION_3_2_CORE,
            K_CGL_PFA_ACCELERATED,
            0,
        ];
        let mut pixel_format: CGLPixelFormatObj = std::ptr::null_mut();
        let mut count: c_int = 0;
        let rc = unsafe {
            CGLChoosePixelFormat(attributes.as_ptr(), &mut pixel_format, &mut count)
        };
        ensure!(
            rc == 0 && !pixel_format.is_null() && count > 0,
            "accelerated CGL pixel format unavailable: {}",
            cgl_error(rc)
        );
        let mut ctx: CGLContextObj = std::ptr::null_mut();
        let create_rc = unsafe { CGLCreateContext(pixel_format, std::ptr::null_mut(), &mut ctx) };
        unsafe { CGLReleasePixelFormat(pixel_format) };
        ensure!(
            create_rc == 0 && !ctx.is_null(),
            "CGL context creation failed: {}",
            cgl_error(create_rc)
        );
        let context = Self { ctx };
        context.make_current()?;
        Ok(context)
    }

    fn make_current(&self) -> Result<()> {
        let rc = unsafe { CGLSetCurrentContext(self.ctx) };
        ensure!(rc == 0, "CGLSetCurrentContext failed: {}", cgl_error(rc));
        Ok(())
    }
}

impl Drop for CglContext {
    fn drop(&mut self) {
        unsafe {
            let _ = CGLSetCurrentContext(std::ptr::null_mut());
            CGLReleaseContext(self.ctx);
        }
    }
}

struct Slot {
    image: Arc<MacOSImage>,
    texture: GLuint,
    fbo: GLuint,
}

impl Drop for Slot {
    fn drop(&mut self) {
        unsafe {
            glDeleteFramebuffers(1, &self.fbo);
            glDeleteTextures(1, &self.texture);
        }
    }
}

struct Sample {
    texture: GLuint,
    fbo: GLuint,
    size: (u32, u32),
}

impl Drop for Sample {
    fn drop(&mut self) {
        unsafe {
            glDeleteFramebuffers(1, &self.fbo);
            glDeleteTextures(1, &self.texture);
        }
    }
}

pub(super) struct Renderer {
    slots: Vec<Slot>,
    sample: Option<Sample>,
    last_sample: Option<Instant>,
    context: CglContext,
}

impl Renderer {
    pub(super) fn create_context(
        f: &Fns,
        handle: Arc<Handle>,
        render: &Arc<RenderShared>,
    ) -> Result<(Self, *mut mpv_render_context)> {
        let mut renderer = Self::new()?;
        let mut rctx: *mut mpv_render_context = std::ptr::null_mut();
        let mut init = MpvOpenglInitParams {
            get_proc_address: Some(get_proc_address),
            get_proc_address_ctx: std::ptr::null_mut(),
        };
        let mut params = [
            mpv_render_param {
                kind: RP_API_TYPE,
                data: c"opengl".as_ptr().cast_mut().cast(),
            },
            mpv_render_param {
                kind: RP_OPENGL_INIT_PARAMS,
                data: (&mut init as *mut MpvOpenglInitParams).cast(),
            },
            mpv_render_param {
                kind: 0,
                data: std::ptr::null_mut(),
            },
        ];
        let rc = unsafe { (f.rc_create)(&mut rctx, handle.0, params.as_mut_ptr()) };
        ensure!(rc >= 0, "OpenGL render context: {}", err_str(rc));
        // Keep the CGL context current on this render thread for the lifetime
        // of the mpv render context and all GL resources.
        if let Err(e) = renderer.context.make_current() {
            unsafe {
                (f.rc_free)(rctx);
            }
            return Err(e);
        }
        unsafe {
            (f.rc_set_update_callback)(
                rctx,
                Some(on_render_update),
                Arc::as_ptr(render) as *mut c_void,
            );
        }
        Ok((renderer, rctx))
    }

    fn new() -> Result<Self> {
        let context = CglContext::new()?;
        unsafe {
            while glGetError() != GL_NO_ERROR {}
        }
        let gl_string = |name: GLenum| -> String {
            let p = unsafe { glGetString(name) };
            if p.is_null() {
                String::from("unknown")
            } else {
                unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() }
            }
        };
        let renderer = gl_string(GL_RENDERER);
        let version = gl_string(GL_VERSION);
        let probe = Arc::new(MacOSImage::new(16, 16)?);
        let (texture, fbo) = Self::create_target(context.ctx, &probe)?;
        let result = (|| -> Result<()> {
            let status = unsafe { glCheckFramebufferStatus(GL_FRAMEBUFFER) };
            ensure!(
                status == GL_FRAMEBUFFER_COMPLETE,
                "CGL IOSurface FBO incomplete: 0x{status:x}"
            );
            gpui_apple::metal_renderer::probe_iosurface_import(&probe)?;
            Ok(())
        })();
        unsafe {
            glDeleteFramebuffers(1, &fbo);
            glDeleteTextures(1, &texture);
        }
        result?;
        eprintln!(
            "[mpv] macOS GPU renderer: OpenGL {} ({}) + Metal IOSurface import verified",
            renderer, version
        );
        Ok(Self {
            slots: Vec::new(),
            sample: None,
            last_sample: None,
            context,
        })
    }

    fn create_target(context: CGLContextObj, image: &Arc<MacOSImage>) -> Result<(GLuint, GLuint)> {
        let mut texture: GLuint = 0;
        let mut fbo: GLuint = 0;
        let result = (|| -> Result<()> {
            unsafe {
                glGenTextures(1, &mut texture);
                ensure!(texture != 0, "glGenTextures failed");
                glBindTexture(GL_TEXTURE_RECTANGLE, texture);
                let rc = CGLTexImageIOSurface2D(
                    context,
                    GL_TEXTURE_RECTANGLE,
                    GL_RGBA8,
                    image.size.width.0,
                    image.size.height.0,
                    GL_BGRA,
                    GL_UNSIGNED_INT_8_8_8_8_REV,
                    image.surface_ptr(),
                    0,
                );
                ensure!(
                    rc == 0,
                    "CGLTexImageIOSurface2D failed: {}",
                    cgl_error(rc)
                );
                glGenFramebuffers(1, &mut fbo);
                ensure!(fbo != 0, "glGenFramebuffers failed");
                glBindFramebuffer(GL_FRAMEBUFFER, fbo);
                glFramebufferTexture2D(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0,
                    GL_TEXTURE_RECTANGLE,
                    texture,
                    0,
                );
                let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
                ensure!(
                    status == GL_FRAMEBUFFER_COMPLETE,
                    "IOSurface FBO incomplete: 0x{status:x}"
                );
            }
            Ok(())
        })();
        if let Err(e) = result {
            unsafe {
                if fbo != 0 {
                    glDeleteFramebuffers(1, &fbo);
                }
                if texture != 0 {
                    glDeleteTextures(1, &texture);
                }
            }
            return Err(e);
        }
        Ok((texture, fbo))
    }

    fn create_slot(&self, w: u32, h: u32) -> Result<Slot> {
        let image = Arc::new(MacOSImage::new(w, h)?);
        let (texture, fbo) = Self::create_target(self.context.ctx, &image)?;
        Ok(Slot { image, texture, fbo })
    }

    fn slot(&mut self, w: u32, h: u32) -> Result<Option<usize>> {
        let matches = |slot: &Slot| {
            slot.image.size.width.0 == w as i32 && slot.image.size.height.0 == h as i32
        };
        self.slots
            .retain(|slot| matches(slot) || Arc::strong_count(&slot.image) > 1);
        if let Some(index) = self.slots.iter().position(|slot| {
            matches(slot) && Arc::strong_count(&slot.image) == 1
        }) {
            return Ok(Some(index));
        }
        if self.slots.len() >= MAX_SLOTS {
            return Ok(None);
        }
        let slot = self.create_slot(w, h)?;
        self.slots.push(slot);
        Ok(Some(self.slots.len() - 1))
    }

    fn skip(f: &Fns, rctx: *mut mpv_render_context) {
        let mut skip: c_int = 1;
        let mut no_block: c_int = 0;
        let mut params = [
            mpv_render_param {
                kind: RP_SKIP_RENDERING,
                data: (&mut skip as *mut c_int).cast(),
            },
            mpv_render_param {
                kind: RP_BLOCK_FOR_TARGET_TIME,
                data: (&mut no_block as *mut c_int).cast(),
            },
            mpv_render_param {
                kind: 0,
                data: std::ptr::null_mut(),
            },
        ];
        unsafe {
            (f.rc_render)(rctx, params.as_mut_ptr());
        }
    }

    fn render(
        &mut self,
        f: &Fns,
        rctx: *mut mpv_render_context,
        w: u32,
        h: u32,
        analysis_ms: u64,
    ) -> Result<Option<VideoFrame>> {
        let Some(index) = self.slot(w, h)? else {
            Self::skip(f, rctx);
            return Ok(None);
        };
        let fbo = self.slots[index].fbo;
        let image = self.slots[index].image.clone();
        let mut target = MpvOpenglFbo {
            fbo: fbo as c_int,
            w: w as c_int,
            h: h as c_int,
            internal_format: GL_RGBA8,
        };
        // mpv's OpenGL renderer writes the frame upright for Metal's texture
        // origin when FLIP_Y is 0 (verified on Intel Big Sur with an asymmetric
        // top-red/bottom-blue fixture through CGL, IOSurface and Metal).
        let mut flip_y: c_int = 0;
        let mut no_block: c_int = 0;
        let mut params = [
            mpv_render_param {
                kind: RP_OPENGL_FBO,
                data: (&mut target as *mut MpvOpenglFbo).cast(),
            },
            mpv_render_param {
                kind: RP_FLIP_Y,
                data: (&mut flip_y as *mut c_int).cast(),
            },
            mpv_render_param {
                kind: RP_BLOCK_FOR_TARGET_TIME,
                data: (&mut no_block as *mut c_int).cast(),
            },
            mpv_render_param {
                kind: 0,
                data: std::ptr::null_mut(),
            },
        ];
        unsafe {
            while glGetError() != GL_NO_ERROR {}
        }
        let rc = unsafe { (f.rc_render)(rctx, params.as_mut_ptr()) };
        ensure!(rc >= 0, "OpenGL render: {}", err_str(rc));
        let t0 = Instant::now();
        unsafe {
            glFinish();
        }
        let error = unsafe { glGetError() };
        ensure!(error == GL_NO_ERROR, "OpenGL render error: 0x{error:x}");
        crate::perf::add(
            &crate::perf::GPU_GL_FINISH_US,
            t0.elapsed().as_micros() as u64,
        );
        if gpui::rt162::enabled() {
            gpui::rt162::record("gl_finish", t0.elapsed().as_micros() as u64, 0, 0);
        }

        let (data, sample_size) = if analysis_ms == 0 {
            self.sample = None;
            self.last_sample = None;
            (Vec::new(), (0, 0))
        } else {
            match self.analysis(index, w, h, analysis_ms) {
                Ok(sample) => sample,
                Err(e) => {
                    eprintln!("[mpv] macOS GPU picture analysis: {e}");
                    self.sample = None;
                    self.last_sample = Some(Instant::now());
                    (Vec::new(), (0, 0))
                }
            }
        };
        let image = Arc::new(RenderImage::from_macos(image));
        Ok(Some(VideoFrame {
            width: w,
            height: h,
            data,
            sample_size,
            image: Some(image),
            picture_serial: 0,
        }))
    }

    fn analysis(
        &mut self,
        slot_index: usize,
        w: u32,
        h: u32,
        interval_ms: u64,
    ) -> Result<(Vec<u8>, (u32, u32))> {
        let now = Instant::now();
        if self
            .last_sample
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(interval_ms))
        {
            return Ok((Vec::new(), (0, 0)));
        }
        self.last_sample = Some(now);
        let scale = (MAX_SAMPLE_EDGE as f32 / w.max(h) as f32).min(1.0);
        let dims = (
            ((w as f32 * scale).round() as u32).clamp(1, w.max(1)),
            ((h as f32 * scale).round() as u32).clamp(1, h.max(1)),
        );
        if self
            .sample
            .as_ref()
            .is_some_and(|sample| sample.size != dims)
        {
            self.sample = None;
        }
        if self.sample.is_none() {
            let mut texture: GLuint = 0;
            let mut fbo: GLuint = 0;
            let result = (|| -> Result<()> {
                unsafe {
                    glGenTextures(1, &mut texture);
                    ensure!(texture != 0, "glGenTextures failed for analysis");
                    glBindTexture(GL_TEXTURE_2D, texture);
                    glTexImage2D(
                        GL_TEXTURE_2D,
                        0,
                        GL_RGBA8,
                        dims.0 as GLsizei,
                        dims.1 as GLsizei,
                        0,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        std::ptr::null(),
                    );
                    glGenFramebuffers(1, &mut fbo);
                    ensure!(fbo != 0, "glGenFramebuffers failed for analysis");
                    glBindFramebuffer(GL_FRAMEBUFFER, fbo);
                    glFramebufferTexture2D(
                        GL_FRAMEBUFFER,
                        GL_COLOR_ATTACHMENT0,
                        GL_TEXTURE_2D,
                        texture,
                        0,
                    );
                    let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
                    ensure!(status == GL_FRAMEBUFFER_COMPLETE, "analysis FBO incomplete: 0x{status:x}");
                }
                Ok(())
            })();
            if let Err(e) = result {
                unsafe {
                    if fbo != 0 {
                        glDeleteFramebuffers(1, &fbo);
                    }
                    if texture != 0 {
                        glDeleteTextures(1, &texture);
                    }
                }
                return Err(e);
            }
            self.sample = Some(Sample {
                texture,
                fbo,
                size: dims,
            });
        }
        let source_fbo = self.slots[slot_index].fbo;
        let sample = self.sample.as_ref().unwrap();
        let mut pixels = vec![0u8; dims.0 as usize * dims.1 as usize * 4];
        unsafe {
            glBindFramebuffer(GL_READ_FRAMEBUFFER, source_fbo);
            glBindFramebuffer(GL_DRAW_FRAMEBUFFER, sample.fbo);
            glBlitFramebuffer(
                0,
                0,
                w as GLint,
                h as GLint,
                0,
                0,
                dims.0 as GLint,
                dims.1 as GLint,
                GL_COLOR_BUFFER_BIT,
                GL_LINEAR,
            );
            glBindFramebuffer(GL_FRAMEBUFFER, sample.fbo);
            glReadPixels(
                0,
                0,
                dims.0 as GLsizei,
                dims.1 as GLsizei,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                pixels.as_mut_ptr().cast(),
            );
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            let error = glGetError();
            ensure!(error == GL_NO_ERROR, "analysis readback error: 0x{error:x}");
        }
        // glReadPixels returns bottom-up RGBA; GPUI's analysis helpers expect
        // top-down BGRA with opaque alpha.
        let row = dims.0 as usize * 4;
        let mut flipped = vec![0u8; pixels.len()];
        for y in 0..dims.1 as usize {
            let src = &pixels[(dims.1 as usize - 1 - y) * row..][..row];
            let dst = &mut flipped[y * row..][..row];
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 0xFF;
            }
        }
        Ok((flipped, dims))
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // The render thread is still on the CGL context here; GL objects must
        // be deleted before CglContext releases it.
        self.sample = None;
        self.slots.clear();
    }
}

pub(super) fn render_loop<F: Fn(MpvEvent) + Send + Sync + 'static>(
    f: &Fns,
    renderer: &mut Renderer,
    rctx: *mut mpv_render_context,
    r: &Arc<RenderShared>,
    frame_cb: &Arc<F>,
) {
    loop {
        {
            let mut wake = r.wake.lock();
            while !*wake && !r.stop.load(Ordering::Relaxed) {
                r.cv.wait(&mut wake);
            }
            *wake = false;
        }
        if r.stop.load(Ordering::Relaxed) {
            break;
        }
        let flags = unsafe { (f.rc_update)(rctx) };
        let forced = r.force.swap(false, Ordering::Relaxed);
        if flags & RENDER_UPDATE_FRAME == 0 && !forced {
            continue;
        }
        // GPU delivery is driven by libmpv's update callback; there is no
        // fixed software sleep gate here. Pacing is measured against display
        // cadence rather than a 16.4 ms software cap.
        let (tw, th) = *r.target.lock();
        let w = ((tw.max(16) + 15) / 16) * 16;
        let h = th.max(16);
        let mut info = RenderFrameInfo::default();
        let param = mpv_render_param {
            kind: RP_NEXT_FRAME_INFO,
            data: (&mut info as *mut RenderFrameInfo).cast(),
        };
        let info_result = unsafe { (f.rc_get_info)(rctx, param) };
        let new_picture = if info_result >= 0 {
            info.flags & (FRAME_PRESENT | FRAME_REDRAW | FRAME_REPEAT) == FRAME_PRESENT
        } else {
            flags & RENDER_UPDATE_FRAME != 0
        };
        let started = gpui::rt162::enabled().then(Instant::now);
        match renderer.render(f, rctx, w, h, r.analysis_interval_ms.load(Ordering::Relaxed)) {
            Ok(Some(mut frame)) => {
                crate::perf::add(&crate::perf::MPV_FRAMES, 1);
                frame.picture_serial = if new_picture {
                    r.presented_frames.fetch_add(1, Ordering::Relaxed) + 1
                } else {
                    r.presented_frames.load(Ordering::Relaxed)
                };
                {
                    let mut slot = r.frame.lock();
                    if slot.is_some() {
                        r.mailbox_drops.fetch_add(1, Ordering::Relaxed);
                        gpui::rt162::record("overwrite", slot.as_ref().unwrap().picture_serial, frame.picture_serial, 0);
                    }
                    if let Some(started) = started {
                        let image = frame.image.as_ref().and_then(|image| image.macos_image());
                        gpui::rt162::record("publish", frame.picture_serial,
                            image.map_or(0, |image| Arc::as_ptr(image) as u64),
                            started.elapsed().as_micros() as u64);
                    }
                    *slot = Some(frame);
                }
                frame_cb(MpvEvent::Frame);
            }
            Ok(None) => {
                gpui::rt162::record("pool_skip", 0, 0, 0);
                r.pool_skips.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                frame_cb(MpvEvent::RenderFailed(e.to_string()));
                break;
            }
        }
    }
    // Detach callbacks and free the mpv context while CGL is still current,
    // then let the caller drop Renderer to release GL objects and the context.
    unsafe {
        (f.rc_set_update_callback)(rctx, None, std::ptr::null_mut());
        (f.rc_free)(rctx);
    }
}
