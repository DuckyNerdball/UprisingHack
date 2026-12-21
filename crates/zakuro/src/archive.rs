//! Safe, Mod-agnostic folder and ZIP inspection and extraction.
//!
//! Supports plain directories and standard ZIP archives (STORE method 0 and
//! RFC 1951 DEFLATE method 8 with IEEE CRC-32 verification) with zero extra
//! crate dependencies. Rejects path traversal, symlinks/reparse points, and
//! oversized or overly deep archives.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Resource and safety limits enforced during archive inspection and extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractLimits {
    /// Maximum number of entries (files + directories) allowed.
    pub max_entries: usize,
    /// Maximum uncompressed size of any single file entry, in bytes.
    pub max_entry_bytes: u64,
    /// Maximum cumulative uncompressed bytes across all file entries.
    pub max_total_bytes: u64,
    /// Maximum directory nesting depth (number of path components).
    pub max_depth: usize,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        Self {
            max_entries: 16_384,
            max_entry_bytes: 512 * 1024 * 1024,
            max_total_bytes: 2 * 1024 * 1024 * 1024,
            max_depth: 32,
        }
    }
}

/// One validated entry discovered in a folder or ZIP archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// Relative path using platform-normalized components (no leading separator, no `..`).
    pub rel_path: PathBuf,
    /// Uncompressed size in bytes (`0` for directories).
    pub size: u64,
    /// Whether this entry is a directory.
    pub is_dir: bool,
}

/// Summary returned after a successful extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractReport {
    pub entries: usize,
    pub files: usize,
    pub dirs: usize,
    pub total_bytes: u64,
}

/// Errors returned by [`inspect`], [`extract_to`], and [`extract_subpath_to`].
#[derive(Debug)]
pub enum ArchiveError {
    /// Path escapes destination (`..`, absolute path, drive letter, NUL byte, or invalid component).
    EscapingPath(String),
    /// Symlink, junction, or special link encountered in folder or ZIP attributes.
    SymlinkNotAllowed(String),
    /// Entry count exceeded `limits.max_entries`.
    TooManyEntries { count: usize, max: usize },
    /// Single file size exceeded `limits.max_entry_bytes`.
    EntryTooLarge { path: String, size: u64, max: u64 },
    /// Cumulative size exceeded `limits.max_total_bytes`.
    TotalSizeExceeded { total: u64, max: u64 },
    /// Path depth exceeded `limits.max_depth`.
    DepthExceeded { path: String, depth: usize, max: usize },
    /// Corrupt archive structure, CRC-32 mismatch, truncated data, or invalid DEFLATE stream.
    Malformed(String),
    /// Unsupported archive feature (e.g., encryption, ZIP64, multi-disk, unsupported compression method).
    Unsupported(String),
    /// Underlying filesystem error.
    Io(io::Error),
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EscapingPath(path) => write!(f, "unsafe archive path: {path}"),
            Self::SymlinkNotAllowed(path) => write!(f, "symlinks are not allowed: {path}"),
            Self::TooManyEntries { count, max } => {
                write!(f, "archive has too many entries ({count}, limit {max})")
            }
            Self::EntryTooLarge { path, size, max } => {
                write!(f, "entry {path} is too large ({size} bytes, limit {max})")
            }
            Self::TotalSizeExceeded { total, max } => {
                write!(f, "archive exceeds total size limit ({total} bytes, limit {max})")
            }
            Self::DepthExceeded { path, depth, max } => {
                write!(f, "entry {path} exceeds directory depth limit ({depth}, limit {max})")
            }
            Self::Malformed(msg) => write!(f, "malformed archive: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported archive: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for ArchiveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for ArchiveError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Inspect a folder or ZIP archive without extracting it, validating all paths,
/// link types, and resource limits.
pub fn inspect(source: &Path, limits: &ExtractLimits) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    let meta = fs::symlink_metadata(source)?;
    if is_symlink_or_reparse(&meta) {
        return Err(ArchiveError::SymlinkNotAllowed(source.display().to_string()));
    }
    if meta.is_dir() {
        inspect_dir(source, limits)
    } else if meta.is_file() {
        let mut file = File::open(source)?;
        let entries = parse_zip_central_directory(&mut file, limits)?;
        Ok(entries
            .into_iter()
            .map(|e| ArchiveEntry {
                rel_path: e.rel_path,
                size: e.uncompressed_size,
                is_dir: e.is_dir,
            })
            .collect())
    } else {
        Err(ArchiveError::Unsupported(format!(
            "source is neither a directory nor a regular file: {}",
            source.display()
        )))
    }
}

/// Safely extract all entries of a folder or ZIP archive into `dest`.
///
/// Extraction is staged in a sibling temporary directory and moved into `dest`
/// only after every entry passes validation and integrity checks. On any error,
/// temporary files are removed and `dest` is left untouched.
pub fn extract_to(
    source: &Path,
    dest: &Path,
    limits: &ExtractLimits,
) -> Result<ExtractReport, ArchiveError> {
    extract_subpath_to(source, Path::new(""), dest, limits)
}

/// Safely extract entries under `prefix` (stripping `prefix`) from a folder or
/// ZIP archive into `dest`.
///
/// When `prefix` is empty, behaves identically to [`extract_to`].
pub fn extract_subpath_to(
    source: &Path,
    prefix: &Path,
    dest: &Path,
    limits: &ExtractLimits,
) -> Result<ExtractReport, ArchiveError> {
    let meta = fs::symlink_metadata(source)?;
    if is_symlink_or_reparse(&meta) {
        return Err(ArchiveError::SymlinkNotAllowed(source.display().to_string()));
    }

    // Validate destination parent and ensure dest is either absent or an empty dir.
    if dest.exists() {
        let dest_meta = fs::symlink_metadata(dest)?;
        if is_symlink_or_reparse(&dest_meta) {
            return Err(ArchiveError::SymlinkNotAllowed(dest.display().to_string()));
        }
        if !dest_meta.is_dir() {
            return Err(ArchiveError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("destination already exists and is not a directory: {}", dest.display()),
            )));
        }
        if fs::read_dir(dest)?.next().is_some() {
            return Err(ArchiveError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("destination directory is not empty: {}", dest.display()),
            )));
        }
    }

    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let stage = unique_stage_dir(parent, ".extract");
    fs::create_dir_all(&stage)?;

    let result = if meta.is_dir() {
        extract_dir_to_stage(source, prefix, &stage, limits)
    } else if meta.is_file() {
        extract_zip_to_stage(source, prefix, &stage, limits)
    } else {
        Err(ArchiveError::Unsupported(format!(
            "source is neither a directory nor a regular file: {}",
            source.display()
        )))
    };

    match result {
        Ok(report) => {
            if dest.exists() {
                if let Err(err) = fs::remove_dir(dest) {
                    let _ = fs::remove_dir_all(&stage);
                    return Err(ArchiveError::Io(err));
                }
            }
            if let Err(err) = fs::rename(&stage, dest) {
                let _ = fs::remove_dir_all(&stage);
                return Err(ArchiveError::Io(err));
            }
            Ok(report)
        }
        Err(err) => {
            let _ = fs::remove_dir_all(&stage);
            Err(err)
        }
    }
}

static STAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_stage_dir(parent: &Path, label: &str) -> PathBuf {
    let pid = std::process::id();
    loop {
        let seq = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{label}-{pid}-{seq}.tmp"));
        if !candidate.exists() {
            return candidate;
        }
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

/// Validate and normalize a relative path from an archive or folder walk.
/// Returns `Ok(None)` only for a benign `.` directory marker.
fn sanitize_rel_path(raw: &str, is_dir: bool, max_depth: usize) -> Result<Option<PathBuf>, ArchiveError> {
    if raw.contains('\0') {
        return Err(ArchiveError::EscapingPath(raw.to_owned()));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(ArchiveError::EscapingPath(raw.to_owned()));
    }
    // Reject Windows drive letters (e.g. C:\foo or C:foo)
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ArchiveError::EscapingPath(raw.to_owned()));
    }

    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    let mut depth: usize = 0;

    for segment in normalized.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." || segment.contains(':') {
            return Err(ArchiveError::EscapingPath(raw.to_owned()));
        }
        depth += 1;
        if depth > max_depth {
            return Err(ArchiveError::DepthExceeded {
                path: raw.to_owned(),
                depth,
                max: max_depth,
            });
        }
        out.push(segment);
    }

    // Double-check via std::path::Path components.
    for comp in out.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return Err(ArchiveError::EscapingPath(raw.to_owned())),
        }
    }

    if out.as_os_str().is_empty() {
        if is_dir {
            return Ok(None);
        }
        return Err(ArchiveError::EscapingPath(raw.to_owned()));
    }

    Ok(Some(out))
}

fn strip_prefix_norm(rel_path: &Path, prefix: &Path) -> Option<PathBuf> {
    if prefix.as_os_str().is_empty() {
        return Some(rel_path.to_path_buf());
    }
    rel_path.strip_prefix(prefix).ok().map(Path::to_path_buf)
}

// ---------------------------------------------------------------------------
// Directory inspection & extraction
// ---------------------------------------------------------------------------

fn inspect_dir(root: &Path, limits: &ExtractLimits) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    let mut entries = Vec::new();
    let mut total_bytes: u64 = 0;
    walk_dir(root, root, 0, limits, &mut entries, &mut total_bytes)?;
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(entries)
}

fn walk_dir(
    root: &Path,
    current: &Path,
    depth: usize,
    limits: &ExtractLimits,
    out: &mut Vec<ArchiveEntry>,
    total_bytes: &mut u64,
) -> Result<(), ArchiveError> {
    let mut dir_entries: Vec<fs::DirEntry> = fs::read_dir(current)?.collect::<Result<Vec<_>, _>>()?;
    dir_entries.sort_by_key(|e| e.file_name());

    for entry in dir_entries {
        let path = entry.path();
        let rel = path.strip_prefix(root).map_err(|_| {
            ArchiveError::EscapingPath(path.display().to_string())
        })?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");

        let meta = fs::symlink_metadata(&path)?;
        if is_symlink_or_reparse(&meta) {
            return Err(ArchiveError::SymlinkNotAllowed(rel_str));
        }

        let next_depth = depth + 1;
        if next_depth > limits.max_depth {
            return Err(ArchiveError::DepthExceeded {
                path: rel_str,
                depth: next_depth,
                max: limits.max_depth,
            });
        }

        let is_dir = meta.is_dir();
        let is_file = meta.is_file();
        if !is_dir && !is_file {
            return Err(ArchiveError::SymlinkNotAllowed(rel_str));
        }

        let Some(clean_rel) = sanitize_rel_path(&rel_str, is_dir, limits.max_depth)? else {
            continue;
        };

        if out.len() >= limits.max_entries {
            return Err(ArchiveError::TooManyEntries {
                count: out.len() + 1,
                max: limits.max_entries,
            });
        }

        let size = if is_dir { 0 } else { meta.len() };
        if !is_dir && size > limits.max_entry_bytes {
            return Err(ArchiveError::EntryTooLarge {
                path: rel_str,
                size,
                max: limits.max_entry_bytes,
            });
        }

        *total_bytes = total_bytes
            .checked_add(size)
            .ok_or(ArchiveError::TotalSizeExceeded {
                total: u64::MAX,
                max: limits.max_total_bytes,
            })?;
        if *total_bytes > limits.max_total_bytes {
            return Err(ArchiveError::TotalSizeExceeded {
                total: *total_bytes,
                max: limits.max_total_bytes,
            });
        }

        out.push(ArchiveEntry {
            rel_path: clean_rel,
            size,
            is_dir,
        });

        if is_dir {
            walk_dir(root, &path, next_depth, limits, out, total_bytes)?;
        }
    }
    Ok(())
}

fn extract_dir_to_stage(
    source: &Path,
    prefix: &Path,
    stage: &Path,
    limits: &ExtractLimits,
) -> Result<ExtractReport, ArchiveError> {
    let entries = inspect_dir(source, limits)?;
    let mut report = ExtractReport {
        entries: 0,
        files: 0,
        dirs: 0,
        total_bytes: 0,
    };

    for entry in entries {
        let Some(target_rel) = strip_prefix_norm(&entry.rel_path, prefix) else {
            continue;
        };
        if target_rel.as_os_str().is_empty() {
            continue;
        }
        let src_path = source.join(&entry.rel_path);
        let dst_path = stage.join(&target_rel);

        // Re-verify symlink right before copying to close TOCTOU window.
        let src_meta = fs::symlink_metadata(&src_path)?;
        if is_symlink_or_reparse(&src_meta) {
            return Err(ArchiveError::SymlinkNotAllowed(
                entry.rel_path.display().to_string(),
            ));
        }

        if entry.is_dir {
            fs::create_dir_all(&dst_path)?;
            report.dirs += 1;
            report.entries += 1;
        } else {
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let copied = copy_file_bounded(
                &src_path,
                &dst_path,
                &entry.rel_path.to_string_lossy(),
                limits.max_entry_bytes,
                report.total_bytes,
                limits.max_total_bytes,
            )?;
            report.total_bytes += copied;
            report.files += 1;
            report.entries += 1;
        }
    }

    Ok(report)
}

fn copy_file_bounded(
    src: &Path,
    dst: &Path,
    label: &str,
    max_entry_bytes: u64,
    total_so_far: u64,
    max_total_bytes: u64,
) -> Result<u64, ArchiveError> {
    let mut reader = File::open(src)?;
    let mut writer = File::create(dst)?;
    let mut buf = [0u8; 64 * 1024];
    let mut written: u64 = 0;

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        written = written.checked_add(n as u64).ok_or(ArchiveError::EntryTooLarge {
            path: label.to_owned(),
            size: u64::MAX,
            max: max_entry_bytes,
        })?;
        if written > max_entry_bytes {
            return Err(ArchiveError::EntryTooLarge {
                path: label.to_owned(),
                size: written,
                max: max_entry_bytes,
            });
        }
        let new_total = total_so_far
            .checked_add(written)
            .ok_or(ArchiveError::TotalSizeExceeded {
                total: u64::MAX,
                max: max_total_bytes,
            })?;
        if new_total > max_total_bytes {
            return Err(ArchiveError::TotalSizeExceeded {
                total: new_total,
                max: max_total_bytes,
            });
        }
        writer.write_all(&buf[..n])?;
    }
    Ok(written)
}

