//! Minimal dynamic binding to libmpv (client API + software and D3D11 render APIs).
//! libmpv-2.dll is loaded at runtime so no import library is required.
#![allow(non_camel_case_types)]
use anyhow::{Result, anyhow};
use libloading::Library;
use parking_lot::{Condvar, Mutex};
#[cfg(not(target_os = "macos"))]
use std::error::Error;
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::path::Path;
#[cfg(not(target_os = "macos"))]
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(windows)]
mod d3d11;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_loader;

type mpv_handle = c_void;
type mpv_render_context = c_void;

#[repr(C)]
struct mpv_render_param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct mpv_event {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct mpv_event_property {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct mpv_event_end_file {
    reason: c_int,
    error: c_int,
}

const MPV_FORMAT_STRING: c_int = 1;
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;
const MPV_FORMAT_NODE: c_int = 6;
const MPV_FORMAT_NODE_ARRAY: c_int = 7;
const MPV_FORMAT_NODE_MAP: c_int = 8;

#[repr(C)]
struct Node {
    value: NodeValue,
    format: c_int,
}

#[repr(C)]
union NodeValue {
    number: f64,
    integer: i64,
    list: *const NodeList,
}

#[repr(C)]
struct NodeList {
    num: c_int,
    values: *const Node,
    keys: *const *const c_char,
}

impl Node {
    // All nodes and strings in an observed property belong to the current
    // mpv event and are consumed before the next call to mpv_wait_event.
    unsafe fn entries(&self, format: c_int) -> Option<(&NodeList, &[Node])> {
        if self.format != format { return None }
        let list = unsafe { self.value.list.as_ref()? };
        let values = if list.num <= 0 { &[] } else {
            unsafe { std::slice::from_raw_parts(list.values, list.num as usize) }
        };
        Some((list, values))
    }

    unsafe fn field(&self, key: &[u8]) -> Option<&Node> {
        let (list, values) = unsafe { self.entries(MPV_FORMAT_NODE_MAP)? };
        values.iter().enumerate().find_map(|(i, value)| {
            let name = unsafe { CStr::from_ptr(*list.keys.add(i)) };
            (name.to_bytes() == key).then_some(value)
        })
    }

    fn number(&self) -> Option<f64> {
        (self.format == MPV_FORMAT_DOUBLE).then(|| unsafe { self.value.number })
    }

    unsafe fn cache_state(&self) -> Option<PropValue> {
        let ranges = unsafe { self.field(b"seekable-ranges")? };
        let (_, ranges) = unsafe { ranges.entries(MPV_FORMAT_NODE_ARRAY)? };
        let ranges = ranges.iter().filter_map(|entry| {
            let start = unsafe { entry.field(b"start")? }.number()?;
            let end = unsafe { entry.field(b"end")? }.number()?;
            (start.is_finite() && end.is_finite() && end > start).then_some((start, end))
        }).collect();
        let disk_bytes = unsafe { self.field(b"file-cache-bytes") }
            .filter(|n| n.format == MPV_FORMAT_INT64)
            .and_then(|n| u64::try_from(unsafe { n.value.integer }).ok())
            .unwrap_or(0);
        Some(PropValue::Cache { ranges, disk_bytes })
    }
}

const MPV_ERROR_INVALID_PARAMETER: c_int = -4;
const MPV_ERROR_OPTION_NOT_FOUND: c_int = -5;

const EV_SHUTDOWN: c_int = 1;
const EV_SET_PROPERTY_REPLY: c_int = 4;
const EV_END_FILE: c_int = 7;
const EV_FILE_LOADED: c_int = 8;
const EV_SEEK: c_int = 20;
const EV_PROPERTY_CHANGE: c_int = 22;
const EV_PLAYBACK_RESTART: c_int = 21;

/// Tracks replies to explicitly tracked asynchronous property sets. Kept above
/// the observed property indices used as reply_userdata for observations.
static NEXT_REPLY_ID: AtomicU64 = AtomicU64::new(1);

const RP_API_TYPE: c_int = 1;
const RP_NEXT_FRAME_INFO: c_int = 11;
const RP_BLOCK_FOR_TARGET_TIME: c_int = 12;
const RP_SW_SIZE: c_int = 17;
const RP_SW_FORMAT: c_int = 18;
const RP_SW_STRIDE: c_int = 19;
const RP_SW_POINTER: c_int = 20;
const RENDER_UPDATE_FRAME: u64 = 1;
const FRAME_PRESENT: u64 = 1;
const FRAME_REDRAW: u64 = 2;
const FRAME_REPEAT: u64 = 4;

#[repr(C)]
#[derive(Default)]
struct RenderFrameInfo {
    flags: u64,
    target_time: i64,
}

struct Fns {
    create: unsafe extern "C" fn() -> *mut mpv_handle,
    initialize: unsafe extern "C" fn(*mut mpv_handle) -> c_int,
    terminate_destroy: unsafe extern "C" fn(*mut mpv_handle),
    set_option_string: unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int,
    set_property_async: unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int, *mut c_void) -> c_int,
    get_property: unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int,
    command: unsafe extern "C" fn(*mut mpv_handle, *mut *const c_char) -> c_int,
    command_async: unsafe extern "C" fn(*mut mpv_handle, u64, *mut *const c_char) -> c_int,
    observe_property: unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int,
    wait_event: unsafe extern "C" fn(*mut mpv_handle, f64) -> *mut mpv_event,
    free: unsafe extern "C" fn(*mut c_void),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    rc_create: unsafe extern "C" fn(*mut *mut mpv_render_context, *mut mpv_handle, *mut mpv_render_param) -> c_int,
    rc_set_update_callback:
        unsafe extern "C" fn(*mut mpv_render_context, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    rc_update: unsafe extern "C" fn(*mut mpv_render_context) -> u64,
    rc_get_info: unsafe extern "C" fn(*mut mpv_render_context, mpv_render_param) -> c_int,
    rc_render: unsafe extern "C" fn(*mut mpv_render_context, *mut mpv_render_param) -> c_int,
    rc_free: unsafe extern "C" fn(*mut mpv_render_context),
    client_api_version: unsafe extern "C" fn() -> c_ulong,
}

#[cfg(windows)]
const LIBRARY_NAMES: &[&str] = &["libmpv-2.dll", "mpv-2.dll"];
#[cfg(target_os = "macos")]
const LIBRARY_NAMES: &[&str] = &["libmpv.2.dylib"];
#[cfg(not(any(windows, target_os = "macos")))]
const LIBRARY_NAMES: &[&str] = &["libmpv.so.2", "libmpv.so.1", "libmpv.so"];

#[cfg(windows)]
pub(super) const MISSING_WINDOWS_MPV: &str =
    "libmpv-2.dll is missing. Extract the entire Windows ZIP before opening streamtube.exe, or use the Windows installer.";

/// Linux lookup order for libmpv.
///
/// A distro's own `libmpv.so.2` (mpv ≥ 0.35) is tried before a bundled
/// `libmpv.so.1` (mpv 0.34, FFmpeg 4.4): seeking past the demuxer cache of
/// an HLS fMP4 stream corrupts VP9 packets there and playback freezes
/// forever (issue #178). No system libmpv.so.2 is worse than that, and
/// current distro builds (FFmpeg 9-era) seek these streams correctly — as
/// does the stack the Linux workflow now bundles. A bundled `libmpv.so.2`
/// still comes first, though: it ships with this build and is the one it
/// was tested against. The bundled `.so.1` is only a fallback, for systems
/// where no libmpv is installed at all.
#[cfg(target_os = "linux")]
fn linux_candidates(exe_dir: Option<&std::path::Path>) -> Vec<PathBuf> {
    // the AppImage carries its own libmpv in usr/lib, next to usr/bin
    let bundled = |name: &str| {
        exe_dir
            .map(|d| d.join("../lib").join(name))
            .filter(|p| p.is_file())
    };
    let [so2, so1, bare] = LIBRARY_NAMES else {
        unreachable!()
    };
    let mut c = Vec::new();
    if let Some(p) = bundled(so2) {
        c.push(p);
    }
    c.push(PathBuf::from(so2));
    if let Some(p) = bundled(so1) {
        c.push(p);
    }
    c.push(PathBuf::from(so1));
    c.push(PathBuf::from(bare));
    c
}

struct LoadedLibrary {
    _library: Library,
    #[cfg(target_os = "macos")]
    _preloads: Vec<Library>,
    fns: Fns,
}

fn lib() -> Result<&'static LoadedLibrary> {
    static LIB: std::sync::OnceLock<Result<LoadedLibrary, String>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| {
        #[cfg(windows)]
        unsafe {
            preload_vulkan_loader();
        }
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.to_path_buf()));
        #[cfg(target_os = "macos")]
        {
            let home = dirs::home_dir().filter(|home| home.is_absolute());
            macos_loader::open_library_macos(macos_loader::candidates(
                exe_dir.as_deref(),
                home.as_deref(),
            ))
        }
        #[cfg(not(target_os = "macos"))]
        {
            // Linux fixes the whole order up front, plain names included.
            #[cfg(target_os = "linux")]
            let candidates = linux_candidates(exe_dir.as_deref());
            #[cfg(not(target_os = "linux"))]
            let mut candidates = Vec::new();
            #[cfg(windows)]
            if let Some(d) = &exe_dir {
                candidates.extend(LIBRARY_NAMES.iter().map(|name| d.join(name)));
            }
            #[cfg(windows)]
            candidates.push(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/third_party/mpv/libmpv-2.dll")));
            #[cfg(not(target_os = "linux"))]
            candidates.extend(LIBRARY_NAMES.iter().map(PathBuf::from));
            open_library(candidates)
        }
    })
    .as_ref()
    .map_err(|e| anyhow!("{e}"))
}

