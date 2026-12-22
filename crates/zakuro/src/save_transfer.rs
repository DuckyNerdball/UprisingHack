//! Save transfer operations for the Setup Screen's `Manage saves` Control:
//! previewing incoming save files, backing up and replacing a title's save
//! folder with rollback on failure or cancellation, exporting byte-for-byte
//! copies, and listing or restoring timestamped backups.
//!
//! Designed around [`SaveSource`] so folder and individual-file transfers work
//! directly and archive entries (such as ZIP archives) plug in cleanly via
//! [`SaveSource::Entries`].

use std::collections::BTreeSet;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const COPY_CHUNK_BYTES: usize = 64 * 1024;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Resolves the exact runtime save directory for a title, matching
/// `zakuro_core::services::host_archive::HostArchive::save_data` with
/// `user_dir = data_dir.join("user")`.
pub fn save_dir(data_dir: &Path, program_id: u64) -> PathBuf {
    save_dir_from_user_dir(&data_dir.join("user"), program_id)
}

/// Resolves the runtime save directory from an already-resolved `user` folder.
pub fn save_dir_from_user_dir(user_dir: &Path, program_id: u64) -> PathBuf {
    user_dir.join("savedata").join(format!("{program_id:016X}"))
}

/// Resolves the folder that holds timestamped save backups for a title.
/// Kept inside `user/` so Portable Mode and the Move Data Window preserve backups.
pub fn backups_dir(data_dir: &Path, program_id: u64) -> PathBuf {
    data_dir.join("user").join("save-backups").join(format!("{program_id:016X}"))
}

/// An in-memory save file entry, used directly or fed by an archive reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveEntryData {
    /// Path relative to the title's save directory.
    pub relative_path: PathBuf,
    /// Raw byte contents of the save file.
    pub data: Vec<u8>,
}

/// Input source for a save import or preview.
///
/// Supports folders on disk, individual files on disk, and pre-extracted
/// archive entries so ZIP/archive readers plug in without touching transfer logic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveSource {
    /// A directory whose contents map directly into the title's save directory.
    Folder(PathBuf),
    /// One or more individual files placed at the root of the title's save directory.
    Files(Vec<PathBuf>),
    /// In-memory entries (e.g. extracted from a ZIP archive) with relative target paths.
    Entries(Vec<SaveEntryData>),
}

impl SaveSource {
    /// Creates a [`SaveSource::Folder`] from a directory path.
    pub fn folder(path: impl Into<PathBuf>) -> Self {
        Self::Folder(path.into())
    }

    /// Creates a [`SaveSource::Files`] from a single file path.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self::Files(vec![path.into()])
    }

    /// Creates a [`SaveSource::Files`] from multiple file paths.
    pub fn files(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        Self::Files(paths.into_iter().collect())
    }

    /// Creates a [`SaveSource::Entries`] from relative-path/data pairs.
    pub fn entries(entries: impl IntoIterator<Item = SaveEntryData>) -> Self {
        Self::Entries(entries.into_iter().collect())
    }
}

/// Errors returned by save transfer operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveTransferError {
    /// Save writes are blocked while the game is running.
    BlockedDuringPlay,
    /// The transfer was cancelled before commit.
    Cancelled,
    /// A required source path does not exist.
    SourceNotFound(PathBuf),
    /// The source contains no save files.
    EmptySource,
    /// The source structure or an entry path is invalid or unsafe.
    MalformedSource(String),
    /// The requested backup folder is missing, empty, or invalid.
    InvalidBackup(String),
    /// A filesystem I/O operation failed.
    Io { context: String, message: String },
}

impl fmt::Display for SaveTransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BlockedDuringPlay => write!(f, "Save transfers are blocked while the game is playing. Return to the Setup Screen first."),
            Self::Cancelled => write!(f, "Save transfer cancelled."),
            Self::SourceNotFound(path) => write!(f, "Save source not found: {}", path.display()),
            Self::EmptySource => write!(f, "No save files were found in the selected source."),
            Self::MalformedSource(reason) => write!(f, "Malformed save source: {reason}"),
            Self::InvalidBackup(reason) => write!(f, "Invalid save backup: {reason}"),
            Self::Io { context, message } => write!(f, "{context}: {message}"),
        }
    }
}

impl std::error::Error for SaveTransferError {}

fn io_err(context: impl Into<String>, error: std::io::Error) -> SaveTransferError {
    SaveTransferError::Io { context: context.into(), message: error.to_string() }
}

/// One detected save file reported in an [`ImportPreview`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFileEntry {
    /// Normalized relative path inside the title's save directory.
    pub relative_path: PathBuf,
    /// Incoming file size in bytes.
    pub size: u64,
    /// Whether a file already exists at this relative path in the destination.
    pub conflicts: bool,
    /// Size of the existing file in bytes, when `conflicts` is true.
    pub existing_size: Option<u64>,
}

/// Preview of what [`import_saves`] will write and overwrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    /// Resolved destination save directory.
    pub destination: PathBuf,
    /// Detected incoming save files, sorted by relative path.
    pub files: Vec<SaveFileEntry>,
    /// Total incoming bytes across all files.
    pub total_bytes: u64,
    /// Relative paths that already exist in `destination`.
    pub conflicts: Vec<PathBuf>,
    /// Number of existing files currently in `destination`.
    pub existing_file_count: usize,
    /// True when `destination` has existing files that will be backed up before replacement.
    pub will_backup_existing: bool,
}

/// Summary returned after a successful save import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    /// Destination save directory that was updated.
    pub destination: PathBuf,
    /// Number of files imported.
    pub files_imported: usize,
    /// Total bytes written.
    pub total_bytes: u64,
    /// Path to the timestamped backup created before replacement, if existing files were present.
    pub backup_created: Option<PathBuf>,
}

