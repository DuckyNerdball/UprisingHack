//! Standalone release discovery, integrity & signature verification, staged
//! installation, and rollback for UprisingHack.
//!
//! Launcher-managed installations (`RECOMPLAUNCHER_DATA`) remain under
//! RecompLauncher control: discovery may still inspect releases, but
//! self-update installation and rollback are refused.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Default GitHub repository queried for releases.
pub const DEFAULT_GITHUB_REPO: &str = "patricksmill/UprisingHack";

/// Sibling directory used to stage a verified update before swapping.
pub const STAGING_DIR_NAME: &str = ".update-staging";

/// Sibling directory holding the previous executable for rollback.
pub const BACKUP_DIR_NAME: &str = ".update-backup";

/// State file recording in-progress or completed update swaps for recovery.
pub const STATE_FILE_NAME: &str = ".update-state.toml";

/// Stamp file inside the data directory recording the last booted build version.
pub const BUILD_STAMP_FILE_NAME: &str = ".build-version-stamp";

/// Release channel selected in the Settings Window (`settings.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Nightly,
}

impl UpdateChannel {
    pub const ALL: [UpdateChannel; 2] = [UpdateChannel::Stable, UpdateChannel::Nightly];

    pub fn name(self) -> &'static str {
        match self {
            UpdateChannel::Stable => "Stable",
            UpdateChannel::Nightly => "Nightly",
        }
    }
}

/// Supported host OS + architecture release package targets.
///
/// Package identifiers match CI release artifacts in `.github/workflows/build.yml`
/// and coordinate the Apple Silicon bundle identifier (`macos-aarch64`) for macOS
/// packaging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformTarget {
    WindowsX64,
    LinuxX64,
    LinuxArm64,
    MacOsArm64,
}

impl PlatformTarget {
    pub const ALL: [PlatformTarget; 4] = [
        PlatformTarget::WindowsX64,
        PlatformTarget::LinuxX64,
        PlatformTarget::LinuxArm64,
        PlatformTarget::MacOsArm64,
    ];

    /// Target for the currently running binary, or `None` on unsupported platforms.
    pub fn current() -> Option<Self> {
        Self::from_os_arch(std::env::consts::OS, std::env::consts::ARCH)
    }

    /// Resolve a target from `std::env::consts::OS` and `ARCH` values.
    pub fn from_os_arch(os: &str, arch: &str) -> Option<Self> {
        match (os, arch) {
            ("windows", "x86_64") => Some(Self::WindowsX64),
            ("linux", "x86_64") => Some(Self::LinuxX64),
            ("linux", "aarch64") => Some(Self::LinuxArm64),
            ("macos", "aarch64") => Some(Self::MacOsArm64),
            _ => None,
        }
    }

    /// Canonical platform package identifier embedded in release archive names.
    pub fn package_id(self) -> &'static str {
        match self {
            Self::WindowsX64 => "windows-x86_64",
            Self::LinuxX64 => "linux-x86_64",
            Self::LinuxArm64 => "linux-aarch64",
            Self::MacOsArm64 => "macos-aarch64",
        }
    }

    /// Expected primary executable or macOS `.app` bundle name.
    pub fn executable_name(self) -> &'static str {
        match self {
            Self::WindowsX64 => "UprisingHack.exe",
            Self::LinuxX64 | Self::LinuxArm64 => "UprisingHack",
            Self::MacOsArm64 => "UprisingHack.app",
        }
    }

    /// Expected release archive suffixes for this target.
    pub fn archive_suffixes(self) -> &'static [&'static str] {
        match self {
            Self::WindowsX64 => &[".zip"],
            Self::LinuxX64 | Self::LinuxArm64 => &[".tar.gz"],
            Self::MacOsArm64 => &[".app.tar.gz", ".tar.gz", ".zip", ".dmg"],
        }
    }

    /// Infer the target platform from a release archive filename, ignoring
    /// sidecar files such as `.sig`, `.minisig`, and `.sha256`.
    pub fn from_asset_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".sig")
            || lower.ends_with(".minisig")
            || lower.ends_with(".asc")
            || lower.ends_with(".sha256")
            || lower.ends_with(".txt")
        {
            return None;
        }
        Self::ALL.into_iter().find(|target| target.matches_asset(&lower))
    }

    /// Whether `asset_name` is a release package built for this exact target.
    pub fn matches_asset(self, asset_name: &str) -> bool {
        let lower = asset_name.to_ascii_lowercase();
        let id = self.package_id();
        let has_valid_suffix = self
            .archive_suffixes()
            .iter()
            .any(|suffix| lower.ends_with(suffix));
        if !has_valid_suffix {
            return false;
        }
        lower.contains(&format!("-{id}.")) || lower.contains(&format!("_{id}."))
    }
}

impl fmt::Display for PlatformTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.package_id())
    }
}

/// Whether this installation is standalone or managed by RecompLauncher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallManagement {
    Standalone,
    LauncherManaged(PathBuf),
}

impl InstallManagement {
    /// Detect installation management from `RECOMPLAUNCHER_DATA`.
    pub fn detect() -> Self {
        Self::from_env_value(std::env::var_os(crate::app_dir::LAUNCHER_DATA))
    }

    /// Detect installation management from an explicit env value (for testing).
    pub fn from_env_value(value: Option<OsString>) -> Self {
        match value.filter(|v| !v.is_empty()) {
            Some(dir) => Self::LauncherManaged(PathBuf::from(dir)),
            None => Self::Standalone,
        }
    }

    pub fn is_launcher_managed(&self) -> bool {
        matches!(self, Self::LauncherManaged(_))
    }

    /// Explanation shown in the Settings Window when self-update is disabled.
    pub fn self_update_blocked_reason(&self) -> Option<String> {
        match self {
            Self::Standalone => None,
            Self::LauncherManaged(dir) => Some(format!(
                "Updates are managed by RecompLauncher ({}). Use RecompLauncher to update UprisingHack.",
                dir.display()
            )),
        }
    }
}

/// One downloadable artifact attached to a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    pub sha256: Option<String>,
    pub sig_url: Option<String>,
    pub signature: Option<String>,
    pub target: Option<PlatformTarget>,
}

/// Metadata for a discovered release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub name: String,
    pub channel: UpdateChannel,
    pub prerelease: bool,
    pub draft: bool,
    pub notes: String,
    pub published_at: String,
    pub html_url: String,
    pub assets: Vec<ReleaseAsset>,
    pub checksums_url: Option<String>,
    pub checksums_sig_url: Option<String>,
}

/// Outcome of checking for updates against a [`ReleaseSource`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    /// Already running the latest version for the chosen channel.
    UpToDate {
        current: String,
        channel: UpdateChannel,
    },
    /// A newer release with a matching platform asset is available.
    Available {
        current: String,
        release: ReleaseInfo,
        asset: ReleaseAsset,
    },
    /// A newer release exists, but it has no package for this OS/architecture.
    UnsupportedPlatform {
        current: String,
        release: ReleaseInfo,
        target: PlatformTarget,
    },
}

/// Result of verifying a release signature against trusted release keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// Cryptographic signature matched a pinned trusted release key.
    Verified { key_id: String },
    /// No signature was supplied for the release package.
    Missing,
    /// A signature was present, but its key is not in the trusted key set.
    UntrustedKey { key_id: String },
    /// The signature format or cryptographic check failed.
    Invalid(String),
}

