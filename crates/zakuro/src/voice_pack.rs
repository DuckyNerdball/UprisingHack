//! Optional local voice packs layered over RomFS without touching source
//! files, saves, text language, or user Mod folders.
//!
//! Voice packs are stored under `<data_dir>/voice_packs/<name>/romfs/...` so
//! Portable Mode and the Move Data Window keep them inside `UserData` alongside
//! saves and Mods, while staying isolated from `<data_dir>/mods/`.
//!
//! Supported titles are the USA (`0004000000030100`) and European
//! (`0004000000030200`) builds. The standalone Undub build
//! (`0004000000854200`) is explicitly detected and its boot path is preserved
//! untouched (no-op overlay with an explanatory note unless explicitly
//! overridden).
//!
//! The Japanese voices of the player's own dump are a choice too. They aren't
//! a pack: `crate::language_pack` imports them with that dump's text.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zakuro_core::aim_mouse::{EUR_PROGRAM_ID, JPN_PROGRAM_ID, PROGRAM_ID as USA_PROGRAM_ID, UNDUB_PROGRAM_ID};

use crate::archive::{self, ArchiveEntry, ArchiveError, ExtractLimits};

/// Folder name inside `data_dir` that holds installed voice packs.
pub const VOICE_PACKS_DIR: &str = "voice_packs";

/// Recognized 3DS / Nintendo voice audio file extensions (lowercase, without dot).
const VOICE_AUDIO_EXTS: [&str; 10] = [
    "bcstm", "bcwav", "bcsar", "bfstm", "bfwav", "dsp", "brstm", "bwav", "bcseq", "bcgrp",
];

/// Streaming voice extensions (lowercase, without dot).
const STREAM_AUDIO_EXTS: [&str; 3] = ["bcstm", "bfstm", "brstm"];

/// Patch suffixes used inside a Mod's `romfs_ext/` folder.
const ROMFS_EXT_SUFFIXES: [&str; 3] = [".ips", ".bps", ".stub"];

/// Reserved Windows device names that cannot be used as pack folder names.
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Player's `Voice language` choice stored in `settings.toml`.
///
/// Serializes as `"original"` for [`VoiceSelection::Original`],
/// `"imported:japanese"` for [`VoiceSelection::Japanese`] (no pack can have a
/// `:` in its name) or the pack name string for [`VoiceSelection::Pack`],
/// keeping `settings.toml` flat and human-readable.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum VoiceSelection {
    /// Use the game's built-in voice tracks (no voice overlay).
    #[default]
    Original,
    /// The voices of an imported Japanese dump (`language_pack::voices`).
    Japanese,
    /// Layer an installed voice pack from `<data_dir>/voice_packs/<name>/romfs/`.
    Pack(String),
}

const JAPANESE: &str = "imported:japanese";

/// Alias matching the `Voice language` Control terminology.
pub type VoiceLanguage = VoiceSelection;

impl VoiceSelection {
    /// Returns `true` when the built-in original voices are selected.
    pub fn is_original(&self) -> bool {
        matches!(self, Self::Original)
    }

    /// Returns the selected pack name, or `None` for a selection that isn't a pack.
    pub fn pack_name(&self) -> Option<&str> {
        match self {
            Self::Original | Self::Japanese => None,
            Self::Pack(name) => Some(name.as_str()),
        }
    }

    /// What the title's own voices are called on that Control: the language
    /// they speak when it is known.
    pub fn own_name(program_id: Option<u64>) -> &'static str {
        match program_id {
            Some(USA_PROGRAM_ID | EUR_PROGRAM_ID) => "English",
            Some(id) if id == zakuro_core::aim_mouse::JPN_PROGRAM_ID => "Japanese",
            _ => "Original",
        }
    }

    /// Display label for the `Voice language` Control on the Settings Window.
    pub fn label(&self) -> &str {
        match self {
            Self::Original => "Original",
            Self::Japanese => "Japanese",
            Self::Pack(name) => name.as_str(),
        }
    }
}

impl Serialize for VoiceSelection {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Original => serializer.serialize_str("original"),
            Self::Japanese => serializer.serialize_str(JAPANESE),
            Self::Pack(name) => serializer.serialize_str(name),
        }
    }
}

impl<'de> Deserialize<'de> for VoiceSelection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("original") {
            Ok(Self::Original)
        } else if trimmed == JAPANESE {
            Ok(Self::Japanese)
        } else {
            Ok(Self::Pack(trimmed.to_owned()))
        }
    }
}

/// Supported retail regions for voice pack overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportedRegion {
    /// USA cartridge (`0004000000030100`).
    Usa,
    /// European cartridge (`0004000000030200`).
    Eur,
}

impl SupportedRegion {
    pub fn name(self) -> &'static str {
        match self {
            Self::Usa => "USA",
            Self::Eur => "European",
        }
    }
}

/// How the active title interacts with voice packs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleVoiceSupport {
    /// Standard USA or European build; voice pack overlays are supported.
    Supported(SupportedRegion),
    /// Standalone Undub build (`0004000000854200`); boot path preserved untouched.
    AlreadyUndub,
    /// Japanese build (`0004000000030000`); already uses Japanese voices natively.
    JapaneseOriginal,
    /// Any other title ID.
    UnsupportedTitle(u64),
}

impl TitleVoiceSupport {
    /// Classify a title ID's voice pack support.
    pub fn of(program_id: u64) -> Self {
        match program_id {
            USA_PROGRAM_ID => Self::Supported(SupportedRegion::Usa),
            EUR_PROGRAM_ID => Self::Supported(SupportedRegion::Eur),
            UNDUB_PROGRAM_ID => Self::AlreadyUndub,
            JPN_PROGRAM_ID => Self::JapaneseOriginal,
            other => Self::UnsupportedTitle(other),
        }
    }

    /// True if this title is one of the primary supported voice-pack targets (USA or EUR).
    pub fn is_supported(self) -> bool {
        matches!(self, Self::Supported(_))
    }

    /// True if this title is the standalone Undub build (`0004000000854200`).
    pub fn is_undub(self) -> bool {
        matches!(self, Self::AlreadyUndub)
    }

    /// Optional explanatory note for the Settings Window.
    pub fn note(self) -> Option<&'static str> {
        match self {
            Self::Supported(_) => None,
            Self::AlreadyUndub => Some(
                "This title is already the Undub build (0004000000854200); its built-in voice tracks and boot path are preserved.",
            ),
            Self::JapaneseOriginal => Some(
                "This title is the Japanese build (0004000000030000) and already uses Japanese voices natively.",
            ),
            Self::UnsupportedTitle(_) => Some(
                "Voice packs are designed for Kid Icarus: Uprising (USA or European).",
            ),
        }
    }
}