/// Summary returned after a successful save export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    /// Source save directory that was exported.
    pub source: PathBuf,
    /// Destination folder written to.
    pub destination: PathBuf,
    /// Number of files exported.
    pub files_exported: usize,
    /// Total bytes written.
    pub total_bytes: u64,
}

/// Metadata for one timestamped backup folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInfo {
    /// Timestamped folder name (e.g. `20261221-171530`).
    pub name: String,
    /// Full path to the backup folder.
    pub path: PathBuf,
    /// Number of save files inside the backup.
    pub file_count: usize,
    /// Total size in bytes of all files inside the backup.
    pub total_bytes: u64,
    /// Last-modified UNIX timestamp in seconds, if available from the filesystem.
    pub modified_unix_secs: Option<u64>,
}

/// Summary returned after restoring a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// Backup folder that was restored.
    pub backup: PathBuf,
    /// Destination save directory that was updated.
    pub destination: PathBuf,
    /// Number of files restored.
    pub files_restored: usize,
    /// Total bytes written.
    pub total_bytes: u64,
}

/// Internal resolved entry ready for preview or staging.
enum ResolvedPayload<'a> {
    Disk(PathBuf),
    Bytes(&'a [u8]),
}

struct ResolvedEntry<'a> {
    relative_path: PathBuf,
    size: u64,
    payload: ResolvedPayload<'a>,
}

/// Internal fault-injection points used by unit tests to simulate interrupted writes.
#[derive(Debug, Clone, Copy, Default)]
struct FaultHooks {
    fail_after_staging_files: Option<usize>,
    fail_on_commit_rename: bool,
}

/// Validates and normalizes a relative path inside a save archive, rejecting
/// absolute paths, parent traversal (`..`), empty segments, and NUL bytes.
pub fn validate_relative_path(raw: &Path) -> Result<PathBuf, SaveTransferError> {
    let raw_str = raw.to_str().ok_or_else(|| SaveTransferError::MalformedSource(format!("non-UTF-8 path: {}", raw.display())))?;
    if raw_str.is_empty() {
        return Err(SaveTransferError::MalformedSource("empty relative path".into()));
    }
    if raw_str.contains('\0') {
        return Err(SaveTransferError::MalformedSource("path contains NUL byte".into()));
    }
    if raw.is_absolute() || raw_str.starts_with('/') || raw_str.starts_with('\\') {
        return Err(SaveTransferError::MalformedSource(format!("absolute path is not allowed: {raw_str}")));
    }
    // Check both `/` and `\` separators regardless of host OS so Windows-style
    // traversal strings inside archives are rejected on Unix as well.
    let mut normalized = PathBuf::new();
    for segment in raw_str.split(['/', '\\']) {
        match segment {
            "" | "." => continue,
            ".." => {
                return Err(SaveTransferError::MalformedSource(format!("path traversal is not allowed: {raw_str}")));
            }
            part => {
                if part.contains(':') {
                    return Err(SaveTransferError::MalformedSource(format!("invalid path segment '{part}' in {raw_str}")));
                }
                normalized.push(part);
            }
        }
    }
    // Double check std::path::Path components as defense-in-depth.
    for component in normalized.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(SaveTransferError::MalformedSource(format!("unsafe path component in {raw_str}")));
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(SaveTransferError::MalformedSource(format!("path resolves to empty name: {raw_str}")));
    }
    Ok(normalized)
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn canonical_collision_key(rel: &Path) -> String {
    // Lowercase key catches case-insensitive collisions on Windows/macOS as well
    // as exact duplicates on Linux.
    rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase()
}

fn collect_folder_entries<'a>(root: &Path, current: &Path, rel_prefix: &Path, out: &mut Vec<ResolvedEntry<'a>>) -> Result<(), SaveTransferError> {
    let read_dir = std::fs::read_dir(current).map_err(|e| io_err(format!("reading {}", current.display()), e))?;
    let mut dir_entries = read_dir
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| io_err(format!("reading entries in {}", current.display()), e))?;
    dir_entries.sort_by_key(|entry| entry.file_name());

    for entry in dir_entries {
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| io_err(format!("inspecting {}", path.display()), e))?;
        if meta.file_type().is_symlink() {
            return Err(SaveTransferError::MalformedSource(format!("symlinks are not allowed in save sources: {}", path.display())));
        }
        let rel = rel_prefix.join(entry.file_name());
        let rel = validate_relative_path(&rel)?;
        if meta.is_dir() {
            collect_folder_entries(root, &path, &rel, out)?;
        } else if meta.is_file() {
            out.push(ResolvedEntry { relative_path: rel, size: meta.len(), payload: ResolvedPayload::Disk(path) });
        } else {
            return Err(SaveTransferError::MalformedSource(format!("unsupported special file in {}: {}", root.display(), path.display())));
        }
    }
    Ok(())
}