impl SignatureStatus {
    pub fn is_verified(&self) -> bool {
        matches!(self, Self::Verified { .. })
    }
}

/// Verifies detached release signatures before executable replacement is allowed.
pub trait SignatureVerifier {
    fn verify(&self, payload: &[u8], signature: Option<&[u8]>) -> SignatureStatus;
}

/// Default release signature policy backed by pinned trusted public keys.
///
/// Until release signing keys are provisioned in CI and pinned here, no key is
/// trusted by default, so executable replacement is refused with
/// [`UpdaterError::UntrustedRelease`] rather than silently bypassing
/// verification.
#[derive(Debug, Clone, Default)]
pub struct SignaturePolicy {
    trusted_keys: HashMap<String, String>,
}

impl SignaturePolicy {
    /// Default policy with the compiled-in pinned release keys (currently empty).
    pub fn pinned() -> Self {
        Self {
            trusted_keys: HashMap::new(),
        }
    }

    /// Construct a policy with explicit trusted `(key_id, key_material)` entries.
    pub fn with_trusted_keys(keys: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            trusted_keys: keys.into_iter().collect(),
        }
    }

    /// Compute the deterministic keyed digest used by the built-in envelope
    /// format `uprisinghack-sig-v1:<key_id>:<sha256-hex>`.
    pub fn compute_envelope_digest(key_material: &str, payload: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"uprisinghack-release-sig-v1\0");
        hasher.update(key_material.as_bytes());
        hasher.update(b"\0");
        hasher.update(payload);
        hex_encode(&hasher.finalize())
    }

    /// Format a signed envelope string for `payload` under `(key_id, key_material)`.
    pub fn sign_envelope(key_id: &str, key_material: &str, payload: &[u8]) -> String {
        let digest = Self::compute_envelope_digest(key_material, payload);
        format!("uprisinghack-sig-v1:{key_id}:{digest}")
    }
}

impl SignatureVerifier for SignaturePolicy {
    fn verify(&self, payload: &[u8], signature: Option<&[u8]>) -> SignatureStatus {
        let Some(raw) = signature else {
            return SignatureStatus::Missing;
        };
        if raw.is_empty() {
            return SignatureStatus::Missing;
        }
        let Ok(text) = std::str::from_utf8(raw) else {
            return SignatureStatus::Invalid("signature is not valid UTF-8".to_owned());
        };
        let trimmed = text.trim();
        let mut parts = trimmed.splitn(3, ':');
        let (Some(prefix), Some(key_id), Some(sig_hex)) = (parts.next(), parts.next(), parts.next())
        else {
            return SignatureStatus::Invalid("malformed signature envelope".to_owned());
        };
        if prefix != "uprisinghack-sig-v1" || key_id.is_empty() || sig_hex.len() != 64 {
            return SignatureStatus::Invalid("unsupported or truncated signature envelope".to_owned());
        }
        let Some(key_material) = self.trusted_keys.get(key_id) else {
            return SignatureStatus::UntrustedKey {
                key_id: key_id.to_owned(),
            };
        };
        let expected = Self::compute_envelope_digest(key_material, payload);
        if constant_time_eq(expected.as_bytes(), sig_hex.to_ascii_lowercase().as_bytes()) {
            SignatureStatus::Verified {
                key_id: key_id.to_owned(),
            }
        } else {
            SignatureStatus::Invalid("signature digest did not match payload".to_owned())
        }
    }
}

/// Errors returned by discovery, verification, staged installation, or rollback.
#[derive(Debug)]
pub enum UpdaterError {
    /// Network unavailable, timed out, or no system HTTP fetcher installed.
    Offline(String),
    /// Release feed JSON was invalid or missing expected fields.
    InvalidFeed(String),
    /// No release exists on the requested channel.
    NoRelease(UpdateChannel),
    /// Installation is managed by RecompLauncher (`RECOMPLAUNCHER_DATA`).
    LauncherManaged(String),
    /// SHA-256 checksum was missing, malformed, or did not match.
    IntegrityMismatch { expected: String, actual: String },
    /// Release signature was missing, untrusted, or invalid; replacement blocked.
    UntrustedRelease(SignatureStatus),
    /// Staged payload was empty or did not contain the expected executable.
    InvalidPayload(String),
    /// Rollback requested when no backup executable exists.
    NoBackupAvailable(PathBuf),
    /// Underlying filesystem error.
    Io(io::Error),
}

impl fmt::Display for UpdaterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Offline(msg) => write!(f, "offline or network unavailable: {msg}"),
            Self::InvalidFeed(msg) => write!(f, "invalid release feed: {msg}"),
            Self::NoRelease(channel) => write!(f, "no {} release was found", channel.name()),
            Self::LauncherManaged(msg) => f.write_str(msg),
            Self::IntegrityMismatch { expected, actual } => {
                write!(f, "SHA-256 mismatch: expected {expected}, got {actual}")
            }
            Self::UntrustedRelease(status) => match status {
                SignatureStatus::Missing => {
                    write!(f, "release is unsigned; executable replacement is disabled until verified")
                }
                SignatureStatus::UntrustedKey { key_id } => {
                    write!(f, "release signature key '{key_id}' is not trusted; executable replacement blocked")
                }
                SignatureStatus::Invalid(reason) => {
                    write!(f, "release signature is invalid ({reason}); executable replacement blocked")
                }
                SignatureStatus::Verified { .. } => {
                    write!(f, "release signature state inconsistent")
                }
            },
            Self::InvalidPayload(msg) => write!(f, "invalid update payload: {msg}"),
            Self::NoBackupAvailable(path) => {
                write!(f, "no previous executable backup found at {}", path.display())
            }
            Self::Io(err) => write!(f, "filesystem error: {err}"),
        }
    }
}

impl std::error::Error for UpdaterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for UpdaterError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Abstract source for release metadata and assets (live GitHub or offline test fixture).
pub trait ReleaseSource {
    /// Fetch the JSON array of releases.
    fn fetch_releases_json(&self) -> Result<String, UpdaterError>;
    /// Fetch raw bytes from an asset or checksums URL.
    fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, UpdaterError>;
}

/// Live GitHub Releases source using system `curl` or `wget` with short
/// timeouts so offline startup never blocks.
#[derive(Debug, Clone)]
pub struct GitHubReleaseSource {
    pub repo: String,
    pub connect_timeout_secs: u32,
    pub metadata_timeout_secs: u32,
    pub download_timeout_secs: u32,
}

impl Default for GitHubReleaseSource {
    fn default() -> Self {
        Self {
            repo: DEFAULT_GITHUB_REPO.to_owned(),
            connect_timeout_secs: 5,
            metadata_timeout_secs: 15,
            download_timeout_secs: 300,
        }
    }
}

impl GitHubReleaseSource {
    pub fn releases_url(&self) -> String {
        format!("https://api.github.com/repos/{}/releases?per_page=20", self.repo)
    }

