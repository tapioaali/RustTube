//! macOS libmpv discovery and IINA bundle fallback.
//!
//! Existing RustTube/Homebrew/bare candidates keep their historical order and
//! loading behavior. After those, the user-local and system IINA bundles are
//! tried. IINA 1.3.5 ships a libmpv whose FFmpeg dependencies are `@rpath/...`
//! siblings without an LC_RPATH in libmpv itself, so a plain `dlopen` of the
//! absolute libmpv path fails. For that shape we validate the Mach-O dependency
//! closure of the selected architecture, preload only the bundle-local siblings
//! in dependency-first order with `RTLD_NOW | RTLD_LOCAL`, then load libmpv and
//! retain the sibling handles for the lifetime of the selected library.

use super::{Fns, LoadedLibrary, symbol_fns};
use libloading::Library;
use libloading::os::unix::{RTLD_LOCAL, RTLD_NOW};
use std::collections::HashMap;
use std::error::Error;
use std::ffi::{CStr, OsStr, c_char, c_int, c_ulong, c_void};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

const IINA_RELATIVE_PATH: &str = "Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib";
const IINA_SYSTEM_PATH: &str = "/Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib";
pub(super) const IINA_USER_DISPLAY: &str =
    "~/Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib";
pub(super) const IINA_SYSTEM_DISPLAY: &str =
    "/Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib";

/// Supported libmpv client API majors. Major 2 is current (IINA 1.3.5 and
/// current Homebrew libmpv report 2.x); legacy major 1 is still accepted
/// because older `libmpv.dylib` installations already supported by the
/// existing loader expose the same function table (render API symbols are
/// still verified individually). Unknown/future majors are rejected.
const SUPPORTED_CLIENT_API_MAJORS: &[u32] = &[1, 2];

const MH_MAGIC_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_MAGIC_64: u32 = 0xcafe_babf;
const MH_DYLIB: u32 = 6;

const LC_ID_DYLIB: u32 = 0x0d;
const LC_LOAD_DYLIB: u32 = 0x0c;
const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x8000_0023;
const LC_LAZY_LOAD_DYLIB: u32 = 0x20;

const MAX_FAT_ARCHES: usize = 32;
const MAX_LOAD_COMMANDS: usize = 4096;
const MAX_LOAD_COMMANDS_BYTES: usize = 16 * 1024 * 1024;
const MAX_CLOSURE_NODES: usize = 512;
const MAX_CLOSURE_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arch {
    X86_64,
    Arm64,
}

impl Arch {
    fn cpu_type(self) -> u32 {
        match self {
            Arch::X86_64 => 0x0100_0007,
            Arch::Arm64 => 0x0100_000c,
        }
    }

    fn from_cpu_type(cpu_type: u32) -> Option<Self> {
        match cpu_type {
            0x0100_0007 => Some(Arch::X86_64),
            0x0100_000c => Some(Arch::Arm64),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Arm64 => "arm64",
        }
    }

    fn compatibility_label(self) -> &'static str {
        match self {
            Arch::X86_64 => "Intel-compatible (x86_64)",
            Arch::Arm64 => "arm64-compatible",
        }
    }

}

#[cfg(target_arch = "x86_64")]
const TARGET_ARCH: Arch = Arch::X86_64;
#[cfg(target_arch = "aarch64")]
const TARGET_ARCH: Arch = Arch::Arm64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CandidateKind {
    Legacy,
    Iina,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) path: PathBuf,
    pub(super) kind: CandidateKind,
}

impl Candidate {
    fn legacy(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), kind: CandidateKind::Legacy }
    }

    pub(super) fn iina(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), kind: CandidateKind::Iina }
    }
}

/// Build the macOS lookup order. The historical candidates come first in their
/// existing order; the IINA user-local and system-wide locations follow. The
/// user-local location is skipped when the home directory cannot be resolved
/// as an absolute path, and a broken user-local IINA never prevents the system
/// copy from being tried.
pub(super) fn candidates(exe_dir: Option<&Path>, home: Option<&Path>) -> Vec<Candidate> {
    let mut out = Vec::new();
    if let Some(dir) = exe_dir {
        for name in ["libmpv.2.dylib", "libmpv.dylib"] {
            let path = dir.join("../Frameworks").join(name);
            if path.is_file() {
                out.push(Candidate::legacy(path));
            }
        }
    }
    out.push(Candidate::legacy("/opt/homebrew/lib/libmpv.2.dylib"));
    out.push(Candidate::legacy("/opt/homebrew/lib/libmpv.dylib"));
    out.push(Candidate::legacy("/usr/local/lib/libmpv.2.dylib"));
    out.push(Candidate::legacy("/usr/local/lib/libmpv.dylib"));
    for name in super::LIBRARY_NAMES {
        out.push(Candidate::legacy(PathBuf::from(name)));
    }
    if let Some(home) = home.filter(|home| home.is_absolute()) {
        out.push(Candidate::iina(home.join(IINA_RELATIVE_PATH)));
    }
    out.push(Candidate::iina(PathBuf::from(IINA_SYSTEM_PATH)));
    out
}

pub(super) fn open_library_macos(candidates: Vec<Candidate>) -> Result<LoadedLibrary, String> {
    let mut last_err = String::from("libmpv not found");
    let mut first_real_err: Option<String> = None;
    let mut failures: Vec<String> = Vec::new();

    fn record_failure(
        detail: String,
        first_real_err: &mut Option<String>,
        failures: &mut Vec<String>,
    ) {
        if !failures.iter().any(|existing| existing == &detail) {
            failures.push(detail.clone());
        }
        if first_real_err.is_none() {
            *first_real_err = Some(detail);
        }
    }

    for candidate in candidates {
        let path = candidate.path;
        match candidate.kind {
            CandidateKind::Legacy => {
                let existing_absolute = path.is_absolute() && path.is_file();
                match unsafe { Library::new(&path) } {
                    Ok(library) => match validate_library(&library, &path, CandidateKind::Legacy) {
                        Ok(validated) => {
                            log_loaded(&path, &validated);
                            return Ok(LoadedLibrary {
                                _library: library,
                                _preloads: Vec::new(),
                                fns: validated.fns,
                            });
                        }
                        Err(reason) => {
                            let detail = format!("{}: {reason}", path.display());
                            last_err = detail.clone();
                            if existing_absolute {
                                record_failure(detail, &mut first_real_err, &mut failures);
                            }
                        }
                    },
                    Err(error) => {
                        let detail = format_dlopen_error(&path, &error);
                        last_err = detail.clone();
                        if existing_absolute {
                            record_failure(detail, &mut first_real_err, &mut failures);
                        }
                    }
                }
            }
            CandidateKind::Iina => {
                if !path.is_file() {
                    // Missing IINA locations are described in the final
                    // diagnostics; they should not hide the dyld error from
                    // the existing bare/Homebrew candidates.
                    continue;
                }
                match unsafe { Library::new(&path) } {
                    Ok(library) => match validate_library(&library, &path, CandidateKind::Iina) {
                        Ok(validated) => {
                            log_loaded(&path, &validated);
                            return Ok(LoadedLibrary {
                                _library: library,
                                _preloads: Vec::new(),
                                fns: validated.fns,
                            });
                        }
                        Err(reason) => {
                            let detail = format!("{}: {reason}", path.display());
                            last_err = detail.clone();
                            record_failure(detail, &mut first_real_err, &mut failures);
                        }
                    },
                    Err(open_error) => {
                        let open_detail = format_dlopen_error(&path, &open_error);
                        match open_iina_preloaded(&path) {
                            Ok(preloaded) => {
                                match validate_library(
                                    &preloaded.library,
                                    &path,
                                    CandidateKind::Iina,
                                ) {
                                    Ok(validated) => {
                                        log_loaded(&path, &validated);
                                        let Preloaded { library, preloads } = preloaded;
                                        return Ok(LoadedLibrary {
                                            _library: library,
                                            _preloads: preloads,
                                            fns: validated.fns,
                                        });
                                    }
                                    Err(reason) => {
                                        drop(preloaded);
                                        let detail = format!(
                                            "{open_detail}; dependency preload succeeded but validation failed: {reason}"
                                        );
                                        last_err = detail.clone();
                                        record_failure(
                                            detail,
                                            &mut first_real_err,
                                            &mut failures,
                                        );
                                    }
                                }
                            }
                            Err(preload_error) => {
                                let detail =
                                    format!("{open_detail}; dependency preload failed: {preload_error}");
                                last_err = detail.clone();
                                record_failure(detail, &mut first_real_err, &mut failures);
                            }
                        }
                    }
                }
            }
        }
    }

    let primary = first_real_err.unwrap_or(last_err);
    let mut message = format!("libmpv was not found ({primary}).");
    let extras: Vec<&str> = failures
        .iter()
        .map(String::as_str)
        .filter(|detail| *detail != primary.as_str())
        .collect();
    if !extras.is_empty() {
        message.push_str(" Other failures: ");
        message.push_str(&extras.join("; "));
        message.push('.');
    }
    message.push_str(&format!(
        " IINA was checked at {IINA_USER_DISPLAY} and {IINA_SYSTEM_DISPLAY}; a complete {} IINA app bundle is required.",
        TARGET_ARCH.compatibility_label()
    ));
    message.push_str(
        " Please install it with 'brew install mpv' in Terminal and retry.",
    );
    Err(message)
}