fn resolve_source<'a>(source: &'a SaveSource) -> Result<Vec<ResolvedEntry<'a>>, SaveTransferError> {
    let mut entries = Vec::new();
    match source {
        SaveSource::Folder(dir) => {
            let meta = match std::fs::symlink_metadata(dir) {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(SaveTransferError::SourceNotFound(dir.clone()));
                }
                Err(e) => return Err(io_err(format!("inspecting {}", dir.display()), e)),
            };
            if meta.file_type().is_symlink() {
                return Err(SaveTransferError::MalformedSource(format!("source folder cannot be a symlink: {}", dir.display())));
            }
            if !meta.is_dir() {
                return Err(SaveTransferError::MalformedSource(format!("expected a folder, found a file: {}", dir.display())));
            }
            collect_folder_entries(dir, dir, Path::new(""), &mut entries)?;
        }
        SaveSource::Files(paths) => {
            for path in paths {
                let meta = match std::fs::symlink_metadata(path) {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(SaveTransferError::SourceNotFound(path.clone()));
                    }
                    Err(e) => return Err(io_err(format!("inspecting {}", path.display()), e)),
                };
                if meta.file_type().is_symlink() {
                    return Err(SaveTransferError::MalformedSource(format!("symlinks are not allowed: {}", path.display())));
                }
                if !meta.is_file() {
                    return Err(SaveTransferError::MalformedSource(format!("expected a file, not a folder: {}", path.display())));
                }
                let name = path
                    .file_name()
                    .ok_or_else(|| SaveTransferError::MalformedSource(format!("file has no name: {}", path.display())))?;
                let rel = validate_relative_path(Path::new(name))?;
                entries.push(ResolvedEntry { relative_path: rel, size: meta.len(), payload: ResolvedPayload::Disk(path.clone()) });
            }
        }
        SaveSource::Entries(items) => {
            for item in items {
                let rel = validate_relative_path(&item.relative_path)?;
                entries.push(ResolvedEntry { relative_path: rel, size: item.data.len() as u64, payload: ResolvedPayload::Bytes(&item.data) });
            }
        }
    }

    if entries.is_empty() {
        return Err(SaveTransferError::EmptySource);
    }

    // Reject duplicate destination paths.
    let mut seen = BTreeSet::new();
    for entry in &entries {
        let key = canonical_collision_key(&entry.relative_path);
        if !seen.insert(key) {
            return Err(SaveTransferError::MalformedSource(format!("duplicate save file target: {}", entry.relative_path.display())));
        }
    }

    entries.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(entries)
}

/// Counts existing regular files under `dir` (0 if `dir` does not exist).
fn count_existing_files(dir: &Path) -> Result<usize, SaveTransferError> {
    if !dir.exists() {
        return Ok(0);
    }
    let meta = std::fs::symlink_metadata(dir).map_err(|e| io_err(format!("inspecting {}", dir.display()), e))?;
    if !meta.is_dir() {
        return Ok(0);
    }
    let mut count = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).map_err(|e| io_err(format!("reading {}", current.display()), e))? {
            let entry = entry.map_err(|e| io_err(format!("reading entry in {}", current.display()), e))?;
            let path = entry.path();
            let entry_meta = std::fs::symlink_metadata(&path).map_err(|e| io_err(format!("inspecting {}", path.display()), e))?;
            if entry_meta.is_dir() {
                stack.push(path);
            } else if entry_meta.is_file() {
                count += 1;
            }
        }
    }
    Ok(count)
}

/// Previews a save import without modifying any files on disk.
///
/// Reports the resolved destination path, every detected incoming file and its
/// size, conflicts with existing files, and validation errors.
pub fn preview_import(source: &SaveSource, dest_dir: &Path) -> Result<ImportPreview, SaveTransferError> {
    let resolved = resolve_source(source)?;
    let existing_file_count = count_existing_files(dest_dir)?;

    let mut files = Vec::with_capacity(resolved.len());
    let mut conflicts = Vec::new();
    let mut total_bytes = 0u64;

    for entry in resolved {
        let target_path = dest_dir.join(&entry.relative_path);
        let existing_size = match std::fs::metadata(&target_path) {
            Ok(meta) if meta.is_file() => Some(meta.len()),
            _ => None,
        };
        let is_conflict = existing_size.is_some();
        if is_conflict {
            conflicts.push(entry.relative_path.clone());
        }
        total_bytes = total_bytes.saturating_add(entry.size);
        files.push(SaveFileEntry {
            relative_path: entry.relative_path,
            size: entry.size,
            conflicts: is_conflict,
            existing_size,
        });
    }

    Ok(ImportPreview {
        destination: dest_dir.to_path_buf(),
        files,
        total_bytes,
        conflicts,
        existing_file_count,
        will_backup_existing: existing_file_count > 0,
    })
}

/// Generates a unique sibling temp path on the same filesystem as `target`.
fn unique_sibling_path(target: &Path, tag: &str) -> Result<PathBuf, SaveTransferError> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "savedata".into());
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    Ok(parent.join(format!(".{base_name}.{tag}-{pid}-{seq}")))
}

fn remove_if_exists(path: &Path) -> Result<(), SaveTransferError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path).map_err(|e| io_err(format!("removing {}", path.display()), e)),
        Ok(_) => std::fs::remove_file(path).map_err(|e| io_err(format!("removing {}", path.display()), e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err(format!("inspecting {}", path.display()), e)),
    }
}

fn write_payload_chunked(payload: &ResolvedPayload<'_>, dest_file: &Path, cancel: Option<&AtomicBool>) -> Result<u64, SaveTransferError> {
    if let Some(parent) = dest_file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_err(format!("creating {}", parent.display()), e))?;
    }
    let mut writer = std::fs::File::create(dest_file).map_err(|e| io_err(format!("creating {}", dest_file.display()), e))?;
    let mut written = 0u64;

    match payload {
        ResolvedPayload::Disk(src_path) => {
            let mut reader = std::fs::File::open(src_path).map_err(|e| io_err(format!("opening {}", src_path.display()), e))?;
            let mut buf = vec![0u8; COPY_CHUNK_BYTES];
            loop {
                if is_cancelled(cancel) {
                    return Err(SaveTransferError::Cancelled);
                }
                let n = reader.read(&mut buf).map_err(|e| io_err(format!("reading {}", src_path.display()), e))?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n]).map_err(|e| io_err(format!("writing {}", dest_file.display()), e))?;
                written += n as u64;
            }
        }
        ResolvedPayload::Bytes(bytes) => {
            for chunk in bytes.chunks(COPY_CHUNK_BYTES) {
                if is_cancelled(cancel) {
                    return Err(SaveTransferError::Cancelled);
                }
                writer.write_all(chunk).map_err(|e| io_err(format!("writing {}", dest_file.display()), e))?;
                written += chunk.len() as u64;
            }
        }
    }

    writer.sync_all().map_err(|e| io_err(format!("flushing {}", dest_file.display()), e))?;
    let on_disk = std::fs::metadata(dest_file)
        .map_err(|e| io_err(format!("verifying {}", dest_file.display()), e))?
        .len();
    if on_disk != written {
        return Err(SaveTransferError::Io {
            context: format!("verifying {}", dest_file.display()),
            message: format!("expected {written} bytes on disk, found {on_disk}"),
        });
    }
    Ok(written)
}