/// Non-fatal warnings detected while inspecting a candidate voice pack archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoicePackWarning {
    /// Audio files were found, but not under a standard `romfs/sound/` or `sound/` folder.
    NonStandardLayout,
    /// No streaming voice files (`.bcstm`, `.bfstm`, `.brstm`) were found under `sound/stream/`.
    NoStreamFilesDetected,
    /// Non-audio files were present inside the extracted RomFS subtree.
    ContainsNonAudioFiles { count: usize },
}

impl fmt::Display for VoicePackWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonStandardLayout => write!(
                f,
                "archive did not use a standard romfs/sound/ or sound/ layout; files will be placed under romfs/sound/"
            ),
            Self::NoStreamFilesDetected => write!(
                f,
                "no streaming voice files (.bcstm/.bfstm) were detected; verify this pack replaces voice audio"
            ),
            Self::ContainsNonAudioFiles { count } => write!(
                f,
                "archive also contains {count} non-audio file(s) inside the RomFS subtree"
            ),
        }
    }
}

/// Preview produced by [`inspect_archive`] before installing a voice pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePackPreview {
    /// Original source folder or ZIP archive path.
    pub source: PathBuf,
    /// Suggested pack name derived from the archive/folder name.
    pub suggested_name: String,
    /// Wrapper directory prefix inside `source` stripped during extraction.
    pub strip_prefix: PathBuf,
    /// Subpath inside `<pack>/romfs/` where stripped entries will be extracted
    /// (`""` for standard `romfs/sound/...` or `sound/...` layouts).
    pub romfs_target_subpath: PathBuf,
    /// Total number of non-junk files that will be extracted.
    pub file_count: usize,
    /// Number of recognized voice audio files that will be extracted.
    pub audio_file_count: usize,
    /// Total uncompressed bytes of extracted files.
    pub total_bytes: u64,
    /// Normalized RomFS-relative paths of all detected voice audio files (e.g. `sound/stream/vo_01.bcstm`).
    pub sound_paths: Vec<String>,
    /// Subset of `sound_paths` that are streaming audio files or under a `stream/` directory.
    pub stream_paths: Vec<String>,
    /// Non-fatal layout or content warnings to display before installation.
    pub warnings: Vec<VoicePackWarning>,
}

/// Metadata for an installed voice pack under `<data_dir>/voice_packs/<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePackInfo {
    /// Pack folder name (also used in [`VoiceSelection::Pack`]).
    pub name: String,
    /// Pack root directory (`<data_dir>/voice_packs/<name>`).
    pub dir: PathBuf,
    /// RomFS overlay directory (`<data_dir>/voice_packs/<name>/romfs`).
    pub romfs_dir: PathBuf,
    /// Total file count inside `romfs_dir`.
    pub file_count: usize,
    /// Count of recognized voice audio files inside `romfs_dir`.
    pub audio_file_count: usize,
    /// Total bytes of all files inside `romfs_dir`.
    pub total_bytes: u64,
}

/// Overlap between a selected voice pack and one or more enabled Mods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceModConflict {
    /// RomFS-relative path (forward-slash separated, e.g. `sound/stream/vo_01.bcstm`).
    pub path: String,
    /// Enabled Mod names that also replace or patch this path, top of Load Order first.
    pub mods: Vec<String>,
}

/// Result of resolving the active [`VoiceSelection`] for a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedVoiceOverlay {
    /// Active title's voice pack support classification.
    pub title_support: TitleVoiceSupport,
    /// Pack root directory (`<data_dir>/voice_packs/<name>`) suitable for
    /// `Layered::stack_with_edit` (which looks for `<dir>/romfs`), or `None`
    /// when no overlay applies.
    pub pack_dir: Option<PathBuf>,
    /// RomFS overlay directory (`<data_dir>/voice_packs/<name>/romfs`), or
    /// `None` for [`VoiceSelection::Original`], a missing pack, or a preserved
    /// Undub build.
    pub overlay_dir: Option<PathBuf>,
    /// The folder of the imported Japanese voices, when they are selected and
    /// the title takes them.
    pub japanese_dir: Option<PathBuf>,
    /// True when the selected pack name does not exist in `<data_dir>/voice_packs/`.
    pub missing_pack: bool,
    /// True when the standalone Undub build (`0004000000854200`) was detected
    /// and its boot path was preserved with a no-op overlay.
    pub undub_preserved: bool,
    /// Optional status note for the Settings Window or log.
    pub note: Option<String>,
    /// Conflicts between the active voice pack's RomFS files and enabled Mods.
    pub mod_conflicts: Vec<VoiceModConflict>,
    /// True because RomFS overlays are applied at boot; changing voice language
    /// while a game is running requires restarting the game.
    pub requires_restart: bool,
}

/// Errors returned by voice pack inspection, installation, and removal.
#[derive(Debug)]
pub enum VoicePackError {
    /// Underlying archive/folder validation or extraction error.
    Archive(ArchiveError),
    /// Archive was empty or contained no recognized voice audio files.
    MissingAudioStreams,
    /// Pack name is empty, reserved (`original`), or contains illegal characters.
    InvalidName(String),
    /// A voice pack with this name already exists and `replace` was `false`.
    AlreadyExists(String),
    /// No installed voice pack with this name was found.
    NotFound(String),
    /// Filesystem I/O error.
    Io(io::Error),
}

impl fmt::Display for VoicePackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Archive(err) => write!(f, "{err}"),
            Self::MissingAudioStreams => write!(
                f,
                "no recognized voice audio files (.bcstm, .bcwav, .bcsar, .bfstm, .bfwav, .dsp) were found in the selected archive"
            ),
            Self::InvalidName(name) => write!(f, "\"{name}\" is not a valid voice pack name"),
            Self::AlreadyExists(name) => write!(f, "a voice pack named \"{name}\" already exists"),
            Self::NotFound(name) => write!(f, "voice pack \"{name}\" was not found"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for VoicePackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Archive(err) => Some(err),
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ArchiveError> for VoicePackError {
    fn from(err: ArchiveError) -> Self {
        Self::Archive(err)
    }
}

impl From<io::Error> for VoicePackError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Returns `<data_dir>/voice_packs`.
pub fn voice_packs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(VOICE_PACKS_DIR)
}

/// Returns `<data_dir>/voice_packs/<name>`.
pub fn pack_dir(data_dir: &Path, name: &str) -> PathBuf {
    voice_packs_dir(data_dir).join(name)
}

/// Returns `<data_dir>/voice_packs/<name>/romfs`.
pub fn pack_romfs_dir(data_dir: &Path, name: &str) -> PathBuf {
    pack_dir(data_dir, name).join("romfs")
}