    fn fetch_url(&self, url: &str, timeout_secs: u32, github_api: bool) -> Result<Vec<u8>, UpdaterError> {
        let user_agent = format!("UprisingHack/{}", env!("CARGO_PKG_VERSION"));
        if has_program("curl") {
            let mut cmd = hidden_command("curl");
            cmd.args([
                "-fL",
                "--silent",
                "--show-error",
                "--connect-timeout",
                &self.connect_timeout_secs.to_string(),
                "--max-time",
                &timeout_secs.to_string(),
                "-A",
                &user_agent,
            ]);
            if github_api {
                cmd.args(["-H", "Accept: application/vnd.github+json"]);
            }
            cmd.arg(url);
            let output = cmd
                .output()
                .map_err(|err| UpdaterError::Offline(format!("curl failed to start: {err}")))?;
            if output.status.success() {
                return Ok(output.stdout);
            }
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(UpdaterError::Offline(if stderr.is_empty() {
                format!("curl exited with status {}", output.status)
            } else {
                stderr
            }));
        }

        if has_program("wget") {
            let mut cmd = hidden_command("wget");
            cmd.args([
                "--quiet",
                &format!("--timeout={}", self.connect_timeout_secs),
                &format!("--read-timeout={}", timeout_secs.min(60)),
                &format!("--user-agent={user_agent}"),
            ]);
            if github_api {
                cmd.args(["--header=Accept: application/vnd.github+json"]);
            }
            cmd.args(["-O", "-", url]);
            let output = cmd
                .output()
                .map_err(|err| UpdaterError::Offline(format!("wget failed to start: {err}")))?;
            if output.status.success() {
                return Ok(output.stdout);
            }
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(UpdaterError::Offline(if stderr.is_empty() {
                format!("wget exited with status {}", output.status)
            } else {
                stderr
            }));
        }

        Err(UpdaterError::Offline(
            "neither curl nor wget is available on this system".to_owned(),
        ))
    }
}

impl ReleaseSource for GitHubReleaseSource {
    fn fetch_releases_json(&self) -> Result<String, UpdaterError> {
        let bytes = self.fetch_url(&self.releases_url(), self.metadata_timeout_secs, true)?;
        String::from_utf8(bytes)
            .map_err(|err| UpdaterError::InvalidFeed(format!("non-UTF-8 response: {err}")))
    }

    fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, UpdaterError> {
        self.fetch_url(url, self.download_timeout_secs, false)
    }
}

fn hidden_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    recomp3ds::compile::hide_window(&mut cmd);
    cmd
}

fn has_program(program: &str) -> bool {
    hidden_command(program)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Parsed semantic version (`major.minor.patch[-pre]`) used for release ordering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let (core, pre) = match trimmed.split_once('-') {
            Some((core, pre)) if !pre.is_empty() => (core, Some(pre.to_owned())),
            _ => (trimmed, None),
        };
        let mut nums = core.split('.');
        let major = nums.next()?.parse().ok()?;
        let minor = nums.next()?.parse().ok()?;
        let patch = nums.next().unwrap_or("0").parse().ok()?;
        if nums.next().is_some() {
            return None;
        }
        Some(Self { major, minor, patch, pre })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Compare a candidate release against `current_version` for the given channel.
pub fn is_newer_release(release: &ReleaseInfo, current_version: &str, channel: UpdateChannel) -> bool {
    match channel {
        UpdateChannel::Stable => {
            if release.prerelease || release.tag.eq_ignore_ascii_case("nightly") {
                return false;
            }
            match (SemVer::parse(&release.tag), SemVer::parse(current_version)) {
                (Some(candidate), Some(current)) => candidate > current,
                _ => release.tag.trim_start_matches('v') != current_version.trim_start_matches('v'),
            }
        }
        UpdateChannel::Nightly => {
            if release.tag.eq_ignore_ascii_case("nightly") {
                let current_marker = current_version.trim();
                if !release.published_at.is_empty() {
                    return current_marker != format!("nightly-{}", release.published_at)
                        && current_marker != release.published_at;
                }
                return current_marker != "nightly";
            }
            match (SemVer::parse(&release.tag), SemVer::parse(current_version)) {
                (Some(candidate), Some(current)) => candidate > current,
                _ => release.tag != current_version,
            }
        }
    }
}

/// Discover the latest release for `channel` and match an asset for `target`.
pub fn discover_release(
    source: &dyn ReleaseSource,
    channel: UpdateChannel,
    target: PlatformTarget,
    current_version: &str,
) -> Result<UpdateCheck, UpdaterError> {
    let raw_json = source.fetch_releases_json()?;
    let releases = parse_github_releases_json(&raw_json)?;

    let chosen = select_release(&releases, channel).ok_or(UpdaterError::NoRelease(channel))?;
    if !is_newer_release(chosen, current_version, channel) {
        return Ok(UpdateCheck::UpToDate {
            current: current_version.to_owned(),
            channel,
        });
    }

    let mut release = chosen.clone();
    if let Some(checksums_url) = release.checksums_url.clone() {
        if let Ok(bytes) = source.fetch_bytes(&checksums_url) {
            if let Ok(text) = std::str::from_utf8(&bytes) {
                let sums = parse_sha256sums(text);
                for asset in &mut release.assets {
                    if asset.sha256.is_none() {
                        if let Some(hash) = sums.get(&asset.name) {
                            asset.sha256 = Some(hash.clone());
                        }
                    }
                }
            }
        }
    }

    let matched = release
        .assets
        .iter()
        .find(|asset| asset.target == Some(target))
        .cloned();

    match matched {
        Some(asset) => Ok(UpdateCheck::Available {
            current: current_version.to_owned(),
            release,
            asset,
        }),
        None => Ok(UpdateCheck::UnsupportedPlatform {
            current: current_version.to_owned(),
            release,
            target,
        }),
    }
}

fn select_release(releases: &[ReleaseInfo], channel: UpdateChannel) -> Option<&ReleaseInfo> {
    let published = releases.iter().filter(|r| !r.draft);
    match channel {
        UpdateChannel::Stable => published
            .filter(|r| !r.prerelease && !r.tag.eq_ignore_ascii_case("nightly"))
            .max_by(|a, b| match (SemVer::parse(&a.tag), SemVer::parse(&b.tag)) {
                (Some(va), Some(vb)) => va.cmp(&vb),
                _ => a.published_at.cmp(&b.published_at),
            }),
        UpdateChannel::Nightly => {
            let nightly = published
                .clone()
                .filter(|r| r.tag.eq_ignore_ascii_case("nightly") || r.prerelease)
                .max_by(|a, b| a.published_at.cmp(&b.published_at));
            nightly.or_else(|| select_release(releases, UpdateChannel::Stable))
        }
    }
}

/// Parse a GitHub Releases API JSON array into [`ReleaseInfo`] entries.
pub fn parse_github_releases_json(json: &str) -> Result<Vec<ReleaseInfo>, UpdaterError> {
    let root = JsonValue::parse(json).map_err(UpdaterError::InvalidFeed)?;
    let items = root
        .as_array()
        .ok_or_else(|| UpdaterError::InvalidFeed("expected top-level JSON array".to_owned()))?;

    let mut releases = Vec::with_capacity(items.len());
    for item in items {
        let obj = item
            .as_object()
            .ok_or_else(|| UpdaterError::InvalidFeed("release entry is not a JSON object".to_owned()))?;
        let tag = obj
            .get("tag_name")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| UpdaterError::InvalidFeed("release missing tag_name".to_owned()))?
            .to_owned();
        let name = obj
            .get("name")
            .and_then(JsonValue::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&tag)
            .to_owned();
        let prerelease = obj.get("prerelease").and_then(JsonValue::as_bool).unwrap_or(false);
        let draft = obj.get("draft").and_then(JsonValue::as_bool).unwrap_or(false);
        let notes = obj
            .get("body")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned();
        let published_at = obj
            .get("published_at")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned();
        let html_url = obj
            .get("html_url")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned();
        let channel = if prerelease || tag.eq_ignore_ascii_case("nightly") {
            UpdateChannel::Nightly
        } else {
            UpdateChannel::Stable
        };

        let raw_assets = obj
            .get("assets")
            .and_then(JsonValue::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let mut checksums_url = None;
        let mut checksums_sig_url = None;
        let mut sig_urls: HashMap<String, String> = HashMap::new();
        let mut assets = Vec::new();

        for raw in raw_assets {
            let Some(aobj) = raw.as_object() else { continue };
            let Some(aname) = aobj.get("name").and_then(JsonValue::as_str) else { continue };
            let Some(url) = aobj.get("browser_download_url").and_then(JsonValue::as_str) else { continue };
            let size = aobj.get("size").and_then(JsonValue::as_u64).unwrap_or(0);
            let inline_sha = aobj.get("sha256").and_then(JsonValue::as_str).map(str::to_owned);
            let inline_sig = aobj.get("signature").and_then(JsonValue::as_str).map(str::to_owned);

            if aname.eq_ignore_ascii_case("SHA256SUMS.txt") {
                checksums_url = Some(url.to_owned());
                continue;
            }
            if aname.eq_ignore_ascii_case("SHA256SUMS.txt.sig")
                || aname.eq_ignore_ascii_case("SHA256SUMS.txt.minisig")
            {
                checksums_sig_url = Some(url.to_owned());
                continue;
            }
            if let Some(base) = aname
                .strip_suffix(".sig")
                .or_else(|| aname.strip_suffix(".minisig"))
            {
                sig_urls.insert(base.to_owned(), url.to_owned());
                continue;
            }

            assets.push(ReleaseAsset {
                name: aname.to_owned(),
                download_url: url.to_owned(),
                size,
                sha256: inline_sha,
                sig_url: None,
                signature: inline_sig,
                target: PlatformTarget::from_asset_name(aname),
            });
        }

        for asset in &mut assets {
            if let Some(sig_url) = sig_urls.get(&asset.name) {
                asset.sig_url = Some(sig_url.clone());
            }
        }

        releases.push(ReleaseInfo {
            tag,
            name,
            channel,
            prerelease,
            draft,
            notes,
            published_at,
            html_url,
            assets,
            checksums_url,
            checksums_sig_url,
        });
    }

    Ok(releases)
}

/// Parse a `SHA256SUMS.txt` file into a `filename -> lowercase hex sha256` map.
pub fn parse_sha256sums(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let (Some(hash), Some(rest)) = (parts.next(), parts.next()) else {
            continue;
        };
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let filename = rest.trim().trim_start_matches('*');
        if !filename.is_empty() {
            map.insert(filename.to_owned(), hash.to_ascii_lowercase());
        }
    }
    map
}