// ---------------------------------------------------------------------------
// ZIP reader (STORE method 0 + RFC 1951 DEFLATE method 8 + CRC-32)
// ---------------------------------------------------------------------------

const EOCD_SIG: u32 = 0x0605_4b50;
const CD_SIG: u32 = 0x0201_4b50;
const LOCAL_SIG: u32 = 0x0403_4b50;

const METHOD_STORE: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

#[derive(Debug, Clone)]
struct ZipEntry {
    raw_name: String,
    rel_path: PathBuf,
    is_dir: bool,
    method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

fn read_u16_le(slice: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([slice[offset], slice[offset + 1]])
}

fn read_u32_le(slice: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        slice[offset],
        slice[offset + 1],
        slice[offset + 2],
        slice[offset + 3],
    ])
}

fn find_eocd(file: &mut File) -> Result<(u16, u32, u32), ArchiveError> {
    let file_len = file.seek(SeekFrom::End(0))?;
    if file_len < 22 {
        return Err(ArchiveError::Malformed("file is too small to be a ZIP archive".into()));
    }

    let search_len = file_len.min(22 + 65_535) as usize;
    let search_start = file_len - search_len as u64;
    file.seek(SeekFrom::Start(search_start))?;
    let mut tail = vec![0u8; search_len];
    file.read_exact(&mut tail)?;

    // Scan backwards for EOCD signature whose comment length reaches EOF.
    let mut pos = search_len - 22;
    loop {
        if read_u32_le(&tail, pos) == EOCD_SIG {
            let comment_len = read_u16_le(&tail, pos + 20) as usize;
            if pos + 22 + comment_len == search_len {
                let disk_num = read_u16_le(&tail, pos + 4);
                let cd_disk = read_u16_le(&tail, pos + 6);
                let disk_entries = read_u16_le(&tail, pos + 8);
                let total_entries = read_u16_le(&tail, pos + 10);
                let cd_size = read_u32_le(&tail, pos + 12);
                let cd_offset = read_u32_le(&tail, pos + 16);

                if disk_num != 0 || cd_disk != 0 || disk_entries != total_entries {
                    return Err(ArchiveError::Unsupported(
                        "multi-disk ZIP archives are not supported".into(),
                    ));
                }
                if total_entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
                    return Err(ArchiveError::Unsupported(
                        "ZIP64 archives are not supported".into(),
                    ));
                }
                if (cd_offset as u64).saturating_add(cd_size as u64) > file_len {
                    return Err(ArchiveError::Malformed(
                        "ZIP central directory extends past end of file".into(),
                    ));
                }
                return Ok((total_entries, cd_size, cd_offset));
            }
        }
        if pos == 0 {
            break;
        }
        pos -= 1;
    }

    Err(ArchiveError::Malformed(
        "ZIP end-of-central-directory record not found".into(),
    ))
}

fn parse_zip_central_directory(
    file: &mut File,
    limits: &ExtractLimits,
) -> Result<Vec<ZipEntry>, ArchiveError> {
    let (total_entries, cd_size, cd_offset) = find_eocd(file)?;
    if (total_entries as usize) > limits.max_entries {
        return Err(ArchiveError::TooManyEntries {
            count: total_entries as usize,
            max: limits.max_entries,
        });
    }

    file.seek(SeekFrom::Start(cd_offset as u64))?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd)?;

    let mut entries = Vec::with_capacity(total_entries as usize);
    let mut total_bytes: u64 = 0;
    let mut cursor = 0usize;

    for _ in 0..total_entries {
        if cursor + 46 > cd.len() {
            return Err(ArchiveError::Malformed(
                "truncated ZIP central directory header".into(),
            ));
        }
        if read_u32_le(&cd, cursor) != CD_SIG {
            return Err(ArchiveError::Malformed(
                "invalid ZIP central directory entry signature".into(),
            ));
        }

        let version_made_by = read_u16_le(&cd, cursor + 4);
        let flags = read_u16_le(&cd, cursor + 8);
        let method = read_u16_le(&cd, cursor + 10);
        let crc32 = read_u32_le(&cd, cursor + 16);
        let compressed_size = read_u32_le(&cd, cursor + 20) as u64;
        let uncompressed_size = read_u32_le(&cd, cursor + 24) as u64;
        let name_len = read_u16_le(&cd, cursor + 28) as usize;
        let extra_len = read_u16_le(&cd, cursor + 30) as usize;
        let comment_len = read_u16_le(&cd, cursor + 32) as usize;
        let external_attr = read_u32_le(&cd, cursor + 38);
        let local_header_offset = read_u32_le(&cd, cursor + 42) as u64;

        let name_start = cursor + 46;
        let next_cursor = name_start
            .checked_add(name_len)
            .and_then(|v| v.checked_add(extra_len))
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| ArchiveError::Malformed("ZIP central directory size overflow".into()))?;
        if next_cursor > cd.len() {
            return Err(ArchiveError::Malformed(
                "truncated ZIP central directory entry payload".into(),
            ));
        }

        let name_bytes = &cd[name_start..name_start + name_len];
        let raw_name = std::str::from_utf8(name_bytes)
            .map_err(|_| ArchiveError::Malformed("ZIP entry name is not valid UTF-8".into()))?
            .to_owned();

        cursor = next_cursor;

        if (flags & 0x0001) != 0 {
            return Err(ArchiveError::Unsupported(format!(
                "encrypted ZIP entry is not supported: {raw_name}"
            )));
        }
        if compressed_size == 0xFFFF_FFFF
            || uncompressed_size == 0xFFFF_FFFF
            || local_header_offset == 0xFFFF_FFFF
        {
            return Err(ArchiveError::Unsupported(format!(
                "ZIP64 entry is not supported: {raw_name}"
            )));
        }
        if method != METHOD_STORE && method != METHOD_DEFLATE {
            return Err(ArchiveError::Unsupported(format!(
                "unsupported ZIP compression method {method} for {raw_name}"
            )));
        }

        // Check Unix file mode bits in external_attr for symlinks or special nodes.
        let unix_mode = (external_attr >> 16) as u16;
        let file_type = unix_mode & 0o17_0000;
        let host_os = (version_made_by >> 8) as u8;
        if file_type == 0o12_0000 {
            return Err(ArchiveError::SymlinkNotAllowed(raw_name));
        }
        if matches!(host_os, 3 | 19)
            && matches!(file_type, 0o01_0000 | 0o02_0000 | 0o06_0000 | 0o14_0000)
        {
            return Err(ArchiveError::SymlinkNotAllowed(raw_name));
        }

        let is_dir = raw_name.ends_with('/')
            || raw_name.ends_with('\\')
            || (matches!(host_os, 3 | 19) && file_type == 0o04_0000);

        let Some(rel_path) = sanitize_rel_path(&raw_name, is_dir, limits.max_depth)? else {
            continue;
        };

        if !is_dir && uncompressed_size > limits.max_entry_bytes {
            return Err(ArchiveError::EntryTooLarge {
                path: raw_name,
                size: uncompressed_size,
                max: limits.max_entry_bytes,
            });
        }

        let effective_size = if is_dir { 0 } else { uncompressed_size };
        total_bytes = total_bytes
            .checked_add(effective_size)
            .ok_or(ArchiveError::TotalSizeExceeded {
                total: u64::MAX,
                max: limits.max_total_bytes,
            })?;
        if total_bytes > limits.max_total_bytes {
            return Err(ArchiveError::TotalSizeExceeded {
                total: total_bytes,
                max: limits.max_total_bytes,
            });
        }

        entries.push(ZipEntry {
            raw_name,
            rel_path,
            is_dir,
            method,
            crc32,
            compressed_size,
            uncompressed_size: effective_size,
            local_header_offset,
        });
    }

    Ok(entries)
}