/// Returns `true` if changing from `current` to `next` while `game_running`
/// requires restarting the game so RomFS can be remounted.
pub fn selection_change_requires_restart(
    current: &VoiceSelection,
    next: &VoiceSelection,
    game_running: bool,
) -> bool {
    game_running && current != next
}

/// Validate a voice pack folder name.
pub fn validate_pack_name(name: &str) -> Result<(), VoicePackError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed != name
        || trimmed.eq_ignore_ascii_case("original")
        || trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.len() > 120
        || trimmed.contains(['/', '\\', ':', '\0', '*', '?', '"', '<', '>', '|'])
    {
        return Err(VoicePackError::InvalidName(name.to_owned()));
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    if WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(stem))
    {
        return Err(VoicePackError::InvalidName(name.to_owned()));
    }
    Ok(())
}

/// Derive a clean default pack name from a source folder or ZIP filename.
pub fn suggest_pack_name(source: &Path) -> String {
    let raw = source
        .file_stem()
        .or_else(|| source.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '\0' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_owned();
    if validate_pack_name(&cleaned).is_ok() {
        cleaned
    } else {
        "Voice Pack".to_owned()
    }
}

/// Inspect a local folder or ZIP archive for user-supplied voice audio files
/// without extracting anything to disk.
pub fn inspect_archive(source: &Path) -> Result<VoicePackPreview, VoicePackError> {
    inspect_archive_with_limits(source, &ExtractLimits::default())
}

/// Same as [`inspect_archive`], with caller-supplied [`ExtractLimits`].
pub fn inspect_archive_with_limits(
    source: &Path,
    limits: &ExtractLimits,
) -> Result<VoicePackPreview, VoicePackError> {
    let entries = archive::inspect(source, limits)?;
    let files: Vec<&ArchiveEntry> = entries
        .iter()
        .filter(|e| !e.is_dir && !is_junk_path(&e.rel_path))
        .collect();

    let audio_entries: Vec<&ArchiveEntry> = files
        .iter()
        .copied()
        .filter(|e| is_voice_audio_path(&e.rel_path))
        .collect();

    if audio_entries.is_empty() {
        return Err(VoicePackError::MissingAudioStreams);
    }

    let (strip_prefix, romfs_target_subpath, has_standard_sound_layout) =
        detect_layout(&audio_entries);

    let mut file_count = 0usize;
    let mut audio_file_count = 0usize;
    let mut non_audio_file_count = 0usize;
    let mut total_bytes = 0u64;
    let mut sound_paths = Vec::new();
    let mut stream_paths = Vec::new();

    for entry in files {
        let Some(rel_after_strip) = strip_prefix_components(&entry.rel_path, &strip_prefix) else {
            continue;
        };
        if rel_after_strip.as_os_str().is_empty() {
            continue;
        }
        let romfs_rel = if romfs_target_subpath.as_os_str().is_empty() {
            rel_after_strip
        } else {
            romfs_target_subpath.join(rel_after_strip)
        };
        let norm = normalize_rel_path(&romfs_rel);
        file_count += 1;
        total_bytes = total_bytes.saturating_add(entry.size);

        if is_voice_audio_path(&romfs_rel) {
            audio_file_count += 1;
            if is_stream_audio_path(&entry.rel_path) {
                stream_paths.push(norm.clone());
            }
            sound_paths.push(norm);
        } else {
            non_audio_file_count += 1;
        }
    }

    if audio_file_count == 0 {
        return Err(VoicePackError::MissingAudioStreams);
    }

    sound_paths.sort_by_key(|p| p.to_lowercase());
    stream_paths.sort_by_key(|p| p.to_lowercase());

    let mut warnings = Vec::new();
    if !has_standard_sound_layout {
        warnings.push(VoicePackWarning::NonStandardLayout);
    }
    if stream_paths.is_empty() {
        warnings.push(VoicePackWarning::NoStreamFilesDetected);
    }
    if non_audio_file_count > 0 {
        warnings.push(VoicePackWarning::ContainsNonAudioFiles {
            count: non_audio_file_count,
        });
    }

    Ok(VoicePackPreview {
        source: source.to_path_buf(),
        suggested_name: suggest_pack_name(source),
        strip_prefix,
        romfs_target_subpath,
        file_count,
        audio_file_count,
        total_bytes,
        sound_paths,
        stream_paths,
        warnings,
    })
}

/// Atomically install a voice pack from a local folder or ZIP archive into
/// `<data_dir>/voice_packs/<name>/romfs/...`.
///
/// Uses [`crate::archive::extract_subpath_to`] into a sibling staging directory
/// and atomically swaps it into place. Never modifies `source`, user saves,
/// text language settings, or `<data_dir>/mods/`.
pub fn install_pack(
    source: &Path,
    data_dir: &Path,
    name: &str,
    replace: bool,
) -> Result<VoicePackInfo, VoicePackError> {
    install_pack_with_limits(source, data_dir, name, replace, &ExtractLimits::default())
}

/// Same as [`install_pack`], with caller-supplied [`ExtractLimits`].
pub fn install_pack_with_limits(
    source: &Path,
    data_dir: &Path,
    name: &str,
    replace: bool,
    limits: &ExtractLimits,
) -> Result<VoicePackInfo, VoicePackError> {
    validate_pack_name(name)?;
    let preview = inspect_archive_with_limits(source, limits)?;

    let root = voice_packs_dir(data_dir);
    fs::create_dir_all(&root)?;

    let existing_match = find_existing_pack_case_insensitive(&root, name)?;
    if let Some(existing) = &existing_match {
        if !replace {
            return Err(VoicePackError::AlreadyExists(existing.clone()));
        }
    }

    let stage_root = unique_temp_dir(&root, ".stage");
    fs::create_dir_all(&stage_root)?;

    let romfs_stage = stage_root.join("romfs");
    let extract_dest = if preview.romfs_target_subpath.as_os_str().is_empty() {
        romfs_stage.clone()
    } else {
        romfs_stage.join(&preview.romfs_target_subpath)
    };

    if let Err(err) =
        archive::extract_subpath_to(source, &preview.strip_prefix, &extract_dest, limits)
    {
        let _ = fs::remove_dir_all(&stage_root);
        return Err(VoicePackError::Archive(err));
    }

    // Remove any OS junk files that may have been inside the extracted subtree.
    let _ = prune_junk_entries(&romfs_stage);

    let target_name = existing_match.as_deref().unwrap_or(name);
    let target_dir = root.join(target_name);
    let mut backup_dir: Option<PathBuf> = None;

    if target_dir.exists() {
        let backup = unique_temp_dir(&root, ".backup");
        if let Err(err) = fs::rename(&target_dir, &backup) {
            let _ = fs::remove_dir_all(&stage_root);
            return Err(VoicePackError::Io(err));
        }
        backup_dir = Some(backup);
    }

    if let Err(err) = fs::rename(&stage_root, &target_dir) {
        let _ = fs::remove_dir_all(&stage_root);
        if let Some(backup) = backup_dir {
            let _ = fs::rename(&backup, &target_dir);
        }
        return Err(VoicePackError::Io(err));
    }

    if let Some(backup) = backup_dir {
        let _ = fs::remove_dir_all(&backup);
    }

    inspect_installed_pack(target_name, &target_dir)
}

/// List all installed voice packs under `<data_dir>/voice_packs/`, sorted by
/// lowercase name.
pub fn list_packs(data_dir: &Path) -> Vec<VoicePackInfo> {
    let root = voice_packs_dir(data_dir);
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };

    let mut packs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if !path.join("romfs").is_dir() {
            continue;
        }
        if let Ok(info) = inspect_installed_pack(&name, &path) {
            packs.push(info);
        }
    }

    packs.sort_by_key(|p| p.name.to_lowercase());
    packs
}