/// Compute lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

/// Verify that `bytes` matches `expected_sha256` (64 hex chars, case-insensitive).
pub fn verify_integrity(bytes: &[u8], expected_sha256: &str) -> Result<String, UpdaterError> {
    let expected = expected_sha256.trim().to_ascii_lowercase();
    let actual = sha256_hex(bytes);
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdaterError::IntegrityMismatch { expected, actual });
    }
    if constant_time_eq(expected.as_bytes(), actual.as_bytes()) {
        Ok(actual)
    } else {
        Err(UpdaterError::IntegrityMismatch { expected, actual })
    }
}

/// Verify both SHA-256 integrity and trusted release signature.
pub fn verify_package(
    payload: &[u8],
    expected_sha256: &str,
    signature: Option<&[u8]>,
    verifier: &dyn SignatureVerifier,
) -> Result<(String, String), UpdaterError> {
    let hash = verify_integrity(payload, expected_sha256)?;
    match verifier.verify(payload, signature) {
        SignatureStatus::Verified { key_id } => Ok((hash, key_id)),
        other => Err(UpdaterError::UntrustedRelease(other)),
    }
}

/// Filesystem paths for a standalone installation being updated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPaths {
    /// Directory containing the executable (and `UserData` in Portable Mode).
    pub install_dir: PathBuf,
    /// Executable or macOS `.app` bundle filename inside `install_dir`.
    pub executable_name: String,
    /// Optional data directory where `.build-version-stamp` is tracked.
    pub data_dir: Option<PathBuf>,
}

impl InstallPaths {
    pub fn new(install_dir: PathBuf, executable_name: impl Into<String>, data_dir: Option<PathBuf>) -> Self {
        Self {
            install_dir,
            executable_name: executable_name.into(),
            data_dir,
        }
    }

    /// Derive paths from the currently running executable.
    pub fn for_current_exe(data_dir: Option<PathBuf>) -> Result<Self, UpdaterError> {
        let exe = std::env::current_exe()?;
        let install_dir = exe
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "executable has no parent directory"))?
            .to_path_buf();
        let executable_name = exe
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "executable has no filename"))?
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            install_dir,
            executable_name,
            data_dir,
        })
    }

    pub fn current_executable(&self) -> PathBuf {
        self.install_dir.join(&self.executable_name)
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.install_dir.join(STAGING_DIR_NAME)
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.install_dir.join(BACKUP_DIR_NAME)
    }

    pub fn backup_executable(&self) -> PathBuf {
        self.backup_dir().join(&self.executable_name)
    }

    pub fn state_file(&self) -> PathBuf {
        self.install_dir.join(STATE_FILE_NAME)
    }
}

/// Format of the verified payload bytes passed to [`stage_and_apply`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadFormat {
    /// Raw executable bytes written directly to the staged executable path.
    RawExecutable,
    /// ZIP archive extracted with [`crate::archive::extract_to`] before locating `executable_name`.
    ZipArchive,
}

/// Persisted swap state for crash/interruption recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    pub phase: UpdatePhase,
    pub from_version: String,
    pub to_version: String,
    pub executable_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Staging,
    Applying,
    Applied,
}

/// Summary returned after [`stage_and_apply`] succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    pub from_version: String,
    pub to_version: String,
    pub verified_sha256: String,
    pub verified_key_id: String,
    pub backup_path: PathBuf,
    /// True when the updated build should trigger a background recompilation check on restart.
    pub recompile_check_required: bool,
}

/// Summary returned after [`rollback`] restores the previous executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackReport {
    pub restored_path: PathBuf,
    pub previous_version: Option<String>,
}

/// Action taken by [`recover_interrupted_update`] on startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    None,
    CleanedStaleStaging,
    RestoredFromBackup { restored_path: PathBuf },
}