fn extract_zip_to_stage(
    source: &Path,
    prefix: &Path,
    stage: &Path,
    limits: &ExtractLimits,
) -> Result<ExtractReport, ArchiveError> {
    let mut file = File::open(source)?;
    let entries = parse_zip_central_directory(&mut file, limits)?;
    let mut report = ExtractReport {
        entries: 0,
        files: 0,
        dirs: 0,
        total_bytes: 0,
    };

    for entry in entries {
        let Some(target_rel) = strip_prefix_norm(&entry.rel_path, prefix) else {
            continue;
        };
        if target_rel.as_os_str().is_empty() {
            continue;
        }
        let dst_path = stage.join(&target_rel);

        if entry.is_dir {
            fs::create_dir_all(&dst_path)?;
            report.dirs += 1;
            report.entries += 1;
            continue;
        }

        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)?;
        }

        // Read and validate local file header.
        file.seek(SeekFrom::Start(entry.local_header_offset))?;
        let mut local_hdr = [0u8; 30];
        file.read_exact(&mut local_hdr).map_err(|_| {
            ArchiveError::Malformed(format!("truncated local header for {}", entry.raw_name))
        })?;
        if read_u32_le(&local_hdr, 0) != LOCAL_SIG {
            return Err(ArchiveError::Malformed(format!(
                "invalid local header signature for {}",
                entry.raw_name
            )));
        }
        let local_name_len = read_u16_le(&local_hdr, 26) as u64;
        let local_extra_len = read_u16_le(&local_hdr, 28) as u64;
        let data_offset = entry
            .local_header_offset
            .checked_add(30)
            .and_then(|v| v.checked_add(local_name_len))
            .and_then(|v| v.checked_add(local_extra_len))
            .ok_or_else(|| ArchiveError::Malformed("ZIP local header offset overflow".into()))?;
        file.seek(SeekFrom::Start(data_offset))?;

        let mut writer = File::create(&dst_path)?;
        let (written, crc) = match entry.method {
            METHOD_STORE => {
                if entry.compressed_size != entry.uncompressed_size {
                    return Err(ArchiveError::Malformed(format!(
                        "STORE entry size mismatch for {}",
                        entry.raw_name
                    )));
                }
                extract_stored(
                    &mut file,
                    &mut writer,
                    entry.compressed_size,
                    &entry.raw_name,
                    limits.max_entry_bytes,
                    report.total_bytes,
                    limits.max_total_bytes,
                )?
            }
            METHOD_DEFLATE => {
                let mut limited = (&mut file).take(entry.compressed_size);
                inflate_to_writer(
                    &mut limited,
                    &mut writer,
                    &entry.raw_name,
                    limits.max_entry_bytes,
                    report.total_bytes,
                    limits.max_total_bytes,
                )?
            }
            other => {
                return Err(ArchiveError::Unsupported(format!(
                    "unsupported compression method {other} for {}",
                    entry.raw_name
                )));
            }
        };

        if written != entry.uncompressed_size {
            return Err(ArchiveError::Malformed(format!(
                "uncompressed size mismatch for {} (expected {}, got {written})",
                entry.raw_name, entry.uncompressed_size
            )));
        }
        if crc != entry.crc32 {
            return Err(ArchiveError::Malformed(format!(
                "CRC-32 mismatch for {} (expected {:08x}, got {:08x})",
                entry.raw_name, entry.crc32, crc
            )));
        }

        report.total_bytes += written;
        report.files += 1;
        report.entries += 1;
    }

    Ok(report)
}

fn extract_stored<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    size: u64,
    label: &str,
    max_entry_bytes: u64,
    total_so_far: u64,
    max_total_bytes: u64,
) -> Result<(u64, u32), ArchiveError> {
    let mut remaining = size;
    let mut buf = [0u8; 64 * 1024];
    let mut written: u64 = 0;
    let mut crc = Crc32::new();

    while remaining > 0 {
        let to_read = remaining.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..to_read])?;
        if n == 0 {
            return Err(ArchiveError::Malformed(format!(
                "unexpected EOF reading stored entry {label}"
            )));
        }
        written += n as u64;
        if written > max_entry_bytes {
            return Err(ArchiveError::EntryTooLarge {
                path: label.to_owned(),
                size: written,
                max: max_entry_bytes,
            });
        }
        let new_total = total_so_far
            .checked_add(written)
            .ok_or(ArchiveError::TotalSizeExceeded {
                total: u64::MAX,
                max: max_total_bytes,
            })?;
        if new_total > max_total_bytes {
            return Err(ArchiveError::TotalSizeExceeded {
                total: new_total,
                max: max_total_bytes,
            });
        }
        crc.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
        remaining -= n as u64;
    }

    Ok((written, crc.finalize()))
}

// ---------------------------------------------------------------------------
// IEEE 802.3 CRC-32
// ---------------------------------------------------------------------------

struct Crc32 {
    state: u32,
}

impl Crc32 {
    fn new() -> Self {
        Self { state: 0xFFFF_FFFF }
    }

    fn update(&mut self, data: &[u8]) {
        let mut crc = self.state;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        self.state = crc;
    }

    fn finalize(self) -> u32 {
        !self.state
    }
}

// ---------------------------------------------------------------------------
// RFC 1951 DEFLATE decompressor (bounded for zip-bomb protection)
// ---------------------------------------------------------------------------

struct BitReader<R> {
    inner: R,
    buf: [u8; 4096],
    pos: usize,
    len: usize,
    bit_buf: u64,
    bit_count: u32,
}

