//! Local Mod import preview and atomic installation for the Frontend Menu Mod List.
//!
//! Accepts a folder or ZIP archive via [`preview_import`], detects candidate Mod
//! roots (standard Luma3DS/Citra layout, nested wrapper folders, loose code/texture
//! files, Citra title-ID texture packs, duplicates, and ambiguous multi-root
//! bundles), computes conflicts against existing enabled Mods, classifies whether
//! a restart is required, and atomically installs the chosen Mod via [`install_mod`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::archive::{self, ArchiveEntry, ArchiveError, ExtractLimits};

/// Standard Mod subdirectories recognized by `zakuro_core::mods`.
const STANDARD_DIRS: [&str; 5] = [
    "romfs",
    "romfs_ext",
    "exefs",
    "textures",
    "dynamic_input_textures",
];

/// Standard top-level Mod files recognized by `zakuro_core::mods`.
const CODE_FILES: [&str; 3] = ["code.bin", "code.ips", "code.bps"];
const EXHEADER_FILE: &str = "exheader.bin";

/// Image/config extensions recognized as texture pack files when no standard
/// `textures/` directory is present.
const TEXTURE_EXTS: [&str; 6] = ["png", "dds", "webp", "bmp", "jpg", "jpeg"];

/// How a detected Mod root is structured inside the source folder or ZIP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootLayout {
    /// Standard Mod layout (`romfs/`, `romfs_ext/`, `exefs/`, `textures/`,
    /// `dynamic_input_textures/`, `code.bin`/`code.ips`/`code.bps`, `exheader.bin`).
    Standard,
    /// Loose or Citra title-ID texture pack files that will be installed into `<mod>/textures/`.
    TexturePack,
}

/// A file path that conflicts with one or more currently enabled Mods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportConflict {
    /// Relative path inside the Mod (e.g. `code.bin`, `romfs/Data/model.bin`, `textures/tex1.png`).
    pub path: String,
    /// Existing enabled Mod names that also replace this path, top of Load Order first.
    pub existing_mods: Vec<String>,
}

/// One candidate Mod root detected inside an import source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModCandidate {
    /// Relative directory prefix inside the source (`""` for the source root itself).
    pub root_prefix: PathBuf,
    /// Detected layout of this root.
    pub layout: RootLayout,
    /// Suggested Mod folder name derived from the root or archive name.
    pub suggested_name: String,
    /// Existing Mod name if `suggested_name` already exists (case-insensitive).
    pub duplicate_of: Option<String>,
    /// Number of non-junk files under this candidate root.
    pub file_count: usize,
    /// Total uncompressed bytes of files under this candidate root.
    pub total_bytes: u64,
    /// True if the candidate modifies executable code, exheader, or CRO/CRS modules.
    pub changes_code: bool,
    /// True if the candidate modifies `romfs/` or `romfs_ext/` files.
    pub changes_romfs: bool,
    /// True if the candidate provides custom textures (`textures/` or `TexturePack`).
    pub has_textures: bool,
    /// True if the candidate provides Dynamic Input Textures (`dynamic_input_textures/`).
    pub has_dynamic_input_textures: bool,
    /// True when code, exheader, or RomFS changes require restarting the game;
    /// false when textures-only (eligible for live texture refresh).
    pub requires_restart: bool,
    /// Conflicts with currently enabled Mods.
    pub conflicts: Vec<ImportConflict>,
}

/// Result of inspecting a local folder or ZIP before installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModImportPreview {
    /// Original source path (folder or ZIP file).
    pub source: PathBuf,
    /// One or more detected Mod root candidates.
    pub candidates: Vec<ModCandidate>,
    /// True if the primary/any candidate requires a restart (false for textures-only).
    pub requires_restart: bool,
    /// Safety limits used during inspection and enforced again during installation.
    pub limits: ExtractLimits,
}

impl ModImportPreview {
    /// True when multiple candidate Mod roots were found and the user must pick one.
    pub fn is_ambiguous(&self) -> bool {
        self.candidates.len() > 1
    }

    /// Returns the single unambiguous candidate, or `None` if ambiguous.
    pub fn single(&self) -> Option<&ModCandidate> {
        if self.candidates.len() == 1 {
            self.candidates.first()
        } else {
            None
        }
    }
}

/// Policy when the target Mod name already exists in the title's mods folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateAction {
    /// Fail with [`ModImportError::DuplicateName`] without modifying anything.
    Reject,
    /// Atomically replace the existing Mod folder, preserving its Load Order slot.
    Replace,
}

/// User selection passed to [`install_mod`] after reviewing a [`ModImportPreview`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallChoice {
    /// Index into `preview.candidates`.
    pub candidate_index: usize,
    /// Target Mod name override; `None` uses `candidate.suggested_name`.
    pub mod_name: Option<String>,
    /// How to handle an existing Mod with the same name.
    pub duplicate_action: DuplicateAction,
    /// Whether the installed Mod should be enabled in the Load Order.
    pub enable: bool,
}

impl Default for InstallChoice {
    fn default() -> Self {
        Self {
            candidate_index: 0,
            mod_name: None,
            duplicate_action: DuplicateAction::Reject,
            enable: true,
        }
    }
}

/// Summary returned after [`install_mod`] commits the Mod and updates `mods.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub mod_name: String,
    pub installed_dir: PathBuf,
    pub files_installed: usize,
    pub total_bytes: u64,
    pub replaced_existing: bool,
    pub requires_restart: bool,
    pub changes_code: bool,
    /// True when the Mod is enabled and textures-only, so a running game can reload
    /// its texture pack immediately without restarting.
    pub reload_textures: bool,
}