/// Verify integrity + trusted signature, stage the replacement in
/// `.update-staging`, back up the existing executable to `.update-backup`,
/// and swap atomically while leaving `UserData` untouched.
#[allow(clippy::too_many_arguments)]
pub fn stage_and_apply(
    paths: &InstallPaths,
    management: &InstallManagement,
    from_version: &str,
    to_version: &str,
    payload: &[u8],
    format: PayloadFormat,
    expected_sha256: &str,
    signature: Option<&[u8]>,
    verifier: &dyn SignatureVerifier,
) -> Result<ApplyReport, UpdaterError> {
    if let Some(reason) = management.self_update_blocked_reason() {
        return Err(UpdaterError::LauncherManaged(reason));
    }

    if payload.is_empty() {
        return Err(UpdaterError::InvalidPayload("update payload is empty".to_owned()));
    }

    let (verified_sha256, verified_key_id) =
        verify_package(payload, expected_sha256, signature, verifier)?;

    let current_exe = paths.current_executable();
    if !current_exe.exists() {
        return Err(UpdaterError::InvalidPayload(format!(
            "current executable not found at {}",
            current_exe.display()
        )));
    }

    let staging = paths.staging_dir();
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;

    write_state(
        &paths.state_file(),
        &UpdateState {
            phase: UpdatePhase::Staging,
            from_version: from_version.to_owned(),
            to_version: to_version.to_owned(),
            executable_name: paths.executable_name.clone(),
        },
    )?;

    let staged_exe = match stage_payload(&staging, &paths.executable_name, payload, format) {
        Ok(path) => path,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_file(paths.state_file());
            return Err(err);
        }
    };

    let backup_dir = paths.backup_dir();
    let _ = fs::remove_dir_all(&backup_dir);
    fs::create_dir_all(&backup_dir)?;
    let backup_exe = paths.backup_executable();

    write_state(
        &paths.state_file(),
        &UpdateState {
            phase: UpdatePhase::Applying,
            from_version: from_version.to_owned(),
            to_version: to_version.to_owned(),
            executable_name: paths.executable_name.clone(),
        },
    )?;

    // Step 1: Move current executable into backup.
    if let Err(err) = fs::rename(&current_exe, &backup_exe) {
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_file(paths.state_file());
        return Err(UpdaterError::Io(err));
    }

    // Step 2: Move staged executable into place; restore backup immediately on failure.
    if let Err(err) = fs::rename(&staged_exe, &current_exe) {
        let _ = fs::rename(&backup_exe, &current_exe);
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_file(paths.state_file());
        return Err(UpdaterError::Io(err));
    }

    set_executable_bit(&current_exe);

    write_state(
        &paths.state_file(),
        &UpdateState {
            phase: UpdatePhase::Applied,
            from_version: from_version.to_owned(),
            to_version: to_version.to_owned(),
            executable_name: paths.executable_name.clone(),
        },
    )?;

    let _ = fs::remove_dir_all(&staging);

    Ok(ApplyReport {
        from_version: from_version.to_owned(),
        to_version: to_version.to_owned(),
        verified_sha256,
        verified_key_id,
        backup_path: backup_exe,
        recompile_check_required: from_version != to_version,
    })
}

/// Restore the previously backed-up executable from `.update-backup`, leaving
/// `UserData` untouched.
pub fn rollback(
    paths: &InstallPaths,
    management: &InstallManagement,
) -> Result<RollbackReport, UpdaterError> {
    if let Some(reason) = management.self_update_blocked_reason() {
        return Err(UpdaterError::LauncherManaged(reason));
    }

    let backup_exe = paths.backup_executable();
    if !backup_exe.exists() {
        return Err(UpdaterError::NoBackupAvailable(backup_exe));
    }

    let previous_version = read_state(&paths.state_file()).map(|s| s.from_version);
    let current_exe = paths.current_executable();
    let displaced = paths
        .install_dir
        .join(format!("{}.rollback-old", paths.executable_name));
    let _ = remove_path_if_exists(&displaced);

    let moved_current = if current_exe.exists() {
        fs::rename(&current_exe, &displaced)?;
        true
    } else {
        false
    };

    if let Err(err) = fs::rename(&backup_exe, &current_exe) {
        if moved_current {
            let _ = fs::rename(&displaced, &current_exe);
        }
        return Err(UpdaterError::Io(err));
    }

    let _ = remove_path_if_exists(&displaced);
    let _ = fs::remove_dir_all(paths.staging_dir());
    let _ = fs::remove_dir_all(paths.backup_dir());
    let _ = fs::remove_file(paths.state_file());

    Ok(RollbackReport {
        restored_path: current_exe,
        previous_version,
    })
}

/// Recover cleanly from an interrupted staging or swap left on disk.
pub fn recover_interrupted_update(paths: &InstallPaths) -> Result<RecoveryAction, UpdaterError> {
    let state = read_state(&paths.state_file());
    let current_exe = paths.current_executable();
    let backup_exe = paths.backup_executable();
    let staging = paths.staging_dir();

    match state.as_ref().map(|s| s.phase) {
        Some(UpdatePhase::Applying) if !current_exe.exists() && backup_exe.exists() => {
            fs::rename(&backup_exe, &current_exe)?;
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_dir_all(paths.backup_dir());
            let _ = fs::remove_file(paths.state_file());
            Ok(RecoveryAction::RestoredFromBackup {
                restored_path: current_exe,
            })
        }
        Some(UpdatePhase::Staging | UpdatePhase::Applying) => {
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_file(paths.state_file());
            Ok(RecoveryAction::CleanedStaleStaging)
        }
        _ if staging.exists() => {
            let _ = fs::remove_dir_all(&staging);
            Ok(RecoveryAction::CleanedStaleStaging)
        }
        _ => Ok(RecoveryAction::None),
    }
}

/// Return `true` when the recorded build version stamp in `data_dir` differs
/// from `current_version`, indicating a background recompilation check should
/// run after restart.
pub fn post_update_recompile_needed(data_dir: &Path, current_version: &str) -> bool {
    let stamp_path = data_dir.join(BUILD_STAMP_FILE_NAME);
    match fs::read_to_string(&stamp_path) {
        Ok(recorded) => recorded.trim() != current_version.trim(),
        Err(_) => false,
    }
}

/// Record `current_version` in `<data_dir>/.build-version-stamp` so future
/// restarts can detect when an update changed the running build.
pub fn record_build_stamp(data_dir: &Path, current_version: &str) -> Result<(), UpdaterError> {
    fs::create_dir_all(data_dir)?;
    fs::write(data_dir.join(BUILD_STAMP_FILE_NAME), format!("{}\n", current_version.trim()))?;
    Ok(())
}

fn stage_payload(
    staging: &Path,
    executable_name: &str,
    payload: &[u8],
    format: PayloadFormat,
) -> Result<PathBuf, UpdaterError> {
    match format {
        PayloadFormat::RawExecutable => {
            let dest = staging.join(executable_name);
            fs::write(&dest, payload)?;
            Ok(dest)
        }
        PayloadFormat::ZipArchive => {
            let archive_path = staging.join("package.zip");
            let extract_dir = staging.join("extracted");
            fs::write(&archive_path, payload)?;
            crate::archive::extract_to(
                &archive_path,
                &extract_dir,
                &crate::archive::ExtractLimits::default(),
            )
            .map_err(|err| UpdaterError::InvalidPayload(format!("failed to extract zip: {err}")))?;
            let found = find_entry_named(&extract_dir, executable_name, 3).ok_or_else(|| {
                UpdaterError::InvalidPayload(format!(
                    "archive did not contain expected executable '{executable_name}'"
                ))
            })?;
            Ok(found)
        }
    }
}