unsafe fn symbol_fns(l: &Library) -> Result<Fns, String> {
    unsafe {
        macro_rules! sym {
            ($n:literal) => {
                *l.get(concat!($n, "\0").as_bytes())
                    .map_err(|e| format!("missing required libmpv symbol {}: {e}", $n))?
            };
        }
        Ok(Fns {
            create: sym!("mpv_create"),
            initialize: sym!("mpv_initialize"),
            terminate_destroy: sym!("mpv_terminate_destroy"),
            set_option_string: sym!("mpv_set_option_string"),
            set_property_async: sym!("mpv_set_property_async"),
            get_property: sym!("mpv_get_property"),
            command: sym!("mpv_command"),
            command_async: sym!("mpv_command_async"),
            observe_property: sym!("mpv_observe_property"),
            wait_event: sym!("mpv_wait_event"),
            free: sym!("mpv_free"),
            error_string: sym!("mpv_error_string"),
            rc_create: sym!("mpv_render_context_create"),
            rc_set_update_callback: sym!("mpv_render_context_set_update_callback"),
            rc_update: sym!("mpv_render_context_update"),
            rc_get_info: sym!("mpv_render_context_get_info"),
            rc_render: sym!("mpv_render_context_render"),
            rc_free: sym!("mpv_render_context_free"),
            client_api_version: sym!("mpv_client_api_version"),
        })
    }
}

#[cfg(not(target_os = "macos"))]
fn open_library(candidates: impl IntoIterator<Item = PathBuf>) -> Result<LoadedLibrary, String> {
    unsafe {
        let mut last_err = String::from("libmpv not found");
        // the error from a copy that is there but won't load says more than
        // "not found" from the names tried after it
        let mut first_real_err: Option<String> = None;
        for c in candidates {
            match Library::new(&c) {
                Ok(l) => {
                    let fns = symbol_fns(&l)?;
                    if crate::perf::on() {
                        let v = (fns.client_api_version)();
                        eprintln!("[mpv] loaded {} (client API {}.{})", c.display(), v >> 16, v & 0xffff);
                    }
                    return Ok(LoadedLibrary { _library: l, fns });
                }
                Err(e) => {
                    last_err = match e.source() {
                        Some(source) => format!("{} ({e}, {source})", c.display()),
                        None => format!("{} ({e})", c.display()),
                    };
                    if first_real_err.is_none() && c.is_absolute() && c.is_file() {
                        first_real_err = Some(last_err.clone());
                    }
                }
            }
        }
        #[cfg(windows)]
        if first_real_err.is_none() {
            return Err(MISSING_WINDOWS_MPV.into());
        }
        let err = first_real_err.unwrap_or(last_err);
        Err(err)
    }
}

#[cfg(all(test, windows))]
mod windows_loader_tests {
    use super::{MISSING_WINDOWS_MPV, open_library};

    #[test]
    fn missing_dll_explains_how_to_open_the_portable_app() {
        let path = crate::store::data_dir().join("missing-test-engine").join("libmpv-2.dll");
        let error = open_library([path]).err().expect("missing playback library");
        assert_eq!(error, MISSING_WINDOWS_MPV);
    }

    #[test]
    fn existing_dll_keeps_the_windows_loader_error() {
        let path = crate::store::data_dir().join("invalid-test-engine.dll");
        std::fs::write(&path, b"invalid DLL").unwrap();
        let error = open_library([path.clone()]).err().expect("invalid playback library");
        assert!(error.contains(&*path.to_string_lossy()));
        assert!(error.contains("193"), "{error}");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_loader_tests {
    use super::linux_candidates;
    use std::path::{Path, PathBuf};

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("streamtube-mpv-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        // "bin" must exist: is_file() follows bin/../lib, and .. needs the real parent
        std::fs::create_dir_all(d.join("bin")).unwrap();
        std::fs::create_dir_all(d.join("lib")).unwrap();
        d
    }

    fn bundled(dir: &Path, name: &str) {
        std::fs::write(dir.join("lib").join(name), b"").unwrap();
    }

    fn pos(candidates: &[PathBuf], name: &str) -> usize {
        candidates.iter().position(|p| p.file_name().is_some_and(|n| n.to_str() == Some(name)))
            .unwrap_or_else(|| panic!("{name} missing: {candidates:?}"))
    }

    /// The 0.7.x AppImage bundles mpv 0.34 / FFmpeg 4.4, whose HLS demuxer
    /// freezes playback on fMP4 seeks (#178): the system's libmpv.so.2 must
    /// be tried before that bundled .so.1.
    #[test]
    fn system_libmpv2_beats_a_bundled_libmpv1() {
        let d = scratch("bundled1");
        bundled(&d, "libmpv.so.1");
        let c = linux_candidates(Some(&d.join("bin")));
        assert!(pos(&c, "libmpv.so.2") < pos(&c, "libmpv.so.1"), "{c:?}");
        // the .so.1 left in the list is the bundled copy, not the system's
        assert!(c.iter().any(|p| p.ends_with("lib/libmpv.so.1")), "{c:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_bundled_libmpv2_still_wins_over_the_system_one() {
        let d = scratch("bundled2");
        bundled(&d, "libmpv.so.2");
        bundled(&d, "libmpv.so.1");
        let c = linux_candidates(Some(&d.join("bin")));
        assert!(c[0].ends_with("lib/libmpv.so.2"), "{c:?}");
        assert!(pos(&c, "libmpv.so.2") < pos(&c, "libmpv.so.1"), "{c:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn without_a_bundled_library_the_plain_names_keep_their_order() {
        assert_eq!(
            linux_candidates(None),
            ["libmpv.so.2", "libmpv.so.1", "libmpv.so"].iter().map(PathBuf::from).collect::<Vec<_>>()
        );
    }
}

/// libmpv-2.dll links against vulkan-1.dll, which Windows only has when the GPU
/// driver installed it (not with older Intel graphics such as HD 4000, or in
/// some VMs). Without it libmpv fails to load at all, even though playback here
/// never uses Vulkan. The app ships the Khronos loader in a sub-folder and loads
/// it only when the system has none; once a module named vulkan-1.dll is loaded,
/// Windows uses it to satisfy libmpv's import.
#[cfg(windows)]
unsafe fn preload_vulkan_loader() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    // system copy (System32), never one from the current directory
    let sys = std::env::var_os("SystemRoot")
        .map(|r| std::path::PathBuf::from(r).join("System32").join("vulkan-1.dll"))
        .filter(|p| p.is_file());
    if sys.is_some() {
        return;
    }
    let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.to_path_buf())) else { return };
    for p in [dir.join("vulkan").join("vulkan-1.dll"), std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/third_party/vulkan/vulkan-1.dll"))] {
        if p.is_file() {
            if let Ok(l) = unsafe { Library::new(&p) } {
                // stays loaded for the life of the process
                std::mem::forget(l);
                return;
            }
        }
    }
}

pub fn available() -> bool {
    lib().is_ok()
}

#[derive(Clone, Debug)]
pub enum MpvEvent {
    FileLoaded,
    PlaybackRestart,
    EndFile { eof: bool, error: Option<String> },
    Prop(&'static str, PropValue),
    SetPropertyReply { id: u64, error: Option<String> },
    Frame,
    #[cfg(any(windows, target_os = "macos"))]
    RenderFailed(String),
    Shutdown,
}

#[derive(Clone, Debug)]
pub enum PropValue {
    Double(f64),
    Flag(bool),
    Str(String),
    Cache { ranges: Vec<(f64, f64)>, disk_bytes: u64 },
}

const OBSERVED: &[(&str, c_int)] = &[
    ("time-pos", MPV_FORMAT_DOUBLE),
    ("duration", MPV_FORMAT_DOUBLE),
    ("pause", MPV_FORMAT_FLAG),
    ("eof-reached", MPV_FORMAT_FLAG),
    ("paused-for-cache", MPV_FORMAT_FLAG),
    ("seeking", MPV_FORMAT_FLAG),
    ("demuxer-cache-time", MPV_FORMAT_DOUBLE),
    ("demuxer-cache-state", MPV_FORMAT_NODE),
    ("speed", MPV_FORMAT_DOUBLE),
    ("volume", MPV_FORMAT_DOUBLE),
    ("mute", MPV_FORMAT_FLAG),
    ("dwidth", MPV_FORMAT_DOUBLE),
    ("dheight", MPV_FORMAT_DOUBLE),
    ("container-fps", MPV_FORMAT_DOUBLE),
    ("core-idle", MPV_FORMAT_FLAG),
    ("audio-device-list", MPV_FORMAT_STRING),
    ("hwdec-current", MPV_FORMAT_STRING),
    ("video-params/pixelformat", MPV_FORMAT_STRING),
];

#[cfg(windows)]
fn set_playback_awake(playing: bool) {
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }

    let flags = ES_CONTINUOUS | if playing { ES_SYSTEM_REQUIRED } else { 0 };
    unsafe { SetThreadExecutionState(flags) };
}

/// Tracks direct VideoToolbox selection without treating transient decoder
/// property updates during load, seek or reconfigure as a permanent failure.
#[cfg(target_os = "macos")]
struct DirectVerify {
    hwdec: Option<String>,
    pixel_format: Option<String>,
    file_active: bool,
    playback_started: bool,
    seeking: bool,
    failed: bool,
    deadline: Option<std::time::Instant>,
}

#[cfg(target_os = "macos")]
impl DirectVerify {
    const GRACE: std::time::Duration = std::time::Duration::from_millis(750);

    fn new() -> Self {
        Self {
            hwdec: None,
            pixel_format: None,
            file_active: false,
            playback_started: false,
            seeking: false,
            failed: false,
            deadline: None,
        }
    }

    fn reset_file(&mut self) {
        self.hwdec = None;
        self.pixel_format = None;
        self.file_active = false;
        self.playback_started = false;
        self.seeking = false;
        self.failed = false;
        self.deadline = None;
    }

    fn on_file_loaded(&mut self) {
        self.file_active = true;
        self.playback_started = false;
        self.seeking = false;
        self.deadline = None;
    }

    fn on_seek(&mut self) {
        self.seeking = true;
        self.deadline = None;
    }

    fn on_playback_restart(&mut self) {
        if self.file_active {
            self.playback_started = true;
            self.seeking = false;
        }
        self.update();
    }

    fn set_property(&mut self, name: &str, value: &str) {
        match name {
            "hwdec-current" => self.hwdec = Some(value.to_string()),
            "video-params/pixelformat" => self.pixel_format = Some(value.to_string()),
            _ => {}
        }
        self.update();
    }

    fn clear_property(&mut self, name: &str) {
        match name {
            "hwdec-current" => self.hwdec = None,
            "video-params/pixelformat" => self.pixel_format = None,
            _ => {}
        }
        self.update();
    }

    fn update(&mut self) {
        if self.failed {
            self.deadline = None;
            return;
        }
        let ready = self.file_active && self.playback_started && !self.seeking;
        let non_direct = match (self.hwdec.as_deref(), self.pixel_format.as_deref()) {
            (Some(hw), Some(pf)) if !hw.is_empty() && !pf.is_empty() => {
                hw != "videotoolbox" || pf != "videotoolbox"
            }
            _ => false,
        };
        if ready && non_direct {
            if self.deadline.is_none() {
                self.deadline = Some(std::time::Instant::now() + Self::GRACE);
            }
        } else {
            self.deadline = None;
        }
    }

    fn wait_timeout(&self) -> f64 {
        if self.failed {
            return -1.0;
        }
        match self.deadline {
            Some(deadline) => deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_secs_f64(),
            None => -1.0,
        }
    }

    fn take_failure(&mut self) -> Option<String> {
        if self.failed {
            return None;
        }
        let deadline = self.deadline?;
        if std::time::Instant::now() < deadline {
            return None;
        }
        let ready = self.file_active && self.playback_started && !self.seeking;
        let (hw, pf) = match (self.hwdec.as_deref(), self.pixel_format.as_deref()) {
            (Some(hw), Some(pf)) if !hw.is_empty() && !pf.is_empty() => (hw, pf),
            _ => {
                self.deadline = None;
                return None;
            }
        };
        if !ready || (hw == "videotoolbox" && pf == "videotoolbox") {
            self.deadline = None;
            return None;
        }
        let reason = format!(
            "direct VideoToolbox unavailable (hwdec-current={hw}, pixelformat={pf})"
        );
        self.failed = true;
        self.deadline = None;
        Some(reason)
    }
}

struct Handle(*mut mpv_handle);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

struct RenderCtx(*mut mpv_render_context);
unsafe impl Send for RenderCtx {}

/// A rendered picture. Software rendering supplies full BGRA pixels;
/// D3D11 supplies a shared GPU image and, optionally, a small analysis sample.
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub sample_size: (u32, u32),
    #[cfg(any(windows, target_os = "macos"))]
    image: Option<Arc<gpui_kit::RenderImage>>,
    pub picture_serial: u64,
}

impl VideoFrame {
    pub fn into_image(self) -> Option<Arc<gpui_kit::RenderImage>> {
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(image) = self.image {
            return Some(image);
        }
        let buf = image::RgbaImage::from_raw(self.width, self.height, self.data)?;
        Some(Arc::new(gpui_kit::RenderImage::new(smallvec::smallvec![image::Frame::new(buf)])))
    }

    pub fn has_gpu_image(&self) -> bool {
        #[cfg(any(windows, target_os = "macos"))]
        { self.image.is_some() }
        #[cfg(not(any(windows, target_os = "macos")))]
        { false }
    }
}

struct RenderShared {
    wake: Mutex<bool>,
    cv: Condvar,
    target: Mutex<(u32, u32)>,
    frame: Mutex<Option<VideoFrame>>,
    presented_frames: AtomicU64,
    stop: AtomicBool,
    force: AtomicBool,
    analysis_interval_ms: AtomicU64,
    mailbox_drops: AtomicU64,
    pool_skips: AtomicU64,
}