/// Remove an installed voice pack from `<data_dir>/voice_packs/<name>`.
pub fn remove_pack(data_dir: &Path, name: &str) -> Result<(), VoicePackError> {
    validate_pack_name(name)?;
    let target = pack_dir(data_dir, name);
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(VoicePackError::NotFound(name.to_owned()));
        }
        Err(err) => return Err(VoicePackError::Io(err)),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(VoicePackError::NotFound(name.to_owned()));
    }
    fs::remove_dir_all(&target)?;
    Ok(())
}

/// Resolve the active [`VoiceSelection`] for `program_id` into an optional
/// RomFS overlay directory and any conflicts with enabled Mods.
///
/// - Returns `overlay_dir: None` and `pack_dir: None` for
///   [`VoiceSelection::Original`] or when the selected pack is missing.
/// - For the standalone Undub build (`0004000000854200`), preserves its boot
///   path untouched (`overlay_dir: None`, `undub_preserved: true`) with a clear
///   note. Use [`resolve_overlay_with_options`] with `allow_on_undub = true` if
///   the user explicitly chooses to layer a pack over the Undub build.
/// - Detects overlapping RomFS paths against enabled `zakuro_core::mods` Mods.
pub fn resolve_overlay(
    data_dir: &Path,
    program_id: u64,
    selection: &VoiceSelection,
) -> ResolvedVoiceOverlay {
    resolve_overlay_with_options(data_dir, program_id, selection, false)
}

/// Same as [`resolve_overlay`], allowing explicit opt-in to layer a voice pack
/// even when the active title is the Undub build (`0004000000854200`).
pub fn resolve_overlay_with_options(
    data_dir: &Path,
    program_id: u64,
    selection: &VoiceSelection,
    allow_on_undub: bool,
) -> ResolvedVoiceOverlay {
    let title_support = TitleVoiceSupport::of(program_id);
    let base_note = title_support.note().map(str::to_owned);

    if *selection == VoiceSelection::Japanese && !title_support.is_undub() {
        let japanese_dir = crate::language_pack::voices(data_dir, program_id);
        let missing = japanese_dir.is_none();
        let note = match title_support {
            TitleVoiceSupport::Supported(SupportedRegion::Usa) if missing => Some("The Japanese voices aren't there; using original voices. Add them under Game, from a Japanese dump.".to_owned()),
            TitleVoiceSupport::Supported(SupportedRegion::Eur) => Some("The Japanese voices are for the USA game; using original voices.".to_owned()),
            _ => base_note,
        };
        return ResolvedVoiceOverlay {
            title_support,
            pack_dir: None,
            overlay_dir: None,
            japanese_dir,
            missing_pack: missing,
            undub_preserved: false,
            note,
            mod_conflicts: Vec::new(),
            requires_restart: true,
        };
    }

    let Some(pack_name) = selection.pack_name() else {
        return ResolvedVoiceOverlay {
            title_support,
            pack_dir: None,
            overlay_dir: None,
            japanese_dir: None,
            missing_pack: false,
            undub_preserved: title_support.is_undub(),
            note: base_note,
            mod_conflicts: Vec::new(),
            requires_restart: true,
        };
    };

    if title_support.is_undub() && !allow_on_undub {
        return ResolvedVoiceOverlay {
            title_support,
            pack_dir: None,
            overlay_dir: None,
            japanese_dir: None,
            missing_pack: false,
            undub_preserved: true,
            note: Some(
                "This title is already the Undub build (0004000000854200); its built-in voice tracks and boot path are preserved without applying an external voice pack."
                    .to_owned(),
            ),
            mod_conflicts: Vec::new(),
            requires_restart: true,
        };
    }

    if validate_pack_name(pack_name).is_err() {
        return ResolvedVoiceOverlay {
            title_support,
            pack_dir: None,
            overlay_dir: None,
            japanese_dir: None,
            missing_pack: true,
            undub_preserved: false,
            note: Some(format!("Selected voice pack \"{pack_name}\" is not valid.")),
            mod_conflicts: Vec::new(),
            requires_restart: true,
        };
    }

    let p_dir = pack_dir(data_dir, pack_name);
    let r_dir = p_dir.join("romfs");
    let valid_dir = fs::symlink_metadata(&p_dir)
        .ok()
        .is_some_and(|m| !is_symlink_or_reparse(&m) && m.is_dir())
        && fs::symlink_metadata(&r_dir)
            .ok()
            .is_some_and(|m| !is_symlink_or_reparse(&m) && m.is_dir());

    if !valid_dir {
        return ResolvedVoiceOverlay {
            title_support,
            pack_dir: None,
            overlay_dir: None,
            japanese_dir: None,
            missing_pack: true,
            undub_preserved: false,
            note: Some(format!(
                "Selected voice pack \"{pack_name}\" is missing; using original voices."
            )),
            mod_conflicts: Vec::new(),
            requires_restart: true,
        };
    }

    let mod_conflicts = detect_mod_conflicts(data_dir, program_id, &r_dir);

    ResolvedVoiceOverlay {
        title_support,
        pack_dir: Some(p_dir),
        overlay_dir: Some(r_dir),
        japanese_dir: None,
        missing_pack: false,
        undub_preserved: false,
        note: base_note,
        mod_conflicts,
        requires_restart: true,
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_temp_dir(parent: &Path, label: &str) -> PathBuf {
    let pid = std::process::id();
    loop {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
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

fn is_junk_path(path: &Path) -> bool {
    for comp in path.components() {
        if let Component::Normal(os) = comp {
            let s = os.to_string_lossy();
            if s.eq_ignore_ascii_case("__MACOSX")
                || s.eq_ignore_ascii_case(".DS_Store")
                || s.eq_ignore_ascii_case("Thumbs.db")
                || s.eq_ignore_ascii_case("desktop.ini")
                || s.starts_with("._")
            {
                return true;
            }
        }
    }
    false
}

fn is_voice_audio_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    VOICE_AUDIO_EXTS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(ext))
}

fn is_stream_audio_path(path: &Path) -> bool {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if STREAM_AUDIO_EXTS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(ext))
        {
            return true;
        }
    }
    path.components().any(|comp| {
        matches!(comp, Component::Normal(os) if os.to_string_lossy().eq_ignore_ascii_case("stream"))
    })
}