fn find_entry_named(dir: &Path, name: &str, max_depth: usize) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|n| n == name) {
            return Some(path);
        }
        if path.is_dir() {
            subdirs.push(path);
        }
    }
    if max_depth == 0 {
        return None;
    }
    subdirs
        .into_iter()
        .find_map(|sub| find_entry_named(&sub, name, max_depth - 1))
}

fn write_state(path: &Path, state: &UpdateState) -> Result<(), UpdaterError> {
    let text = toml::to_string_pretty(state)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
    fs::write(path, text)?;
    Ok(())
}

fn read_state(path: &Path) -> Option<UpdateState> {
    let text = fs::read_to_string(path).ok()?;
    toml::from_str(&text).ok()
}

fn remove_path_if_exists(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(unix)]
fn set_executable_bit(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if path.is_file() {
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o755);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

#[cfg(not(unix))]
fn set_executable_bit(_path: &Path) {}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency JSON reader for GitHub Releases API responses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(HashMap<String, JsonValue>),
}

impl JsonValue {
    fn parse(input: &str) -> Result<Self, String> {
        let mut parser = JsonParser {
            bytes: input.as_bytes(),
            pos: 0,
        };
        let value = parser.parse_value()?;
        parser.skip_ws();
        if parser.pos != parser.bytes.len() {
            return Err(format!("trailing bytes at offset {}", parser.pos));
        }
        Ok(value)
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Number(n) if *n >= 0.0 && n.is_finite() => Some(*n as u64),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&Vec<JsonValue>> {
        match self {
            Self::Array(arr) => Some(arr),
            _ => None,
        }
    }

    fn as_object(&self) -> Option<&HashMap<String, JsonValue>> {
        match self {
            Self::Object(obj) => Some(obj),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'n') => self.parse_literal(b"null", JsonValue::Null),
            Some(b't') => self.parse_literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal(b"false", JsonValue::Bool(false)),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(format!("unexpected byte '{}' at offset {}", other as char, self.pos)),
            None => Err("unexpected end of JSON input".to_owned()),
        }
    }