fn stage_entries(
    entries: &[ResolvedEntry<'_>],
    staging_dir: &Path,
    cancel: Option<&AtomicBool>,
    hooks: FaultHooks,
) -> Result<u64, SaveTransferError> {
    std::fs::create_dir_all(staging_dir).map_err(|e| io_err(format!("creating staging folder {}", staging_dir.display()), e))?;
    let mut total_bytes = 0u64;
    for (idx, entry) in entries.iter().enumerate() {
        if is_cancelled(cancel) {
            return Err(SaveTransferError::Cancelled);
        }
        if hooks.fail_after_staging_files == Some(idx) {
            return Err(SaveTransferError::Io {
                context: format!("staging {}", entry.relative_path.display()),
                message: "simulated interrupted write during staging".into(),
            });
        }
        let target = staging_dir.join(&entry.relative_path);
        let written = write_payload_chunked(&entry.payload, &target, cancel)?;
        total_bytes = total_bytes.saturating_add(written);
    }
    Ok(total_bytes)
}

/// Formats UNIX seconds into UTC `YYYYMMDD-HHMMSS` without external date crates.
fn format_utc_timestamp(unix_secs: u64) -> String {
    let secs_of_day = unix_secs % 86_400;
    let days = (unix_secs / 86_400) as i64;
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}{m:02}{d:02}-{hour:02}{minute:02}{second:02}")
}

fn create_timestamped_backup(source_dir: &Path, backups_root: &Path, cancel: Option<&AtomicBool>) -> Result<PathBuf, SaveTransferError> {
    std::fs::create_dir_all(backups_root).map_err(|e| io_err(format!("creating backup folder {}", backups_root.display()), e))?;

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let stamp = format_utc_timestamp(now_secs);

    let mut backup_path = backups_root.join(&stamp);
    let mut suffix = 1u32;
    while backup_path.exists() {
        backup_path = backups_root.join(format!("{stamp}-{suffix}"));
        suffix += 1;
    }

    let temp_backup = unique_sibling_path(&backup_path, "backup-tmp")?;
    let source = SaveSource::Folder(source_dir.to_path_buf());
    let entries = resolve_source(&source)?;
    if let Err(err) = stage_entries(&entries, &temp_backup, cancel, FaultHooks::default()) {
        let _ = remove_if_exists(&temp_backup);
        return Err(err);
    }
    if is_cancelled(cancel) {
        let _ = remove_if_exists(&temp_backup);
        return Err(SaveTransferError::Cancelled);
    }
    if let Err(e) = std::fs::rename(&temp_backup, &backup_path) {
        let _ = remove_if_exists(&temp_backup);
        return Err(io_err(format!("finalizing backup {}", backup_path.display()), e));
    }
    Ok(backup_path)
}

/// Commits `staging_dir` into `dest_dir`, rolling back to the previous
/// `dest_dir` if the swap fails.
fn commit_staged_dir(staging_dir: &Path, dest_dir: &Path, hooks: FaultHooks) -> Result<(), SaveTransferError> {
    if let Some(parent) = dest_dir.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| io_err(format!("creating {}", parent.display()), e))?;
        }
    }

    let had_existing = dest_dir.exists();
    let prev_dir = if had_existing {
        let prev = unique_sibling_path(dest_dir, "prev")?;
        std::fs::rename(dest_dir, &prev).map_err(|e| io_err(format!("moving existing save aside from {}", dest_dir.display()), e))?;
        Some(prev)
    } else {
        None
    };

    let rename_result = if hooks.fail_on_commit_rename {
        Err(std::io::Error::other("simulated interrupted commit rename"))
    } else {
        std::fs::rename(staging_dir, dest_dir)
    };

    match rename_result {
        Ok(()) => {
            if let Some(prev) = prev_dir {
                if let Err(err) = remove_if_exists(&prev) {
                    log::warn!("save_transfer: could not remove previous save staging folder {}: {err}", prev.display());
                }
            }
            Ok(())
        }
        Err(err) => {
            if let Some(prev) = prev_dir {
                if let Err(rollback_err) = std::fs::rename(&prev, dest_dir) {
                    log::error!(
                        "save_transfer: rollback rename {} -> {} failed: {rollback_err}",
                        prev.display(),
                        dest_dir.display()
                    );
                }
            }
            Err(io_err(format!("committing staged save into {}", dest_dir.display()), err))
        }
    }
}

/// Imports save files from `source` into `dest_dir`, backing up any existing
/// save files into `backups_root` first.
///
/// - Refuses to write when `is_playing` is `true` ([`SaveTransferError::BlockedDuringPlay`]).
/// - Stages all incoming files into a sibling temporary folder before touching `dest_dir`.
/// - Checks `cancel` throughout staging and backup creation.
/// - Rolls back automatically if commit fails so the previous save remains intact.
pub fn import_saves(
    source: &SaveSource,
    dest_dir: &Path,
    backups_root: &Path,
    is_playing: bool,
    cancel: Option<&AtomicBool>,
) -> Result<ImportReport, SaveTransferError> {
    import_saves_internal(source, dest_dir, backups_root, is_playing, cancel, FaultHooks::default())
}