#[cfg(windows)]
#[derive(Default)]
struct RendererRequest {
    compositor: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct RendererRequest {
    gpu_requested: bool,
}

#[cfg(not(any(windows, target_os = "macos")))]
#[derive(Default)]
struct RendererRequest {}

/// Validates that `path` is an absolute, writable directory, creating it if
/// necessary. Returns the path on success so callers can fall back safely when
/// libmpv would otherwise be left with no usable cache directory.
pub(crate) fn validate_cache_dir(path: &Path) -> std::result::Result<(), String> {
    let Some(text) = path.to_str().filter(|s| !s.is_empty() && !s.contains('\0')) else {
        return Err(format!("cache directory path is empty or not valid UTF-8: {}", path.display()));
    };
    if !Path::new(text).is_absolute() {
        return Err(format!("cache directory is not absolute: {}", path.display()));
    }
    if path.exists() && !path.is_dir() {
        return Err(format!("cache path is not a directory: {}", path.display()));
    }
    std::fs::create_dir_all(path)
        .map_err(|e| format!("could not create cache directory {}: {e}", path.display()))?;
    if !path.is_dir() {
        return Err(format!("cache path is not a directory: {}", path.display()));
    }
    let probe = path.join(format!(
        ".rusttube-cache-probe-{}-{}",
        std::process::id(),
        NEXT_REPLY_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("cache directory {} is not writable: {e}", path.display()));
    if result.is_ok() {
        let _ = std::fs::remove_file(&probe);
    }
    result.map(|_| ())
}

/// Selects the cache-directory option name accepted by this libmpv build.
/// Modern libmpv uses `demuxer-cache-dir`; older builds (such as the IINA 1.3.5
/// library) only accept `cache-dir` and reject the modern name with
/// `MPV_ERROR_OPTION_NOT_FOUND`.
fn set_cache_dir_option(
    set_option: &mut impl FnMut(&str, &str) -> c_int,
    path: &str,
    err_string: &dyn Fn(c_int) -> String,
) -> std::result::Result<&'static str, String> {
    const NAMES: [&str; 2] = ["demuxer-cache-dir", "cache-dir"];
    let mut unsupported = Vec::new();
    for (index, name) in NAMES.iter().enumerate() {
        let rc = set_option(name, path);
        if rc >= 0 {
            return Ok(*name);
        }
        if rc == MPV_ERROR_OPTION_NOT_FOUND {
            unsupported.push(format!("{name}: {} (error {rc})", err_string(rc)));
            if let Some(next) = NAMES.get(index + 1) {
                eprintln!("[mpv] {name} is not supported by this libmpv; trying {next}");
                continue;
            }
        } else {
            return Err(format!(
                "mpv rejected {name}={path}: {} (error {rc})",
                err_string(rc)
            ));
        }
    }
    Err(format!(
        "libmpv supports neither {} ({})",
        NAMES.join(" nor "),
        unsupported.join("; ")
    ))
}

#[derive(Debug)]
struct PreInitResult {
    cache_dir_ready: bool,
}

/// Configures the cache directory and remaining options on a freshly created
/// handle before calling `mpv_initialize`.
fn run_pre_init(
    options: &[(&str, &str)],
    cache_dir: Option<&Path>,
    set_option: &mut impl FnMut(&str, &str) -> c_int,
    initialize: &mut impl FnMut() -> c_int,
    err_string: &dyn Fn(c_int) -> String,
) -> std::result::Result<PreInitResult, String> {
    let mut cache_dir_ready = false;
    if let Some(path) = cache_dir {
        match validate_cache_dir(path) {
            Ok(()) => {
                let value = path.to_str().unwrap_or_default();
                match set_cache_dir_option(set_option, value, err_string) {
                    Ok(option) => {
                        cache_dir_ready = true;
                        eprintln!("[mpv] disk cache directory {} configured with {option}", path.display());
                    }
                    Err(e) => eprintln!("[mpv] disk caching unavailable, using memory cache only: {e}"),
                }
            }
            Err(e) => eprintln!("[mpv] disk caching unavailable, using memory cache only: {e}"),
        }
    }
    for (name, value) in options {
        if !cache_dir_ready && *name == "cache-on-disk" && *value != "no" {
            eprintln!("[mpv] ignoring {name}={value} without a configured disk cache directory");
            continue;
        }
        let rc = set_option(name, value);
        if rc < 0 {
            eprintln!("[mpv] option {name} rejected: {} (error {rc})", err_string(rc));
        }
    }
    let rc = initialize();
    if rc < 0 {
        return Err(format!("mpv_initialize failed: {}", err_string(rc)));
    }
    Ok(PreInitResult { cache_dir_ready })
}

pub struct Mpv {
    h: Arc<Handle>,
    render: Arc<RenderShared>,
    threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    gpu_rendering: bool,
    fallback_reason: Option<String>,
    cache_dir_ready: bool,
    #[cfg(windows)]
    compositor: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>,
    #[cfg(target_os = "macos")]
    compositor: Option<usize>,
}

/// The shortest time between two rendered pictures (60 a second).
const MIN_FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_micros(16_400);

unsafe extern "C" fn on_render_update(ctx: *mut c_void) {
    let shared = unsafe { &*(ctx as *const RenderShared) };
    let mut w = shared.wake.lock();
    *w = true;
    shared.cv.notify_one();
}

#[repr(C, align(64))]
#[derive(Clone, Copy)]
struct Block([u8; 64]);

impl Mpv {
    /// Creates a player. `events` receives property changes and frame notifications.
    #[cfg(test)]
    pub fn new(options: &[(&str, &str)], events: impl Fn(MpvEvent) + Send + Sync + 'static) -> Result<Arc<Self>> {
        Self::new_inner(options, RendererRequest::default(), None, events)
    }

    #[cfg(test)]
    pub fn new_with_cache_dir(
        options: &[(&str, &str)],
        cache_dir: Option<&Path>,
        events: impl Fn(MpvEvent) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        Self::new_inner(options, RendererRequest::default(), cache_dir, events)
    }

    pub fn new_for_app(
        options: &[(&str, &str)], cx: &gpui_kit::App, force_software: bool,
        cache_dir: Option<&Path>,
        events: impl Fn(MpvEvent) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = (cx, force_software);
        #[cfg(target_os = "macos")]
        let _ = cx;
        let request = RendererRequest {
            #[cfg(windows)]
            compositor: if force_software { None } else { cx.d3d11_device() },
            #[cfg(target_os = "macos")]
            gpu_requested: !force_software && options.iter().any(|&(k, v)| k == "hwdec" && v != "no"),
        };
        Self::new_inner(options, request, cache_dir, events)
    }

    fn new_inner(
        options: &[(&str, &str)],
        request: RendererRequest,
        cache_dir: Option<&Path>,
        events: impl Fn(MpvEvent) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        #[cfg(windows)]
        let RendererRequest { compositor } = request;
        #[cfg(target_os = "macos")]
        let RendererRequest { gpu_requested } = request;
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = request;
        let f = &lib()?.fns;
        let events = Arc::new(events);
        unsafe {
            let h = (f.create)();
            if h.is_null() {
                return Err(anyhow!("mpv_create failed"));
            }
            let pre_init = {
                let mut set_option = |name: &str, value: &str| -> c_int {
                    match (CString::new(name), CString::new(value)) {
                        (Ok(name), Ok(value)) => (f.set_option_string)(h, name.as_ptr(), value.as_ptr()),
                        _ => MPV_ERROR_INVALID_PARAMETER,
                    }
                };
                let mut initialize = || (f.initialize)(h);
                run_pre_init(options, cache_dir, &mut set_option, &mut initialize, &err_str)
            };
            let cache_dir_ready = match pre_init {
                Ok(result) => result.cache_dir_ready,
                Err(e) => {
                    (f.terminate_destroy)(h);
                    return Err(anyhow!(e));
                }
            };
            for (i, (name, fmt)) in OBSERVED.iter().enumerate() {
                let n = CString::new(*name)?;
                (f.observe_property)(h, i as u64, n.as_ptr(), *fmt);
            }
            let render = Arc::new(RenderShared {
                wake: Mutex::new(false),
                cv: Condvar::new(),
                target: Mutex::new((640, 360)),
                frame: Mutex::new(None),
                presented_frames: AtomicU64::new(0),
                stop: AtomicBool::new(false),
                force: AtomicBool::new(false),
                analysis_interval_ms: AtomicU64::new(0),
                mailbox_drops: AtomicU64::new(0),
                pool_skips: AtomicU64::new(0),
            });
            let handle = Arc::new(Handle(h));
            #[cfg(windows)]
            let mut gpu = compositor.clone()
                .filter(|_| (f.client_api_version)() >= ((2 << 16) | 6))
                .and_then(|device| match d3d11::Renderer::new(device) {
                    Ok(renderer) => Some(renderer),
                    Err(e) => {
                        eprintln!("[mpv] D3D11 unavailable: {e}");
                        None
                    }
                });
            let mut rctx: *mut mpv_render_context = std::ptr::null_mut();
            #[cfg(windows)]
            if let Some(renderer) = &gpu {
                match renderer.create_context(f, h) {
                    Ok(ctx) => rctx = ctx,
                    Err(e) => {
                        eprintln!("[mpv] D3D11 render API unavailable, using software rendering: {e}");
                        gpu = None;
                    }
                }
            }
            #[cfg(target_os = "macos")]
            let mut mac_gpu_rendering = false;
            #[cfg(target_os = "macos")]
            let mut mac_fallback_reason = None;
            #[cfg(target_os = "macos")]
            let mut mac_render_thread = None;
            #[cfg(target_os = "macos")]
            if gpu_requested {
                let thread_render = render.clone();
                let thread_events = events.clone();
                let thread_handle = handle.clone();
                let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<std::result::Result<(), String>>(0);
                match std::thread::Builder::new()
                    .name("mpv-render".into())
                    .spawn(move || match macos::Renderer::create_context(f, thread_handle.clone(), &thread_render) {
                        Ok((mut renderer, rctx)) => {
                            let _ = ready_tx.send(Ok(()));
                            macos::render_loop(f, &mut renderer, rctx, &thread_render, &thread_events);
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e.to_string()));
                        }
                    }) {
                    Ok(thread) => match ready_rx.recv() {
                        Ok(Ok(())) => {
                            mac_gpu_rendering = true;
                            mac_render_thread = Some(thread);
                        }
                        Ok(Err(reason)) => {
                            let _ = thread.join();
                            eprintln!("[mpv] macOS GPU renderer unavailable, using software copy-back: {reason}");
                            mac_fallback_reason = Some(reason);
                        }
                        Err(_) => {
                            let _ = thread.join();
                            let reason = "macOS GPU render startup failed".to_string();
                            eprintln!("[mpv] {reason}, using software copy-back");
                            mac_fallback_reason = Some(reason);
                        }
                    },
                    Err(e) => {
                        let reason = format!("could not start macOS GPU render thread: {e}");
                        eprintln!("[mpv] {reason}, using software copy-back");
                        mac_fallback_reason = Some(reason);
                    }
                }
            }
            #[cfg(target_os = "macos")]
            let gpu_rendering = mac_gpu_rendering;
            #[cfg(not(target_os = "macos"))]
            let gpu_rendering = !rctx.is_null();
            if !gpu_rendering {
                let mut params = [
                    mpv_render_param { kind: RP_API_TYPE, data: c"sw".as_ptr().cast_mut().cast() },
                    mpv_render_param { kind: 0, data: std::ptr::null_mut() },
                ];
                let rc = (f.rc_create)(&mut rctx, h, params.as_mut_ptr());
                if rc < 0 {
                    (f.terminate_destroy)(h);
                    return Err(anyhow!("render context: {}", err_str(rc)));
                }
            }
            #[cfg(not(target_os = "macos"))]
            (f.rc_set_update_callback)(rctx, Some(on_render_update), Arc::as_ptr(&render) as *mut c_void);
            #[cfg(target_os = "macos")]
            if !gpu_rendering {
                (f.rc_set_update_callback)(rctx, Some(on_render_update), Arc::as_ptr(&render) as *mut c_void);
            }