    fn parse_literal(&mut self, expected: &[u8], value: JsonValue) -> Result<JsonValue, String> {
        if self.bytes.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Ok(value)
        } else {
            Err(format!("invalid literal at offset {}", self.pos))
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(format!("expected '\"' at offset {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self
                        .peek()
                        .ok_or_else(|| "unterminated escape in JSON string".to_owned())?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // Surrogate pair
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err("unpaired high surrogate in JSON string".to_owned());
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("invalid low surrogate in JSON string".to_owned());
                                }
                                let combined = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                let ch = char::from_u32(combined)
                                    .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                                out.push(ch);
                            } else {
                                let ch = char::from_u32(u32::from(code))
                                    .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                                out.push(ch);
                            }
                        }
                        other => return Err(format!("invalid escape '\\{}'", other as char)),
                    }
                }
                0x00..=0x1F => return Err("unescaped control character in JSON string".to_owned()),
                _ => {
                    // Copy full UTF-8 sequence starting at self.pos - 1
                    let start = self.pos - 1;
                    let remaining = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|err| format!("invalid UTF-8 in JSON string: {err}"))?;
                    let ch = remaining
                        .chars()
                        .next()
                        .ok_or_else(|| "unexpected end of UTF-8".to_owned())?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err("unterminated JSON string".to_owned())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated \\u escape".to_owned())?;
        let text = std::str::from_utf8(slice).map_err(|_| "invalid \\u escape".to_owned())?;
        self.pos += 4;
        u16::from_str_radix(text, 16).map_err(|_| format!("invalid hex in \\u{text}"))
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number".to_owned())?;
        let num = text
            .parse::<f64>()
            .map_err(|_| format!("invalid JSON number '{text}'"))?;
        Ok(JsonValue::Number(num))
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at offset {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut map = HashMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at offset {}", self.pos));
            }
            self.pos += 1;
            let value = self.parse_value()?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at offset {}", self.pos)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn scratch_dir(label: &str) -> PathBuf {
        let id = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "uprisinghack-updater-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct MockSource {
        releases_json: Result<String, String>,
        files: HashMap<String, Vec<u8>>,
    }

    impl ReleaseSource for MockSource {
        fn fetch_releases_json(&self) -> Result<String, UpdaterError> {
            self.releases_json
                .clone()
                .map_err(UpdaterError::Offline)
        }

        fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, UpdaterError> {
            self.files
                .get(url)
                .cloned()
                .ok_or_else(|| UpdaterError::Offline(format!("missing mock URL {url}")))
        }
    }

    fn fixture_releases_json() -> String {
        r####"[
            {
                "tag_name": "v0.5.0",
                "name": "v0.5.0",
                "prerelease": false,
                "draft": false,
                "published_at": "2026-12-10T12:00:00Z",
                "html_url": "https://github.com/patricksmill/UprisingHack/releases/tag/v0.5.0",
                "body": "### What's New\n- Standalone updater\n- Better performance",
                "assets": [
                    {
                        "name": "UprisingHack-v0.5.0-windows-x86_64.zip",
                        "browser_download_url": "https://example.test/v0.5.0/win.zip",
                        "size": 1024
                    },
                    {
                        "name": "UprisingHack-v0.5.0-windows-x86_64.zip.sig",
                        "browser_download_url": "https://example.test/v0.5.0/win.zip.sig",
                        "size": 128
                    },
                    {
                        "name": "UprisingHack-v0.5.0-linux-x86_64.tar.gz",
                        "browser_download_url": "https://example.test/v0.5.0/linux-x64.tar.gz",
                        "size": 1024
                    },
                    {
                        "name": "UprisingHack-v0.5.0-macos-aarch64.app.tar.gz",
                        "browser_download_url": "https://example.test/v0.5.0/macos-arm64.app.tar.gz",
                        "size": 2048
                    },
                    {
                        "name": "SHA256SUMS.txt",
                        "browser_download_url": "https://example.test/v0.5.0/SHA256SUMS.txt",
                        "size": 256
                    }
                ]
            },
            {
                "tag_name": "nightly",
                "name": "Nightly 2026-12-20",
                "prerelease": true,
                "draft": false,
                "published_at": "2026-12-20T06:00:00Z",
                "html_url": "https://github.com/patricksmill/UprisingHack/releases/tag/nightly",
                "body": "Automated nightly build.",
                "assets": [
                    {
                        "name": "UprisingHack-abc1234-windows-x86_64.zip",
                        "browser_download_url": "https://example.test/nightly/win.zip",
                        "size": 1100
                    },
                    {
                        "name": "UprisingHack-abc1234-linux-aarch64.tar.gz",
                        "browser_download_url": "https://example.test/nightly/linux-arm64.tar.gz",
                        "size": 1100
                    }
                ]
            },
            {
                "tag_name": "v0.6.0",
                "name": "Draft v0.6.0",
                "prerelease": false,
                "draft": true,
                "published_at": "2026-12-21T00:00:00Z",
                "html_url": "https://github.com/patricksmill/UprisingHack/releases/tag/v0.6.0",
                "body": "Unpublished draft.",
                "assets": []
            }
        ]"####
        .to_owned()
    }

    fn fixture_source() -> MockSource {
        let mut files = HashMap::new();
        files.insert(
            "https://example.test/v0.5.0/SHA256SUMS.txt".to_owned(),
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  UprisingHack-v0.5.0-windows-x86_64.zip\n\
              bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *UprisingHack-v0.5.0-macos-aarch64.app.tar.gz\n"
                .to_vec(),
        );
        MockSource {
            releases_json: Ok(fixture_releases_json()),
            files,
        }
    }

    #[test]
    fn offline_startup_returns_graceful_error_without_blocking() {
        let source = MockSource {
            releases_json: Err("Could not resolve host: api.github.com".to_owned()),
            files: HashMap::new(),
        };
        let err = discover_release(&source, UpdateChannel::Stable, PlatformTarget::WindowsX64, "0.4.0")
            .unwrap_err();
        assert!(matches!(err, UpdaterError::Offline(_)));
        assert!(err.to_string().contains("offline"));
    }

    #[test]
    fn channel_selection_and_version_comparison() {
        let source = fixture_source();

        // Stable channel ignores drafts (v0.6.0) and prereleases (nightly), selects v0.5.0.
        let stable = discover_release(&source, UpdateChannel::Stable, PlatformTarget::WindowsX64, "0.4.0")
            .unwrap();
        match stable {
            UpdateCheck::Available { release, asset, .. } => {
                assert_eq!(release.tag, "v0.5.0");
                assert_eq!(release.channel, UpdateChannel::Stable);
                assert!(release.notes.contains("Standalone updater"));
                assert_eq!(asset.name, "UprisingHack-v0.5.0-windows-x86_64.zip");
                assert_eq!(
                    asset.sha256.as_deref(),
                    Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                );
                assert_eq!(
                    asset.sig_url.as_deref(),
                    Some("https://example.test/v0.5.0/win.zip.sig")
                );
            }
            other => panic!("expected Available, got {other:?}"),
        }

        // Already on 0.5.0 -> UpToDate on Stable.
        let up_to_date =
            discover_release(&source, UpdateChannel::Stable, PlatformTarget::WindowsX64, "0.5.0")
                .unwrap();
        assert_eq!(
            up_to_date,
            UpdateCheck::UpToDate {
                current: "0.5.0".to_owned(),
                channel: UpdateChannel::Stable,
            }
        );

        // Nightly channel picks nightly release even when current is 0.5.0.
        let nightly =
            discover_release(&source, UpdateChannel::Nightly, PlatformTarget::WindowsX64, "0.5.0")
                .unwrap();
        match nightly {
            UpdateCheck::Available { release, asset, .. } => {
                assert_eq!(release.tag, "nightly");
                assert_eq!(release.channel, UpdateChannel::Nightly);
                assert_eq!(asset.name, "UprisingHack-abc1234-windows-x86_64.zip");
            }
            other => panic!("expected nightly Available, got {other:?}"),
        }
    }

    #[test]
    fn rejects_wrong_architecture_and_supports_macos_arm64_contract() {
        let source = fixture_source();

        // v0.5.0 has no linux-aarch64 asset; must NOT pick linux-x86_64 or windows-x86_64.
        let missing_arch =
            discover_release(&source, UpdateChannel::Stable, PlatformTarget::LinuxArm64, "0.4.0")
                .unwrap();
        assert!(matches!(
            missing_arch,
            UpdateCheck::UnsupportedPlatform {
                target: PlatformTarget::LinuxArm64,
                ..
            }
        ));

        // macOS Apple Silicon package identifier contract (`macos-aarch64`) for task 08.
        let macos =
            discover_release(&source, UpdateChannel::Stable, PlatformTarget::MacOsArm64, "0.4.0")
                .unwrap();
        match macos {
            UpdateCheck::Available { asset, .. } => {
                assert_eq!(asset.name, "UprisingHack-v0.5.0-macos-aarch64.app.tar.gz");
                assert_eq!(asset.target, Some(PlatformTarget::MacOsArm64));
                assert_eq!(
                    asset.sha256.as_deref(),
                    Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
                );
            }
            other => panic!("expected macOS arm64 Available, got {other:?}"),
        }

        // Direct identifier checks: never cross-match architectures or sidecars.
        assert!(!PlatformTarget::LinuxArm64.matches_asset("UprisingHack-v0.5.0-linux-x86_64.tar.gz"));
        assert!(!PlatformTarget::WindowsX64.matches_asset("UprisingHack-v0.5.0-windows-x86_64.zip.sig"));
        assert_eq!(
            PlatformTarget::from_os_arch("macos", "aarch64"),
            Some(PlatformTarget::MacOsArm64)
        );
        assert_eq!(PlatformTarget::MacOsArm64.package_id(), "macos-aarch64");
    }

    #[test]
    fn launcher_managed_installation_refuses_self_update_and_rollback() {
        let dir = scratch_dir("launcher-managed");
        let exe = dir.join("UprisingHack.exe");
        fs::write(&exe, b"original-exe").unwrap();

        let paths = InstallPaths::new(dir.clone(), "UprisingHack.exe", None);
        let managed = InstallManagement::from_env_value(Some(OsString::from("/recomp/data")));
        assert!(managed.is_launcher_managed());
        assert!(managed.self_update_blocked_reason().unwrap().contains("RecompLauncher"));

        let new_bytes = b"new-exe-v2";
        let sha = sha256_hex(new_bytes);
        let policy = SignaturePolicy::with_trusted_keys([("release-2026".into(), "secret-key".into())]);
        let sig = SignaturePolicy::sign_envelope("release-2026", "secret-key", new_bytes);

        let err = stage_and_apply(
            &paths,
            &managed,
            "0.4.0",
            "0.5.0",
            new_bytes,
            PayloadFormat::RawExecutable,
            &sha,
            Some(sig.as_bytes()),
            &policy,
        )
        .unwrap_err();
        assert!(matches!(err, UpdaterError::LauncherManaged(_)));
        assert_eq!(fs::read(&exe).unwrap(), b"original-exe");

        let rb_err = rollback(&paths, &managed).unwrap_err();
        assert!(matches!(rb_err, UpdaterError::LauncherManaged(_)));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_sha256_integrity_check_leaves_existing_executable_untouched() {
        let dir = scratch_dir("bad-sha");
        let exe = dir.join("UprisingHack.exe");
        fs::write(&exe, b"original-exe").unwrap();

        let paths = InstallPaths::new(dir.clone(), "UprisingHack.exe", None);
        let payload = b"corrupted-download";
        let policy = SignaturePolicy::with_trusted_keys([("k1".into(), "key-material".into())]);
        let sig = SignaturePolicy::sign_envelope("k1", "key-material", payload);

        let err = stage_and_apply(
            &paths,
            &InstallManagement::Standalone,
            "0.4.0",
            "0.5.0",
            payload,
            PayloadFormat::RawExecutable,
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some(sig.as_bytes()),
            &policy,
        )
        .unwrap_err();
        assert!(matches!(err, UpdaterError::IntegrityMismatch { .. }));
        assert_eq!(fs::read(&exe).unwrap(), b"original-exe");
        assert!(!paths.staging_dir().exists());
        assert!(!paths.backup_dir().exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn untrusted_missing_and_bad_signatures_block_replacement_while_valid_signature_succeeds() {
        let dir = scratch_dir("signatures");
        let exe = dir.join("UprisingHack.exe");
        let user_data = dir.join("UserData");
        fs::create_dir_all(&user_data).unwrap();
        fs::write(user_data.join("settings.toml"), "language = \"english\"\n").unwrap();
        fs::write(&exe, b"v0.4.0-binary").unwrap();

        let paths = InstallPaths::new(dir.clone(), "UprisingHack.exe", Some(user_data.clone()));
        let new_bytes = b"v0.5.0-binary";
        let sha = sha256_hex(new_bytes);

        // 1. Default pinned policy (no trusted keys yet) blocks unsigned release.
        let pinned = SignaturePolicy::pinned();
        let err = stage_and_apply(
            &paths,
            &InstallManagement::Standalone,
            "0.4.0",
            "0.5.0",
            new_bytes,
            PayloadFormat::RawExecutable,
            &sha,
            None,
            &pinned,
        )
        .unwrap_err();
        assert!(matches!(err, UpdaterError::UntrustedRelease(SignatureStatus::Missing)));
        assert_eq!(fs::read(&exe).unwrap(), b"v0.4.0-binary");

        // 2. Signature from an untrusted key is rejected.
        let policy = SignaturePolicy::with_trusted_keys([("release-2026".into(), "trusted-key".into())]);
        let unknown_sig = SignaturePolicy::sign_envelope("rogue-key", "other", new_bytes);
        let err = stage_and_apply(
            &paths,
            &InstallManagement::Standalone,
            "0.4.0",
            "0.5.0",
            new_bytes,
            PayloadFormat::RawExecutable,
            &sha,
            Some(unknown_sig.as_bytes()),
            &policy,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            UpdaterError::UntrustedRelease(SignatureStatus::UntrustedKey { .. })
        ));
        assert_eq!(fs::read(&exe).unwrap(), b"v0.4.0-binary");

        // 3. Tampered signature with a trusted key ID is rejected.
        let bad_sig = "uprisinghack-sig-v1:release-2026:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        let err = stage_and_apply(
            &paths,
            &InstallManagement::Standalone,
            "0.4.0",
            "0.5.0",
            new_bytes,
            PayloadFormat::RawExecutable,
            &sha,
            Some(bad_sig.as_bytes()),
            &policy,
        )
        .unwrap_err();
        assert!(matches!(
            err,
            UpdaterError::UntrustedRelease(SignatureStatus::Invalid(_))
        ));
        assert_eq!(fs::read(&exe).unwrap(), b"v0.4.0-binary");

        // 4. Valid signature with a trusted key succeeds, swaps executable, preserves UserData.
        let valid_sig = SignaturePolicy::sign_envelope("release-2026", "trusted-key", new_bytes);
        let report = stage_and_apply(
            &paths,
            &InstallManagement::Standalone,
            "0.4.0",
            "0.5.0",
            new_bytes,
            PayloadFormat::RawExecutable,
            &sha,
            Some(valid_sig.as_bytes()),
            &policy,
        )
        .unwrap();
        assert_eq!(report.verified_key_id, "release-2026");
        assert!(report.recompile_check_required);
        assert_eq!(fs::read(&exe).unwrap(), b"v0.5.0-binary");
        assert_eq!(fs::read(&report.backup_path).unwrap(), b"v0.4.0-binary");
        assert_eq!(
            fs::read_to_string(user_data.join("settings.toml")).unwrap(),
            "language = \"english\"\n"
        );
        assert!(!paths.staging_dir().exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_installation_recovers_and_rollback_restores_previous_executable() {
        let dir = scratch_dir("rollback-and-recovery");
        let exe = dir.join("UprisingHack.exe");
        let user_data = dir.join("UserData");
        fs::create_dir_all(&user_data).unwrap();
        fs::write(user_data.join("save.bin"), b"player-save-data").unwrap();
        fs::write(&exe, b"v0.4.0-binary").unwrap();

        let paths = InstallPaths::new(dir.clone(), "UprisingHack.exe", Some(user_data.clone()));

        // Simulate an interrupted swap where current executable was moved to backup
        // and the process died before moving the staged file into place.
        fs::create_dir_all(paths.staging_dir()).unwrap();
        fs::write(paths.staging_dir().join("UprisingHack.exe"), b"partial").unwrap();
        fs::create_dir_all(paths.backup_dir()).unwrap();
        fs::rename(&exe, paths.backup_executable()).unwrap();
        write_state(
            &paths.state_file(),
            &UpdateState {
                phase: UpdatePhase::Applying,
                from_version: "0.4.0".to_owned(),
                to_version: "0.5.0".to_owned(),
                executable_name: "UprisingHack.exe".to_owned(),
            },
        )
        .unwrap();

        let action = recover_interrupted_update(&paths).unwrap();
        assert_eq!(
            action,
            RecoveryAction::RestoredFromBackup {
                restored_path: exe.clone()
            }
        );
        assert_eq!(fs::read(&exe).unwrap(), b"v0.4.0-binary");
        assert_eq!(fs::read(user_data.join("save.bin")).unwrap(), b"player-save-data");
        assert!(!paths.staging_dir().exists());

        // Now apply a valid update, then explicitly roll back.
        let new_bytes = b"v0.5.0-binary";
        let sha = sha256_hex(new_bytes);
        let policy = SignaturePolicy::with_trusted_keys([("release-2026".into(), "key".into())]);
        let sig = SignaturePolicy::sign_envelope("release-2026", "key", new_bytes);

        stage_and_apply(
            &paths,
            &InstallManagement::Standalone,
            "0.4.0",
            "0.5.0",
            new_bytes,
            PayloadFormat::RawExecutable,
            &sha,
            Some(sig.as_bytes()),
            &policy,
        )
        .unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"v0.5.0-binary");

        let rb = rollback(&paths, &InstallManagement::Standalone).unwrap();
        assert_eq!(rb.restored_path, exe);
        assert_eq!(rb.previous_version.as_deref(), Some("0.4.0"));
        assert_eq!(fs::read(&exe).unwrap(), b"v0.4.0-binary");
        assert_eq!(fs::read(user_data.join("save.bin")).unwrap(), b"player-save-data");
        assert!(!paths.backup_dir().exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn post_update_recompile_stamp_detects_version_change() {
        let dir = scratch_dir("stamp");
        // No stamp yet (fresh install): does not flag post-update recompile.
        assert!(!post_update_recompile_needed(&dir, "0.4.0"));

        record_build_stamp(&dir, "0.4.0").unwrap();
        assert!(!post_update_recompile_needed(&dir, "0.4.0"));
        assert!(post_update_recompile_needed(&dir, "0.5.0"));

        record_build_stamp(&dir, "0.5.0").unwrap();
        assert!(!post_update_recompile_needed(&dir, "0.5.0"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_channel_serde_roundtrip() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct Wrapper {
            channel: UpdateChannel,
        }
        let stable = toml::to_string(&Wrapper {
            channel: UpdateChannel::Stable,
        })
        .unwrap();
        assert_eq!(stable.trim(), "channel = \"stable\"");
        let nightly = toml::to_string(&Wrapper {
            channel: UpdateChannel::Nightly,
        })
        .unwrap();
        assert_eq!(nightly.trim(), "channel = \"nightly\"");
        assert_eq!(
            toml::from_str::<Wrapper>(&nightly).unwrap().channel,
            UpdateChannel::Nightly
        );
    }
}