/// Errors returned by [`preview_import`] and [`install_mod`].
#[derive(Debug)]
pub enum ModImportError {
    /// Underlying archive/folder validation or extraction error.
    Archive(ArchiveError),
    /// Source contained no recognizable Mod files or texture pack.
    NoModFound,
    /// `InstallChoice::candidate_index` was out of range.
    InvalidCandidate(usize),
    /// Target Mod name is empty, reserved, or contains illegal characters.
    InvalidModName(String),
    /// A Mod with the chosen name already exists and `DuplicateAction::Reject` was chosen.
    DuplicateName(String),
    /// Filesystem I/O error while staging, committing, or saving `mods.toml`.
    Io(io::Error),
}

impl fmt::Display for ModImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Archive(err) => write!(f, "{err}"),
            Self::NoModFound => write!(
                f,
                "no Mod files (romfs, exefs, code patch, or textures) were found in the selected source"
            ),
            Self::InvalidCandidate(idx) => write!(f, "invalid Mod candidate index: {idx}"),
            Self::InvalidModName(name) => write!(f, "\"{name}\" is not a valid Mod name"),
            Self::DuplicateName(name) => write!(f, "a Mod named \"{name}\" already exists"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for ModImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Archive(err) => Some(err),
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ArchiveError> for ModImportError {
    fn from(err: ArchiveError) -> Self {
        Self::Archive(err)
    }
}

impl From<io::Error> for ModImportError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Inspect a local folder or ZIP archive and preview detected Mod root(s),
/// conflicts, duplicates, and restart requirements without modifying disk.
pub fn preview_import(
    source: &Path,
    data_dir: &Path,
    program_id: u64,
) -> Result<ModImportPreview, ModImportError> {
    preview_import_with_limits(source, data_dir, program_id, ExtractLimits::default())
}

/// Same as [`preview_import`], with explicit [`ExtractLimits`].
pub fn preview_import_with_limits(
    source: &Path,
    data_dir: &Path,
    program_id: u64,
    limits: ExtractLimits,
) -> Result<ModImportPreview, ModImportError> {
    let raw_entries = archive::inspect(source, &limits)?;
    let entries: Vec<ArchiveEntry> = raw_entries
        .into_iter()
        .filter(|e| !is_junk_path(&e.rel_path))
        .collect();

    let detected = detect_roots(&entries, program_id);
    if detected.is_empty() {
        return Err(ModImportError::NoModFound);
    }

    let existing_mods = zakuro_core::mods::list(data_dir, program_id);
    let existing_index = index_existing_enabled_mods(&existing_mods);
    let source_stem = source_name_stem(source);

    let mut candidates = Vec::with_capacity(detected.len());
    for (root_prefix, layout) in detected {
        let candidate = build_candidate(
            &root_prefix,
            layout,
            &entries,
            &source_stem,
            program_id,
            &existing_mods,
            &existing_index,
        );
        candidates.push(candidate);
    }

    let requires_restart = if candidates.len() == 1 {
        candidates[0].requires_restart
    } else {
        candidates.iter().any(|c| c.requires_restart)
    };

    Ok(ModImportPreview {
        source: source.to_path_buf(),
        candidates,
        requires_restart,
        limits,
    })
}

/// Suggest a unique Mod name by appending ` (2)`, ` (3)`, ... if `base` already exists.
pub fn suggest_unique_name(base: &str, existing: &[zakuro_core::mods::Mod]) -> String {
    let base = sanitize_mod_name(base);
    if !existing.iter().any(|m| m.name.eq_ignore_ascii_case(&base)) {
        return base;
    }
    for n in 2.. {
        let candidate = format!("{base} ({n})");
        if !existing.iter().any(|m| m.name.eq_ignore_ascii_case(&candidate)) {
            return candidate;
        }
    }
    base
}

/// Validate a proposed Mod folder name against `zakuro_core::mods` rules.
pub fn validate_mod_name(name: &str) -> Result<String, ModImportError> {
    let trimmed = name.trim();
    let bad = trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains(['/', '\\', '\0', ':'])
        || trimmed == zakuro_core::mods::LOOSE
        || STANDARD_DIRS.iter().any(|part| part.eq_ignore_ascii_case(trimmed));
    if bad {
        return Err(ModImportError::InvalidModName(name.to_owned()));
    }
    Ok(trimmed.to_owned())
}

/// Stage, validate, and atomically install the selected candidate from `preview`
/// into the title's mods folder, updating `mods.toml` Load Order only on success.
///
/// On any failure, existing Mod files and `mods.toml` remain completely unchanged.
pub fn install_mod(
    preview: &ModImportPreview,
    choice: &InstallChoice,
    data_dir: &Path,
    program_id: u64,
) -> Result<InstallReport, ModImportError> {
    let candidate = preview
        .candidates
        .get(choice.candidate_index)
        .ok_or(ModImportError::InvalidCandidate(choice.candidate_index))?;

    let raw_name = choice
        .mod_name
        .as_deref()
        .unwrap_or(&candidate.suggested_name);
    let mod_name = validate_mod_name(raw_name)?;

    let mods_dir = zakuro_core::mods::dir(data_dir, program_id);
    let existing_mods = zakuro_core::mods::list(data_dir, program_id);
    let existing_match = existing_mods
        .iter()
        .find(|m| !m.loose() && m.name.eq_ignore_ascii_case(&mod_name));

    let target_dir = mods_dir.join(&mod_name);
    let already_exists = existing_match.is_some() || target_dir.exists();
    if already_exists && choice.duplicate_action == DuplicateAction::Reject {
        return Err(ModImportError::DuplicateName(mod_name));
    }

    fs::create_dir_all(&mods_dir)?;

    // Stage inside mods_dir with a leading dot so `zakuro_core::mods::list`
    // ignores it and `fs::rename` is guaranteed to be on the same filesystem.
    let stage_dir = unique_dot_dir(&mods_dir, ".import");
    fs::create_dir_all(&stage_dir)?;

    let extract_dest = match candidate.layout {
        RootLayout::Standard => stage_dir.clone(),
        RootLayout::TexturePack => {
            let tex_dir = stage_dir.join("textures");
            fs::create_dir_all(&tex_dir)?;
            tex_dir
        }
    };

    let extract_result = archive::extract_subpath_to(
        &preview.source,
        &candidate.root_prefix,
        &extract_dest,
        &preview.limits,
    );
    let extract_report = match extract_result {
        Ok(report) => report,
        Err(err) => {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(ModImportError::Archive(err));
        }
    };

    // Strip macOS/Windows junk and normalize standard top-level names to lowercase.
    if let Err(err) = clean_and_normalize_stage(&stage_dir, candidate.layout) {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(ModImportError::Io(err));
    }

    if extract_report.files == 0 {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(ModImportError::NoModFound);
    }

    // Build the new Load Order before touching the live Mod folder or mods.toml.
    let mut updated_order = existing_mods.clone();
    let replaced_existing = if let Some(existing) = existing_match {
        let existing_name = existing.name.clone();
        for entry in &mut updated_order {
            if entry.name == existing_name {
                entry.name = mod_name.clone();
                entry.dir = target_dir.clone();
                entry.enabled = choice.enable;
            }
        }
        true
    } else {
        updated_order.insert(
            0,
            zakuro_core::mods::Mod {
                name: mod_name.clone(),
                dir: target_dir.clone(),
                enabled: choice.enable,
            },
        );
        false
    };

    // Atomic commit with backup/rollback so neither files nor mods.toml change on error.
    let existing_dir_to_replace = existing_match
        .map(|m| m.dir.clone())
        .or_else(|| target_dir.exists().then(|| target_dir.clone()));

    if let Some(old_dir) = existing_dir_to_replace {
        let backup_dir = unique_dot_dir(&mods_dir, ".backup");
        if let Err(err) = fs::rename(&old_dir, &backup_dir) {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(ModImportError::Io(err));
        }
        if let Err(err) = fs::rename(&stage_dir, &target_dir) {
            let _ = fs::rename(&backup_dir, &old_dir);
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(ModImportError::Io(err));
        }
        if let Err(err) = zakuro_core::mods::save(data_dir, program_id, &updated_order) {
            let _ = fs::remove_dir_all(&target_dir);
            let _ = fs::rename(&backup_dir, &old_dir);
            return Err(ModImportError::Io(err));
        }
        let _ = fs::remove_dir_all(&backup_dir);
    } else {
        if let Err(err) = fs::rename(&stage_dir, &target_dir) {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(ModImportError::Io(err));
        }
        if let Err(err) = zakuro_core::mods::save(data_dir, program_id, &updated_order) {
            let _ = fs::remove_dir_all(&target_dir);
            return Err(ModImportError::Io(err));
        }
    }

    let reload_textures =
        choice.enable && !candidate.requires_restart && (candidate.has_textures || candidate.has_dynamic_input_textures);

    Ok(InstallReport {
        mod_name,
        installed_dir: target_dir,
        files_installed: extract_report.files,
        total_bytes: extract_report.total_bytes,
        replaced_existing,
        requires_restart: candidate.requires_restart,
        changes_code: candidate.changes_code,
        reload_textures,
    })
}

// ---------------------------------------------------------------------------
// Root detection
// ---------------------------------------------------------------------------

fn is_junk_path(rel_path: &Path) -> bool {
    for comp in rel_path.components() {
        let name = comp.as_os_str().to_string_lossy();
        if name.eq_ignore_ascii_case("__MACOSX")
            || name.eq_ignore_ascii_case(".DS_Store")
            || name.eq_ignore_ascii_case("Thumbs.db")
        {
            return true;
        }
    }
    false
}

fn is_standard_dir_name(name: &str) -> bool {
    STANDARD_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name))
}