impl<R: Read> BitReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            buf: [0u8; 4096],
            pos: 0,
            len: 0,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    fn next_byte(&mut self) -> Result<u8, ArchiveError> {
        if self.pos >= self.len {
            self.len = self.inner.read(&mut self.buf)?;
            self.pos = 0;
            if self.len == 0 {
                return Err(ArchiveError::Malformed(
                    "unexpected EOF in DEFLATE stream".into(),
                ));
            }
        }
        let b = self.buf[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_bits(&mut self, n: u32) -> Result<u32, ArchiveError> {
        debug_assert!(n <= 24);
        while self.bit_count < n {
            let b = self.next_byte()?;
            self.bit_buf |= (b as u64) << self.bit_count;
            self.bit_count += 8;
        }
        let val = (self.bit_buf & ((1u64 << n) - 1)) as u32;
        self.bit_buf >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    fn align_to_byte(&mut self) {
        let discard = self.bit_count % 8;
        self.bit_buf >>= discard;
        self.bit_count -= discard;
    }

    fn read_aligned_u16(&mut self) -> Result<u16, ArchiveError> {
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }
}

const MAX_BITS: usize = 15;

struct HuffmanTree {
    counts: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
}

impl HuffmanTree {
    fn from_lengths(lengths: &[u8]) -> Result<Self, ArchiveError> {
        let mut counts = [0u16; MAX_BITS + 1];
        for &len in lengths {
            if (len as usize) > MAX_BITS {
                return Err(ArchiveError::Malformed("Huffman code length > 15".into()));
            }
            if len > 0 {
                counts[len as usize] += 1;
            }
        }

        // Check for over-subscribed tree.
        let mut left: i32 = 1;
        for &c in &counts[1..=MAX_BITS] {
            left = (left << 1) - (c as i32);
            if left < 0 {
                return Err(ArchiveError::Malformed("over-subscribed Huffman tree".into()));
            }
        }

        let mut offsets = [0u16; MAX_BITS + 1];
        let mut total = 0u16;
        for bits in 1..=MAX_BITS {
            offsets[bits] = total;
            total += counts[bits];
        }

        let mut symbols = vec![0u16; total as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let idx = offsets[len as usize] as usize;
                symbols[idx] = sym as u16;
                offsets[len as usize] += 1;
            }
        }

        Ok(Self { counts, symbols })
    }

    fn decode<R: Read>(&self, br: &mut BitReader<R>) -> Result<u16, ArchiveError> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..=MAX_BITS {
            code |= br.read_bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(ArchiveError::Malformed("invalid Huffman code in DEFLATE stream".into()))
    }
}

fn fixed_trees() -> (HuffmanTree, HuffmanTree) {
    let mut lit_lengths = [0u8; 288];
    lit_lengths[0..=143].fill(8);
    lit_lengths[144..=255].fill(9);
    lit_lengths[256..=279].fill(7);
    lit_lengths[280..=287].fill(8);
    let dist_lengths = [5u8; 32];
    (
        HuffmanTree::from_lengths(&lit_lengths).expect("fixed lit/len tree is valid"),
        HuffmanTree::from_lengths(&dist_lengths).expect("fixed dist tree is valid"),
    )
}

fn read_dynamic_trees<R: Read>(
    br: &mut BitReader<R>,
) -> Result<(HuffmanTree, HuffmanTree), ArchiveError> {
    const CODE_LEN_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];

    let hlit = br.read_bits(5)? as usize + 257;
    let hdist = br.read_bits(5)? as usize + 1;
    let hclen = br.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err(ArchiveError::Malformed(
            "invalid dynamic Huffman header counts".into(),
        ));
    }

    let mut code_len_lengths = [0u8; 19];
    for i in 0..hclen {
        code_len_lengths[CODE_LEN_ORDER[i]] = br.read_bits(3)? as u8;
    }
    let code_len_tree = HuffmanTree::from_lengths(&code_len_lengths)?;

    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = code_len_tree.decode(br)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let Some(&prev) = lengths.last() else {
                    return Err(ArchiveError::Malformed(
                        "repeat code 16 with no previous length".into(),
                    ));
                };
                let repeat = br.read_bits(2)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err(ArchiveError::Malformed("code length repeat overflow".into()));
                }
                lengths.resize(lengths.len() + repeat, prev);
            }
            17 => {
                let repeat = br.read_bits(3)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err(ArchiveError::Malformed("zero repeat 17 overflow".into()));
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            18 => {
                let repeat = br.read_bits(7)? as usize + 11;
                if lengths.len() + repeat > total {
                    return Err(ArchiveError::Malformed("zero repeat 18 overflow".into()));
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            _ => {
                return Err(ArchiveError::Malformed(
                    "invalid code length symbol in DEFLATE stream".into(),
                ));
            }
        }
    }

    let lit_tree = HuffmanTree::from_lengths(&lengths[..hlit])?;
    let dist_tree = HuffmanTree::from_lengths(&lengths[hlit..])?;
    Ok((lit_tree, dist_tree))
}

struct BoundedOut<'a, W> {
    writer: &'a mut W,
    window: Vec<u8>,
    win_pos: usize,
    written: u64,
    out_buf: Vec<u8>,
    crc: Crc32,
    label: &'a str,
    max_entry_bytes: u64,
    total_so_far: u64,
    max_total_bytes: u64,
}

impl<'a, W: Write> BoundedOut<'a, W> {
    fn new(
        writer: &'a mut W,
        label: &'a str,
        max_entry_bytes: u64,
        total_so_far: u64,
        max_total_bytes: u64,
    ) -> Self {
        Self {
            writer,
            window: vec![0u8; 32_768],
            win_pos: 0,
            written: 0,
            out_buf: Vec::with_capacity(16_384),
            crc: Crc32::new(),
            label,
            max_entry_bytes,
            total_so_far,
            max_total_bytes,
        }
    }

    fn emit_byte(&mut self, b: u8) -> Result<(), ArchiveError> {
        self.written = self
            .written
            .checked_add(1)
            .ok_or_else(|| ArchiveError::EntryTooLarge {
                path: self.label.to_owned(),
                size: u64::MAX,
                max: self.max_entry_bytes,
            })?;
        if self.written > self.max_entry_bytes {
            return Err(ArchiveError::EntryTooLarge {
                path: self.label.to_owned(),
                size: self.written,
                max: self.max_entry_bytes,
            });
        }
        let new_total = self
            .total_so_far
            .checked_add(self.written)
            .ok_or(ArchiveError::TotalSizeExceeded {
                total: u64::MAX,
                max: self.max_total_bytes,
            })?;
        if new_total > self.max_total_bytes {
            return Err(ArchiveError::TotalSizeExceeded {
                total: new_total,
                max: self.max_total_bytes,
            });
        }

        self.window[self.win_pos] = b;
        self.win_pos = (self.win_pos + 1) & 0x7FFF;
        self.out_buf.push(b);
        if self.out_buf.len() >= 16_384 {
            self.flush()?;
        }
        Ok(())
    }