struct Validated {
    fns: Fns,
    major: u32,
    minor: u32,
    actual_path: PathBuf,
}

fn validate_library(
    library: &Library,
    requested: &Path,
    kind: CandidateKind,
) -> Result<Validated, String> {
    let fns = unsafe { symbol_fns(library)? };
    let version = unsafe { (fns.client_api_version)() };
    let (major, minor) = validate_api_version(version)?;
    let symbol = fns.client_api_version as *const () as *const c_void;
    let actual_path = loaded_image_path(symbol).unwrap_or_else(|| requested.to_path_buf());
    if kind == CandidateKind::Iina {
        let requested_canonical = std::fs::canonicalize(requested)
            .map_err(|error| format!("{}: {error}", requested.display()))?;
        let actual_canonical = std::fs::canonicalize(&actual_path)
            .unwrap_or_else(|_| normalize_lexical(&actual_path));
        if actual_canonical != requested_canonical {
            return Err(format!(
                "resolved mpv symbol points to {} instead of the selected IINA library {} (another image with the same install name may already be loaded)",
                actual_path.display(),
                requested.display()
            ));
        }
    }
    Ok(Validated { fns, major, minor, actual_path })
}

fn validate_api_version(version: c_ulong) -> Result<(u32, u32), String> {
    let major = (version >> 16) as u32;
    let minor = (version & 0xffff) as u32;
    if SUPPORTED_CLIENT_API_MAJORS.contains(&major) {
        Ok((major, minor))
    } else {
        Err(format!(
            "unsupported libmpv client API {major}.{minor} (supported client API majors: {})",
            SUPPORTED_CLIENT_API_MAJORS
                .iter()
                .map(|major| major.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
}

fn log_loaded(requested: &Path, validated: &Validated) {
    if crate::perf::on() {
        let actual = validated.actual_path.display();
        if normalize_lexical(&validated.actual_path) != normalize_lexical(requested) {
            eprintln!(
                "[mpv] loaded {actual} (requested {}, client API {}.{})",
                requested.display(),
                validated.major,
                validated.minor
            );
        } else {
            eprintln!(
                "[mpv] loaded {actual} (client API {}.{})",
                validated.major, validated.minor
            );
        }
    }
}

fn format_dlopen_error(path: &Path, error: &libloading::Error) -> String {
    match error.source() {
        Some(source) => format!("{} ({error}, {source})", path.display()),
        None => format!("{} ({error})", path.display()),
    }
}

struct Preloaded {
    library: Library,
    preloads: Vec<Library>,
}

fn open_with_flags(path: &Path, flags: c_int) -> Result<Library, String> {
    unsafe {
        libloading::os::unix::Library::open(Some(path.as_os_str()), flags)
            .map(Into::into)
            .map_err(|error| format_dlopen_error(path, &error))
    }
}

fn open_iina_preloaded(root: &Path) -> Result<Preloaded, String> {
    let closure = build_closure(root)?;
    let mut preloads = Vec::new();
    for &index in &closure.order {
        if index == closure.root {
            continue;
        }
        let node = &closure.nodes[index];
        let library = open_with_flags(&node.path, RTLD_NOW | RTLD_LOCAL).map_err(|error| {
            format!("could not preload IINA dependency: {error}")
        })?;
        preloads.push(library);
    }
    let root_path = &closure.nodes[closure.root].path;
    let library = open_with_flags(root_path, RTLD_NOW | RTLD_LOCAL).map_err(|error| {
        format!("could not load IINA library after preloading dependencies: {error}")
    })?;
    if let Err(error) = verify_closure_images(&closure) {
        drop(library);
        drop(preloads);
        return Err(error);
    }
    Ok(Preloaded { library, preloads })
}

#[derive(Debug)]
struct MachOInfo {
    install_id: Option<String>,
    dependencies: Vec<String>,
}

fn read_macho_info(path: &Path) -> Result<MachOInfo, String> {
    let mut file = File::open(path)
        .map_err(|error| format!("cannot open Mach-O image {}: {error}", path.display()))?;
    let len = file
        .metadata()
        .map_err(|error| format!("cannot stat Mach-O image {}: {error}", path.display()))?
        .len();
    if len < 4 {
        return Err(format!("{}: file is too small to be a Mach-O image", path.display()));
    }
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .map_err(|error| format!("{}: cannot read Mach-O header: {error}", path.display()))?;
    let big_endian_magic = u32::from_be_bytes(magic);
    if big_endian_magic == FAT_MAGIC || big_endian_magic == FAT_MAGIC_64 {
        parse_fat(&mut file, len, path, big_endian_magic == FAT_MAGIC_64)
    } else {
        parse_thin_at(&mut file, 0, len, path)
    }
}

fn parse_fat(
    file: &mut File,
    file_len: u64,
    path: &Path,
    fat64: bool,
) -> Result<MachOInfo, String> {
    let mut header = [0u8; 8];
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.read_exact(&mut header))
        .map_err(|error| format!("{}: cannot read fat header: {error}", path.display()))?;
    let count = u32::from_be_bytes(header[4..8].try_into().unwrap()) as usize;
    if count == 0 || count > MAX_FAT_ARCHES {
        return Err(format!(
            "{}: malformed universal Mach-O header (nfat_arch={count})",
            path.display()
        ));
    }
    let entry_size = if fat64 { 32 } else { 20 };
    let table_bytes = count
        .checked_mul(entry_size)
        .ok_or_else(|| format!("{}: malformed universal Mach-O header", path.display()))?;
    let header_len = 8usize
        .checked_add(table_bytes)
        .ok_or_else(|| format!("{}: malformed universal Mach-O header", path.display()))?;
    if header_len as u64 > file_len {
        return Err(format!("{}: truncated universal Mach-O header", path.display()));
    }
    let mut table = vec![0u8; table_bytes];
    file.read_exact(&mut table)
        .map_err(|error| format!("{}: cannot read fat arch table: {error}", path.display()))?;

    let mut selected: Option<(u64, u64)> = None;
    let mut found = Vec::new();
    for index in 0..count {
        let entry = &table[index * entry_size..(index + 1) * entry_size];
        let cpu_type = u32::from_be_bytes(entry[0..4].try_into().unwrap());
        let (offset, size) = if fat64 {
            (
                u64::from_be_bytes(entry[8..16].try_into().unwrap()),
                u64::from_be_bytes(entry[16..24].try_into().unwrap()),
            )
        } else {
            (
                u32::from_be_bytes(entry[8..12].try_into().unwrap()) as u64,
                u32::from_be_bytes(entry[12..16].try_into().unwrap()) as u64,
            )
        };
        if offset < header_len as u64
            || size == 0
            || offset
                .checked_add(size)
                .is_none_or(|end| end > file_len)
        {
            return Err(format!(
                "{}: malformed or truncated universal Mach-O slice (offset {offset}, size {size})",
                path.display()
            ));
        }
        if let Some(arch) = Arch::from_cpu_type(cpu_type) {
            if arch == TARGET_ARCH && selected.is_none() {
                selected = Some((offset, size));
            }
            if !found.contains(&arch.name()) {
                found.push(arch.name());
            }
        } else {
            found.push("unknown");
        }
    }
    let Some((offset, size)) = selected else {
        return Err(format!(
            "{}: incompatible architecture (expected {} slice, found universal slices: {})",
            path.display(),
            TARGET_ARCH.name(),
            found.join(", ")
        ));
    };
    parse_thin_at(file, offset, offset + size, path)
}

fn parse_thin_at(
    file: &mut File,
    offset: u64,
    limit: u64,
    path: &Path,
) -> Result<MachOInfo, String> {
    let header_end = offset
        .checked_add(32)
        .ok_or_else(|| format!("{}: malformed Mach-O offset", path.display()))?;
    if header_end > limit {
        return Err(format!("{}: truncated 64-bit Mach-O header", path.display()));
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| format!("{}: cannot seek Mach-O header: {error}", path.display()))?;
    let mut header = [0u8; 32];
    file.read_exact(&mut header)
        .map_err(|error| format!("{}: cannot read Mach-O header: {error}", path.display()))?;
    let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
    if magic != MH_MAGIC_64 {
        return Err(format!(
            "{}: unsupported Mach-O format (expected 64-bit little-endian Mach-O, magic 0x{magic:08x})",
            path.display()
        ));
    }
    let cpu_type = u32::from_le_bytes(header[4..8].try_into().unwrap());
    if cpu_type != TARGET_ARCH.cpu_type() {
        let found = Arch::from_cpu_type(cpu_type)
            .map(|arch| arch.name().to_string())
            .unwrap_or_else(|| format!("cpu type 0x{cpu_type:08x}"));
        return Err(format!(
            "{}: incompatible architecture (expected {}, found {})",
            path.display(),
            TARGET_ARCH.name(),
            found
        ));
    }
    let file_type = u32::from_le_bytes(header[12..16].try_into().unwrap());
    if file_type != MH_DYLIB {
        return Err(format!(
            "{}: unsupported Mach-O file type {file_type} (expected MH_DYLIB)",
            path.display()
        ));
    }
    let ncmds = u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize;
    let sizeofcmds = u32::from_le_bytes(header[20..24].try_into().unwrap()) as usize;
    if ncmds == 0 || ncmds > MAX_LOAD_COMMANDS {
        return Err(format!(
            "{}: malformed Mach-O load command count {ncmds}",
            path.display()
        ));
    }
    if sizeofcmds < ncmds * 8 || sizeofcmds > MAX_LOAD_COMMANDS_BYTES {
        return Err(format!(
            "{}: malformed Mach-O load command bytes {sizeofcmds}",
            path.display()
        ));
    }
    let commands_start = header_end;
    let commands_end = commands_start
        .checked_add(sizeofcmds as u64)
        .ok_or_else(|| format!("{}: malformed Mach-O load commands", path.display()))?;
    if commands_end > limit {
        return Err(format!("{}: truncated Mach-O load commands", path.display()));
    }
    file.seek(SeekFrom::Start(commands_start))
        .map_err(|error| format!("{}: cannot seek Mach-O load commands: {error}", path.display()))?;
    let mut commands = vec![0u8; sizeofcmds];
    file.read_exact(&mut commands)
        .map_err(|error| format!("{}: cannot read Mach-O load commands: {error}", path.display()))?;
    parse_load_commands(&commands, ncmds, path)
}

fn parse_load_commands(
    commands: &[u8],
    ncmds: usize,
    path: &Path,
) -> Result<MachOInfo, String> {
    let mut offset = 0usize;
    let mut install_id = None;
    let mut dependencies = Vec::new();
    for index in 0..ncmds {
        if offset + 8 > commands.len() {
            return Err(format!(
                "{}: malformed Mach-O load command {index} is truncated",
                path.display()
            ));
        }
        let cmd = u32::from_le_bytes(commands[offset..offset + 4].try_into().unwrap());
        let cmdsize =
            u32::from_le_bytes(commands[offset + 4..offset + 8].try_into().unwrap()) as usize;
        if cmdsize < 8 || cmdsize % 4 != 0 || offset.checked_add(cmdsize).is_none_or(|end| end > commands.len())
        {
            return Err(format!(
                "{}: malformed Mach-O load command {index} (cmd 0x{cmd:x}, size {cmdsize})",
                path.display()
            ));
        }
        let command = &commands[offset..offset + cmdsize];
        match cmd {
            LC_ID_DYLIB => {
                let name = parse_dylib_name(command, path)?;
                if install_id.replace(name).is_some() {
                    return Err(format!(
                        "{}: malformed Mach-O image has multiple LC_ID_DYLIB commands",
                        path.display()
                    ));
                }
            }
            LC_LOAD_DYLIB
            | LC_LOAD_WEAK_DYLIB
            | LC_REEXPORT_DYLIB
            | LC_LOAD_UPWARD_DYLIB
            | LC_LAZY_LOAD_DYLIB => {
                dependencies.push(parse_dylib_name(command, path)?);
            }
            _ => {}
        }
        offset += cmdsize;
    }
    if offset != commands.len() {
        return Err(format!(
            "{}: malformed Mach-O load commands (consumed {offset} of {} bytes)",
            path.display(),
            commands.len()
        ));
    }
    Ok(MachOInfo { install_id, dependencies })
}

fn parse_dylib_name(command: &[u8], path: &Path) -> Result<String, String> {
    if command.len() < 24 {
        return Err(format!("{}: malformed dylib load command", path.display()));
    }
    let name_offset = u32::from_le_bytes(command[8..12].try_into().unwrap()) as usize;
    if name_offset < 24 || name_offset >= command.len() {
        return Err(format!(
            "{}: malformed Mach-O dylib name offset {name_offset}",
            path.display()
        ));
    }
    let bytes = &command[name_offset..];
    let Some(end) = bytes.iter().position(|byte| *byte == 0) else {
        return Err(format!(
            "{}: malformed Mach-O dylib name is not NUL-terminated",
            path.display()
        ));
    };
    if end == 0 {
        return Err(format!("{}: malformed empty Mach-O dylib name", path.display()));
    }
    std::str::from_utf8(&bytes[..end])
        .map(|name| name.to_string())
        .map_err(|_| format!("{}: Mach-O dylib name is not valid UTF-8", path.display()))
}

#[derive(Debug)]
struct ClosureNode {
    path: PathBuf,
    canonical: PathBuf,
    install_id: Option<String>,
}

#[derive(Debug)]
struct Closure {
    nodes: Vec<ClosureNode>,
    order: Vec<usize>,
    root: usize,
}

#[derive(Debug)]
enum VisitState {
    Visiting,
    Done(usize),
}

struct ClosureBuilder {
    frameworks_dir: PathBuf,
    contents_dir: PathBuf,
    canonical_frameworks: PathBuf,
    nodes: Vec<ClosureNode>,
    order: Vec<usize>,
    states: HashMap<PathBuf, VisitState>,
    stack: Vec<(PathBuf, PathBuf)>,
    install_ids: HashMap<String, PathBuf>,
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn resolve_bundle_dependency(
    dependency: &str,
    referencing: &Path,
    frameworks_dir: &Path,
    contents_dir: &Path,
) -> Result<Option<PathBuf>, String> {
    if dependency.starts_with("/usr/lib/") || dependency.starts_with("/System/Library/") {
        return Ok(None);
    }
    let base: PathBuf;
    let relative: &str;
    if let Some(rest) = dependency.strip_prefix("@rpath/") {
        base = frameworks_dir.to_path_buf();
        relative = rest;
    } else if let Some(rest) = dependency.strip_prefix("@loader_path/") {
        base = referencing
            .parent()
            .ok_or_else(|| {
                format!(
                    "dependency `{dependency}` in {} has no @loader_path directory",
                    referencing.display()
                )
            })?
            .to_path_buf();
        relative = rest;
    } else if let Some(rest) = dependency.strip_prefix("@executable_path/") {
        base = contents_dir.join("MacOS");
        relative = rest;
    } else {
        return Err(format!(
            "unsupported dependency path `{dependency}` in {} (only bundle-relative @rpath/@loader_path/@executable_path inside IINA Frameworks and /usr/lib or /System/Library system paths are supported)",
            referencing.display()
        ));
    }
    if relative.is_empty() || Path::new(relative).is_absolute() {
        return Err(format!(
            "unsupported dependency path `{dependency}` in {}",
            referencing.display()
        ));
    }
    let resolved = normalize_lexical(&base.join(relative));
    if resolved == frameworks_dir || !resolved.starts_with(frameworks_dir) {
        return Err(format!(
            "dependency `{dependency}` from {} resolves outside the IINA Frameworks directory ({}), refusing to load",
            referencing.display(),
            frameworks_dir.display()
        ));
    }
    Ok(Some(resolved))
}

impl ClosureBuilder {
    fn visit(&mut self, path: &Path) -> Result<usize, String> {
        let metadata = std::fs::metadata(path).map_err(|error| {
            format!("missing or unreadable dependency {}: {error}", path.display())
        })?;
        if !metadata.is_file() {
            return Err(format!(
                "dependency path {} is not a regular file",
                path.display()
            ));
        }
        let canonical = std::fs::canonicalize(path).map_err(|error| {
            format!("cannot resolve dependency {}: {error}", path.display())
        })?;
        if !canonical.starts_with(&self.canonical_frameworks)
            || canonical == self.canonical_frameworks
        {
            return Err(format!(
                "dependency {} resolves outside the IINA Frameworks directory ({}), refusing to load",
                path.display(),
                self.canonical_frameworks.display()
            ));
        }
        match self.states.get(&canonical) {
            Some(VisitState::Done(index)) => return Ok(*index),
            Some(VisitState::Visiting) => {
                let start = self
                    .stack
                    .iter()
                    .position(|(stack_canonical, _)| stack_canonical == &canonical)
                    .unwrap_or(0);
                let mut chain: Vec<String> = self.stack[start..]
                    .iter()
                    .map(|(_, display)| display.display().to_string())
                    .collect();
                chain.push(path.display().to_string());
                return Err(format!(
                    "IINA dependency cycle detected: {}",
                    chain.join(" -> ")
                ));
            }
            None => {}
        }
        if self.stack.len() >= MAX_CLOSURE_DEPTH {
            return Err(format!(
                "IINA dependency walk exceeded maximum depth {MAX_CLOSURE_DEPTH} at {}",
                path.display()
            ));
        }
        if self.nodes.len() >= MAX_CLOSURE_NODES {
            return Err(format!(
                "IINA dependency walk exceeded maximum of {MAX_CLOSURE_NODES} images at {}",
                path.display()
            ));
        }
        let info = read_macho_info(path)?;
        if let Some(install_id) = &info.install_id {
            if let Some(existing) = self.install_ids.get(install_id) {
                if existing != path {
                    return Err(format!(
                        "duplicate Mach-O install name `{install_id}` in IINA dependency closure: {} and {}",
                        existing.display(),
                        path.display()
                    ));
                }
            } else {
                self.install_ids
                    .insert(install_id.clone(), path.to_path_buf());
            }
        }
        let mut dependencies = Vec::new();
        for dependency in &info.dependencies {
            match resolve_bundle_dependency(
                dependency,
                path,
                &self.frameworks_dir,
                &self.contents_dir,
            ) {
                Ok(None) => {}
                Ok(Some(dependency_path)) => {
                    let metadata = std::fs::metadata(&dependency_path).map_err(|error| {
                        format!(
                            "missing dependency `{dependency}` (resolved to {}) required by {}: {error}",
                            dependency_path.display(),
                            path.display()
                        )
                    })?;
                    if !metadata.is_file() {
                        return Err(format!(
                            "dependency `{dependency}` (resolved to {}) required by {} is not a regular file",
                            dependency_path.display(),
                            path.display()
                        ));
                    }
                    dependencies.push((dependency, dependency_path));
                }
                Err(error) => return Err(error),
            }
        }
        let index = self.nodes.len();
        self.states.insert(canonical.clone(), VisitState::Visiting);
        self.nodes.push(ClosureNode {
            path: path.to_path_buf(),
            canonical,
            install_id: info.install_id,
        });
        let canonical_for_stack = self.nodes[index].canonical.clone();
        self.stack.push((canonical_for_stack, path.to_path_buf()));
        for (dependency, dependency_path) in dependencies {
            self.visit(&dependency_path).map_err(|error| {
                format!(
                    "dependency `{dependency}` required by {}: {error}",
                    path.display()
                )
            })?;
        }
        self.stack.pop();
        let canonical = self.nodes[index].canonical.clone();
        self.states.insert(canonical, VisitState::Done(index));
        self.order.push(index);
        Ok(index)
    }
}

fn build_closure(root: &Path) -> Result<Closure, String> {
    let root_path = normalize_lexical(root);
    let frameworks_dir = root_path
        .parent()
        .ok_or_else(|| format!("{} has no parent Frameworks directory", root_path.display()))?
        .to_path_buf();
    let contents_dir = frameworks_dir
        .parent()
        .ok_or_else(|| format!("{} has no parent Contents directory", frameworks_dir.display()))?
        .to_path_buf();
    if frameworks_dir.file_name().and_then(|name| name.to_str()) != Some("Frameworks") {
        return Err(format!(
            "IINA library {} must be located inside a Frameworks directory",
            root_path.display()
        ));
    }
    let canonical_frameworks = std::fs::canonicalize(&frameworks_dir).map_err(|error| {
        format!(
            "IINA Frameworks directory {} is unavailable: {error}",
            frameworks_dir.display()
        )
    })?;
    let mut builder = ClosureBuilder {
        frameworks_dir,
        contents_dir,
        canonical_frameworks,
        nodes: Vec::new(),
        order: Vec::new(),
        states: HashMap::new(),
        stack: Vec::new(),
        install_ids: HashMap::new(),
    };
    let root_index = builder.visit(&root_path)?;
    if builder.order.last() != Some(&root_index) {
        return Err("internal error: IINA dependency order did not end at libmpv".into());
    }
    Ok(Closure {
        nodes: builder.nodes,
        order: builder.order,
        root: root_index,
    })
}

fn verify_closure_images(closure: &Closure) -> Result<(), String> {
    let images = dyld_image_paths();
    for node in &closure.nodes {
        let mapped = images.iter().any(|image| {
            if normalize_lexical(image) == node.path {
                return true;
            }
            std::fs::canonicalize(image)
                .map(|canonical| canonical == node.canonical)
                .unwrap_or(false)
        });
        if !mapped {
            return Err(format!(
                "IINA image {} was not mapped from the selected bundle (install name `{}`; dyld may have reused another already-loaded image)",
                node.path.display(),
                node.install_id.as_deref().unwrap_or("<none>")
            ));
        }
    }
    Ok(())
}

#[repr(C)]
struct DlInfo {
    dli_fname: *const c_char,
    dli_fbase: *mut c_void,
    dli_sname: *const c_char,
    dli_saddr: *mut c_void,
}

unsafe extern "C" {
    fn dladdr(addr: *const c_void, info: *mut DlInfo) -> c_int;
    fn _dyld_image_count() -> u32;
    fn _dyld_get_image_name(index: u32) -> *const c_char;
}

fn loaded_image_path(symbol: *const c_void) -> Option<PathBuf> {
    if symbol.is_null() {
        return None;
    }
    let mut info = DlInfo {
        dli_fname: std::ptr::null(),
        dli_fbase: std::ptr::null_mut(),
        dli_sname: std::ptr::null(),
        dli_saddr: std::ptr::null_mut(),
    };
    unsafe {
        if dladdr(symbol, &mut info) == 0 || info.dli_fname.is_null() {
            return None;
        }
        let bytes = CStr::from_ptr(info.dli_fname).to_bytes();
        if bytes.is_empty() {
            None
        } else {
            Some(PathBuf::from(OsStr::from_bytes(bytes)))
        }
    }
}

fn dyld_image_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    unsafe {
        let count = _dyld_image_count();
        for index in 0..count {
            let name = _dyld_get_image_name(index);
            if name.is_null() {
                continue;
            }
            let bytes = CStr::from_ptr(name).to_bytes();
            if !bytes.is_empty() {
                paths.push(PathBuf::from(OsStr::from_bytes(bytes)));
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn scratch(name: &str) -> PathBuf {
        let unique = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rusttube-macos-loader-{}-{unique}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn iina_path(root: &Path) -> PathBuf {
        root.join("Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib")
    }

    fn iina_frameworks(root: &Path) -> PathBuf {
        root.join("Applications/IINA.app/Contents/Frameworks")
    }

    fn build_thin_macho(
        cpu_type: u32,
        install_id: Option<&str>,
        dependencies: &[&str],
    ) -> Vec<u8> {
        let mut commands = Vec::new();
        let mut push_dylib = |cmd: u32, name: &str| {
            let mut payload = Vec::new();
            payload.extend_from_slice(&cmd.to_le_bytes());
            let size = 24 + name.len() + 1;
            let padded = (size + 7) & !7;
            payload.extend_from_slice(&(padded as u32).to_le_bytes());
            payload.extend_from_slice(&24u32.to_le_bytes());
            payload.extend_from_slice(&0u32.to_le_bytes());
            payload.extend_from_slice(&0u32.to_le_bytes());
            payload.extend_from_slice(&0u32.to_le_bytes());
            payload.extend_from_slice(name.as_bytes());
            payload.push(0);
            payload.resize(padded, 0);
            commands.extend_from_slice(&payload);
        };
        if let Some(id) = install_id {
            push_dylib(LC_ID_DYLIB, id);
        }
        for dependency in dependencies {
            push_dylib(LC_LOAD_DYLIB, dependency);
        }
        let mut count = 0u32;
        let mut offset = 0usize;
        while offset < commands.len() {
            let size =
                u32::from_le_bytes(commands[offset + 4..offset + 8].try_into().unwrap()) as usize;
            count += 1;
            offset += size;
        }
        let mut out = Vec::new();
        out.extend_from_slice(&MH_MAGIC_64.to_le_bytes());
        out.extend_from_slice(&cpu_type.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&MH_DYLIB.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&(commands.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&commands);
        out
    }

    fn build_fat(slices: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&FAT_MAGIC.to_be_bytes());
        out.extend_from_slice(&(slices.len() as u32).to_be_bytes());
        let header_len = 8 + slices.len() * 20;
        let mut offset = (header_len + 4095) & !4095;
        for (cpu_type, bytes) in slices {
            out.extend_from_slice(&cpu_type.to_be_bytes());
            out.extend_from_slice(&3u32.to_be_bytes());
            out.extend_from_slice(&(offset as u32).to_be_bytes());
            out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            out.extend_from_slice(&12u32.to_be_bytes());
            offset += (bytes.len() + 4095) & !4095;
        }
        for (_, bytes) in slices {
            let start = (out.len() + 4095) & !4095;
            while out.len() < start {
                out.push(0);
            }
            out.extend_from_slice(bytes);
        }
        out
    }

    fn write_macho(path: &Path, cpu_type: u32, install_id: Option<&str>, deps: &[&str]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            path,
            build_thin_macho(cpu_type, install_id, deps),
        )
        .unwrap();
    }

    #[test]
    fn candidate_order_keeps_existing_precedence_before_iina() {
        let dir = scratch("order");
        let bin = dir.join("bin");
        let frameworks = dir.join("Frameworks");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&frameworks).unwrap();
        std::fs::write(frameworks.join("libmpv.2.dylib"), []).unwrap();
        std::fs::write(frameworks.join("libmpv.dylib"), []).unwrap();
        let home = dir.join("home");
        let all = candidates(Some(&bin), Some(&home));
        let paths: Vec<&Path> = all.iter().map(|c| c.path.as_path()).collect();
        assert_eq!(paths[0], bin.join("../Frameworks/libmpv.2.dylib"));
        assert_eq!(paths[1], bin.join("../Frameworks/libmpv.dylib"));
        assert_eq!(paths[2], Path::new("/opt/homebrew/lib/libmpv.2.dylib"));
        assert_eq!(paths[3], Path::new("/opt/homebrew/lib/libmpv.dylib"));
        assert_eq!(paths[4], Path::new("/usr/local/lib/libmpv.2.dylib"));
        assert_eq!(paths[5], Path::new("/usr/local/lib/libmpv.dylib"));
        assert_eq!(paths[6], Path::new("libmpv.2.dylib"));
        assert_eq!(
            paths[7],
            home.join("Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib")
        );
        assert_eq!(paths[8], Path::new(IINA_SYSTEM_PATH));
        assert!(all[..7].iter().all(|c| c.kind == CandidateKind::Legacy));
        assert_eq!(all[7].kind, CandidateKind::Iina);
        assert_eq!(all[8].kind, CandidateKind::Iina);
        let without_home = candidates(None, None);
        assert!(without_home.iter().all(|c| !c.path.to_string_lossy().contains("HOME")));
        assert_eq!(
            without_home.last().unwrap().path,
            Path::new(IINA_SYSTEM_PATH)
        );
        assert!(
            !without_home
                .iter()
                .any(|c| c.path.to_string_lossy().contains("Applications/IINA.app") && c.path != Path::new(IINA_SYSTEM_PATH))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_iina_candidate_is_skipped_without_absolute_home() {
        let relative = candidates(None, Some(Path::new("relative-home")));
        assert_eq!(
            relative.iter().filter(|c| c.kind == CandidateKind::Iina).count(),
            1
        );
        assert_eq!(relative.last().unwrap().path, Path::new(IINA_SYSTEM_PATH));
        let absolute_home = Path::new("/Users/example");
        let with_home = candidates(None, Some(absolute_home));
        let iina: Vec<&Path> = with_home
            .iter()
            .filter(|c| c.kind == CandidateKind::Iina)
            .map(|c| c.path.as_path())
            .collect();
        assert_eq!(iina.len(), 2);
        assert_eq!(
            iina[0],
            absolute_home.join("Applications/IINA.app/Contents/Frameworks/libmpv.2.dylib")
        );
        assert_eq!(iina[1], Path::new(IINA_SYSTEM_PATH));
    }

    #[test]
    fn macho_parser_reads_install_name_and_dependencies() {
        let dir = scratch("parse");
        let file = dir.join("libmpv.2.dylib");
        std::fs::write(
            &file,
            build_thin_macho(
                TARGET_ARCH.cpu_type(),
                Some("@rpath/libmpv.2.dylib"),
                &["@rpath/libavcodec.60.dylib", "/usr/lib/libSystem.B.dylib"],
            ),
        )
        .unwrap();
        let info = read_macho_info(&file).unwrap();
        assert_eq!(info.install_id.as_deref(), Some("@rpath/libmpv.2.dylib"));
        assert_eq!(
            info.dependencies,
            ["@rpath/libavcodec.60.dylib", "/usr/lib/libSystem.B.dylib"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn macho_parser_rejects_malformed_load_commands() {
        let dir = scratch("malformed");
        let file = dir.join("bad.dylib");
        let mut bytes = build_thin_macho(
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &[],
        );
        // Corrupt the load command size to be larger than sizeofcmds.
        bytes[36..40].copy_from_slice(&999u32.to_le_bytes());
        std::fs::write(&file, &bytes).unwrap();
        let error = read_macho_info(&file).unwrap_err();
        assert!(error.contains("malformed Mach-O load command"), "{error}");

        // Bad dylib name offset.
        let mut bytes = build_thin_macho(
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &[],
        );
        bytes[32 + 8..32 + 12].copy_from_slice(&1u32.to_le_bytes());
        std::fs::write(&file, &bytes).unwrap();
        let error = read_macho_info(&file).unwrap_err();
        assert!(error.contains("dylib name offset"), "{error}");

        // Truncated file.
        std::fs::write(&file, b"\xcf\xfa\xed\xfe").unwrap();
        let error = read_macho_info(&file).unwrap_err();
        assert!(error.contains("truncated") || error.contains("too small"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn macho_parser_handles_universal_and_rejects_wrong_arch() {
        let dir = scratch("fat");
        let file = dir.join("universal.dylib");
        let other = if TARGET_ARCH == Arch::X86_64 { Arch::Arm64 } else { Arch::X86_64 };
        let target_slice = build_thin_macho(
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &["@rpath/libavcodec.60.dylib"],
        );
        let other_slice = build_thin_macho(
            other.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &["@rpath/other.dylib"],
        );
        std::fs::write(
            &file,
            build_fat(&[
                (other.cpu_type(), other_slice.clone()),
                (TARGET_ARCH.cpu_type(), target_slice),
            ]),
        )
        .unwrap();
        let info = read_macho_info(&file).unwrap();
        assert_eq!(info.dependencies, ["@rpath/libavcodec.60.dylib"]);

        std::fs::write(&file, build_fat(&[(other.cpu_type(), other_slice)])).unwrap();
        let error = read_macho_info(&file).unwrap_err();
        assert!(error.contains("incompatible architecture"), "{error}");
        assert!(error.contains(TARGET_ARCH.name()), "{error}");
        assert!(error.contains(other.name()), "{error}");

        std::fs::write(&file, build_thin_macho(other.cpu_type(), None, &[])).unwrap();
        let error = read_macho_info(&file).unwrap_err();
        assert!(error.contains("incompatible architecture"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closure_resolves_bundle_dependencies_and_orders_dependencies_first() {
        let dir = scratch("closure");
        let frameworks = dir.join("IINA.app/Contents/Frameworks");
        let root = frameworks.join("libmpv.2.dylib");
        write_macho(
            &root,
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &[
                "@rpath/liba.dylib",
                "/usr/lib/libSystem.B.dylib",
                "@executable_path/../Frameworks/libc.dylib",
            ],
        );
        write_macho(
            &frameworks.join("liba.dylib"),
            TARGET_ARCH.cpu_type(),
            Some("@rpath/liba.dylib"),
            &["@loader_path/libb.dylib", "/System/Library/Frameworks/Foundation.framework/Foundation"],
        );
        write_macho(
            &frameworks.join("libb.dylib"),
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libb.dylib"),
            &[],
        );
        write_macho(
            &frameworks.join("libc.dylib"),
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libc.dylib"),
            &[],
        );
        let closure = build_closure(&root).unwrap();
        let names: Vec<String> = closure
            .order
            .iter()
            .map(|&index| {
                closure.nodes[index]
                    .path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["libb.dylib", "liba.dylib", "libc.dylib", "libmpv.2.dylib"]);
        assert_eq!(closure.root, closure.order.last().copied().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closure_rejects_missing_transitive_dependency() {
        let dir = scratch("missing");
        let frameworks = dir.join("IINA.app/Contents/Frameworks");
        let root = frameworks.join("libmpv.2.dylib");
        write_macho(
            &root,
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &["@rpath/liba.dylib"],
        );
        write_macho(
            &frameworks.join("liba.dylib"),
            TARGET_ARCH.cpu_type(),
            Some("@rpath/liba.dylib"),
            &["@rpath/libmissing.dylib"],
        );
        let error = build_closure(&root).unwrap_err();
        assert!(error.contains("missing dependency"), "{error}");
        assert!(error.contains("@rpath/libmissing.dylib"), "{error}");
        assert!(error.contains("libmissing.dylib"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closure_rejects_cycles() {
        let dir = scratch("cycle");
        let frameworks = dir.join("IINA.app/Contents/Frameworks");
        let root = frameworks.join("libmpv.2.dylib");
        write_macho(
            &root,
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &["@rpath/liba.dylib"],
        );
        write_macho(
            &frameworks.join("liba.dylib"),
            TARGET_ARCH.cpu_type(),
            Some("@rpath/liba.dylib"),
            &["@rpath/libmpv.2.dylib"],
        );
        let error = build_closure(&root).unwrap_err();
        assert!(error.contains("cycle"), "{error}");
        assert!(error.contains("libmpv.2.dylib"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closure_rejects_unsupported_or_escaping_paths() {
        let dir = scratch("escape");
        let frameworks = dir.join("IINA.app/Contents/Frameworks");
        std::fs::create_dir_all(&frameworks).unwrap();
        let root = frameworks.join("libmpv.2.dylib");
        write_macho(
            &root,
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &["@rpath/../outside.dylib"],
        );
        let error = build_closure(&root).unwrap_err();
        assert!(error.contains("unsupported") || error.contains("outside"), "{error}");

        write_macho(
            &root,
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &["/opt/homebrew/lib/libmpv.2.dylib"],
        );
        let error = build_closure(&root).unwrap_err();
        assert!(error.contains("unsupported dependency path"), "{error}");

        write_macho(
            &root,
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &["@rpath/sub/../../outside.dylib"],
        );
        let error = build_closure(&root).unwrap_err();
        assert!(error.contains("outside") || error.contains("unsupported"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closure_rejects_duplicate_install_names() {
        let dir = scratch("dupe");
        let frameworks = dir.join("IINA.app/Contents/Frameworks");
        let root = frameworks.join("libmpv.2.dylib");
        write_macho(
            &root,
            TARGET_ARCH.cpu_type(),
            Some("@rpath/libmpv.2.dylib"),
            &["@rpath/liba.dylib", "@rpath/libb.dylib"],
        );
        write_macho(
            &frameworks.join("liba.dylib"),
            TARGET_ARCH.cpu_type(),
            Some("@rpath/same.dylib"),
            &[],
        );
        write_macho(
            &frameworks.join("libb.dylib"),
            TARGET_ARCH.cpu_type(),
            Some("@rpath/same.dylib"),
            &[],
        );
        let error = build_closure(&root).unwrap_err();
        assert!(error.contains("duplicate Mach-O install name"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn client_api_major_policy_accepts_supported_majors() {
        assert_eq!(validate_api_version((2 << 16) | 1).unwrap(), (2, 1));
        assert_eq!(validate_api_version((1 << 16) | 109).unwrap(), (1, 109));
        let error = validate_api_version((3 << 16) | 0).unwrap_err();
        assert!(error.contains("client API 3.0"), "{error}");
        let error = validate_api_version(1).unwrap_err();
        assert!(error.contains("client API 0.1"), "{error}");
        let _ = super::TARGET_ARCH;
    }

    #[test]
    fn missing_iina_diagnostics_mention_both_locations_and_brew() {
        let dir = scratch("diagnostics");
        let home = dir.join("home");
        let candidates = vec![
            Candidate::legacy(dir.join("definitely-missing-libmpv.dylib")),
            Candidate::iina(home.join(IINA_RELATIVE_PATH)),
        ];
        let error = open_library_macos(candidates)
            .err()
            .expect("missing libmpv should fail");
        assert!(error.contains(IINA_USER_DISPLAY), "{error}");
        assert!(error.contains(IINA_SYSTEM_DISPLAY), "{error}");
        assert!(error.contains("brew install mpv"), "{error}");
        assert!(error.contains(TARGET_ARCH.compatibility_label()), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn compile(source: &str, output: &Path, extra_args: &[&str], build_dir: &Path) {
        let source_path = build_dir.join(format!(
            "fixture-{}-{}.c",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&source_path, source).unwrap();
        let mut command = Command::new("cc");
        command.arg("-dynamiclib").arg("-O0");
        command.args(extra_args);
        command.arg("-o").arg(output);
        command.arg(&source_path);
        let result = command.output().expect("run cc for macOS loader fixture");
        assert!(
            result.status.success(),
            "cc failed for {output:?}:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }

    fn mpv_fixture_source(api_version: u64, include_command: bool, use_dep: bool) -> String {
        let dep_decl = if use_dep {
            "extern int fixture_dep_symbol(void);\nstatic volatile int fixture_dep_keep;\n"
        } else {
            ""
        };
        let create = if use_dep {
            "void *mpv_create(void) { fixture_dep_keep = fixture_dep_symbol(); return (void *)1; }"
        } else {
            "void *mpv_create(void) { return (void *)1; }"
        };
        let command = if include_command {
            "int mpv_command(void *h, void *args) { (void)h; (void)args; return 0; }"
        } else {
            ""
        };
        format!(
            r#"{dep_decl}
{create}
int mpv_initialize(void *h) {{ (void)h; return 0; }}
void mpv_terminate_destroy(void *h) {{ (void)h; }}
int mpv_set_option_string(void *h, const char *n, const char *v) {{ (void)h; (void)n; (void)v; return 0; }}
int mpv_set_property_async(void *h, unsigned long id, const char *n, int f, void *d) {{ (void)h; (void)id; (void)n; (void)f; (void)d; return 0; }}
int mpv_get_property(void *h, const char *n, int f, void *d) {{ (void)h; (void)n; (void)f; (void)d; return 0; }}
{command}
int mpv_command_async(void *h, unsigned long id, void *args) {{ (void)h; (void)id; (void)args; return 0; }}
int mpv_observe_property(void *h, unsigned long id, const char *n, int f) {{ (void)h; (void)id; (void)n; (void)f; return 0; }}
void *mpv_wait_event(void *h, double t) {{ (void)h; (void)t; return 0; }}
void mpv_free(void *d) {{ (void)d; }}
const char *mpv_error_string(int e) {{ (void)e; return "fixture"; }}
int mpv_render_context_create(void **c, void *h, void *p) {{ (void)c; (void)h; (void)p; return 0; }}
void mpv_render_context_set_update_callback(void *c, void *cb, void *d) {{ (void)c; (void)cb; (void)d; }}
unsigned long long mpv_render_context_update(void *c) {{ (void)c; return 0; }}
int mpv_render_context_get_info(void *c, void *p) {{ (void)c; (void)p; return 0; }}
int mpv_render_context_render(void *c, void *p) {{ (void)c; (void)p; return 0; }}
void mpv_render_context_free(void *c) {{ (void)c; }}
unsigned long mpv_client_api_version(void) {{ return (unsigned long)({api_version}UL); }}
"#
        )
    }

    fn build_iina_fixture(
        root: &Path,
        id: &str,
        api_version: u64,
        include_command: bool,
        use_dep: bool,
        remove_dep: bool,
    ) -> (PathBuf, Option<PathBuf>) {
        let frameworks = iina_frameworks(root);
        let build_dir = root.join(".fixture-build");
        std::fs::create_dir_all(&frameworks).unwrap();
        std::fs::create_dir_all(&build_dir).unwrap();
        let dep_path = use_dep.then(|| frameworks.join(format!("libdep_{id}.dylib")));
        if let Some(dep_path) = &dep_path {
            compile(
                "int fixture_dep_symbol(void) { return 1; }",
                dep_path,
                &[
                    "-install_name",
                    &format!("@rpath/libdep_{id}.dylib"),
                ],
                &build_dir,
            );
        }
        let libmpv = iina_path(root);
        let source = mpv_fixture_source(api_version, include_command, use_dep);
        let install_name = format!("@rpath/libmpv_{id}.2.dylib");
        let mut args = vec!["-install_name", install_name.as_str()];
        if let Some(dep_path) = &dep_path {
            args.push(dep_path.to_str().unwrap());
        }
        compile(&source, &libmpv, &args, &build_dir);
        if remove_dep {
            if let Some(dep_path) = &dep_path {
                std::fs::remove_file(dep_path).unwrap();
            }
        }
        (libmpv, dep_path)
    }

    #[test]
    fn fixture_legacy_route_loads_known_good_libmpv() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("legacy");
        let linux_style = dir.join("libmpv.2.dylib");
        let source = mpv_fixture_source((2 << 16) | 1, true, false);
        compile(&source, &linux_style, &["-install_name", "@rpath/legacy_fixture.dylib"], &dir);
        let opened = open_library_macos(vec![Candidate::legacy(&linux_style)]).unwrap();
        assert!(opened._preloads.is_empty());
        let fns = &opened.fns;
        assert_eq!(unsafe { (fns.client_api_version)() }, (2 << 16) | 1);
        let actual = std::fs::canonicalize(loaded_image_path(
            fns.client_api_version as *const () as *const c_void,
        ).unwrap()).unwrap();
        assert_eq!(actual, std::fs::canonicalize(&linux_style).unwrap());
        drop(opened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixture_user_iina_discovery_preloads_dependency_closure() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("user-iina");
        let home = dir.join("home");
        let (libmpv, dep) = build_iina_fixture(&home, "user", (2 << 16) | 1, true, true, false);
        let candidates: Vec<Candidate> = candidates(None, Some(&home))
            .into_iter()
            .filter(|c| c.kind == CandidateKind::Iina)
            .collect();
        assert_eq!(candidates.first().unwrap().path, libmpv);
        let opened = open_library_macos(candidates).unwrap();
        assert!(!opened._preloads.is_empty());
        let fns = &opened.fns;
        let actual = std::fs::canonicalize(loaded_image_path(
            fns.client_api_version as *const () as *const c_void,
        ).unwrap()).unwrap();
        assert_eq!(actual, std::fs::canonicalize(&libmpv).unwrap());
        let dep = dep.unwrap();
        let mapped = dyld_image_paths().into_iter().any(|image| {
            std::fs::canonicalize(&image)
                .map(|canonical| canonical == std::fs::canonicalize(&dep).unwrap())
                .unwrap_or(false)
        });
        assert!(mapped, "expected dependency {dep:?} in dyld images");
        drop(opened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixture_broken_user_iina_does_not_mask_system_copy() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("fallback");
        let broken_home = dir.join("broken-home");
        let (broken, _) = build_iina_fixture(
            &broken_home,
            "broken",
            (2 << 16) | 1,
            true,
            true,
            true,
        );
        let system_home = dir.join("system-home");
        let (system, _) =
            build_iina_fixture(&system_home, "system", (2 << 16) | 1, true, true, false);
        let opened = open_library_macos(vec![
            Candidate::iina(&broken),
            Candidate::iina(&system),
        ])
        .unwrap();
        let fns = &opened.fns;
        let actual = std::fs::canonicalize(loaded_image_path(
            fns.client_api_version as *const () as *const c_void,
        ).unwrap()).unwrap();
        assert_eq!(actual, std::fs::canonicalize(&system).unwrap());
        drop(opened);

        // A completely absent user-local IINA must also fall through.
        let missing = iina_path(&dir.join("missing-home"));
        let opened = open_library_macos(vec![
            Candidate::iina(&missing),
            Candidate::iina(&system),
        ])
        .unwrap();
        drop(opened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixture_wrong_architecture_is_rejected_gracefully_and_continues() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("wrong-arch");
        let other = if TARGET_ARCH == Arch::X86_64 { Arch::Arm64 } else { Arch::X86_64 };
        let bad_root = dir.join("bad-home");
        let bad_path = iina_path(&bad_root);
        write_macho(&bad_path, other.cpu_type(), Some("@rpath/bad.dylib"), &[]);
        let error = open_library_macos(vec![Candidate::iina(&bad_path)])
            .err()
            .expect("wrong architecture should fail");
        assert!(error.contains("incompatible architecture"), "{error}");
        assert!(error.contains(TARGET_ARCH.name()), "{error}");
        assert!(error.contains(other.name()), "{error}");
        assert!(error.contains(&bad_path.display().to_string()), "{error}");

        let good_root = dir.join("good-home");
        let (good, _) = build_iina_fixture(&good_root, "goodarch", (2 << 16) | 1, true, true, false);
        let opened = open_library_macos(vec![
            Candidate::iina(&bad_path),
            Candidate::iina(&good),
        ])
        .unwrap();
        drop(opened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixture_missing_transitive_dependency_reports_actionable_error() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("missing-dep");
        let home = dir.join("home");
        let (libmpv, _) = build_iina_fixture(
            &home,
            "missingdep",
            (2 << 16) | 1,
            true,
            true,
            true,
        );
        let error = open_library_macos(vec![Candidate::iina(&libmpv)])
            .err()
            .expect("missing dependency should fail");
        assert!(error.contains("missing dependency"), "{error}");
        assert!(error.contains("@rpath/libdep_missingdep.dylib"), "{error}");
        assert!(error.contains(&libmpv.display().to_string()), "{error}");
        assert!(error.contains(IINA_USER_DISPLAY), "{error}");
        assert!(error.contains(IINA_SYSTEM_DISPLAY), "{error}");
        assert!(error.contains("brew install mpv"), "{error}");
        assert!(error.contains("image not found") || error.contains("Library not loaded"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixture_missing_symbol_continues_to_next_candidate() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("missing-symbol");
        let bad_home = dir.join("bad-home");
        let (bad, _) = build_iina_fixture(
            &bad_home,
            "missingsym",
            (2 << 16) | 1,
            false,
            false,
            false,
        );
        let error = open_library_macos(vec![Candidate::iina(&bad)])
            .err()
            .expect("missing symbol should fail");
        assert!(error.contains(&bad.display().to_string()), "{error}");
        assert!(error.contains("mpv_command"), "{error}");
        assert!(error.contains("missing required libmpv symbol"), "{error}");

        let good_home = dir.join("good-home");
        let (good, _) =
            build_iina_fixture(&good_home, "goodsym", (2 << 16) | 1, true, false, false);
        let opened = open_library_macos(vec![
            Candidate::iina(&bad),
            Candidate::iina(&good),
        ])
        .unwrap();
        drop(opened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixture_wrong_api_major_rejected_and_continues() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("wrong-api");
        let bad_home = dir.join("bad-home");
        let (bad, _) = build_iina_fixture(
            &bad_home,
            "wrongapi",
            (3 << 16) | 0,
            true,
            false,
            false,
        );
        let error = open_library_macos(vec![Candidate::iina(&bad)])
            .err()
            .expect("wrong API major should fail");
        assert!(error.contains(&bad.display().to_string()), "{error}");
        assert!(error.contains("unsupported libmpv client API 3.0"), "{error}");
        assert!(error.contains("supported client API majors"), "{error}");

        let good_home = dir.join("good-home");
        let (good, _) = build_iina_fixture(
            &good_home,
            "goodapi",
            (2 << 16) | 1,
            true,
            false,
            false,
        );
        let opened = open_library_macos(vec![
            Candidate::iina(&bad),
            Candidate::iina(&good),
        ])
        .unwrap();
        drop(opened);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