fn is_standard_top_file(name: &str) -> bool {
    CODE_FILES.iter().any(|f| f.eq_ignore_ascii_case(name))
        || name.eq_ignore_ascii_case(EXHEADER_FILE)
}

fn is_texture_file_name(name: &str) -> bool {
    if name.eq_ignore_ascii_case("pack.json") {
        return true;
    }
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| TEXTURE_EXTS.iter().any(|t| t.eq_ignore_ascii_case(ext)))
}

fn is_title_id_name(name: &str) -> bool {
    name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Tree representation of archive entries for top-down root detection.
#[derive(Default)]
struct DirNode {
    subdirs: BTreeMap<String, DirNode>,
    files: Vec<String>,
}

impl DirNode {
    fn from_entries(entries: &[ArchiveEntry]) -> Self {
        let mut root = DirNode::default();
        for entry in entries {
            let comps: Vec<String> = entry
                .rel_path
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            if comps.is_empty() {
                continue;
            }
            if entry.is_dir {
                let mut cur = &mut root;
                for c in comps {
                    cur = cur.subdirs.entry(c).or_default();
                }
            } else {
                let mut cur = &mut root;
                for c in &comps[..comps.len() - 1] {
                    cur = cur.subdirs.entry(c.clone()).or_default();
                }
                cur.files.push(comps[comps.len() - 1].clone());
            }
        }
        root
    }

    fn has_any_file(&self) -> bool {
        !self.files.is_empty() || self.subdirs.values().any(DirNode::has_any_file)
    }

    fn has_any_texture_file(&self) -> bool {
        self.files.iter().any(|f| is_texture_file_name(f))
            || self.subdirs.values().any(DirNode::has_any_texture_file)
    }

    fn is_standard_root(&self) -> bool {
        if self.files.iter().any(|f| f == "settings.toml") && self.subdirs.contains_key("variants") { return true; }
        let has_part_dir = self
            .subdirs
            .iter()
            .any(|(name, node)| is_standard_dir_name(name) && node.has_any_file());
        let has_code_or_exheader = self.files.iter().any(|f| is_standard_top_file(f));
        has_part_dir || has_code_or_exheader
    }
}

fn detect_roots(entries: &[ArchiveEntry], program_id: u64) -> Vec<(PathBuf, RootLayout)> {
    let tree = DirNode::from_entries(entries);

    // Pass 1: standard Mod roots (top-down, stopping at each detected root).
    let mut standard = Vec::new();
    collect_standard_roots(&tree, &PathBuf::new(), &mut standard);
    if !standard.is_empty() {
        return standard
            .into_iter()
            .map(|p| (p, RootLayout::Standard))
            .collect();
    }

    // Pass 2: Citra-style title-ID texture pack directories (e.g. `pack/0004000000030100/*.png`).
    let mut title_packs = Vec::new();
    collect_title_id_texture_roots(&tree, &PathBuf::new(), &mut title_packs);
    if !title_packs.is_empty() {
        // Prefer directories matching this game's program_id if both matching and non-matching exist.
        let expected_hex = format!("{program_id:016X}");
        let matching: Vec<PathBuf> = title_packs
            .iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(&expected_hex))
            })
            .cloned()
            .collect();
        let chosen = if !matching.is_empty() {
            matching
        } else {
            title_packs
        };
        return chosen
            .into_iter()
            .map(|p| (p, RootLayout::TexturePack))
            .collect();
    }

    // Pass 3: loose texture files (unwrapping single-folder wrappers).
    let mut cur = &tree;
    let mut prefix = PathBuf::new();
    while cur.files.is_empty() && cur.subdirs.len() == 1 {
        let (name, child) = cur.subdirs.iter().next().unwrap();
        prefix.push(name);
        cur = child;
    }
    if cur.has_any_texture_file() {
        return vec![(prefix, RootLayout::TexturePack)];
    }

    Vec::new()
}