fn import_saves_internal(
    source: &SaveSource,
    dest_dir: &Path,
    backups_root: &Path,
    is_playing: bool,
    cancel: Option<&AtomicBool>,
    hooks: FaultHooks,
) -> Result<ImportReport, SaveTransferError> {
    if is_playing {
        return Err(SaveTransferError::BlockedDuringPlay);
    }
    if is_cancelled(cancel) {
        return Err(SaveTransferError::Cancelled);
    }

    let entries = resolve_source(source)?;
    if let Some(parent) = dest_dir.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| io_err(format!("creating {}", parent.display()), e))?;
        }
    }

    let staging_dir = unique_sibling_path(dest_dir, "stage")?;
    let total_bytes = match stage_entries(&entries, &staging_dir, cancel, hooks) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = remove_if_exists(&staging_dir);
            return Err(err);
        }
    };

    if is_cancelled(cancel) {
        let _ = remove_if_exists(&staging_dir);
        return Err(SaveTransferError::Cancelled);
    }

    let existing_count = match count_existing_files(dest_dir) {
        Ok(count) => count,
        Err(err) => {
            let _ = remove_if_exists(&staging_dir);
            return Err(err);
        }
    };

    let backup_created = if existing_count > 0 {
        match create_timestamped_backup(dest_dir, backups_root, cancel) {
            Ok(path) => Some(path),
            Err(err) => {
                let _ = remove_if_exists(&staging_dir);
                return Err(err);
            }
        }
    } else {
        None
    };

    if is_cancelled(cancel) {
        let _ = remove_if_exists(&staging_dir);
        return Err(SaveTransferError::Cancelled);
    }

    if let Err(err) = commit_staged_dir(&staging_dir, dest_dir, hooks) {
        let _ = remove_if_exists(&staging_dir);
        return Err(err);
    }

    log::info!(
        "save_transfer: imported {} files ({} bytes) into {}",
        entries.len(),
        total_bytes,
        dest_dir.display()
    );

    Ok(ImportReport {
        destination: dest_dir.to_path_buf(),
        files_imported: entries.len(),
        total_bytes,
        backup_created,
    })
}

/// Exports a title's save directory byte-for-byte into `export_dir`.
pub fn export_saves(source_save_dir: &Path, export_dir: &Path) -> Result<ExportReport, SaveTransferError> {
    let source = SaveSource::Folder(source_save_dir.to_path_buf());
    let entries = resolve_source(&source)?;

    // Guard against exporting a save folder into itself or a subdirectory of itself.
    if let Ok(canon_src) = std::fs::canonicalize(source_save_dir) {
        if let Ok(canon_dst) = std::fs::canonicalize(export_dir) {
            if canon_dst == canon_src || canon_dst.starts_with(&canon_src) {
                return Err(SaveTransferError::MalformedSource("export folder cannot be inside the save folder".into()));
            }
        }
    }

    if !export_dir.exists() {
        if let Some(parent) = export_dir.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| io_err(format!("creating {}", parent.display()), e))?;
            }
        }
        let staging_dir = unique_sibling_path(export_dir, "export-stage")?;
        let total_bytes = match stage_entries(&entries, &staging_dir, None, FaultHooks::default()) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = remove_if_exists(&staging_dir);
                return Err(err);
            }
        };
        if let Err(e) = std::fs::rename(&staging_dir, export_dir) {
            let _ = remove_if_exists(&staging_dir);
            return Err(io_err(format!("finalizing export {}", export_dir.display()), e));
        }
        return Ok(ExportReport {
            source: source_save_dir.to_path_buf(),
            destination: export_dir.to_path_buf(),
            files_exported: entries.len(),
            total_bytes,
        });
    }

    let meta = std::fs::symlink_metadata(export_dir).map_err(|e| io_err(format!("inspecting {}", export_dir.display()), e))?;
    if !meta.is_dir() {
        return Err(SaveTransferError::MalformedSource(format!("export destination is not a folder: {}", export_dir.display())));
    }

    // Export into an existing directory using per-file temp write + rename so
    // unrelated files in that directory are preserved and each file is atomic.
    let mut total_bytes = 0u64;
    for entry in &entries {
        let final_path = export_dir.join(&entry.relative_path);
        if let Some(parent) = final_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| io_err(format!("creating {}", parent.display()), e))?;
        }
        let tmp_file = unique_sibling_path(&final_path, "export-tmp")?;
        let written = match write_payload_chunked(&entry.payload, &tmp_file, None) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = remove_if_exists(&tmp_file);
                return Err(err);
            }
        };
        // On Windows, `rename` fails if destination exists; remove destination first.
        if final_path.exists() {
            remove_if_exists(&final_path)?;
        }
        if let Err(e) = std::fs::rename(&tmp_file, &final_path) {
            let _ = remove_if_exists(&tmp_file);
            return Err(io_err(format!("finalizing {}", final_path.display()), e));
        }
        total_bytes = total_bytes.saturating_add(written);
    }

    Ok(ExportReport {
        source: source_save_dir.to_path_buf(),
        destination: export_dir.to_path_buf(),
        files_exported: entries.len(),
        total_bytes,
    })
}

