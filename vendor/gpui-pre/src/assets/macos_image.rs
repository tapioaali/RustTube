use crate::{DevicePixels, Size, size};
use anyhow::{Context, Result};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_surface::{
    IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceHeight, kIOSurfacePixelFormat,
    kIOSurfaceWidth,
};

/// An immutable BGRA picture in an IOSurface. Metal imports it into a texture
/// on the compositor device; CPU code never maps it on the playback path.
pub struct MacOSImage {
    /// Dimensions in device pixels.
    pub size: Size<DevicePixels>,
    surface: CFRetained<IOSurfaceRef>,
    /// A compositor error attributed to this picture, never to another window.
    render_error: std::sync::Mutex<Option<String>>,
}

// IOSurface objects are reference counted and safe to use from both the
// OpenGL producer thread and the Metal compositor thread.
unsafe impl Send for MacOSImage {}
unsafe impl Sync for MacOSImage {}

impl std::fmt::Debug for MacOSImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacOSImage")
            .field("size", &self.size)
            .field("surface_id", &self.surface.id())
            .finish()
    }
}

impl MacOSImage {
    /// Allocates a zeroed BGRA IOSurface that can be bound to an OpenGL
    /// rectangle texture with `CGLTexImageIOSurface2D`.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let width = width.max(1);
        let height = height.max(1);
        let width_value = CFNumber::new_i32(i32::try_from(width).context("IOSurface width overflow")?);
        let height_value = CFNumber::new_i32(i32::try_from(height).context("IOSurface height overflow")?);
        let bytes_per_element = CFNumber::new_i32(4);
        let pixel_format = CFNumber::new_i32(i32::from_be_bytes(*b"BGRA"));
        let dictionary = CFDictionary::<CFType, CFType>::from_slices(
            &[
                // SAFETY: These are CoreFoundation string constants from IOSurface.
                unsafe { kIOSurfaceWidth.as_ref() },
                unsafe { kIOSurfaceHeight.as_ref() },
                unsafe { kIOSurfaceBytesPerElement.as_ref() },
                unsafe { kIOSurfacePixelFormat.as_ref() },
            ],
            &[
                width_value.as_ref(),
                height_value.as_ref(),
                bytes_per_element.as_ref(),
                pixel_format.as_ref(),
            ],
        );
        // SAFETY: A heterogeneous CFDictionary has the same representation as
        // the opaque dictionary accepted by IOSurfaceCreate.
        let properties: CFRetained<CFDictionary> = unsafe { CFRetained::cast_unchecked(dictionary) };
        let surface = unsafe { IOSurfaceRef::new(&properties) }
            .context("creating BGRA IOSurface for video composition")?;
        Ok(Self {
            size: size(DevicePixels(width as i32), DevicePixels(height as i32)),
            surface,
            render_error: std::sync::Mutex::new(None),
        })
    }

    /// Record a compositor error that prevented this picture from being drawn.
    pub fn set_render_error(&self, error: String) {
        if let Ok(mut slot) = self.render_error.lock() {
            if slot.is_none() {
                *slot = Some(error);
            }
        }
    }

    /// Take a compositor error attributed to this picture, if any.
    pub fn take_render_error(&self) -> Option<String> {
        self.render_error.lock().ok()?.take()
    }

    /// The CoreVideo-compatible IOSurface backing this picture.
    pub fn surface(&self) -> &IOSurfaceRef {
        &self.surface
    }

    /// The process-local IOSurface identifier (useful for telemetry).
    pub fn surface_id(&self) -> u32 {
        self.surface.id()
    }

    /// Opaque `IOSurfaceRef` pointer for CGL interop.
    pub fn surface_ptr(&self) -> *const std::ffi::c_void {
        (&*self.surface as *const IOSurfaceRef).cast()
    }
}