fn collect_standard_roots(node: &DirNode, prefix: &PathBuf, out: &mut Vec<PathBuf>) {
    if node.is_standard_root() {
        out.push(prefix.clone());
        return;
    }
    for (name, child) in &node.subdirs {
        let mut next = prefix.clone();
        next.push(name);
        collect_standard_roots(child, &next, out);
    }
}

fn collect_title_id_texture_roots(node: &DirNode, prefix: &PathBuf, out: &mut Vec<PathBuf>) {
    for (name, child) in &node.subdirs {
        let mut next = prefix.clone();
        next.push(name);
        if is_title_id_name(name) && child.has_any_texture_file() {
            out.push(next);
        } else {
            collect_title_id_texture_roots(child, &next, out);
        }
    }
}

// ---------------------------------------------------------------------------
// Candidate classification, naming, and conflict analysis
// ---------------------------------------------------------------------------

fn build_candidate(
    root_prefix: &Path,
    layout: RootLayout,
    entries: &[ArchiveEntry],
    source_stem: &str,
    program_id: u64,
    existing_mods: &[zakuro_core::mods::Mod],
    existing_index: &BTreeMap<String, (String, Vec<String>)>,
) -> ModCandidate {
    let mut file_count: usize = 0;
    let mut total_bytes: u64 = 0;
    let mut changes_code = false;
    let mut changes_romfs = false;
    let mut has_textures = layout == RootLayout::TexturePack;
    let mut has_dynamic_input_textures = false;
    let mut conflict_keys: BTreeSet<String> = BTreeSet::new();
    let mut conflicts: Vec<ImportConflict> = Vec::new();

    for entry in entries {
        if entry.is_dir {
            continue;
        }
        let rel = if root_prefix.as_os_str().is_empty() {
            entry.rel_path.as_path()
        } else {
            let Ok(stripped) = entry.rel_path.strip_prefix(root_prefix) else {
                continue;
            };
            stripped
        };
        if rel.as_os_str().is_empty() {
            continue;
        }

        file_count += 1;
        total_bytes = total_bytes.saturating_add(entry.size);

        let norm = rel.to_string_lossy().replace('\\', "/");
        let lower = norm.to_lowercase();

        match layout {
            RootLayout::Standard => {
                if lower == "code.bin" || lower == "exefs/code.bin" {
                    changes_code = true;
                    push_conflict("code.bin", existing_index, &mut conflict_keys, &mut conflicts);
                } else if lower == "code.ips"
                    || lower == "code.bps"
                    || lower == "exefs/code.ips"
                    || lower == "exefs/code.bps"
                {
                    changes_code = true;
                } else if lower == "exheader.bin" {
                    changes_code = true;
                    push_conflict(
                        "exheader.bin",
                        existing_index,
                        &mut conflict_keys,
                        &mut conflicts,
                    );
                } else if let Some(romfs_rel) = strip_prefix_ignore_case(&norm, "romfs/") {
                    changes_romfs = true;
                    if is_code_module_path(romfs_rel) {
                        changes_code = true;
                    }
                    let conflict_path = format!("romfs/{romfs_rel}");
                    push_conflict(
                        &conflict_path,
                        existing_index,
                        &mut conflict_keys,
                        &mut conflicts,
                    );
                } else if let Some(romfs_ext_rel) = strip_prefix_ignore_case(&norm, "romfs_ext/") {
                    changes_romfs = true;
                    if is_code_module_path(romfs_ext_rel) {
                        changes_code = true;
                    }
                } else if lower.starts_with("variants/") && lower.contains("/textures/") {
                    has_textures = true;
                } else if let Some(tex_rel) = strip_prefix_ignore_case(&norm, "textures/") {
                    has_textures = true;
                    let conflict_path = format!("textures/{tex_rel}");
                    push_conflict(
                        &conflict_path,
                        existing_index,
                        &mut conflict_keys,
                        &mut conflicts,
                    );
                } else if strip_prefix_ignore_case(&norm, "dynamic_input_textures/").is_some() {
                    has_dynamic_input_textures = true;
                }
            }
            RootLayout::TexturePack => {
                let conflict_path = format!("textures/{norm}");
                push_conflict(
                    &conflict_path,
                    existing_index,
                    &mut conflict_keys,
                    &mut conflicts,
                );
            }
        }
    }

    let suggested_name = suggest_candidate_name(root_prefix, source_stem, program_id);
    let duplicate_of = existing_mods
        .iter()
        .find(|m| !m.loose() && m.name.eq_ignore_ascii_case(&suggested_name))
        .map(|m| m.name.clone());

    let requires_restart = changes_code || changes_romfs;

    ModCandidate {
        root_prefix: root_prefix.to_path_buf(),
        layout,
        suggested_name,
        duplicate_of,
        file_count,
        total_bytes,
        changes_code,
        changes_romfs,
        has_textures,
        has_dynamic_input_textures,
        requires_restart,
        conflicts,
    }
}