/// Lists available timestamped backups under `backups_root`, newest first.
pub fn list_backups(backups_root: &Path) -> Result<Vec<BackupInfo>, SaveTransferError> {
    if !backups_root.exists() {
        return Ok(Vec::new());
    }
    let meta = std::fs::symlink_metadata(backups_root).map_err(|e| io_err(format!("inspecting {}", backups_root.display()), e))?;
    if !meta.is_dir() {
        return Err(SaveTransferError::InvalidBackup(format!("backups root is not a folder: {}", backups_root.display())));
    }

    let mut backups = Vec::new();
    for entry in std::fs::read_dir(backups_root).map_err(|e| io_err(format!("reading {}", backups_root.display()), e))? {
        let entry = entry.map_err(|e| io_err(format!("reading entry in {}", backups_root.display()), e))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let entry_meta = std::fs::symlink_metadata(&path).map_err(|e| io_err(format!("inspecting {}", path.display()), e))?;
        if !entry_meta.is_dir() || entry_meta.file_type().is_symlink() {
            continue;
        }

        let source = SaveSource::Folder(path.clone());
        let Ok(files) = resolve_source(&source) else {
            continue;
        };
        let total_bytes = files.iter().map(|f| f.size).sum();
        let modified_unix_secs = entry_meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|dur| dur.as_secs());

        backups.push(BackupInfo {
            name,
            path,
            file_count: files.len(),
            total_bytes,
            modified_unix_secs,
        });
    }

    // Timestamped names (`YYYYMMDD-HHMMSS[-N]`) sort newest-first in reverse order.
    backups.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(backups)
}