    fn copy_match(&mut self, distance: usize, length: usize) -> Result<(), ArchiveError> {
        if distance == 0 || distance > 32_768 || (distance as u64) > self.written {
            return Err(ArchiveError::Malformed(
                "invalid back-reference distance in DEFLATE stream".into(),
            ));
        }
        for _ in 0..length {
            let src_idx = self.win_pos.wrapping_sub(distance) & 0x7FFF;
            let b = self.window[src_idx];
            self.emit_byte(b)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ArchiveError> {
        if !self.out_buf.is_empty() {
            self.crc.update(&self.out_buf);
            self.writer.write_all(&self.out_buf)?;
            self.out_buf.clear();
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(u64, u32), ArchiveError> {
        self.flush()?;
        Ok((self.written, self.crc.finalize()))
    }
}

fn inflate_to_writer<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    label: &str,
    max_entry_bytes: u64,
    total_so_far: u64,
    max_total_bytes: u64,
) -> Result<(u64, u32), ArchiveError> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u32; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    let mut br = BitReader::new(reader);
    let mut out = BoundedOut::new(
        writer,
        label,
        max_entry_bytes,
        total_so_far,
        max_total_bytes,
    );

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;

        match btype {
            0 => {
                // Stored (uncompressed) block.
                br.align_to_byte();
                let len = br.read_aligned_u16()?;
                let nlen = br.read_aligned_u16()?;
                if len != !nlen {
                    return Err(ArchiveError::Malformed(
                        "corrupt stored block length in DEFLATE stream".into(),
                    ));
                }
                for _ in 0..len {
                    let b = br.read_bits(8)? as u8;
                    out.emit_byte(b)?;
                }
            }
            1 | 2 => {
                let (lit_tree, dist_tree) = if btype == 1 {
                    fixed_trees()
                } else {
                    read_dynamic_trees(&mut br)?
                };
                loop {
                    let sym = lit_tree.decode(&mut br)?;
                    match sym {
                        0..=255 => out.emit_byte(sym as u8)?,
                        256 => break,
                        257..=285 => {
                            let idx = (sym - 257) as usize;
                            let length = LEN_BASE[idx] as usize
                                + br.read_bits(LEN_EXTRA[idx])? as usize;
                            let dist_sym = dist_tree.decode(&mut br)? as usize;
                            if dist_sym >= 30 {
                                return Err(ArchiveError::Malformed(
                                    "invalid distance symbol in DEFLATE stream".into(),
                                ));
                            }
                            let distance = DIST_BASE[dist_sym] as usize
                                + br.read_bits(DIST_EXTRA[dist_sym])? as usize;
                            out.copy_match(distance, length)?;
                        }
                        _ => {
                            return Err(ArchiveError::Malformed(
                                "invalid literal/length symbol in DEFLATE stream".into(),
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(ArchiveError::Malformed(
                    "reserved DEFLATE block type 3".into(),
                ));
            }
        }

        if bfinal != 0 {
            break;
        }
    }

    out.finish()
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::Crc32;
    use std::path::Path;

    pub struct ZipSpec<'a> {
        pub name: &'a str,
        pub data: &'a [u8],
        pub method: u16,
        pub compressed: Option<Vec<u8>>,
        pub uncompressed_override: Option<u32>,
        pub crc_override: Option<u32>,
        pub version_made_by: u16,
        pub external_attr: u32,
        pub flags: u16,
    }

    impl<'a> ZipSpec<'a> {
        pub fn stored(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                name,
                data,
                method: 0,
                compressed: None,
                uncompressed_override: None,
                crc_override: None,
                version_made_by: (3 << 8) | 20,
                external_attr: if name.ends_with('/') { 0o040755 << 16 } else { 0o100644 << 16 },
                flags: 0,
            }
        }

        pub fn deflated_fixed(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                method: 8,
                compressed: Some(deflate_fixed_literals(data)),
                ..Self::stored(name, data)
            }
        }

        pub fn deflated_raw(name: &'a str, data: &'a [u8], raw_deflate: Vec<u8>) -> Self {
            Self {
                method: 8,
                compressed: Some(raw_deflate),
                ..Self::stored(name, data)
            }
        }
    }

    /// Encode arbitrary bytes as a valid RFC 1951 fixed-Huffman DEFLATE stream
    /// (literal symbols only).
    pub fn deflate_fixed_literals(data: &[u8]) -> Vec<u8> {
        let mut bw = BitWriter::new();
        bw.write_bits(1, 1); // BFINAL = 1
        bw.write_bits(1, 2); // BTYPE = 01 (fixed Huffman)
        for &b in data {
            write_fixed_sym(&mut bw, b as u16);
        }
        write_fixed_sym(&mut bw, 256); // EOB
        bw.finish()
    }

    /// Encode a repeated single byte using a fixed-Huffman back-reference
    /// (creates a tiny compressed payload that expands to `count` bytes — great
    /// for testing both back-references and zip-bomb limits).
    pub fn deflate_rle_fixed(byte: u8, count: usize) -> Vec<u8> {
        assert!(count >= 1);
        let mut bw = BitWriter::new();
        bw.write_bits(1, 1); // BFINAL = 1
        bw.write_bits(1, 2); // BTYPE = 01
        write_fixed_sym(&mut bw, byte as u16);
        let mut remaining = count - 1;
        while remaining >= 258 {
            write_fixed_sym(&mut bw, 285); // length 258, 0 extra bits
            bw.write_bits_msb(0, 5); // distance 1
            remaining -= 258;
        }
        while remaining >= 3 {
            let chunk = remaining.min(10);
            write_fixed_sym(&mut bw, 257 + (chunk as u16 - 3));
            bw.write_bits_msb(0, 5); // distance 1
            remaining -= chunk;
        }
        for _ in 0..remaining {
            write_fixed_sym(&mut bw, byte as u16);
        }
        write_fixed_sym(&mut bw, 256); // EOB
        bw.finish()
    }

    struct BitWriter {
        out: Vec<u8>,
        bit_buf: u64,
        bit_count: u32,
    }

    impl BitWriter {
        fn new() -> Self {
            Self {
                out: Vec::new(),
                bit_buf: 0,
                bit_count: 0,
            }
        }

        fn write_bits(&mut self, val: u32, n: u32) {
            self.bit_buf |= (val as u64) << self.bit_count;
            self.bit_count += n;
            while self.bit_count >= 8 {
                self.out.push((self.bit_buf & 0xFF) as u8);
                self.bit_buf >>= 8;
                self.bit_count -= 8;
            }
        }

        fn write_bits_msb(&mut self, val: u32, n: u32) {
            for i in (0..n).rev() {
                self.write_bits((val >> i) & 1, 1);
            }
        }

        fn finish(mut self) -> Vec<u8> {
            if self.bit_count > 0 {
                self.out.push((self.bit_buf & 0xFF) as u8);
            }
            self.out
        }
    }

    fn write_fixed_sym(bw: &mut BitWriter, sym: u16) {
        match sym {
            0..=143 => bw.write_bits_msb(0b0011_0000 + sym as u32, 8),
            144..=255 => bw.write_bits_msb(0b1_1001_0000 + (sym - 144) as u32, 9),
            256..=279 => bw.write_bits_msb((sym - 256) as u32, 7),
            280..=287 => bw.write_bits_msb(0b1100_0000 + (sym - 280) as u32, 8),
            _ => unreachable!(),
        }
    }

    pub fn write_zip(path: &Path, specs: &[ZipSpec<'_>]) {
        let mut out = Vec::new();
        let mut cd = Vec::new();

        for spec in specs {
            let mut crc = Crc32::new();
            crc.update(spec.data);
            let crc_val = spec.crc_override.unwrap_or_else(|| crc.finalize());
            let payload: &[u8] = spec.compressed.as_deref().unwrap_or(spec.data);
            let uncomp_len = spec.uncompressed_override.unwrap_or(spec.data.len() as u32);
            let comp_len = payload.len() as u32;
            let local_offset = out.len() as u32;
            let name_bytes = spec.name.as_bytes();

            // Local file header
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&spec.flags.to_le_bytes());
            out.extend_from_slice(&spec.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc_val.to_le_bytes());
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&uncomp_len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(payload);

            // Central directory header
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&spec.version_made_by.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
            cd.extend_from_slice(&spec.flags.to_le_bytes());
            cd.extend_from_slice(&spec.method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // mod time
            cd.extend_from_slice(&0u16.to_le_bytes()); // mod date
            cd.extend_from_slice(&crc_val.to_le_bytes());
            cd.extend_from_slice(&comp_len.to_le_bytes());
            cd.extend_from_slice(&uncomp_len.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra len
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk start
            cd.extend_from_slice(&0u16.to_le_bytes()); // internal attr
            cd.extend_from_slice(&spec.external_attr.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);

        // EOCD
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // disk
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&(specs.len() as u16).to_le_bytes());
        out.extend_from_slice(&(specs.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, out).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::{deflate_rle_fixed, write_zip, ZipSpec};
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zakuro-archive-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn inspect_and_extract_folder() {
        let root = temp_dir("folder");
        let src = root.join("src");
        fs::create_dir_all(src.join("a/b")).unwrap();
        fs::write(src.join("top.txt"), b"hello").unwrap();
        fs::write(src.join("a/b/deep.bin"), b"world123").unwrap();

        let limits = ExtractLimits::default();
        let entries = inspect(&src, &limits).unwrap();
        assert_eq!(entries.len(), 4); // a, a/b, a/b/deep.bin, top.txt

        let dest = root.join("dest");
        let report = extract_to(&src, &dest, &limits).unwrap();
        assert_eq!(report.files, 2);
        assert_eq!(report.dirs, 2);
        assert_eq!(report.total_bytes, 13);
        assert_eq!(fs::read(dest.join("top.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(dest.join("a/b/deep.bin")).unwrap(), b"world123");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn inspect_and_extract_zip_store_and_deflate() {
        let root = temp_dir("zip-ok");
        let zip_path = root.join("sample.zip");
        let repeated = vec![b'K'; 4096];
        let rle = deflate_rle_fixed(b'K', repeated.len());

        write_zip(
            &zip_path,
            &[
                ZipSpec::stored("dir/", b""),
                ZipSpec::stored("dir/stored.txt", b"plain stored data"),
                ZipSpec::deflated_fixed("dir/fixed.txt", b"hello deflated world!"),
                ZipSpec::deflated_raw("dir/rle.bin", &repeated, rle),
            ],
        );

        let limits = ExtractLimits::default();
        let entries = inspect(&zip_path, &limits).unwrap();
        assert_eq!(entries.len(), 4);

        let dest = root.join("out");
        let report = extract_to(&zip_path, &dest, &limits).unwrap();
        assert_eq!(report.files, 3);
        assert_eq!(report.dirs, 1);
        assert_eq!(
            fs::read(dest.join("dir/stored.txt")).unwrap(),
            b"plain stored data"
        );
        assert_eq!(
            fs::read(dest.join("dir/fixed.txt")).unwrap(),
            b"hello deflated world!"
        );
        assert_eq!(fs::read(dest.join("dir/rle.bin")).unwrap(), repeated);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_escaping_paths_in_zip() {
        let root = temp_dir("escape");
        let limits = ExtractLimits::default();

        for bad_name in [
            "../evil.txt",
            "a/../../evil.txt",
            "/abs/path.txt",
            "\\win\\abs.txt",
            "C:\\Windows\\evil.txt",
            "dir/file:stream.txt",
        ] {
            let zip_path = root.join("bad.zip");
            write_zip(&zip_path, &[ZipSpec::stored(bad_name, b"nope")]);
            let err = inspect(&zip_path, &limits).unwrap_err();
            assert!(
                matches!(err, ArchiveError::EscapingPath(_)),
                "expected EscapingPath for {bad_name}, got {err:?}"
            );
            let dest = root.join("dest");
            let err2 = extract_to(&zip_path, &dest, &limits).unwrap_err();
            assert!(matches!(err2, ArchiveError::EscapingPath(_)));
            assert!(!dest.exists(), "failed extract must not create dest");
        }

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_zip_symlinks() {
        let root = temp_dir("zip-symlink");
        let zip_path = root.join("sym.zip");
        let mut spec = ZipSpec::stored("link.txt", b"/etc/passwd");
        spec.external_attr = 0o120777 << 16; // S_IFLNK
        write_zip(&zip_path, &[spec]);

        let limits = ExtractLimits::default();
        assert!(matches!(
            inspect(&zip_path, &limits),
            Err(ArchiveError::SymlinkNotAllowed(_))
        ));
        let dest = root.join("dest");
        assert!(matches!(
            extract_to(&zip_path, &dest, &limits),
            Err(ArchiveError::SymlinkNotAllowed(_))
        ));
        assert!(!dest.exists());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_zip_bomb_even_with_spoofed_header_size() {
        let root = temp_dir("zip-bomb");
        let zip_path = root.join("bomb.zip");
        let bomb_size = 64 * 1024;
        let payload = deflate_rle_fixed(b'A', bomb_size);
        let mut spec = ZipSpec::deflated_raw("bomb.bin", &[], payload);
        // Lie in the header, claiming it's only 10 bytes.
        spec.uncompressed_override = Some(10);
        write_zip(&zip_path, &[spec]);

        let limits = ExtractLimits {
            max_entries: 100,
            max_entry_bytes: 1024,
            max_total_bytes: 2048,
            max_depth: 8,
        };
        // Inspect sees the spoofed 10 bytes, so extraction MUST still catch the bomb.
        let dest = root.join("dest");
        let err = extract_to(&zip_path, &dest, &limits).unwrap_err();
        assert!(
            matches!(err, ArchiveError::EntryTooLarge { .. }),
            "expected EntryTooLarge, got {err:?}"
        );
        assert!(!dest.exists(), "staging must clean up on zip bomb");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_entry_count_and_depth_limits() {
        let root = temp_dir("limits");
        let zip_path = root.join("many.zip");
        write_zip(
            &zip_path,
            &[
                ZipSpec::stored("a.txt", b"1"),
                ZipSpec::stored("b.txt", b"2"),
                ZipSpec::stored("c.txt", b"3"),
            ],
        );
        let tight_entries = ExtractLimits {
            max_entries: 2,
            ..ExtractLimits::default()
        };
        assert!(matches!(
            inspect(&zip_path, &tight_entries),
            Err(ArchiveError::TooManyEntries { .. })
        ));

        let deep_zip = root.join("deep.zip");
        write_zip(&deep_zip, &[ZipSpec::stored("a/b/c/d.txt", b"x")]);
        let tight_depth = ExtractLimits {
            max_depth: 3,
            ..ExtractLimits::default()
        };
        assert!(matches!(
            inspect(&deep_zip, &tight_depth),
            Err(ArchiveError::DepthExceeded { .. })
        ));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_crc_mismatch_and_cleans_up() {
        let root = temp_dir("crc");
        let zip_path = root.join("badcrc.zip");
        let mut spec = ZipSpec::deflated_fixed("file.txt", b"valid bytes");
        spec.crc_override = Some(0xDEAD_BEEF);
        write_zip(&zip_path, &[spec]);

        let dest = root.join("dest");
        let err = extract_to(&zip_path, &dest, &ExtractLimits::default()).unwrap_err();
        assert!(matches!(err, ArchiveError::Malformed(_)));
        assert!(!dest.exists());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn extract_subpath_strips_prefix() {
        let root = temp_dir("subpath");
        let zip_path = root.join("nested.zip");
        write_zip(
            &zip_path,
            &[
                ZipSpec::stored("Wrapper/keep/a.txt", b"aaa"),
                ZipSpec::stored("Other/ignore.txt", b"bbb"),
            ],
        );
        let dest = root.join("out");
        let report =
            extract_subpath_to(&zip_path, Path::new("Wrapper"), &dest, &ExtractLimits::default())
                .unwrap();
        assert_eq!(report.files, 1);
        assert_eq!(fs::read(dest.join("keep/a.txt")).unwrap(), b"aaa");
        assert!(!dest.join("Other").exists());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn deflate_stored_and_dynamic_huffman_blocks() {
        let root = temp_dir("deflate-blocks");
        let zip_path = root.join("blocks.zip");

        // BTYPE = 00 (stored DEFLATE block) for b"hello"
        let stored_deflate = vec![
            0x01, // BFINAL=1, BTYPE=00
            0x05, 0x00, // LEN = 5
            0xFA, 0xFF, // NLEN = !5
            b'h', b'e', b'l', b'l', b'o',
        ];

        // BTYPE = 10 (dynamic Huffman block) for b"ABABAB" generated by standard zlib/deflate
        // Verified raw DEFLATE stream:
        // "ABABAB" compressed with dynamic Huffman or standard deflate:
        // Let's also test multi-block: stored block (BFINAL=0) followed by fixed-Huffman block (BFINAL=1).
        let mut multi_block = vec![
            0x00, // BFINAL=0, BTYPE=00
            0x03, 0x00, // LEN = 3
            0xFC, 0xFF, // NLEN = !3
            b'f', b'o', b'o',
        ];
        multi_block.extend_from_slice(&super::test_helpers::deflate_fixed_literals(b"bar"));

        // Minimal valid dynamic Huffman block (BTYPE=10) emitting "AAA":
        // HLIT=0 (257), HDIST=0 (1), HCLEN=15 (19) -> actually let's use a real known
        // RFC 1951 dynamic Huffman stream from zlib for 64 bytes of "the quick brown fox...":
        // Even cleaner: test inflate_to_writer with a constructed dynamic tree!
        // Code length alphabet order: 16,17,18,0,8,7,9,6,10,5,11,4,12,3,13,2,14,1,15
        // Set code-length symbol 1 -> len 1 (code 0), symbol 18 -> len 1 (code 1)
        // Wait: to keep it 100% deterministic, let's encode dynamic block with 2 symbols:
        // 'A' (65) = len 1 (code 0), EOB (256) = len 1 (code 1); dist 0 = len 1 (code 0).
        // Using code-length symbols: 0 (len 2, code 00), 1 (len 2, code 01), 18 (len 1, code 1)?
        // Wait: 1/2 + 1/4 + 1/4 = 1.0 (exact!).
        // Symbols in code-length tree:
        //   sym 18 -> len 1 (code 0)
        //   sym 0  -> len 2 (code 10)
        //   sym 1  -> len 2 (code 11)
        // Wait: in canonical order, len 1 gets code 0 (sym 18), len 2 gets codes 10 (sym 0) and 11 (sym 1).
        // Let's emit HLIT=0 (257), HDIST=0 (1), HCLEN=14 (18 code lengths, covers index 17 = sym 1):
        //   order[0]=16:0, order[1]=17:0, order[2]=18:1, order[3]=0:2, order[4..16]:0, order[17]=1:2.
        // Then 257 lit/len lengths + 1 dist length = 258 lengths:
        //   0..64 (65 zeros): sym 18 (code 0) + 7 bits (65 - 11 = 54)
        //   65 ('A'): sym 1 (code 11) -> len 1
        //   66..255 (190 zeros): sym 18 (138 zeros: 138-11=127) + sym 18 (52 zeros: 52-11=41)
        //   256 (EOB): sym 1 (code 11) -> len 1
        //   dist 0: sym 1 (code 11) -> len 1
        // Then data: 'A' (0), 'A' (0), 'A' (0), EOB (1).
        let dyn_deflate = {
            fn push_lsb(bits: &mut Vec<u8>, val: u32, n: u32) {
                for i in 0..n {
                    bits.push(((val >> i) & 1) as u8);
                }
            }
            let mut bits: Vec<u8> = Vec::new();
            push_lsb(&mut bits, 1, 1); // BFINAL = 1
            push_lsb(&mut bits, 2, 2); // BTYPE = 10 (dynamic)
            push_lsb(&mut bits, 0, 5); // HLIT = 0 (257)
            push_lsb(&mut bits, 0, 5); // HDIST = 0 (1)
            push_lsb(&mut bits, 14, 4); // HCLEN = 14 (18 entries)
            let cl_lens = [0u32, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
            for &l in &cl_lens {
                push_lsb(&mut bits, l, 3);
            }
            // 65 zeros: sym 18 (code 0) + 54 (7 bits LSB)
            bits.push(0);
            push_lsb(&mut bits, 65 - 11, 7);
            // sym 65 = len 1: sym 1 (code 11)
            bits.extend_from_slice(&[1, 1]);
            // 138 zeros: sym 18 (code 0) + 127 (7 bits LSB)
            bits.push(0);
            push_lsb(&mut bits, 138 - 11, 7);
            // 52 zeros: sym 18 (code 0) + 41 (7 bits LSB)
            bits.push(0);
            push_lsb(&mut bits, 52 - 11, 7);
            // sym 256 (EOB) = len 1: sym 1 (code 11)
            bits.extend_from_slice(&[1, 1]);
            // dist 0 = len 1: sym 1 (code 11)
            bits.extend_from_slice(&[1, 1]);
            // Data: "AAA" + EOB
            bits.extend_from_slice(&[0, 0, 0, 1]);

            let mut out = Vec::new();
            for chunk in bits.chunks(8) {
                let mut byte = 0u8;
                for (i, &b) in chunk.iter().enumerate() {
                    byte |= b << i;
                }
                out.push(byte);
            }
            out
        };

        write_zip(
            &zip_path,
            &[
                ZipSpec::deflated_raw("stored.txt", b"hello", stored_deflate),
                ZipSpec::deflated_raw("multi.txt", b"foobar", multi_block),
                ZipSpec::deflated_raw("dynamic.txt", b"AAA", dyn_deflate),
            ],
        );

        let dest = root.join("out");
        let report = extract_to(&zip_path, &dest, &ExtractLimits::default()).unwrap();
        assert_eq!(report.files, 3);
        assert_eq!(fs::read(dest.join("stored.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(dest.join("multi.txt")).unwrap(), b"foobar");
        assert_eq!(fs::read(dest.join("dynamic.txt")).unwrap(), b"AAA");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_folder_symlink_or_junction() {
        let root = temp_dir("folder-link");
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), b"secret").unwrap();

        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        let link = src.join("escape");

        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&outside, &link).is_ok();
        #[cfg(windows)]
        let created = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .is_ok_and(|o| o.status.success());

        if created {
            let limits = ExtractLimits::default();
            assert!(matches!(
                inspect(&src, &limits),
                Err(ArchiveError::SymlinkNotAllowed(_))
            ));
            let dest = root.join("dest");
            assert!(matches!(
                extract_to(&src, &dest, &limits),
                Err(ArchiveError::SymlinkNotAllowed(_))
            ));
            assert!(!dest.exists());
        }

        let _ = fs::remove_dir_all(root);
    }
}