fn push_conflict(
    path: &str,
    existing_index: &BTreeMap<String, (String, Vec<String>)>,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<ImportConflict>,
) {
    let key = path.to_lowercase();
    if !seen.insert(key.clone()) {
        return;
    }
    if let Some((canonical, mods)) = existing_index.get(&key) {
        out.push(ImportConflict {
            path: canonical.clone(),
            existing_mods: mods.clone(),
        });
    }
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn is_code_module_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    let base = [".ips", ".bps", ".stub"]
        .iter()
        .find_map(|suffix| lower.strip_suffix(suffix))
        .unwrap_or(&lower);
    base.ends_with(".cro") || base.ends_with("static.crs")
}

/// Index all conflict-relevant paths owned by currently enabled Mods (in Load Order).
fn index_existing_enabled_mods(
    mods: &[zakuro_core::mods::Mod],
) -> BTreeMap<String, (String, Vec<String>)> {
    let mut index: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
    let mut add = |canonical: String, mod_name: &str| {
        let key = canonical.to_lowercase();
        index
            .entry(key)
            .or_insert_with(|| (canonical, Vec::new()))
            .1
            .push(mod_name.to_owned());
    };

    for each in mods.iter().filter(|m| m.enabled) {
        if each.dir.join("exefs").join("code.bin").is_file() || each.dir.join("code.bin").is_file()
        {
            add("code.bin".to_owned(), &each.name);
        }
        if each.dir.join(EXHEADER_FILE).is_file() {
            add("exheader.bin".to_owned(), &each.name);
        }
        let mut romfs_files = Vec::new();
        collect_disk_files(&each.dir.join("romfs"), "", &mut romfs_files);
        for rel in romfs_files {
            add(format!("romfs/{rel}"), &each.name);
        }
        let mut tex_files = Vec::new();
        collect_disk_files(&each.dir.join("textures"), "", &mut tex_files);
        for rel in tex_files {
            add(format!("textures/{rel}"), &each.name);
        }
    }

    index
}

fn collect_disk_files(dir: &Path, prefix: &str, out: &mut Vec<String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if entry.path().is_dir() {
            collect_disk_files(&entry.path(), &path, out);
        } else {
            out.push(path);
        }
    }
}

fn source_name_stem(source: &Path) -> String {
    let raw = source
        .file_stem()
        .or_else(|| source.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Imported Mod".to_owned());
    sanitize_mod_name(&raw)
}

fn suggest_candidate_name(root_prefix: &Path, source_stem: &str, program_id: u64) -> String {
    let comps: Vec<String> = root_prefix
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let expected_hex = format!("{program_id:016X}");

    // Walk backwards from the root_prefix to find a meaningful folder name
    // (skipping title IDs and generic Citra wrapper folders like `load` / `textures`).
    for comp in comps.iter().rev() {
        if comp.eq_ignore_ascii_case(&expected_hex) || is_title_id_name(comp) {
            continue;
        }
        if comp.eq_ignore_ascii_case("load")
            || comp.eq_ignore_ascii_case("textures")
            || comp.eq_ignore_ascii_case("mods")
        {
            continue;
        }
        return sanitize_mod_name(comp);
    }

    sanitize_mod_name(source_stem)
}

fn sanitize_mod_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .trim_start_matches('.')
        .chars()
        .filter(|&c| !matches!(c, '/' | '\\' | '\0' | ':'))
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() || cleaned == zakuro_core::mods::LOOSE {
        return "Imported Mod".to_owned();
    }
    if STANDARD_DIRS.iter().any(|part| part.eq_ignore_ascii_case(cleaned)) {
        return format!("{cleaned} Mod");
    }
    cleaned.to_owned()
}

// ---------------------------------------------------------------------------
// Staging helpers
// ---------------------------------------------------------------------------

static IMPORT_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_dot_dir(parent: &Path, label: &str) -> PathBuf {
    let pid = std::process::id();
    loop {
        let seq = IMPORT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{label}-{pid}-{seq}.tmp"));
        if !candidate.exists() {
            return candidate;
        }
    }
}