            #[cfg(target_os = "macos")]
            let fallback_reason = mac_fallback_reason;
            #[cfg(not(target_os = "macos"))]
            let fallback_reason = None;
            let mpv = Arc::new(Mpv {
                h: handle.clone(), render: render.clone(), threads: Mutex::new(Vec::new()), gpu_rendering,
                fallback_reason,
                cache_dir_ready,
                #[cfg(windows)]
                compositor: if gpu_rendering { compositor } else { None },
                #[cfg(target_os = "macos")]
                compositor: if gpu_rendering { gpui_apple::metal_renderer::compositor_device_identity() } else { None },
            });
            if gpu_rendering && options.iter().any(|&(k, v)| k == "hwdec" && v != "no") {
                #[cfg(windows)]
                mpv.set("hwdec", "d3d11va");
                #[cfg(target_os = "macos")]
                mpv.set("hwdec", "videotoolbox");
            }

            // event thread
            let ev_handle = handle.clone();
            let ev_cb = events.clone();
            let t1 = std::thread::Builder::new().name("mpv-events".into()).spawn(move || {
                let f = &lib().unwrap().fns;
                #[cfg(target_os = "macos")]
                let gpu_for_events = gpu_rendering;
                #[cfg(target_os = "macos")]
                let mut direct_verify = DirectVerify::new();
                loop {
                    #[cfg(target_os = "macos")]
                    let timeout = if gpu_for_events { direct_verify.wait_timeout() } else { -1.0 };
                    #[cfg(not(target_os = "macos"))]
                    let timeout = -1.0;
                    let e = (f.wait_event)(ev_handle.0, timeout);
                    if !e.is_null() {
                        let e = &*e;
                        match e.event_id {
                            0 => {}
                            EV_SHUTDOWN => {
                                ev_cb(MpvEvent::Shutdown);
                                break;
                            }
                            EV_FILE_LOADED => {
                                #[cfg(target_os = "macos")]
                                if gpu_for_events {
                                    direct_verify.on_file_loaded();
                                }
                                ev_cb(MpvEvent::FileLoaded);
                            }
                            EV_SEEK => {
                                #[cfg(target_os = "macos")]
                                if gpu_for_events {
                                    direct_verify.on_seek();
                                }
                            }
                            EV_PLAYBACK_RESTART => {
                                #[cfg(target_os = "macos")]
                                if gpu_for_events {
                                    direct_verify.on_playback_restart();
                                }
                                ev_cb(MpvEvent::PlaybackRestart);
                            }
                            EV_SET_PROPERTY_REPLY => {
                                let error = (e.error != 0)
                                    .then(|| format!("{} (error {})", err_str(e.error), e.error));
                                ev_cb(MpvEvent::SetPropertyReply { id: e.reply_userdata, error });
                            }
                            EV_END_FILE => {
                                let d = &*(e.data as *const mpv_event_end_file);
                                #[cfg(target_os = "macos")]
                                if gpu_for_events {
                                    direct_verify.reset_file();
                                }
                                // reason: 0 eof, 2 stop, 3 quit, 4 error, 5 redirect
                                ev_cb(MpvEvent::EndFile {
                                    eof: d.reason == 0,
                                    error: (d.reason == 4).then(|| err_str(d.error)),
                                });
                            }
                            EV_PROPERTY_CHANGE => {
                                let p = &*(e.data as *const mpv_event_property);
                                let idx = e.reply_userdata as usize;
                                if idx < OBSERVED.len() {
                                    let name = OBSERVED[idx].0;
                                    let val = if p.data.is_null() {
                                        None
                                    } else {
                                        match p.format {
                                            MPV_FORMAT_DOUBLE => Some(PropValue::Double(*(p.data as *const f64))),
                                            MPV_FORMAT_FLAG => Some(PropValue::Flag(*(p.data as *const c_int) != 0)),
                                            MPV_FORMAT_NODE => (&*p.data.cast::<Node>()).cache_state(),
                                            MPV_FORMAT_STRING => {
                                                let s = *(p.data as *const *const c_char);
                                                (!s.is_null()).then(|| PropValue::Str(CStr::from_ptr(s).to_string_lossy().into_owned()))
                                            }
                                            _ => None,
                                        }
                                    };
                                    #[cfg(windows)]
                                    if name == "core-idle" {
                                        set_playback_awake(matches!(val.as_ref(), Some(PropValue::Flag(false))));
                                    }
                                    #[cfg(target_os = "macos")]
                                    if gpu_for_events {
                                        match (name, &val) {
                                            ("hwdec-current", Some(PropValue::Str(s))) => direct_verify.set_property(name, s),
                                            ("video-params/pixelformat", Some(PropValue::Str(s))) => direct_verify.set_property(name, s),
                                            ("hwdec-current" | "video-params/pixelformat", _) => direct_verify.clear_property(name),
                                            _ => {}
                                        }
                                    }
                                    if let Some(v) = val {
                                        ev_cb(MpvEvent::Prop(name, v));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    #[cfg(target_os = "macos")]
                    if gpu_for_events {
                        if let Some(reason) = direct_verify.take_failure() {
                            ev_cb(MpvEvent::RenderFailed(reason));
                        }
                    }
                }
                #[cfg(windows)]
                set_playback_awake(false);
            })?;

            // render thread
            let spawn_software_render = move || -> std::io::Result<std::thread::JoinHandle<()>> {
                #[cfg(windows)]
                let mut gpu = gpu;
                let r = render.clone();
                let frame_cb = events.clone();
                let rc_ptr = RenderCtx(rctx);
                std::thread::Builder::new().name("mpv-render".into()).spawn(move || {
                        let rc_ptr = rc_ptr;
                        let f = &lib().unwrap().fns;
                        let mut buf: Vec<Block> = Vec::new();
                        let mut last_size = (0u32, 0u32);
                        let mut last_render = std::time::Instant::now() - MIN_FRAME_INTERVAL;
                        let fmt = CString::new("bgr0").unwrap();
                        loop {
                            {
                                let mut w = r.wake.lock();
                                while !*w && !r.stop.load(Ordering::Relaxed) {
                                    r.cv.wait(&mut w);
                                }
                                *w = false;
                            }
                            if r.stop.load(Ordering::Relaxed) {
                                break;
                            }
                            let flags = (f.rc_update)(rc_ptr.0);
                            let forced = r.force.swap(false, Ordering::Relaxed);
                            if flags & RENDER_UPDATE_FRAME == 0 && !forced {
                                continue;
                            }
                            // At most 60 pictures a second: a 60 fps video at 2x would otherwise
                            // render, copy and upload 120 full frames a second and fall behind
                            // (stutter, then freezes). mpv drops the frames that arrive meanwhile
                            // and the next render shows the newest one.
                            if !forced {
                                let since = last_render.elapsed();
                                if since < MIN_FRAME_INTERVAL {
                                    std::thread::sleep(MIN_FRAME_INTERVAL - since);
                                }
                            }
                            last_render = std::time::Instant::now();
                            let (tw, th) = *r.target.lock();
                            let w = ((tw.max(16) + 15) / 16) * 16;
                            let h = th.max(16);
                            let mut info = RenderFrameInfo::default();
                            let param = mpv_render_param { kind: RP_NEXT_FRAME_INFO, data: (&mut info as *mut RenderFrameInfo).cast() };
                            let info_result = (f.rc_get_info)(rc_ptr.0, param);
                            let new_picture = if info_result >= 0 {
                                info.flags & (FRAME_PRESENT | FRAME_REDRAW | FRAME_REPEAT) == FRAME_PRESENT
                            } else {
                                flags & RENDER_UPDATE_FRAME != 0
                            };
                            #[cfg(windows)]
                            if let Some(renderer) = &mut gpu {
                                let t0 = std::time::Instant::now();
                                let result = renderer.render(f, rc_ptr.0, w, h, r.analysis_interval_ms.load(Ordering::Relaxed));
                                crate::perf::add(&crate::perf::MPV_RENDER_US, t0.elapsed().as_micros() as u64);
                                match result {
                                    Ok(Some(mut frame)) => {
                                        crate::perf::add(&crate::perf::MPV_FRAMES, 1);
                                        frame.picture_serial = if new_picture {
                                            r.presented_frames.fetch_add(1, Ordering::Relaxed) + 1
                                        } else {
                                            r.presented_frames.load(Ordering::Relaxed)
                                        };
                                        *r.frame.lock() = Some(frame);
                                        frame_cb(MpvEvent::Frame);
                                    }
                                    Ok(None) => {}
                                    Err(e) => {
                                        frame_cb(MpvEvent::RenderFailed(e.to_string()));
                                        break;
                                    }
                                }
                                continue;
                            }
                            let stride = w as usize * 4;
                            let bytes = stride * h as usize;
                            let blocks = bytes.div_ceil(64);
                            if (w, h) != last_size {
                                // a new size reinterprets the old pixels at a different stride, which
                                // shows up as streaks until mpv has a frame to draw: start from black
                                last_size = (w, h);
                                buf.clear();
                                buf.resize(blocks, Block([0; 64]));
                            }
                            let mut size = [w as c_int, h as c_int];
                            let mut stride_v: usize = stride;
                            let mut no_block: c_int = 0;
                            let mut params = [
                                mpv_render_param { kind: RP_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
                                mpv_render_param { kind: RP_SW_FORMAT, data: fmt.as_ptr() as *mut c_void },
                                mpv_render_param { kind: RP_SW_STRIDE, data: &mut stride_v as *mut usize as *mut c_void },
                                mpv_render_param { kind: RP_SW_POINTER, data: buf.as_mut_ptr() as *mut c_void },
                                mpv_render_param { kind: RP_BLOCK_FOR_TARGET_TIME, data: &mut no_block as *mut c_int as *mut c_void },
                                mpv_render_param { kind: 0, data: std::ptr::null_mut() },
                            ];
                            let t0 = std::time::Instant::now();
                            let rc = (f.rc_render)(rc_ptr.0, params.as_mut_ptr());
                            crate::perf::add(&crate::perf::MPV_RENDER_US, t0.elapsed().as_micros() as u64);
                            crate::perf::add(&crate::perf::MPV_FRAMES, 1);
                            if rc < 0 {
                                continue;
                            }
                            // one pass: copy each pixel out with its padding byte set to opaque
                            // (the buffer is 64-byte aligned, so reading it as u32 is fine)
                            let src = std::slice::from_raw_parts(buf.as_ptr() as *const u32, bytes / 4);
                            let opaque = u32::from_ne_bytes([0, 0, 0, 0xFF]);
                            // a frame the UI never picked up gives its buffer back; otherwise a
                            // fresh one, written once (not zeroed first: ~8 MB a frame at 1080p)
                            let previous = r.frame.lock().take();
                            if previous.is_some() {
                                r.mailbox_drops.fetch_add(1, Ordering::Relaxed);
                            }
                            let mut data = previous.map(|f| f.data).filter(|d| d.capacity() >= bytes).unwrap_or_default();
                            data.clear();
                            data.reserve_exact(bytes);
                            for (d, s) in data.spare_capacity_mut()[..bytes].chunks_exact_mut(4).zip(src) {
                                for (o, b) in d.iter_mut().zip((s | opaque).to_ne_bytes()) {
                                    o.write(b);
                                }
                            }
                            // SAFETY: the loop above wrote all `bytes` bytes (bytes is w*h*4, src has w*h pixels)
                            data.set_len(bytes);
                            let picture_serial = if new_picture {
                                r.presented_frames.fetch_add(1, Ordering::Relaxed) + 1
                            } else {
                                r.presented_frames.load(Ordering::Relaxed)
                            };
                            *r.frame.lock() = Some(VideoFrame {
                                width: w, height: h, data, sample_size: (w, h),
                                #[cfg(any(windows, target_os = "macos"))]
                                image: None,
                                picture_serial,
                            });
                            frame_cb(MpvEvent::Frame);
                        }
                        (f.rc_free)(rc_ptr.0);
                })
            };
            #[cfg(target_os = "macos")]
            let t2 = if gpu_rendering {
                mac_render_thread.take().expect("macOS GPU render thread")
            } else {
                spawn_software_render()?
            };
            #[cfg(not(target_os = "macos"))]
            let t2 = spawn_software_render()?;
            mpv.threads.lock().extend([t1, t2]);
            Ok(mpv)
        }
    }

    /// Decoder preference suitable for the currently active render backend.
    pub fn hwdec<'a>(&self, mode: &'a str) -> &'a str {
        let v = crate::store::hwdec_value(mode);
        if v == "no" {
            return "no";
        }
        #[cfg(windows)]
        if self.gpu_rendering {
            return "d3d11va";
        }
        #[cfg(target_os = "macos")]
        if self.gpu_rendering {
            return "videotoolbox";
        }
        if v == "auto-copy" { "vaapi-copy,auto-copy" } else { v }
    }

    pub fn renderer_name(&self) -> &'static str {
        #[cfg(windows)]
        if self.gpu_rendering {
            return "D3D11 GPU";
        }
        #[cfg(target_os = "macos")]
        if self.gpu_rendering {
            return "Metal GPU (OpenGL IOSurface)";
        }
        "software copy-back"
    }

    /// Why a requested GPU renderer fell back to the software path.
    pub fn renderer_fallback_reason(&self) -> Option<String> {
        self.fallback_reason.clone()
    }

    pub fn gpu_active(&self) -> bool {
        self.gpu_rendering
    }

    /// Whether libmpv accepted a validated absolute cache directory before
    /// initialization. Runtime on-disk cache enablement must be gated on this.
    pub fn disk_cache_ready(&self) -> bool {
        self.cache_dir_ready
    }

    pub fn mailbox_drops(&self) -> u64 {
        self.render.mailbox_drops.load(Ordering::Relaxed)
    }

    pub fn pool_skips(&self) -> u64 {
        self.render.pool_skips.load(Ordering::Relaxed)
    }

    /// Per-player drops plus separate process-wide GPUI compositor counters.
    pub fn renderer_diagnostics(&self) -> Option<String> {
        if !self.gpu_rendering && self.mailbox_drops() == 0 && self.pool_skips() == 0 {
            return None;
        }
        #[cfg(target_os = "macos")]
        if self.gpu_rendering {
            let stats = gpui_apple::metal_renderer::presentation_stats();
            return Some(format!(
                "mailbox drops {}, pool skips {}; GPUI compositor process-wide (all windows): Metal command-buffer completions {}, drawable presentation callbacks {} (not scanout)",
                self.mailbox_drops(),
                self.pool_skips(),
                stats.gpu_completed,
                stats.presented
            ));
        }
        Some(format!(
            "mailbox drops {}, pool skips {}",
            self.mailbox_drops(),
            self.pool_skips()
        ))
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn compositor_changed(&self, cx: &gpui_kit::App) -> bool {
        #[cfg(windows)]
        {
            self.gpu_rendering && self.compositor != cx.d3d11_device()
        }
        #[cfg(target_os = "macos")]
        {
            let _ = cx;
            self.gpu_rendering && self.compositor != gpui_apple::metal_renderer::compositor_device_identity()
        }
    }

    pub fn set_analysis_interval(&self, ms: u64) {
        self.render.analysis_interval_ms.store(ms, Ordering::Relaxed);
    }

    /// Sets the size frames are rendered at (physical pixels).
    pub fn set_render_size(&self, w: u32, h: u32) {
        let mut t = self.render.target.lock();
        let (w, h) = (w.clamp(16, 3840), h.clamp(16, 2160));
        if *t != (w, h) {
            *t = (w, h);
            drop(t);
            self.redraw();
        }
    }

    /// Forces a re-render of the current frame (e.g. after resize while paused).
    pub fn redraw(&self) {
        self.render.force.store(true, Ordering::Relaxed);
        let mut w = self.render.wake.lock();
        *w = true;
        self.render.cv.notify_one();
    }

    pub fn presented_frames(&self) -> u64 {
        self.render.presented_frames.load(Ordering::Relaxed)
    }

    pub fn take_frame(&self) -> Option<VideoFrame> {
        self.render.frame.lock().take()
    }

    pub fn command(&self, args: &[&str]) -> Result<()> {
        let f = &lib()?.fns;
        let cs: Vec<CString> = args.iter().map(|a| CString::new(*a).unwrap_or_default()).collect();
        let mut ptrs: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let rc = unsafe { (f.command_async)(self.h.0, 0, ptrs.as_mut_ptr()) };
        if rc < 0 { Err(anyhow!("mpv command {:?}: {}", args.first(), err_str(rc))) } else { Ok(()) }
    }

    pub fn command_sync(&self, args: &[&str]) -> Result<()> {
        let f = &lib()?.fns;
        let cs: Vec<CString> = args.iter().map(|a| CString::new(*a).unwrap_or_default()).collect();
        let mut ptrs: Vec<*const c_char> = cs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let rc = unsafe { (f.command)(self.h.0, ptrs.as_mut_ptr()) };
        if rc < 0 { Err(anyhow!("mpv command {:?}: {}", args.first(), err_str(rc))) } else { Ok(()) }
    }

    // async, like `command`: setting properties from the UI never waits on mpv's
    // dispatch lock while the core thread is opening or tearing down a stream
    pub fn set(&self, name: &str, value: &str) {
        if let Ok(lib) = lib() {
            let f = &lib.fns;
            let n = CString::new(name).unwrap_or_default();
            let v = CString::new(value).unwrap_or_default();
            let mut p: *const c_char = v.as_ptr();
            unsafe {
                (f.set_property_async)(self.h.0, 0, n.as_ptr(), MPV_FORMAT_STRING, &mut p as *mut *const c_char as *mut c_void);
            }
        }
    }

    /// Sets a string property asynchronously and returns the reply id carried
    /// by the matching [`MpvEvent::SetPropertyReply`]. An error here means mpv
    /// rejected the submission itself; later execution errors arrive as the
    /// reply event.
    pub fn set_tracked(&self, name: &str, value: &str) -> std::result::Result<u64, String> {
        let lib = lib().map_err(|e| e.to_string())?;
        let f = &lib.fns;
        let n = CString::new(name).map_err(|_| format!("property name contains NUL: {name:?}"))?;
        let v = CString::new(value).map_err(|_| format!("value for {name} contains NUL"))?;
        let mut p: *const c_char = v.as_ptr();
        let id = NEXT_REPLY_ID.fetch_add(1, Ordering::Relaxed);
        let rc = unsafe {
            (f.set_property_async)(
                self.h.0,
                id,
                n.as_ptr(),
                MPV_FORMAT_STRING,
                &mut p as *mut *const c_char as *mut c_void,
            )
        };
        if rc < 0 {
            Err(format!(
                "mpv rejected setting {name}={value:?}: {} (error {rc})",
                err_str(rc)
            ))
        } else {
            Ok(id)
        }
    }

    pub fn set_f64(&self, name: &str, mut value: f64) {
        if let Ok(lib) = lib() {
            let f = &lib.fns;
            let n = CString::new(name).unwrap_or_default();
            unsafe {
                (f.set_property_async)(self.h.0, 0, n.as_ptr(), MPV_FORMAT_DOUBLE, &mut value as *mut f64 as *mut c_void);
            }
        }
    }

    pub fn set_flag(&self, name: &str, value: bool) {
        if let Ok(lib) = lib() {
            let f = &lib.fns;
            let n = CString::new(name).unwrap_or_default();
            let mut v: c_int = value as c_int;
            unsafe {
                (f.set_property_async)(self.h.0, 0, n.as_ptr(), MPV_FORMAT_FLAG, &mut v as *mut c_int as *mut c_void);
            }
        }
    }

    pub fn get_f64(&self, name: &str) -> Option<f64> {
        let f = &lib().ok()?.fns;
        let n = CString::new(name).ok()?;
        let mut v: f64 = 0.0;
        let t = std::time::Instant::now();
        let rc = unsafe { (f.get_property)(self.h.0, n.as_ptr(), MPV_FORMAT_DOUBLE, &mut v as *mut f64 as *mut c_void) };
        if crate::perf::on() && t.elapsed() > std::time::Duration::from_millis(30) {
            eprintln!("[mpv] slow get {name}: {:?} on {:?}", t.elapsed(), std::thread::current().name());
        }
        (rc >= 0).then_some(v)
    }

    pub fn get_string(&self, name: &str) -> Option<String> {
        let f = &lib().ok()?.fns;
        let n = CString::new(name).ok()?;
        let mut p: *mut c_char = std::ptr::null_mut();
        let t = std::time::Instant::now();
        let rc = unsafe { (f.get_property)(self.h.0, n.as_ptr(), MPV_FORMAT_STRING, &mut p as *mut *mut c_char as *mut c_void) };
        if crate::perf::on() && t.elapsed() > std::time::Duration::from_millis(30) {
            eprintln!("[mpv] slow get {name}: {:?} on {:?}", t.elapsed(), std::thread::current().name());
        }
        if rc < 0 || p.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
        unsafe { (f.free)(p as *mut c_void) };
        Some(s)
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        self.render.stop.store(true, Ordering::Relaxed);
        {
            let mut w = self.render.wake.lock();
            *w = true;
            self.render.cv.notify_all();
        }
        let threads: Vec<_> = self.threads.lock().drain(..).collect();
        let mut it = threads.into_iter();
        let ev = it.next();
        // 1) join the render thread (it frees the render context)
        for t in it {
            let _ = t.join();
        }
        // 2) ask the core to quit; the event thread exits on SHUTDOWN
        let _ = self.command_sync(&["quit"]);
        if let Some(t) = ev {
            let _ = t.join();
        }
        // 3) destroy once nobody is waiting on the handle
        if let Ok(lib) = lib() {
            unsafe {
                (lib.fns.terminate_destroy)(self.h.0);
            }
        }
    }
}

fn err_str(rc: c_int) -> String {
    lib()
        .ok()
        .map(|lib| unsafe { CStr::from_ptr((lib.fns.error_string)(rc)).to_string_lossy().into_owned() })
        .unwrap_or_else(|| rc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusttube-mpv-{name}-{}-{}",
            std::process::id(),
            NEXT_REPLY_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn fake_err(rc: c_int) -> String {
        match rc {
            MPV_ERROR_OPTION_NOT_FOUND => "option not found".into(),
            MPV_ERROR_INVALID_PARAMETER => "invalid parameter".into(),
            _ => format!("error {rc}"),
        }
    }

    #[test]
    fn cache_dir_uses_the_modern_option_when_supported() {
        let dir = scratch("modern");
        std::fs::create_dir_all(&dir).unwrap();
        let mut calls = Vec::new();
        let mut set_option = |name: &str, value: &str| {
            calls.push((name.to_string(), value.to_string()));
            if name == "demuxer-cache-dir" { 0 } else { MPV_ERROR_OPTION_NOT_FOUND }
        };
        let chosen = set_cache_dir_option(&mut set_option, dir.to_str().unwrap(), &fake_err).unwrap();
        assert_eq!(chosen, "demuxer-cache-dir");
        assert_eq!(calls, vec![("demuxer-cache-dir".into(), dir.to_str().unwrap().into())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_dir_falls_back_to_the_legacy_option_on_option_not_found() {
        let dir = scratch("legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let mut calls = Vec::new();
        let mut set_option = |name: &str, value: &str| {
            calls.push((name.to_string(), value.to_string()));
            if name == "demuxer-cache-dir" { MPV_ERROR_OPTION_NOT_FOUND } else { 0 }
        };
        let chosen = set_cache_dir_option(&mut set_option, dir.to_str().unwrap(), &fake_err).unwrap();
        assert_eq!(chosen, "cache-dir");
        assert_eq!(
            calls.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
            ["demuxer-cache-dir", "cache-dir"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_dir_reports_when_both_options_are_unsupported() {
        let mut calls = Vec::new();
        let mut set_option = |name: &str, _value: &str| {
            calls.push(name.to_string());
            MPV_ERROR_OPTION_NOT_FOUND
        };
        let error = set_cache_dir_option(&mut set_option, "/tmp/cache", &fake_err).unwrap_err();
        assert!(error.contains("demuxer-cache-dir"), "{error}");
        assert!(error.contains("cache-dir"), "{error}");
        assert!(error.contains("option not found"), "{error}");
        assert_eq!(calls, ["demuxer-cache-dir", "cache-dir"]);
    }

    #[test]
    fn cache_dir_distinguishes_other_failures_without_falling_back() {
        let mut calls = Vec::new();
        let mut set_option = |name: &str, _value: &str| {
            calls.push(name.to_string());
            match name {
                "demuxer-cache-dir" => -7,
                _ => 0,
            }
        };
        let error = set_cache_dir_option(&mut set_option, "/tmp/cache", &fake_err).unwrap_err();
        assert!(error.contains("demuxer-cache-dir"), "{error}");
        assert!(error.contains("/tmp/cache"), "{error}");
        assert!(error.contains("error -7"), "{error}");
        assert_eq!(calls, ["demuxer-cache-dir"]);
    }

    #[test]
    fn cache_dir_reports_a_legacy_option_failure_distinctly() {
        let mut set_option = |name: &str, _value: &str| {
            if name == "demuxer-cache-dir" { MPV_ERROR_OPTION_NOT_FOUND } else { -6 }
        };
        let error = set_cache_dir_option(&mut set_option, "/tmp/cache", &fake_err).unwrap_err();
        assert!(error.contains("cache-dir"), "{error}");
        assert!(error.contains("error -6"), "{error}");
    }

    #[test]
    fn cache_dir_validation_creates_an_absolute_writable_directory() {
        let base = scratch("valid");
        let dir = base.join("nested").join("playback-cache");
        validate_cache_dir(&dir).unwrap();
        assert!(dir.is_dir());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cache_dir_validation_rejects_relative_and_non_directory_paths() {
        let error = validate_cache_dir(Path::new("relative-cache-dir")).unwrap_err();
        assert!(error.contains("not absolute"), "{error}");

        let file = scratch("file-path");
        std::fs::write(&file, b"not a directory").unwrap();
        let error = validate_cache_dir(&file).unwrap_err();
        assert!(error.contains("not a directory"), "{error}");
        let error = validate_cache_dir(&file.join("child")).unwrap_err();
        assert!(error.contains("could not create") || error.contains("not a directory"), "{error}");
        let _ = std::fs::remove_file(&file);
    }

    #[cfg(unix)]
    #[test]
    fn cache_dir_validation_rejects_an_unwritable_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("readonly");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let error = validate_cache_dir(&dir).unwrap_err();
        assert!(error.contains("not writable"), "{error}");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_dir_is_configured_before_options_and_initialization() {
        let dir = scratch("order");
        std::fs::create_dir_all(&dir).unwrap();
        let calls = std::cell::RefCell::new(Vec::new());
        let mut set_option = |name: &str, value: &str| {
            calls.borrow_mut().push(format!("set:{name}={value}"));
            0
        };
        let mut initialize = || {
            calls.borrow_mut().push("initialize".into());
            0
        };
        let result = run_pre_init(
            &[("cache-on-disk", "yes"), ("cache", "yes")],
            Some(&dir),
            &mut set_option,
            &mut initialize,
            &fake_err,
        )
        .unwrap();
        let calls = calls.into_inner();
        assert!(result.cache_dir_ready);
        let cache_index = calls.iter().position(|c| c.starts_with("set:demuxer-cache-dir=")).unwrap();
        let disk_index = calls.iter().position(|c| c == "set:cache-on-disk=yes").unwrap();
        let init_index = calls.iter().position(|c| c == "initialize").unwrap();
        assert!(cache_index < disk_index, "{calls:?}");
        assert!(disk_index < init_index, "{calls:?}");
        assert!(calls.iter().any(|c| c == "set:cache=yes"), "{calls:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unavailable_cache_dir_keeps_memory_caching_without_enabling_disk_cache() {
        let file = scratch("unavailable");
        std::fs::write(&file, b"not a directory").unwrap();
        let calls = std::cell::RefCell::new(Vec::new());
        let mut set_option = |name: &str, value: &str| {
            calls.borrow_mut().push(format!("set:{name}={value}"));
            0
        };
        let mut initialize = || {
            calls.borrow_mut().push("initialize".into());
            0
        };
        let result = run_pre_init(
            &[("cache-on-disk", "yes"), ("cache", "yes"), ("demuxer-max-bytes", "48MiB")],
            Some(&file),
            &mut set_option,
            &mut initialize,
            &fake_err,
        )
        .unwrap();
        let calls = calls.into_inner();
        assert!(!result.cache_dir_ready);
        assert!(!calls.iter().any(|c| c.contains("cache-dir")), "{calls:?}");
        assert!(!calls.iter().any(|c| c.contains("cache-on-disk")), "{calls:?}");
        assert!(calls.contains(&"set:cache=yes".to_string()), "{calls:?}");
        assert!(calls.contains(&"set:demuxer-max-bytes=48MiB".to_string()), "{calls:?}");
        assert_eq!(calls.last().unwrap(), "initialize");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn initialization_failures_are_still_reported() {
        let mut set_option = |_name: &str, _value: &str| 0;
        let mut initialize = || -7;
        let error = run_pre_init(&[], None, &mut set_option, &mut initialize, &fake_err).unwrap_err();
        assert!(error.contains("mpv_initialize failed"), "{error}");
        assert!(error.contains("error -7"), "{error}");
    }

    fn write_test_wav(path: &Path) {
        let sample_rate = 8000u32;
        let samples = sample_rate * 2;
        let data_len = samples * 2;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..samples {
            let phase = i as f32 * 440.0 * 2.0 * std::f32::consts::PI / sample_rate as f32;
            let sample = (phase.sin() * 8000.0) as i16;
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    #[ignore = "requires libmpv runtime installed on host"]
    fn test_mpv_available() {
        assert!(available(), "libmpv should be available and loadable: {:?}", lib().err());
    }

    #[test]
    #[ignore = "requires libmpv runtime installed on host"]
    fn opens_local_media_and_exercises_disk_cache_transition() {
        let base = scratch("disk-cache-integration");
        let cache_dir = base.join("cache");
        std::fs::create_dir_all(&base).unwrap();
        let media = base.join("tone.wav");
        write_test_wav(&media);
        let (tx, rx) = std::sync::mpsc::channel();
        let mpv = Mpv::new_with_cache_dir(
            &[
                ("vo", "libmpv"),
                ("ao", "null"),
                ("idle", "yes"),
                ("keep-open", "yes"),
                ("config", "no"),
                ("cache", "yes"),
                ("demuxer-max-bytes", "16MiB"),
            ],
            Some(&cache_dir),
            move |event| {
                let _ = tx.send(event);
            },
        )
        .expect("libmpv");
        assert!(mpv.disk_cache_ready(), "libmpv should accept a cache directory option");
        assert!(cache_dir.is_dir());
        assert!(
            ["options/demuxer-cache-dir", "options/cache-dir"]
                .iter()
                .filter_map(|name| mpv.get_string(name))
                .any(|value| Path::new(&value) == cache_dir),
            "cache directory option was not effective"
        );
        mpv.command_sync(&["loadfile", &media.to_string_lossy()]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while mpv.get_f64("time-pos").unwrap_or(0.0) < 0.05 {
            assert!(Instant::now() < deadline, "local media did not start playing");
            std::thread::sleep(Duration::from_millis(50));
        }
        let wait_reply = |id: u64| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(MpvEvent::SetPropertyReply { id: received, error }) if received == id => {
                        assert!(error.is_none(), "cache-on-disk reply failed: {error:?}");
                        return;
                    }
                    Ok(_) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        panic!("mpv event channel closed")
                    }
                }
            }
            panic!("timed out waiting for cache-on-disk reply");
        };
        let enable_id = mpv
            .set_tracked("file-local-options/cache-on-disk", "yes")
            .expect("submit cache-on-disk yes");
        wait_reply(enable_id);
        assert_eq!(mpv.get_string("file-local-options/cache-on-disk").as_deref(), Some("yes"));
        std::thread::sleep(Duration::from_millis(300));
        let disable_id = mpv
            .set_tracked("file-local-options/cache-on-disk", "no")
            .expect("submit cache-on-disk no");
        wait_reply(disable_id);
        assert_eq!(mpv.get_string("file-local-options/cache-on-disk").as_deref(), Some("no"));
        drop(mpv);
        let _ = std::fs::remove_dir_all(&base);
    }
}