/// Restores a backup folder into `dest_dir`, keeping `backup_dir` intact.
///
/// Refuses to write when `is_playing` is `true` ([`SaveTransferError::BlockedDuringPlay`]).
pub fn restore_backup(backup_dir: &Path, dest_dir: &Path, is_playing: bool) -> Result<RestoreReport, SaveTransferError> {
    if is_playing {
        return Err(SaveTransferError::BlockedDuringPlay);
    }
    if !backup_dir.is_dir() {
        return Err(SaveTransferError::InvalidBackup(format!("backup folder not found: {}", backup_dir.display())));
    }

    let source = SaveSource::Folder(backup_dir.to_path_buf());
    let entries = resolve_source(&source).map_err(|err| SaveTransferError::InvalidBackup(err.to_string()))?;

    if let Some(parent) = dest_dir.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| io_err(format!("creating {}", parent.display()), e))?;
        }
    }

    let staging_dir = unique_sibling_path(dest_dir, "restore-stage")?;
    let total_bytes = match stage_entries(&entries, &staging_dir, None, FaultHooks::default()) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = remove_if_exists(&staging_dir);
            return Err(err);
        }
    };

    if let Err(err) = commit_staged_dir(&staging_dir, dest_dir, FaultHooks::default()) {
        let _ = remove_if_exists(&staging_dir);
        return Err(err);
    }

    log::info!(
        "save_transfer: restored {} files ({} bytes) from {} into {}",
        entries.len(),
        total_bytes,
        backup_dir.display(),
        dest_dir.display()
    );

    Ok(RestoreReport {
        backup: backup_dir.to_path_buf(),
        destination: dest_dir.to_path_buf(),
        files_restored: entries.len(),
        total_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIU_USA: u64 = 0x0004_0000_0003_0100;

    fn scratch(name: &str) -> PathBuf {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("uprisinghack-save-transfer-{name}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_bytes(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn synthetic_slot_bytes(seed: u8, len: usize) -> Vec<u8> {
        (0..len).map(|i| seed.wrapping_add((i.wrapping_mul(31) ^ (i >> 3)) as u8)).collect()
    }

    #[test]
    fn save_dir_matches_host_archive_runtime_path() {
        let data_dir = Path::new("/tmp/uprisinghack-data");
        let resolved = save_dir(data_dir, KIU_USA);
        assert_eq!(resolved, data_dir.join("user").join("savedata").join("0004000000030100"));

        // Verify parity with zakuro_core::services::host_archive::HostArchive::save_data
        let expected_via_core = zakuro_core::services::host_archive::HostArchive::save_data(&data_dir.join("user"), KIU_USA)
            .resolve("")
            .unwrap();
        assert_eq!(resolved, expected_via_core);
    }

    #[test]
    fn byte_for_byte_round_trip_of_multi_slot_saves() {
        let root = scratch("roundtrip");
        let data_a = root.join("data_a");
        let data_b = root.join("data_b");
        let save_a = save_dir(&data_a, KIU_USA);
        let save_b = save_dir(&data_b, KIU_USA);
        let backups_b = backups_dir(&data_b, KIU_USA);
        let export_folder = root.join("exported");

        let slot1 = synthetic_slot_bytes(0x11, 128 * 1024 + 37);
        let slot2 = synthetic_slot_bytes(0x22, 64 * 1024 + 19);
        let slot3 = synthetic_slot_bytes(0x33, 4096);
        let meta = synthetic_slot_bytes(0x44, 512);

        write_bytes(&save_a.join("01.sav"), &slot1);
        write_bytes(&save_a.join("02.sav"), &slot2);
        write_bytes(&save_a.join("03.sav"), &slot3);
        write_bytes(&save_a.join("nested/system.dat"), &meta);

        let export = export_saves(&save_a, &export_folder).unwrap();
        assert_eq!(export.files_exported, 4);
        assert_eq!(export.total_bytes, (slot1.len() + slot2.len() + slot3.len() + meta.len()) as u64);

        let import = import_saves(&SaveSource::folder(&export_folder), &save_b, &backups_b, false, None).unwrap();
        assert_eq!(import.files_imported, 4);
        assert_eq!(import.total_bytes, export.total_bytes);
        assert!(import.backup_created.is_none());

        assert_eq!(std::fs::read(save_b.join("01.sav")).unwrap(), slot1);
        assert_eq!(std::fs::read(save_b.join("02.sav")).unwrap(), slot2);
        assert_eq!(std::fs::read(save_b.join("03.sav")).unwrap(), slot3);
        assert_eq!(std::fs::read(save_b.join("nested/system.dat")).unwrap(), meta);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn preview_reports_destination_sizes_and_conflicts() {
        let root = scratch("preview");
        let dest = save_dir(&root.join("data"), KIU_USA);
        let incoming = root.join("incoming");

        write_bytes(&dest.join("01.sav"), &[1u8; 100]);
        write_bytes(&dest.join("03.sav"), &[3u8; 300]);

        write_bytes(&incoming.join("01.sav"), &[9u8; 250]);
        write_bytes(&incoming.join("02.sav"), &[8u8; 400]);

        let preview = preview_import(&SaveSource::folder(&incoming), &dest).unwrap();
        assert_eq!(preview.destination, dest);
        assert_eq!(preview.total_bytes, 650);
        assert_eq!(preview.existing_file_count, 2);
        assert!(preview.will_backup_existing);
        assert_eq!(preview.conflicts, vec![PathBuf::from("01.sav")]);
        assert_eq!(preview.files.len(), 2);

        assert_eq!(preview.files[0].relative_path, PathBuf::from("01.sav"));
        assert_eq!(preview.files[0].size, 250);
        assert!(preview.files[0].conflicts);
        assert_eq!(preview.files[0].existing_size, Some(100));

        assert_eq!(preview.files[1].relative_path, PathBuf::from("02.sav"));
        assert_eq!(preview.files[1].size, 400);
        assert!(!preview.files[1].conflicts);
        assert_eq!(preview.files[1].existing_size, None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn individual_files_and_in_memory_entries_sources_work() {
        let root = scratch("sources");
        let dest = save_dir(&root.join("data"), KIU_USA);
        let backups = backups_dir(&root.join("data"), KIU_USA);
        let loose_dir = root.join("loose");
        let f1 = loose_dir.join("01.sav");
        let f2 = loose_dir.join("02.sav");
        write_bytes(&f1, b"slot-one");
        write_bytes(&f2, b"slot-two");

        let report = import_saves(&SaveSource::files([f1, f2]), &dest, &backups, false, None).unwrap();
        assert_eq!(report.files_imported, 2);
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"slot-one");
        assert_eq!(std::fs::read(dest.join("02.sav")).unwrap(), b"slot-two");

        // Now import from SaveSource::Entries (the hook ZIP archives from 02 will use).
        let archive_entries = SaveSource::entries([
            SaveEntryData { relative_path: PathBuf::from("01.sav"), data: b"from-zip-1".to_vec() },
            SaveEntryData { relative_path: PathBuf::from("sub/03.sav"), data: b"from-zip-3".to_vec() },
        ]);
        let report2 = import_saves(&archive_entries, &dest, &backups, false, None).unwrap();
        assert_eq!(report2.files_imported, 2);
        assert!(report2.backup_created.is_some());
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"from-zip-1");
        assert_eq!(std::fs::read(dest.join("sub/03.sav")).unwrap(), b"from-zip-3");
        assert!(!dest.join("02.sav").exists(), "old save directory was replaced cleanly");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backup_created_before_replacement_and_restore_recovers_original() {
        let root = scratch("backup-restore");
        let data = root.join("data");
        let dest = save_dir(&data, KIU_USA);
        let backups = backups_dir(&data, KIU_USA);

        let orig_1 = synthetic_slot_bytes(0xAA, 2048);
        let orig_2 = synthetic_slot_bytes(0xBB, 1024);
        write_bytes(&dest.join("01.sav"), &orig_1);
        write_bytes(&dest.join("02.sav"), &orig_2);

        let incoming = SaveSource::entries([SaveEntryData { relative_path: PathBuf::from("01.sav"), data: b"new-save".to_vec() }]);
        let report = import_saves(&incoming, &dest, &backups, false, None).unwrap();
        let backup_path = report.backup_created.expect("existing save must be backed up");
        assert!(backup_path.is_dir());
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"new-save");
        assert!(!dest.join("02.sav").exists());

        let listed = list_backups(&backups).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, backup_path);
        assert_eq!(listed[0].file_count, 2);
        assert_eq!(listed[0].total_bytes, (orig_1.len() + orig_2.len()) as u64);

        let restored = restore_backup(&listed[0].path, &dest, false).unwrap();
        assert_eq!(restored.files_restored, 2);
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), orig_1);
        assert_eq!(std::fs::read(dest.join("02.sav")).unwrap(), orig_2);
        // Backup remains intact after restore.
        assert_eq!(std::fs::read(backup_path.join("01.sav")).unwrap(), orig_1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn writes_are_blocked_during_play() {
        let root = scratch("blocked-play");
        let data = root.join("data");
        let dest = save_dir(&data, KIU_USA);
        let backups = backups_dir(&data, KIU_USA);
        write_bytes(&dest.join("01.sav"), b"live-save");

        let incoming = SaveSource::entries([SaveEntryData { relative_path: PathBuf::from("01.sav"), data: b"overwrite".to_vec() }]);
        assert_eq!(
            import_saves(&incoming, &dest, &backups, true, None),
            Err(SaveTransferError::BlockedDuringPlay)
        );
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"live-save");
        assert!(list_backups(&backups).unwrap().is_empty());

        let fake_backup = root.join("backup");
        write_bytes(&fake_backup.join("01.sav"), b"older-save");
        assert_eq!(
            restore_backup(&fake_backup, &dest, true),
            Err(SaveTransferError::BlockedDuringPlay)
        );
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"live-save");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cancellation_leaves_previous_save_intact() {
        let root = scratch("cancel");
        let data = root.join("data");
        let dest = save_dir(&data, KIU_USA);
        let backups = backups_dir(&data, KIU_USA);
        write_bytes(&dest.join("01.sav"), b"precious-save");

        let incoming = SaveSource::entries([
            SaveEntryData { relative_path: PathBuf::from("01.sav"), data: synthetic_slot_bytes(1, 200_000) },
            SaveEntryData { relative_path: PathBuf::from("02.sav"), data: synthetic_slot_bytes(2, 200_000) },
        ]);
        let cancel = AtomicBool::new(true);
        assert_eq!(
            import_saves(&incoming, &dest, &backups, false, Some(&cancel)),
            Err(SaveTransferError::Cancelled)
        );
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"precious-save");
        assert!(!dest.join("02.sav").exists());

        // No leftover staging directories beside dest.
        let leftovers: Vec<_> = std::fs::read_dir(dest.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".stage-"))
            .collect();
        assert!(leftovers.is_empty(), "staging folder should be cleaned up on cancel");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn malformed_sources_and_path_traversal_are_rejected() {
        let root = scratch("malformed");
        let dest = save_dir(&root.join("data"), KIU_USA);
        let backups = backups_dir(&root.join("data"), KIU_USA);
        write_bytes(&dest.join("01.sav"), b"safe");

        // Empty folder
        let empty_dir = root.join("empty");
        std::fs::create_dir_all(&empty_dir).unwrap();
        assert_eq!(preview_import(&SaveSource::folder(&empty_dir), &dest), Err(SaveTransferError::EmptySource));

        // Missing folder
        assert!(matches!(
            preview_import(&SaveSource::folder(root.join("does-not-exist")), &dest),
            Err(SaveTransferError::SourceNotFound(_))
        ));

        // Path traversal via `..`
        let traversal = SaveSource::entries([SaveEntryData { relative_path: PathBuf::from("../escape.sav"), data: b"bad".to_vec() }]);
        assert!(matches!(preview_import(&traversal, &dest), Err(SaveTransferError::MalformedSource(_))));
        assert!(matches!(import_saves(&traversal, &dest, &backups, false, None), Err(SaveTransferError::MalformedSource(_))));

        // Windows-style backslash traversal
        let win_traversal = SaveSource::entries([SaveEntryData { relative_path: PathBuf::from("sub\\..\\..\\escape.sav"), data: b"bad".to_vec() }]);
        assert!(matches!(preview_import(&win_traversal, &dest), Err(SaveTransferError::MalformedSource(_))));

        // Absolute path
        let abs = SaveSource::entries([SaveEntryData { relative_path: PathBuf::from("/etc/passwd"), data: b"bad".to_vec() }]);
        assert!(matches!(preview_import(&abs, &dest), Err(SaveTransferError::MalformedSource(_))));

        // Duplicate target names (case-insensitive)
        let dup = SaveSource::entries([
            SaveEntryData { relative_path: PathBuf::from("01.sav"), data: b"a".to_vec() },
            SaveEntryData { relative_path: PathBuf::from("01.SAV"), data: b"b".to_vec() },
        ]);
        assert!(matches!(preview_import(&dup, &dest), Err(SaveTransferError::MalformedSource(_))));

        // Original save remained untouched after all rejected imports.
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"safe");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn simulated_interrupted_writes_rollback_cleanly() {
        let root = scratch("interrupted");
        let data = root.join("data");
        let dest = save_dir(&data, KIU_USA);
        let backups = backups_dir(&data, KIU_USA);
        write_bytes(&dest.join("01.sav"), b"original-slot-1");
        write_bytes(&dest.join("02.sav"), b"original-slot-2");

        let incoming = SaveSource::entries([
            SaveEntryData { relative_path: PathBuf::from("01.sav"), data: b"partial-1".to_vec() },
            SaveEntryData { relative_path: PathBuf::from("02.sav"), data: b"partial-2".to_vec() },
        ]);

        // 1. Simulate interruption mid-staging (after file 0, before file 1).
        let err1 = import_saves_internal(
            &incoming,
            &dest,
            &backups,
            false,
            None,
            FaultHooks { fail_after_staging_files: Some(1), fail_on_commit_rename: false },
        );
        assert!(matches!(err1, Err(SaveTransferError::Io { .. })));
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"original-slot-1");
        assert_eq!(std::fs::read(dest.join("02.sav")).unwrap(), b"original-slot-2");

        // 2. Simulate interruption during final commit rename -> automatic rollback + backup recoverable.
        let err2 = import_saves_internal(
            &incoming,
            &dest,
            &backups,
            false,
            None,
            FaultHooks { fail_after_staging_files: None, fail_on_commit_rename: true },
        );
        assert!(matches!(err2, Err(SaveTransferError::Io { .. })));
        assert_eq!(std::fs::read(dest.join("01.sav")).unwrap(), b"original-slot-1");
        assert_eq!(std::fs::read(dest.join("02.sav")).unwrap(), b"original-slot-2");

        // Backup created before commit is also listed and recoverable.
        let backups_list = list_backups(&backups).unwrap();
        assert_eq!(backups_list.len(), 1);
        assert_eq!(backups_list[0].file_count, 2);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn export_into_existing_dir_preserves_unrelated_files_and_rejects_self() {
        let root = scratch("export-existing");
        let save = save_dir(&root.join("data"), KIU_USA);
        let export_dir = root.join("existing-export");
        write_bytes(&save.join("01.sav"), b"save-data-1");
        write_bytes(&export_dir.join("unrelated.txt"), b"keep-me");

        let report = export_saves(&save, &export_dir).unwrap();
        assert_eq!(report.files_exported, 1);
        assert_eq!(std::fs::read(export_dir.join("01.sav")).unwrap(), b"save-data-1");
        assert_eq!(std::fs::read(export_dir.join("unrelated.txt")).unwrap(), b"keep-me");

        // Exporting into the save folder itself or a child of it is rejected.
        assert!(matches!(export_saves(&save, &save), Err(SaveTransferError::MalformedSource(_))));
        let nested = save.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        assert!(matches!(export_saves(&save, &nested), Err(SaveTransferError::MalformedSource(_))));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn utc_timestamp_formatting_is_correct() {
        assert_eq!(format_utc_timestamp(0), "19700101-000000");
        assert_eq!(format_utc_timestamp(1_700_000_000), "20231114-221320");
    }
}