fn clean_and_normalize_stage(stage_dir: &Path, layout: RootLayout) -> io::Result<()> {
    remove_junk_recursive(stage_dir)?;
    if layout == RootLayout::Standard {
        // Normalize top-level standard part folders & code/exheader files to lowercase
        // so case-sensitive filesystems (Linux) match `zakuro_core::mods` expectations.
        for entry in fs::read_dir(stage_dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let lower = name.to_lowercase();
            let should_lower = STANDARD_DIRS.contains(&lower.as_str())
                || CODE_FILES.contains(&lower.as_str())
                || lower == EXHEADER_FILE;
            if should_lower && name != lower {
                let from = entry.path();
                let to = stage_dir.join(&lower);
                // On case-insensitive filesystems, rename via an intermediate name.
                let tmp = unique_dot_dir(stage_dir, ".ren");
                fs::rename(&from, &tmp)?;
                fs::rename(&tmp, &to)?;
            }
        }
        let exefs = stage_dir.join("exefs");
        if exefs.is_dir() {
            for entry in fs::read_dir(&exefs)? {
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                let lower = name.to_lowercase();
                if CODE_FILES.contains(&lower.as_str()) && name != lower {
                    let from = entry.path();
                    let to = exefs.join(&lower);
                    let tmp = unique_dot_dir(&exefs, ".ren");
                    fs::rename(&from, &tmp)?;
                    fs::rename(&tmp, &to)?;
                }
            }
        }
    }
    Ok(())
}