fn normalize_rel_path(path: &Path) -> String {
    let mut parts = Vec::new();
    for comp in path.components() {
        if let Component::Normal(os) = comp {
            parts.push(os.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}

fn strip_prefix_components(path: &Path, prefix: &Path) -> Option<PathBuf> {
    if prefix.as_os_str().is_empty() {
        return Some(path.to_path_buf());
    }
    path.strip_prefix(prefix).ok().map(Path::to_path_buf)
}

/// Detect `(strip_prefix, romfs_target_subpath, has_standard_sound_layout)` from
/// the archive's recognized voice audio entries.
fn detect_layout(audio_entries: &[&ArchiveEntry]) -> (PathBuf, PathBuf, bool) {
    // 1. Prefer an explicit `romfs` directory ancestor containing audio files.
    let mut romfs_anchors: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for entry in audio_entries {
        let comps: Vec<&std::ffi::OsStr> = entry
            .rel_path
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s),
                _ => None,
            })
            .collect();
        if comps.len() >= 2 {
            // Look for `romfs` among directory components (all except filename).
            if let Some(idx) = comps[..comps.len() - 1]
                .iter()
                .position(|c| c.to_string_lossy().eq_ignore_ascii_case("romfs"))
            {
                let mut anchor = PathBuf::new();
                for c in &comps[..=idx] {
                    anchor.push(c);
                }
                *romfs_anchors.entry(anchor).or_insert(0) += 1;
            }
        }
    }
    if let Some((best_anchor, _)) = romfs_anchors
        .into_iter()
        .max_by(|(p1, c1), (p2, c2)| c1.cmp(c2).then_with(|| p2.cmp(p1)))
    {
        let has_sound = audio_entries.iter().any(|e| {
            strip_prefix_components(&e.rel_path, &best_anchor).is_some_and(|rel| {
                rel.components().next().is_some_and(|c| {
                    matches!(c, Component::Normal(s) if s.to_string_lossy().eq_ignore_ascii_case("sound"))
                })
            })
        });
        return (best_anchor, PathBuf::new(), has_sound);
    }

    // 2. Otherwise, look for a `sound` directory ancestor (e.g. `<wrapper>/sound/...` or `sound/...`).
    let mut sound_parents: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for entry in audio_entries {
        let comps: Vec<&std::ffi::OsStr> = entry
            .rel_path
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => Some(s),
                _ => None,
            })
            .collect();
        if comps.len() >= 2 {
            if let Some(idx) = comps[..comps.len() - 1]
                .iter()
                .position(|c| c.to_string_lossy().eq_ignore_ascii_case("sound"))
            {
                let mut parent = PathBuf::new();
                for c in &comps[..idx] {
                    parent.push(c);
                }
                *sound_parents.entry(parent).or_insert(0) += 1;
            }
        }
    }
    if let Some((best_parent, _)) = sound_parents
        .into_iter()
        .max_by(|(p1, c1), (p2, c2)| c1.cmp(c2).then_with(|| p2.cmp(p1)))
    {
        return (best_parent, PathBuf::new(), true);
    }

    // 3. Fallback: strip common wrapper directory components (excluding the filename itself)
    // and map into `sound/` (or `sound/stream/` if flat audio files).
    let common_dir = common_parent_prefix(audio_entries);
    let starts_with_stream = audio_entries.iter().all(|e| {
        strip_prefix_components(&e.rel_path, &common_dir).is_some_and(|rel| {
            rel.components().next().is_some_and(|c| {
                matches!(c, Component::Normal(s) if s.to_string_lossy().eq_ignore_ascii_case("stream"))
            })
        })
    });
    let target_subpath = if starts_with_stream {
        PathBuf::from("sound")
    } else {
        PathBuf::from("sound").join("stream")
    };
    (common_dir, target_subpath, false)
}

fn common_parent_prefix(entries: &[&ArchiveEntry]) -> PathBuf {
    let Some(first) = entries.first() else {
        return PathBuf::new();
    };
    let mut prefix: Vec<&std::ffi::OsStr> = first
        .rel_path
        .parent()
        .map(|p| {
            p.components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    for entry in &entries[1..] {
        let cur: Vec<&std::ffi::OsStr> = entry
            .rel_path
            .parent()
            .map(|p| {
                p.components()
                    .filter_map(|c| match c {
                        Component::Normal(s) => Some(s),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let common_len = prefix
            .iter()
            .zip(cur.iter())
            .take_while(|(a, b)| a == b)
            .count();
        prefix.truncate(common_len);
        if prefix.is_empty() {
            break;
        }
    }

    let mut out = PathBuf::new();
    for comp in prefix {
        out.push(comp);
    }
    out
}

fn find_existing_pack_case_insensitive(root: &Path, name: &str) -> io::Result<Option<String>> {
    if !root.is_dir() {
        return Ok(None);
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if let Ok(existing) = entry.file_name().into_string() {
            if existing.eq_ignore_ascii_case(name) {
                return Ok(Some(existing));
            }
        }
    }
    Ok(None)
}

fn prune_junk_entries(dir: &Path) -> io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("__MACOSX")
            || name.eq_ignore_ascii_case(".DS_Store")
            || name.eq_ignore_ascii_case("Thumbs.db")
            || name.eq_ignore_ascii_case("desktop.ini")
            || name.starts_with("._")
        {
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else {
                let _ = fs::remove_file(&path);
            }
        } else if path.is_dir() {
            prune_junk_entries(&path)?;
        }
    }
    Ok(())
}

fn inspect_installed_pack(name: &str, pack_root: &Path) -> Result<VoicePackInfo, VoicePackError> {
    let romfs_dir = pack_root.join("romfs");
    let mut file_count = 0usize;
    let mut audio_file_count = 0usize;
    let mut total_bytes = 0u64;

    walk_files(&romfs_dir, &romfs_dir, &mut |rel, size| {
        file_count += 1;
        total_bytes = total_bytes.saturating_add(size);
        if is_voice_audio_path(rel) {
            audio_file_count += 1;
        }
    })?;

    Ok(VoicePackInfo {
        name: name.to_owned(),
        dir: pack_root.to_path_buf(),
        romfs_dir,
        file_count,
        audio_file_count,
        total_bytes,
    })
}

fn walk_files(
    root: &Path,
    current: &Path,
    visit: &mut impl FnMut(&Path, u64),
) -> io::Result<()> {
    if !current.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if is_symlink_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            walk_files(root, &path, visit)?;
        } else if meta.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                visit(rel, meta.len());
            }
        }
    }
    Ok(())
}

fn detect_mod_conflicts(
    data_dir: &Path,
    program_id: u64,
    pack_romfs_dir: &Path,
) -> Vec<VoiceModConflict> {
    let mut pack_paths: BTreeMap<String, String> = BTreeMap::new();
    let _ = walk_files(pack_romfs_dir, pack_romfs_dir, &mut |rel, _| {
        let norm = normalize_rel_path(rel);
        if !norm.is_empty() {
            pack_paths.entry(norm.to_lowercase()).or_insert(norm);
        }
    });
    if pack_paths.is_empty() {
        return Vec::new();
    }

    let enabled_mods = zakuro_core::mods::list(data_dir, program_id);
    let mut overlaps: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();

    for each in enabled_mods.into_iter().filter(|m| m.enabled) {
        let mut touched_keys = BTreeSet::new();

        let mod_romfs = each.dir.join("romfs");
        let _ = walk_files(&mod_romfs, &mod_romfs, &mut |rel, _| {
            let norm = normalize_rel_path(rel);
            let key = norm.to_lowercase();
            if pack_paths.contains_key(&key) {
                touched_keys.insert(key);
            }
        });

        let mod_romfs_ext = each.dir.join("romfs_ext");
        let _ = walk_files(&mod_romfs_ext, &mod_romfs_ext, &mut |rel, _| {
            let norm = normalize_rel_path(rel);
            let lower = norm.to_lowercase();
            let stripped = ROMFS_EXT_SUFFIXES
                .iter()
                .find_map(|suffix| lower.strip_suffix(suffix))
                .unwrap_or(&lower);
            if pack_paths.contains_key(stripped) {
                touched_keys.insert(stripped.to_owned());
            }
        });

        for key in touched_keys {
            if let Some(display_path) = pack_paths.get(&key) {
                overlaps
                    .entry(key)
                    .or_insert_with(|| (display_path.clone(), Vec::new()))
                    .1
                    .push(each.name.clone());
            }
        }
    }

    overlaps
        .into_values()
        .map(|(path, mods)| VoiceModConflict { path, mods })
        .collect()
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "zakuro-voice-pack-{}-{}-{seq}",
            std::process::id(),
            label
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file_at(root: &Path, rel: &str, data: &[u8]) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    /// Build a minimal valid STORE-method (0) ZIP archive with IEEE CRC-32.
    fn write_store_zip(dest: &Path, files: &[(&str, &[u8])]) {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc: u32 = 0xFFFF_FFFF;
            for &byte in data {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }

        let mut buf = Vec::new();
        let mut cd = Vec::new();

        for &(name, data) in files {
            let name_bytes = name.as_bytes();
            let crc = crc32(data);
            let size = data.len() as u32;
            let local_offset = buf.len() as u32;

            // Local file header
            buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
            buf.extend_from_slice(&0u16.to_le_bytes()); // flags
            buf.extend_from_slice(&0u16.to_le_bytes()); // method STORE
            buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
            buf.extend_from_slice(&0u16.to_le_bytes()); // mod date
            buf.extend_from_slice(&crc.to_le_bytes());
            buf.extend_from_slice(&size.to_le_bytes());
            buf.extend_from_slice(&size.to_le_bytes());
            buf.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
            buf.extend_from_slice(name_bytes);
            buf.extend_from_slice(data);

            // Central directory header
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
            cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
            cd.extend_from_slice(&0u16.to_le_bytes()); // flags
            cd.extend_from_slice(&0u16.to_le_bytes()); // method STORE
            cd.extend_from_slice(&0u16.to_le_bytes()); // mod time
            cd.extend_from_slice(&0u16.to_le_bytes()); // mod date
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra len
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk start
            cd.extend_from_slice(&0u16.to_le_bytes()); // internal attr
            cd.extend_from_slice(&0u32.to_le_bytes()); // external attr
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_offset = buf.len() as u32;
        let cd_size = cd.len() as u32;
        buf.extend_from_slice(&cd);

        // EOCD
        buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // disk num
        buf.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_offset.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // comment len

        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(dest, buf).unwrap();
    }

    #[test]
    fn voice_selection_toml_round_trip() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct SampleSettings {
            #[serde(default)]
            voice_pack: VoiceSelection,
        }

        let default_toml = toml::to_string(&SampleSettings {
            voice_pack: VoiceSelection::Original,
        })
        .unwrap();
        assert_eq!(default_toml.trim(), "voice_pack = \"original\"");
        let parsed: SampleSettings = toml::from_str(&default_toml).unwrap();
        assert_eq!(parsed.voice_pack, VoiceSelection::Original);

        let pack_toml = toml::to_string(&SampleSettings {
            voice_pack: VoiceSelection::Pack("Japanese".to_owned()),
        })
        .unwrap();
        assert_eq!(pack_toml.trim(), "voice_pack = \"Japanese\"");
        let parsed_pack: SampleSettings = toml::from_str(&pack_toml).unwrap();
        assert_eq!(
            parsed_pack.voice_pack,
            VoiceSelection::Pack("Japanese".to_owned())
        );

        // Missing field defaults to Original.
        let empty: SampleSettings = toml::from_str("").unwrap();
        assert_eq!(empty.voice_pack, VoiceSelection::Original);
    }

    #[test]
    fn usa_and_eur_folder_and_zip_install_and_resolve() {
        let root = temp_dir("usa-eur");
        let data_dir = root.join("data");
        let src_folder = root.join("JP_Folder");
        write_file_at(
            &src_folder,
            "Wrapper/romfs/sound/stream/vo_ch01.bcstm",
            b"CSTM_VOICE_DATA_01",
        );
        write_file_at(
            &src_folder,
            "Wrapper/romfs/sound/kiu_voice.bcsar",
            b"CSAR_DATA",
        );
        write_file_at(&src_folder, "Wrapper/README.txt", b"ignored outside romfs");

        // Inspect & install from folder
        let preview = inspect_archive(&src_folder).unwrap();
        assert_eq!(preview.file_count, 2);
        assert_eq!(preview.audio_file_count, 2);
        assert_eq!(
            preview.sound_paths,
            vec!["sound/kiu_voice.bcsar", "sound/stream/vo_ch01.bcstm"]
        );
        assert_eq!(preview.stream_paths, vec!["sound/stream/vo_ch01.bcstm"]);
        assert!(preview.warnings.is_empty());

        let info = install_pack(&src_folder, &data_dir, "Japanese Folder", false).unwrap();
        assert_eq!(info.name, "Japanese Folder");
        assert_eq!(info.audio_file_count, 2);
        assert!(info
            .romfs_dir
            .join("sound/stream/vo_ch01.bcstm")
            .is_file());
        // Source files untouched
        assert!(src_folder.join("Wrapper/README.txt").is_file());

        // Inspect & install from ZIP with `sound/` wrapper (no `romfs/` prefix)
        let zip_path = root.join("eu_voices.zip");
        write_store_zip(
            &zip_path,
            &[
                ("EU_Pack/sound/stream/vo_ch02.bcstm", b"CSTM_VOICE_DATA_02"),
                ("EU_Pack/sound/vo_bank.bcwav", b"CWAV_DATA"),
            ],
        );
        let zip_preview = inspect_archive(&zip_path).unwrap();
        assert_eq!(zip_preview.audio_file_count, 2);
        assert!(zip_preview.warnings.is_empty());

        let zip_info = install_pack(&zip_path, &data_dir, "Japanese ZIP", false).unwrap();
        assert!(zip_info
            .romfs_dir
            .join("sound/stream/vo_ch02.bcstm")
            .is_file());

        // List packs sorted deterministically
        let listed = list_packs(&data_dir);
        let names: Vec<&str> = listed.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["Japanese Folder", "Japanese ZIP"]);

        // Resolve for USA and EUR
        let usa = resolve_overlay(
            &data_dir,
            USA_PROGRAM_ID,
            &VoiceSelection::Pack("Japanese Folder".to_owned()),
        );
        assert_eq!(usa.title_support, TitleVoiceSupport::Supported(SupportedRegion::Usa));
        assert_eq!(usa.overlay_dir.as_deref(), Some(info.romfs_dir.as_path()));
        assert_eq!(usa.pack_dir.as_deref(), Some(info.dir.as_path()));
        assert!(!usa.missing_pack);
        assert!(!usa.undub_preserved);
        assert!(usa.mod_conflicts.is_empty());
        assert!(usa.requires_restart);

        let eur = resolve_overlay(
            &data_dir,
            EUR_PROGRAM_ID,
            &VoiceSelection::Pack("Japanese ZIP".to_owned()),
        );
        assert_eq!(eur.title_support, TitleVoiceSupport::Supported(SupportedRegion::Eur));
        assert_eq!(eur.overlay_dir.as_deref(), Some(zip_info.romfs_dir.as_path()));
        assert!(!eur.missing_pack);
        assert!(!eur.undub_preserved);

        // Remove pack
        remove_pack(&data_dir, "Japanese ZIP").unwrap();
        assert_eq!(list_packs(&data_dir).len(), 1);
        assert!(matches!(
            remove_pack(&data_dir, "Japanese ZIP"),
            Err(VoicePackError::NotFound(_))
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_streams_and_empty_or_non_audio_archives_rejected() {
        let root = temp_dir("missing-streams");

        // Empty folder
        let empty_dir = root.join("empty");
        fs::create_dir_all(&empty_dir).unwrap();
        assert!(matches!(
            inspect_archive(&empty_dir),
            Err(VoicePackError::MissingAudioStreams)
        ));

        // Non-audio folder
        let text_only = root.join("text_only");
        write_file_at(&text_only, "romfs/sound/readme.txt", b"hello");
        write_file_at(&text_only, "romfs/textures/pit.png", b"PNG");
        assert!(matches!(
            inspect_archive(&text_only),
            Err(VoicePackError::MissingAudioStreams)
        ));

        // Non-audio ZIP
        let bad_zip = root.join("not_audio.zip");
        write_store_zip(&bad_zip, &[("romfs/data/script.bin", b"not audio")]);
        assert!(matches!(
            inspect_archive(&bad_zip),
            Err(VoicePackError::MissingAudioStreams)
        ));

        // Loose audio without `sound/` folder succeeds with NonStandardLayout warning
        let loose_dir = root.join("loose");
        write_file_at(&loose_dir, "vo_01.bcwav", b"CWAV");
        let preview = inspect_archive(&loose_dir).unwrap();
        assert!(preview.warnings.contains(&VoicePackWarning::NonStandardLayout));
        assert!(preview
            .warnings
            .contains(&VoicePackWarning::NoStreamFilesDetected));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mod_conflict_detection_against_enabled_mods_only() {
        let root = temp_dir("mod-conflicts");
        let data_dir = root.join("data");
        let src = root.join("voice_src");
        write_file_at(&src, "romfs/sound/stream/VO_01.bcstm", b"jp_01");
        write_file_at(&src, "romfs/sound/stream/VO_02.bcstm", b"jp_02");
        write_file_at(&src, "romfs/sound/stream/VO_03.bcstm", b"jp_03");
        install_pack(&src, &data_dir, "JP", false).unwrap();

        // Create three Mods under <data_dir>/mods/<USA_PROGRAM_ID>/
        let mods_root = zakuro_core::mods::dir(&data_dir, USA_PROGRAM_ID);
        write_file_at(&mods_root, "AudioModA/romfs/sound/stream/vo_01.bcstm", b"modA");
        write_file_at(&mods_root, "AudioModB/romfs_ext/sound/stream/VO_02.bcstm.ips", b"PATCHEOF");
        write_file_at(&mods_root, "DisabledMod/romfs/sound/stream/VO_03.bcstm", b"disabled");

        // Disable DisabledMod in mods.toml
        let mut order = zakuro_core::mods::list(&data_dir, USA_PROGRAM_ID);
        for m in &mut order {
            if m.name == "DisabledMod" {
                m.enabled = false;
            }
        }
        zakuro_core::mods::save(&data_dir, USA_PROGRAM_ID, &order).unwrap();

        let resolved = resolve_overlay(
            &data_dir,
            USA_PROGRAM_ID,
            &VoiceSelection::Pack("JP".to_owned()),
        );
        assert!(resolved.overlay_dir.is_some());
        assert_eq!(
            resolved.mod_conflicts,
            vec![
                VoiceModConflict {
                    path: "sound/stream/VO_01.bcstm".to_owned(),
                    mods: vec!["AudioModA".to_owned()],
                },
                VoiceModConflict {
                    path: "sound/stream/VO_02.bcstm".to_owned(),
                    mods: vec!["AudioModB".to_owned()],
                },
            ]
        );

        // Voice pack storage is completely separate from mods/
        assert!(data_dir.join("voice_packs/JP/romfs").is_dir());
        assert!(!mods_root.join("JP").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn switching_back_to_original_restores_none_and_preserves_saves_and_sources() {
        let root = temp_dir("switch-original");
        let data_dir = root.join("data");
        let src = root.join("src_pack");
        write_file_at(&src, "romfs/sound/stream/vo_01.bcstm", b"jp_voice");

        // Simulate existing user save file
        let save_file = data_dir.join("user/sdmc/save.dat");
        fs::create_dir_all(save_file.parent().unwrap()).unwrap();
        fs::write(&save_file, b"PLAYER_SAVE_DATA").unwrap();

        install_pack(&src, &data_dir, "Japanese", false).unwrap();

        let active = resolve_overlay(
            &data_dir,
            USA_PROGRAM_ID,
            &VoiceSelection::Pack("Japanese".to_owned()),
        );
        assert!(active.overlay_dir.is_some());

        // Switch back to Original
        let original = resolve_overlay(&data_dir, USA_PROGRAM_ID, &VoiceSelection::Original);
        assert!(original.overlay_dir.is_none());
        assert!(original.pack_dir.is_none());
        assert!(!original.missing_pack);
        assert!(original.mod_conflicts.is_empty());

        // Saves and source files untouched
        assert_eq!(fs::read(&save_file).unwrap(), b"PLAYER_SAVE_DATA");
        assert_eq!(
            fs::read(src.join("romfs/sound/stream/vo_01.bcstm")).unwrap(),
            b"jp_voice"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn undub_boot_path_preserved_untouched() {
        let root = temp_dir("undub-preserved");
        let data_dir = root.join("data");
        let src = root.join("src_pack");
        write_file_at(&src, "romfs/sound/stream/vo_01.bcstm", b"jp_voice");
        install_pack(&src, &data_dir, "Japanese", false).unwrap();

        // Even if a voice pack is selected in settings, Undub preserves its own boot path by default.
        let resolved = resolve_overlay(
            &data_dir,
            UNDUB_PROGRAM_ID,
            &VoiceSelection::Pack("Japanese".to_owned()),
        );
        assert_eq!(resolved.title_support, TitleVoiceSupport::AlreadyUndub);
        assert!(resolved.undub_preserved);
        assert!(resolved.overlay_dir.is_none());
        assert!(resolved.pack_dir.is_none());
        assert!(resolved
            .note
            .as_deref()
            .is_some_and(|n| n.contains("0004000000854200")));

        // Explicit opt-in still works if requested.
        let forced = resolve_overlay_with_options(
            &data_dir,
            UNDUB_PROGRAM_ID,
            &VoiceSelection::Pack("Japanese".to_owned()),
            true,
        );
        assert!(!forced.undub_preserved);
        assert!(forced.overlay_dir.is_some());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn requires_restart_flagged_when_switching_during_play() {
        let orig = VoiceSelection::Original;
        let jp = VoiceSelection::Pack("Japanese".to_owned());

        // Not running: no restart needed
        assert!(!selection_change_requires_restart(&orig, &jp, false));
        // Running, unchanged: no restart needed
        assert!(!selection_change_requires_restart(&jp, &jp, true));
        // Running, changed Original -> Pack or Pack -> Original: restart required
        assert!(selection_change_requires_restart(&orig, &jp, true));
        assert!(selection_change_requires_restart(&jp, &orig, true));
    }

    #[test]
    fn duplicate_and_replace_and_invalid_names() {
        let root = temp_dir("replace-names");
        let data_dir = root.join("data");
        let src1 = root.join("v1");
        let src2 = root.join("v2");
        write_file_at(&src1, "romfs/sound/stream/vo_01.bcstm", b"v1_audio");
        write_file_at(&src2, "romfs/sound/stream/vo_01.bcstm", b"v2_audio_updated");

        // Invalid names rejected
        for bad in ["", "   ", "Original", "original", "../escape", "a/b", ".hidden", "CON"] {
            assert!(
                matches!(
                    install_pack(&src1, &data_dir, bad, false),
                    Err(VoicePackError::InvalidName(_))
                ),
                "expected InvalidName for {bad:?}"
            );
        }

        // First install succeeds
        install_pack(&src1, &data_dir, "JP", false).unwrap();

        // Duplicate rejected when replace=false (case-insensitive)
        assert!(matches!(
            install_pack(&src2, &data_dir, "jp", false),
            Err(VoicePackError::AlreadyExists(_))
        ));

        // Atomic replace succeeds when replace=true
        let replaced = install_pack(&src2, &data_dir, "JP", true).unwrap();
        assert_eq!(
            fs::read(replaced.romfs_dir.join("sound/stream/vo_01.bcstm")).unwrap(),
            b"v2_audio_updated"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn imported_japanese_voices_are_a_choice_of_the_usa_game() {
        #[derive(Serialize, Deserialize)]
        struct Saved {
            voice_pack: VoiceSelection,
        }
        let saved = toml::to_string(&Saved { voice_pack: VoiceSelection::Japanese }).unwrap();
        assert_eq!(saved.trim(), "voice_pack = \"imported:japanese\"");
        assert_eq!(toml::from_str::<Saved>(&saved).unwrap().voice_pack, VoiceSelection::Japanese);
        // and a pack can be named after the language, but not after the import
        assert!(validate_pack_name("Japanese").is_ok() && validate_pack_name(JAPANESE).is_err());

        let data = std::env::temp_dir().join(format!("uprisinghack-voices-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        let resolve = |id| resolve_overlay(&data, id, &VoiceSelection::Japanese);
        assert!(resolve(USA_PROGRAM_ID).missing_pack && resolve(USA_PROGRAM_ID).note.is_some());
        let voices = data.join("language_packs/jp/voices");
        fs::create_dir_all(&voices).unwrap();
        fs::write(data.join("language_packs/jp/0.arc"), b"text").unwrap();
        let usa = resolve(USA_PROGRAM_ID);
        assert_eq!((usa.japanese_dir, usa.pack_dir, usa.missing_pack, usa.note), (Some(voices), None, false, None));
        assert!(resolve(EUR_PROGRAM_ID).japanese_dir.is_none() && resolve(EUR_PROGRAM_ID).note.is_some());
        assert!(resolve(UNDUB_PROGRAM_ID).japanese_dir.is_none() && resolve(UNDUB_PROGRAM_ID).undub_preserved);
        fs::remove_dir_all(data).unwrap();
    }
}