fn remove_junk_recursive(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("__MACOSX")
            || name.eq_ignore_ascii_case(".DS_Store")
            || name.eq_ignore_ascii_case("Thumbs.db")
        {
            if path.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        } else if path.is_dir() {
            remove_junk_recursive(&path)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::test_helpers::{deflate_rle_fixed, write_zip, ZipSpec};

    const PROGRAM_ID: u64 = 0x0004_0000_0003_0100;

    fn test_env(name: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "zakuro-mod-import-test-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        (root, data)
    }

    fn put(dir: &Path, rel: &str, bytes: &[u8]) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn preview_and_install_nested_wrapper_zip() {
        let (root, data) = test_env("nested-zip");
        let zip = root.join("CoolMod.zip");
        write_zip(
            &zip,
            &[
                ZipSpec::deflated_fixed("MyCoolMod/RomFS/sound/voice.bcwav", b"jp-voice"),
                ZipSpec::stored("__MACOSX/MyCoolMod/._voice", b"junk"),
            ],
        );

        let preview = preview_import(&zip, &data, PROGRAM_ID).unwrap();
        assert!(!preview.is_ambiguous());
        assert!(preview.requires_restart);
        let cand = preview.single().unwrap();
        assert_eq!(cand.root_prefix, PathBuf::from("MyCoolMod"));
        assert_eq!(cand.layout, RootLayout::Standard);
        assert_eq!(cand.suggested_name, "MyCoolMod");
        assert!(cand.changes_romfs);
        assert!(!cand.changes_code);
        assert!(cand.requires_restart);
        assert!(cand.duplicate_of.is_none());

        let report = install_mod(&preview, &InstallChoice::default(), &data, PROGRAM_ID).unwrap();
        assert_eq!(report.mod_name, "MyCoolMod");
        assert!(report.requires_restart);
        assert!(!report.reload_textures);
        assert_eq!(
            fs::read(report.installed_dir.join("romfs/sound/voice.bcwav")).unwrap(),
            b"jp-voice"
        );
        assert!(!report.installed_dir.join("__MACOSX").exists());

        let listed = zakuro_core::mods::list(&data, PROGRAM_ID);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "MyCoolMod");
        assert!(listed[0].enabled);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn preview_and_install_nested_title_id_texture_pack_no_restart() {
        let (root, data) = test_env("nested-tex");
        let zip = root.join("HD_Pack.zip");
        write_zip(
            &zip,
            &[
                ZipSpec::deflated_fixed("pack/0004000000030100/tex1_64x64.png", b"png-1"),
                ZipSpec::deflated_fixed("pack/0004000000030100/ui/btn.png", b"png-2"),
            ],
        );

        let preview = preview_import(&zip, &data, PROGRAM_ID).unwrap();
        assert!(!preview.is_ambiguous());
        assert!(!preview.requires_restart, "textures-only must not require restart");
        let cand = preview.single().unwrap();
        assert_eq!(cand.layout, RootLayout::TexturePack);
        assert_eq!(cand.suggested_name, "pack");
        assert!(cand.has_textures);
        assert!(!cand.changes_code);
        assert!(!cand.changes_romfs);
        assert!(!cand.requires_restart);

        let report = install_mod(&preview, &InstallChoice::default(), &data, PROGRAM_ID).unwrap();
        assert!(!report.requires_restart);
        assert!(report.reload_textures);
        assert_eq!(
            fs::read(report.installed_dir.join("textures/tex1_64x64.png")).unwrap(),
            b"png-1"
        );
        assert_eq!(
            fs::read(report.installed_dir.join("textures/ui/btn.png")).unwrap(),
            b"png-2"
        );
        assert_eq!(
            zakuro_core::mods::texture_packs(&data, PROGRAM_ID),
            vec![report.installed_dir.join("textures")]
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn preview_and_install_loose_code_and_loose_textures() {
        let (root, data) = test_env("loose");

        // Loose code.ips folder
        let code_folder = root.join("60 FPS");
        put(&code_folder, "code.ips", b"PATCHEOF");
        let code_preview = preview_import(&code_folder, &data, PROGRAM_ID).unwrap();
        let cand = code_preview.single().unwrap();
        assert_eq!(cand.suggested_name, "60 FPS");
        assert!(cand.changes_code);
        assert!(cand.requires_restart);
        let rep = install_mod(&code_preview, &InstallChoice::default(), &data, PROGRAM_ID).unwrap();
        assert!(rep.installed_dir.join("code.ips").is_file());
        assert!(rep.requires_restart);
        assert!(!rep.reload_textures);

        // Loose PNGs at archive root
        let tex_zip = root.join("HudIcons.zip");
        write_zip(
            &tex_zip,
            &[
                ZipSpec::stored("tex1_a.png", b"png-a"),
                ZipSpec::stored("pack.json", b"{}"),
            ],
        );
        let tex_preview = preview_import(&tex_zip, &data, PROGRAM_ID).unwrap();
        let tcand = tex_preview.single().unwrap();
        assert_eq!(tcand.layout, RootLayout::TexturePack);
        assert_eq!(tcand.suggested_name, "HudIcons");
        assert!(!tcand.requires_restart);
        let trep = install_mod(&tex_preview, &InstallChoice::default(), &data, PROGRAM_ID).unwrap();
        assert!(trep.installed_dir.join("textures/tex1_a.png").is_file());
        assert!(trep.reload_textures);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn detects_ambiguous_multi_root_bundle_and_installs_chosen_root() {
        let (root, data) = test_env("ambiguous");
        let zip = root.join("Bundle.zip");
        write_zip(
            &zip,
            &[
                ZipSpec::stored("ModAlpha/romfs/a.bin", b"alpha"),
                ZipSpec::stored("ModBeta/textures/b.png", b"beta"),
            ],
        );

        let preview = preview_import(&zip, &data, PROGRAM_ID).unwrap();
        assert!(preview.is_ambiguous());
        assert_eq!(preview.candidates.len(), 2);
        assert_eq!(preview.candidates[0].suggested_name, "ModAlpha");
        assert!(preview.candidates[0].requires_restart);
        assert_eq!(preview.candidates[1].suggested_name, "ModBeta");
        assert!(!preview.candidates[1].requires_restart);

        let choice = InstallChoice {
            candidate_index: 1,
            ..InstallChoice::default()
        };
        let report = install_mod(&preview, &choice, &data, PROGRAM_ID).unwrap();
        assert_eq!(report.mod_name, "ModBeta");
        assert!(!report.requires_restart);
        assert!(report.reload_textures);
        assert!(report.installed_dir.join("textures/b.png").is_file());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn detects_duplicates_and_supports_reject_or_replace() {
        let (root, data) = test_env("duplicates");
        let mods_dir = zakuro_core::mods::dir(&data, PROGRAM_ID);
        put(&mods_dir, "Undub/romfs/voice.bin", b"old-voice");
        put(&mods_dir, "Other/romfs/other.bin", b"other");

        // Save explicit Load Order: Other on top, Undub second (disabled).
        let mut order = zakuro_core::mods::list(&data, PROGRAM_ID);
        order.sort_by_key(|m| if m.name == "Other" { 0 } else { 1 });
        order[1].enabled = false;
        zakuro_core::mods::save(&data, PROGRAM_ID, &order).unwrap();

        let src = root.join("Undub");
        put(&src, "romfs/voice.bin", b"new-voice");

        let preview = preview_import(&src, &data, PROGRAM_ID).unwrap();
        assert_eq!(
            preview.single().unwrap().duplicate_of.as_deref(),
            Some("Undub")
        );
        assert_eq!(
            suggest_unique_name("Undub", &zakuro_core::mods::list(&data, PROGRAM_ID)),
            "Undub (2)"
        );

        // Reject leaves existing files untouched.
        let err = install_mod(&preview, &InstallChoice::default(), &data, PROGRAM_ID).unwrap_err();
        assert!(matches!(err, ModImportError::DuplicateName(_)));
        assert_eq!(
            fs::read(mods_dir.join("Undub/romfs/voice.bin")).unwrap(),
            b"old-voice"
        );

        // Replace swaps files atomically and keeps Load Order slot.
        let replace_choice = InstallChoice {
            candidate_index: 0,
            mod_name: None,
            duplicate_action: DuplicateAction::Replace,
            enable: true,
        };
        let report = install_mod(&preview, &replace_choice, &data, PROGRAM_ID).unwrap();
        assert!(report.replaced_existing);
        assert_eq!(
            fs::read(mods_dir.join("Undub/romfs/voice.bin")).unwrap(),
            b"new-voice"
        );
        let after = zakuro_core::mods::list(&data, PROGRAM_ID);
        assert_eq!(
            after.iter().map(|m| (m.name.as_str(), m.enabled)).collect::<Vec<_>>(),
            vec![("Other", true), ("Undub", true)]
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn reports_conflicts_with_existing_enabled_mods_only() {
        let (root, data) = test_env("conflicts");
        let mods_dir = zakuro_core::mods::dir(&data, PROGRAM_ID);
        put(&mods_dir, "TopMod/romfs/Data/model.bin", b"top");
        put(&mods_dir, "TopMod/exefs/code.bin", b"top-code");
        put(&mods_dir, "DisabledMod/romfs/Data/model.bin", b"disabled");
        put(&mods_dir, "TexMod/textures/tex1.png", b"old-tex");

        let mut order = zakuro_core::mods::list(&data, PROGRAM_ID);
        for m in &mut order {
            if m.name == "DisabledMod" {
                m.enabled = false;
            }
        }
        zakuro_core::mods::save(&data, PROGRAM_ID, &order).unwrap();

        let src = root.join("Incoming");
        put(&src, "romfs/data/MODEL.bin", b"new");
        put(&src, "code.bin", b"new-code");
        put(&src, "textures/TEX1.png", b"new-tex");

        let preview = preview_import(&src, &data, PROGRAM_ID).unwrap();
        let cand = preview.single().unwrap();
        assert!(cand.requires_restart);
        assert!(cand.changes_code);

        let by_path: BTreeMap<String, Vec<String>> = cand
            .conflicts
            .iter()
            .map(|c| (c.path.to_lowercase(), c.existing_mods.clone()))
            .collect();
        assert_eq!(by_path.get("code.bin"), Some(&vec!["TopMod".to_owned()]));
        assert_eq!(
            by_path.get("romfs/data/model.bin"),
            Some(&vec!["TopMod".to_owned()])
        );
        assert_eq!(
            by_path.get("textures/tex1.png"),
            Some(&vec!["TexMod".to_owned()])
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn failed_import_leaves_existing_mods_and_load_order_unchanged() {
        let (root, data) = test_env("rollback");
        let mods_dir = zakuro_core::mods::dir(&data, PROGRAM_ID);
        put(&mods_dir, "Existing/romfs/a.bin", b"keep-me");
        let initial_mods = zakuro_core::mods::list(&data, PROGRAM_ID);
        zakuro_core::mods::save(&data, PROGRAM_ID, &initial_mods).unwrap();
        let mods_toml_before = fs::read_to_string(mods_dir.join("mods.toml")).unwrap();

        // Build a zip bomb disguised with a small header size so preview succeeds
        // but install_mod fails during bounded extraction.
        let bomb_zip = root.join("BombMod.zip");
        let payload = deflate_rle_fixed(b'Z', 32 * 1024);
        let mut spec = ZipSpec::deflated_raw("romfs/bomb.bin", &[], payload);
        spec.uncompressed_override = Some(16);
        write_zip(&bomb_zip, &[spec]);

        let tight = ExtractLimits {
            max_entries: 64,
            max_entry_bytes: 1024,
            max_total_bytes: 2048,
            max_depth: 8,
        };
        let preview = preview_import_with_limits(&bomb_zip, &data, PROGRAM_ID, tight).unwrap();

        // Even when attempting to Replace "Existing", failure must leave Existing & mods.toml untouched.
        let choice = InstallChoice {
            candidate_index: 0,
            mod_name: Some("Existing".to_owned()),
            duplicate_action: DuplicateAction::Replace,
            enable: true,
        };
        let err = install_mod(&preview, &choice, &data, PROGRAM_ID).unwrap_err();
        assert!(matches!(
            err,
            ModImportError::Archive(ArchiveError::EntryTooLarge { .. })
        ));

        assert_eq!(
            fs::read(mods_dir.join("Existing/romfs/a.bin")).unwrap(),
            b"keep-me"
        );
        assert_eq!(
            fs::read_to_string(mods_dir.join("mods.toml")).unwrap(),
            mods_toml_before
        );
        // No leftover temp directories inside mods_dir.
        let leftover: Vec<String> = fs::read_dir(&mods_dir)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftover.is_empty(), "leftover staging dirs: {leftover:?}");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn variant_only_pack_keeps_its_manifest_and_folders() {
        let (root, data) = test_env("variant-pack");
        let src = root.join("MyPack");
        put(&src, "settings.toml", include_bytes!("../../../kiu/examples/marker-pack/settings.toml"));
        put(&src, "variants/contrast/textures/tex1.png", b"png");
        let preview = preview_import(&src, &data, PROGRAM_ID).unwrap();
        let report = install_mod(&preview, &InstallChoice::default(), &data, PROGRAM_ID).unwrap();
        assert!(report.reload_textures);
        assert!(report.installed_dir.join("settings.toml").is_file());
        assert!(report.installed_dir.join("variants/contrast/textures/tex1.png").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dynamic_input_textures_only_does_not_require_restart() {
        let (root, data) = test_env("dit");
        let src = root.join("XboxPrompts");
        put(&src, "dynamic_input_textures/buttons.json", b"{}");
        put(&src, "dynamic_input_textures/a.png", b"png");

        let preview = preview_import(&src, &data, PROGRAM_ID).unwrap();
        let cand = preview.single().unwrap();
        assert!(cand.has_dynamic_input_textures);
        assert!(!cand.requires_restart);

        let report = install_mod(&preview, &InstallChoice::default(), &data, PROGRAM_ID).unwrap();
        assert!(!report.requires_restart);
        assert!(report.reload_textures);
        assert_eq!(
            zakuro_core::mods::dynamic_input_texture_dirs(&data, PROGRAM_ID),
            vec![report.installed_dir.join("dynamic_input_textures")]
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rejects_invalid_mod_names_and_unrecognized_archives() {
        let (root, data) = test_env("invalid");
        let empty_zip = root.join("readme_only.zip");
        write_zip(&empty_zip, &[ZipSpec::stored("README.txt", b"hello")]);
        assert!(matches!(
            preview_import(&empty_zip, &data, PROGRAM_ID),
            Err(ModImportError::NoModFound)
        ));

        let valid_src = root.join("ValidMod");
        put(&valid_src, "romfs/a.bin", b"a");
        let preview = preview_import(&valid_src, &data, PROGRAM_ID).unwrap();

        for bad_name in ["", "   ", ".hidden", "romfs", "Textures", "a/b", zakuro_core::mods::LOOSE] {
            let choice = InstallChoice {
                mod_name: Some(bad_name.to_owned()),
                ..InstallChoice::default()
            };
            assert!(
                matches!(
                    install_mod(&preview, &choice, &data, PROGRAM_ID),
                    Err(ModImportError::InvalidModName(_))
                ),
                "expected InvalidModName for {bad_name:?}"
            );
        }

        let _ = fs::remove_dir_all(root);
    }
}
