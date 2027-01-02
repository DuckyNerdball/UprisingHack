//! recompiling a game w/ 3dsrecomp on a thread of its own while the rest carries on, w/ the code and the modules its mods change
//! one game recompiles at a time, the others wait their turn, since one already has the computer's cores and the memory it can spare

use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use recomp3ds::build::{self, Event};
use recomp3ds::compile::{Compiler, Pace};
use recomp3ds::overrides::Pinned;

/// A compiler already on disk or a tools folder for the managed download.
#[derive(Debug, Clone, PartialEq)]
pub enum Toolchain {
    Ready(Compiler),
    Download(PathBuf),
}

/// a game to recompile, the file to read (the same game is in a folder twice sometimes) and its id,
/// which goes for either, since there's one library for both
#[derive(Debug, Clone, PartialEq)]
pub struct Wanted {
    pub program_id: u64,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    /// fetching the compiler, how much of it arrived, 0 to 1
    Downloading(f32),
    /// finding the code and writing it as C
    Generating,
    Compiling { done: usize, total: usize },
    /// linking the library and putting it where Zakuro finds it
    Installing,
    Done,
    Failed(String),
}

impl Stage {
    pub fn finished(&self) -> bool {
        matches!(self, Stage::Done | Stage::Failed(_))
    }

    /// how far along it is, 0 to 1, going by the part that takes longest
    pub fn fraction(&self) -> f32 {
        match self {
            Stage::Downloading(arrived) => *arrived,
            Stage::Generating => 0.05,
            Stage::Compiling { done, total } => 0.05 + 0.9 * *done as f32 / (*total).max(1) as f32,
            Stage::Installing => 0.95,
            Stage::Done | Stage::Failed(_) => 1.0,
        }
    }

    /// where an event of the build leaves it, none for one that changes nothing
    fn after(event: &Event) -> Option<Stage> {
        match event {
            Event::Generated { .. } => Some(Stage::Compiling { done: 0, total: 1 }),
            Event::Compiled { done, total } => Some(Stage::Compiling { done: *done, total: *total }),
            Event::Built { .. } | Event::Installed(_) => Some(Stage::Installing),
            Event::Note(_) => None,
        }
    }
}

struct State {
    stage: Stage,
    finished_at: Option<Instant>,
}

pub struct Job {
    pub program_id: u64,
    pub name: String,
    /// the user got told how it ended
    pub announced: bool,
    started: Instant,
    state: Arc<Mutex<State>>,
    cancel: Arc<AtomicBool>,
    /// a game is being played, the compilers leave it a core while it is
    playing: Arc<AtomicBool>,
}

impl Job {
    /// starts recompiling the game at rom w/ toolchain's compiler, w/ what its mods in data_dir change
    /// the compilers run below normal priority on every core, but for one left free while playing says a game is being played
    pub fn start(
        rom: &Path,
        update: Option<&Path>,
        program_id: u64,
        name: &str,
        data_dir: Option<&Path>,
        toolchain: Toolchain,
        playing: bool,
    ) -> Job {
        let first = if matches!(toolchain, Toolchain::Download(_)) { Stage::Downloading(0.0) } else { Stage::Generating };
        let state = Arc::new(Mutex::new(State { stage: first, finished_at: None }));
        let cancel = Arc::new(AtomicBool::new(false));
        let playing = Arc::new(AtomicBool::new(playing));
        let (progress, stop, rom, update) = (state.clone(), cancel.clone(), rom.to_owned(), update.map(Path::to_owned));
        let played = playing.clone();
        let (game, data_dir) = (name.to_owned(), data_dir.map(Path::to_owned));
        std::thread::spawn(move || {
            let events = |event: Event| {
                // why a recompile compiles what it does, or nothing: which files changed, the functions hints added
                if let Event::Note(note) = &event {
                    log::info!("recompiling: {note}");
                }
                if let (Some(stage), Ok(mut state)) = (Stage::after(&event), progress.lock()) {
                    state.stage = stage;
                }
            };
            let compiler = match toolchain {
                Toolchain::Ready(compiler) => Ok(compiler),
                Toolchain::Download(tools) => {
                    let arrived = |fraction: f32| {
                        if let Ok(mut state) = progress.lock() {
                            state.stage = Stage::Downloading(fraction);
                        }
                    };
                    let downloaded = crate::compiler::download(&tools, &arrived, &stop);
                    if let Ok(mut state) = progress.lock() {
                        state.stage = Stage::Generating;
                    }
                    downloaded
                }
            };
            // a bug on the way fails this game and the ones waiting get their turn, instead of this one never ending
            let result = compiler.and_then(|compiler| {
                let build = AssertUnwindSafe(|| recompile(&rom, update.as_deref(), program_id, &game, data_dir.as_deref(), compiler, &stop, &played, &events));
                std::panic::catch_unwind(build).unwrap_or_else(|_| Err("UprisingHack hit a bug recompiling it, please report it".to_owned()))
            });
            if result.is_ok() {
                if let Some(code) = zakuro_core::recompiled::installed(program_id) {
                    if let Err(error) = std::fs::write(stamp_path(&code), stamp()) {
                        log::warn!("the recompiled build's stamp can't be written, {error}");
                    }
                }
            }
            if let Ok(mut state) = progress.lock() {
                state.stage = match result {
                    Ok(_) => Stage::Done,
                    Err(_) if stop.load(Ordering::Relaxed) => Stage::Failed("cancelled".to_owned()),
                    Err(error) => Stage::Failed(error),
                };
                state.finished_at = Some(Instant::now());
            }
        });
        Job { program_id, name: name.to_owned(), announced: false, started: Instant::now(), state, cancel, playing }
    }

    /// a job at a stage, w/ no build behind it
    #[cfg(test)]
    pub fn at_stage(program_id: u64, stage: Stage) -> Job {
        let state = Arc::new(Mutex::new(State { stage, finished_at: None }));
        let flag = || Arc::new(AtomicBool::new(false));
        Job { program_id, name: String::new(), announced: false, started: Instant::now(), state, cancel: flag(), playing: flag() }
    }

    pub fn stage(&self) -> Stage {
        self.state.lock().map(|state| state.stage.clone()).unwrap_or(Stage::Failed("lost track".to_owned()))
    }

    /// how long it's run, or ran
    pub fn elapsed(&self) -> Duration {
        let finished = self.state.lock().ok().and_then(|state| state.finished_at);
        finished.unwrap_or_else(Instant::now) - self.started
    }

    /// stops it after the files being compiled, the C being written first if it's at that
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// says whether a game is being played, a core gets left free for it from the next file on
    pub fn set_playing(&self, playing: bool) {
        self.playing.store(playing, Ordering::Relaxed);
    }
}

/// recompiles the game at rom w/ the update beside it and the mods in data_dir, w/o a window, for RecompLauncher's setup step
/// it prints how far it is as `progress <0 to 1> <what>` lines, the launcher shows them under the step,
/// and downloads the managed compiler if needed
pub fn prepare(rom: &Path, data_dir: Option<&Path>) -> Result<(), String> {
    let title = zakuro_fs::Title::load(rom).map_err(|error| format!("it is not a decrypted 3DS game UprisingHack can read, {error}"))?;
    let program_id = title.program_id();
    drop(title);
    let update = crate::library::addons_beside(rom).and_then(|(update, _, _)| update).map(|update| update.path);
    let tools = crate::compiler::tools_dir(data_dir);
    let toolchain = match crate::compiler::available(tools.as_deref()) {
        Ok(compiler) => Toolchain::Ready(compiler),
        Err(error) => match tools {
            Some(tools) if crate::compiler::download_size().is_some() && crate::compiler::can_download() => Toolchain::Download(tools),
            Some(tools) => match crate::compiler::earlier_zig(Some(&tools)) {
                Some(zig) => Toolchain::Ready(zig),
                None => return Err(format!("recompiling needs a C compiler or curl or wget to download one: {error}")),
            },
            None => return Err(format!("recompiling needs a C compiler: {error}")),
        },
    };
    let name = rom.file_stem().map_or_else(|| "the game".to_owned(), |stem| stem.to_string_lossy().into_owned());
    let job = Job::start(rom, update.as_deref(), program_id, &name, data_dir, toolchain, false);
    let mut said = String::new();
    loop {
        let stage = job.stage();
        let what = match &stage {
            Stage::Downloading(arrived) => format!("Downloading the compiler, {:.0}%", arrived * 100.0),
            Stage::Generating => "Finding the code".to_owned(),
            Stage::Compiling { done, total } => format!("Compiling {done} of {total}"),
            Stage::Installing => "Installing".to_owned(),
            Stage::Done => "Recompiled".to_owned(),
            Stage::Failed(error) => return Err(error.clone()),
        };
        let line = format!("progress {:.3} {what}", stage.fraction());
        if line != said {
            println!("{line}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            said = line;
        }
        if stage == Stage::Done {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Freestanding C headers for zero-NDK Android ARM64 cross-compilation.
/// `3dsrecomp` generated C only includes `<stdint.h>`, `<string.h>`, and `<math.h>`.
const ANDROID_SHIM_STDINT: &str = "\
#pragma once
typedef __INT8_TYPE__ int8_t;
typedef __UINT8_TYPE__ uint8_t;
typedef __INT16_TYPE__ int16_t;
typedef __UINT16_TYPE__ uint16_t;
typedef __INT32_TYPE__ int32_t;
typedef __UINT32_TYPE__ uint32_t;
typedef __INT64_TYPE__ int64_t;
typedef __UINT64_TYPE__ uint64_t;
typedef __INTPTR_TYPE__ intptr_t;
typedef __UINTPTR_TYPE__ uintptr_t;
typedef __SIZE_TYPE__ size_t;
#define INT8_MIN (-128)
#define INT8_MAX 127
#define UINT8_MAX 0xffu
#define INT16_MIN (-32768)
#define INT16_MAX 32767
#define UINT16_MAX 0xffffu
#define INT32_MIN (-2147483647 - 1)
#define INT32_MAX 2147483647
#define UINT32_MAX 0xffffffffu
#define INT64_MIN (-9223372036854775807LL - 1)
#define INT64_MAX 9223372036854775807LL
#define UINT64_MAX 0xffffffffffffffffULL
";

const ANDROID_SHIM_STRING: &str = "\
#pragma once
#include <stdint.h>
void *memcpy(void *dst, const void *src, size_t n);
void *memmove(void *dst, const void *src, size_t n);
void *memset(void *dst, int c, size_t n);
int memcmp(const void *a, const void *b, size_t n);
size_t strlen(const char *s);
";

const ANDROID_SHIM_MATH: &str = "\
#pragma once
static inline float sqrtf(float x) { return __builtin_sqrtf(x); }
static inline double sqrt(double x) { return __builtin_sqrt(x); }
static inline float fabsf(float x) { return __builtin_fabsf(x); }
static inline double fabs(double x) { return __builtin_fabs(x); }
";

/// Hidden freestanding memory helpers linked into zero-NDK Android builds so `-O0`
/// cold functions never emit unresolved libc calls under `-nostdlib -Wl,-z,defs`.
const ANDROID_NOSTDLIB_RT: &str = "\
#include <stdint.h>
void *memcpy(void *dst, const void *src, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    for (size_t i = 0; i < n; i++) d[i] = s[i];
    return dst;
}
void *memmove(void *dst, const void *src, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    if (d < s) {
        for (size_t i = 0; i < n; i++) d[i] = s[i];
    } else if (d > s) {
        for (size_t i = n; i > 0; i--) d[i - 1] = s[i - 1];
    }
    return dst;
}
void *memset(void *dst, int c, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    for (size_t i = 0; i < n; i++) d[i] = (uint8_t)c;
    return dst;
}
int memcmp(const void *a, const void *b, size_t n) {
    const uint8_t *x = (const uint8_t *)a;
    const uint8_t *y = (const uint8_t *)b;
    for (size_t i = 0; i < n; i++) {
        if (x[i] != y[i]) return (int)x[i] - (int)y[i];
    }
    return 0;
}
size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}
";

enum AndroidCompiler {
    /// Android NDK clang with its own Bionic sysroot.
    Ndk { clang: PathBuf },
    /// Zero-NDK freestanding ARM64 build via `zig cc`.
    Zig { zig: PathBuf },
    /// Zero-NDK freestanding ARM64 build via Clang + LLD (e.g. LLVM-MinGW on Windows).
    ClangLld { clang: PathBuf },
}

impl AndroidCompiler {
    fn find(tools: Option<&Path>) -> Option<Self> {
        // 1. ANDROID_NDK_HOME when explicitly installed
        if let Some(ndk) = std::env::var_os("ANDROID_NDK_HOME").filter(|v| !v.is_empty()) {
            let host = match std::env::consts::OS {
                "windows" => Some("windows-x86_64"),
                "linux" => Some("linux-x86_64"),
                "macos" => Some("darwin-x86_64"),
                _ => None,
            };
            if let Some(host) = host {
                let clang = PathBuf::from(ndk)
                    .join("toolchains/llvm/prebuilt")
                    .join(host)
                    .join("bin")
                    .join(format!("clang{}", std::env::consts::EXE_SUFFIX));
                if clang.is_file() {
                    return Some(Self::Ndk { clang });
                }
            }
        }
        // 2. Managed or system Zig (`zig cc` ships an AArch64 LLVM backend + lld everywhere)
        if let Some(compiler) = tools.and_then(crate::compiler::installed) {
            if compiler.program.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("zig")) {
                return Some(Self::Zig { zig: compiler.program });
            }
        }
        if let Some(zig) = crate::compiler::earlier_zig(tools) {
            return Some(Self::Zig { zig: zig.program });
        }
        if Compiler::new("zig", &["cc"]).runs() {
            return Some(Self::Zig { zig: PathBuf::from("zig") });
        }
        // 3. Managed LLVM-MinGW clang (Windows) or system clang + lld
        if let Some(compiler) = tools.and_then(crate::compiler::installed) {
            if compiler.program.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("clang")) {
                return Some(Self::ClangLld { clang: compiler.program });
            }
        }
        if Compiler::new("clang", &[]).runs() && Compiler::new("ld.lld", &[]).runs() {
            return Some(Self::ClangLld { clang: PathBuf::from("clang") });
        }
        None
    }

    fn describe(&self) -> String {
        match self {
            Self::Ndk { clang } => format!("Android NDK ({})", clang.display()),
            Self::Zig { zig } => format!("Zig zero-NDK ({})", zig.display()),
            Self::ClangLld { clang } => format!("Clang+LLD zero-NDK ({})", clang.display()),
        }
    }

    fn needs_shims(&self) -> bool {
        !matches!(self, Self::Ndk { .. })
    }

    fn compiler(&self, shim_inc: &Path) -> Compiler {
        let shim = shim_inc.to_string_lossy().into_owned();
        let compiler = match self {
            Self::Ndk { clang } => Compiler::new(
                clang,
                &["--target=aarch64-linux-android26", "-fPIC", "-fvisibility=hidden"],
            ),
            Self::Zig { zig } => Compiler::new(
                zig,
                &[
                    "cc",
                    "-target",
                    "aarch64-linux-musl",
                    "-nostdlib",
                    "-fno-math-errno",
                    "-fPIC",
                    "-fvisibility=hidden",
                    "-isystem",
                    &shim,
                ],
            ),
            Self::ClangLld { clang } => Compiler::new(
                clang,
                &[
                    "--target=aarch64-linux-musl",
                    "-nostdlib",
                    "-fno-math-errno",
                    "-fPIC",
                    "-fvisibility=hidden",
                    "-isystem",
                    &shim,
                ],
            ),
        };
        compiler.optimizing(recomp3ds::compile::Optimization::O1)
    }

    fn link(&self, objects: &[PathBuf], response_dir: &Path, output: &Path) -> Result<(), String> {
        let mut list = String::new();
        for object in objects {
            list.push_str(&format!("\"{}\"\n", object.display().to_string().replace('\\', "/")));
        }
        let response = response_dir.join("objects.rsp");
        std::fs::write(&response, list).map_err(|e| format!("could not write link response file: {e}"))?;

        let mut cmd = match self {
            Self::Ndk { clang } => {
                let mut c = std::process::Command::new(clang);
                c.args(["--target=aarch64-linux-android26", "-shared", "-Wl,-z,defs,-z,max-page-size=16384"]);
                c
            }
            Self::Zig { zig } => {
                let mut c = std::process::Command::new(zig);
                c.args(["cc", "-target", "aarch64-linux-musl", "-nostdlib", "-shared", "-Wl,-z,defs,-z,max-page-size=16384"]);
                c
            }
            Self::ClangLld { clang } => {
                let mut c = std::process::Command::new(clang);
                c.args(["--target=aarch64-linux-musl", "-nostdlib", "-fuse-ld=lld", "-shared", "-Wl,-z,defs,-z,max-page-size=16384"]);
                c
            }
        };
        cmd.arg(format!("@{}", response.display()));
        if matches!(self, Self::Ndk { .. }) {
            cmd.arg("-lm");
        }
        cmd.arg("-o").arg(output);
        let out = cmd.output().map_err(|e| format!("failed to run Android linker: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!("Android link failed: {}", stderr.trim()));
        }
        Ok(())
    }
}

/// Live state of an asynchronous Android ARM64 `.so` export started from the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum AndroidExportStage {
    Downloading(f32),
    Generating(String),
    Compiling { done: usize, total: usize },
    Linking,
    Done(PathBuf),
    Failed(String),
}

impl AndroidExportStage {
    pub fn finished(&self) -> bool {
        matches!(self, Self::Done(_) | Self::Failed(_))
    }

    pub fn fraction(&self) -> f32 {
        match self {
            Self::Downloading(f) => *f,
            Self::Generating(_) => 0.05,
            Self::Compiling { done, total } => 0.05 + 0.90 * *done as f32 / (*total).max(1) as f32,
            Self::Linking => 0.96,
            Self::Done(_) | Self::Failed(_) => 1.0,
        }
    }
}

struct AndroidExportState {
    stage: AndroidExportStage,
    finished_at: Option<Instant>,
}

pub struct AndroidExportJob {
    started: Instant,
    state: Arc<Mutex<AndroidExportState>>,
    cancel: Arc<AtomicBool>,
}

impl AndroidExportJob {
    pub fn start(rom: PathBuf, output: PathBuf, data_dir: Option<PathBuf>) -> Self {
        let state = Arc::new(Mutex::new(AndroidExportState {
            stage: AndroidExportStage::Generating("Preparing".to_owned()),
            finished_at: None,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = state.clone();
        let stop = cancel.clone();
        std::thread::spawn(move || {
            let update = |stage: AndroidExportStage| {
                if let Ok(mut guard) = progress.lock() {
                    guard.stage = stage;
                }
            };
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                export_android_inner(&rom, Some(&output), data_dir.as_deref(), &stop, &update)
            }));
            let final_stage = match result {
                Ok(Ok(path)) => AndroidExportStage::Done(path),
                Ok(Err(error)) => AndroidExportStage::Failed(error),
                Err(_) => AndroidExportStage::Failed("Android export panicked".to_owned()),
            };
            if let Ok(mut guard) = progress.lock() {
                guard.stage = final_stage;
                guard.finished_at = Some(Instant::now());
            }
        });
        Self { started: Instant::now(), state, cancel }
    }

    pub fn stage(&self) -> AndroidExportStage {
        self.state
            .lock()
            .map(|s| s.stage.clone())
            .unwrap_or_else(|_| AndroidExportStage::Failed("lost track".to_owned()))
    }

    pub fn elapsed(&self) -> Duration {
        let finished = self.state.lock().ok().and_then(|s| s.finished_at);
        finished.unwrap_or_else(Instant::now) - self.started
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Cross-compiles a decrypted 3DS game dump into a standalone Android ARM64 `.so`
/// with the dump's SHA-256 embedded in `uprising_dump_sha256` for verification by the Android app.
pub fn export_android(rom: &Path, output: Option<&Path>, data_dir: Option<&Path>) -> Result<PathBuf, String> {
    let cancel = AtomicBool::new(false);
    export_android_inner(rom, output, data_dir, &cancel, &|stage| {
        let line = match &stage {
            AndroidExportStage::Downloading(f) => format!("progress {:.3} Downloading compiler, {:.0}%", stage.fraction(), f * 100.0),
            AndroidExportStage::Generating(desc) => format!("progress {:.3} Finding the code ({desc})", stage.fraction()),
            AndroidExportStage::Compiling { done, total } => format!("progress {:.3} Compiling {done} of {total}", stage.fraction()),
            AndroidExportStage::Linking => format!("progress {:.3} Linking Android ARM64 library", stage.fraction()),
            AndroidExportStage::Done(path) => format!("progress 1.000 Exported {}", path.display()),
            AndroidExportStage::Failed(_) => return,
        };
        println!("{line}");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    })
}

fn export_android_inner(
    rom: &Path,
    output: Option<&Path>,
    data_dir: Option<&Path>,
    cancel: &AtomicBool,
    progress: &(dyn Fn(AndroidExportStage) + Sync),
) -> Result<PathBuf, String> {
    use sha2::{Digest, Sha256};

    let readable = zakuro_fs::z3ds::readable(rom)
        .map_err(|error| format!("the compressed dump can't be unpacked, {error}"))?;
    let title = zakuro_fs::Title::load(&readable)
        .map_err(|error| format!("it is not a decrypted 3DS game UprisingHack can read, {error}"))?;
    let program_id = title.program_id();
    let dump_sha256 = format!("{:x}", Sha256::digest(title.image().data()));
    drop(title);

    let output = output.map(Path::to_path_buf).unwrap_or_else(|| {
        let stem = rom.file_stem().map_or_else(|| "uprising".to_owned(), |s| s.to_string_lossy().into_owned());
        rom.with_file_name(format!("{stem}-android-arm64.so"))
    });
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("could not create output directory: {e}"))?;
    }

    let tools = crate::compiler::tools_dir(data_dir);
    let toolchain = match AndroidCompiler::find(tools.as_deref()) {
        Some(tc) => tc,
        None => {
            if let Some(tools_dir) = tools.as_deref().filter(|_| {
                crate::compiler::download_size().is_some() && crate::compiler::can_download()
            }) {
                progress(AndroidExportStage::Downloading(0.0));
                crate::compiler::download(tools_dir, &|f| progress(AndroidExportStage::Downloading(f)), cancel)?;
                if cancel.load(Ordering::Relaxed) {
                    return Err("cancelled".to_owned());
                }
                AndroidCompiler::find(Some(tools_dir))
                    .ok_or_else(|| "downloaded compiler could not target Android ARM64".to_owned())?
            } else {
                return Err(
                    "Android export needs ANDROID_NDK_HOME, Zig, or Clang+LLD (none found)".to_owned(),
                );
            }
        }
    };
    log::info!("exporting Android ARM64 library with {}", toolchain.describe());
    progress(AndroidExportStage::Generating(toolchain.describe()));

    let work_root = data_dir
        .map(|d| d.join("android-export"))
        .unwrap_or_else(|| std::env::temp_dir().join("uprising-android-export"))
        .join(format!("{program_id:016x}"));
    let c_dir = work_root.join("c");
    std::fs::create_dir_all(&c_dir).map_err(|e| format!("could not create export cache dir: {e}"))?;

    let update = crate::library::addons_beside(rom).and_then(|(u, _, _)| u).map(|u| u.path);
    let changes = Changes::read(rom, update.as_deref(), program_id, data_dir);
    let mod_files = |path: &str| changes.as_ref()?.module(path);
    let mods = match &changes {
        Some(c) => recomp3ds::Mods { code: c.code.as_deref(), exheader: c.exheader.as_deref(), romfs: Some(&mod_files) },
        None => recomp3ds::Mods::default(),
    };
    let hot = PinnedProfiles::load();
    let profiles = hot.profiles();
    let pinned_hooks = PinnedHooks::load();
    let hooks = pinned_hooks.hooks();

    let generated = build::generate_with_options(
        &readable,
        |_| c_dir.clone(),
        None,
        PINNED,
        &profiles,
        &hooks,
        mods,
        &|_| {},
    )?;
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".to_owned());
    }

    // Embed the dump's SHA-256 directly in the .so so Android only needs one file on import.
    let meta_source = format!(
        "__attribute__((visibility(\"default\")))\nconst char uprising_dump_sha256[65] = \"{dump_sha256}\";\n"
    );
    std::fs::write(generated.dir.join("android_meta.c"), meta_source)
        .map_err(|e| format!("could not write android_meta.c: {e}"))?;

    let mut sources = generated.sources;
    sources.push("android_meta.c".to_owned());

    let shim_inc = work_root.join("shim_inc");
    if toolchain.needs_shims() {
        std::fs::create_dir_all(&shim_inc).map_err(|e| format!("could not create shim headers: {e}"))?;
        std::fs::write(shim_inc.join("stdint.h"), ANDROID_SHIM_STDINT)
            .map_err(|e| format!("could not write stdint.h shim: {e}"))?;
        std::fs::write(shim_inc.join("string.h"), ANDROID_SHIM_STRING)
            .map_err(|e| format!("could not write string.h shim: {e}"))?;
        std::fs::write(shim_inc.join("math.h"), ANDROID_SHIM_MATH)
            .map_err(|e| format!("could not write math.h shim: {e}"))?;
        std::fs::write(generated.dir.join("nostdlib_rt.c"), ANDROID_NOSTDLIB_RT)
            .map_err(|e| format!("could not write nostdlib_rt.c: {e}"))?;
        sources.push("nostdlib_rt.c".to_owned());
    }

    let compiler = toolchain.compiler(&shim_inc);
    let objects = recomp3ds::compile::objects(
        &compiler,
        &generated.dir,
        &sources,
        &|done, total| {
            progress(AndroidExportStage::Compiling { done, total });
            !cancel.load(Ordering::Relaxed)
        },
        Pace::Full,
    )?;
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".to_owned());
    }

    progress(AndroidExportStage::Linking);
    toolchain.link(&objects, &work_root, &output)?;

    // Confirm the dump was not modified mid-export.
    let after = zakuro_fs::Title::load(&readable)
        .map(|t| format!("{:x}", Sha256::digest(t.image().data())))
        .map_err(|e| format!("could not re-verify dump after export: {e}"))?;
    if after != dump_sha256 {
        let _ = std::fs::remove_file(&output);
        return Err("input dump changed during Android export".to_owned());
    }

    progress(AndroidExportStage::Done(output.clone()));
    Ok(output)
}

/// recompiles the game at rom, its code and its modules the way its update and its mods in data_dir leave them when they change any
#[allow(clippy::too_many_arguments)]
fn recompile(
    rom: &Path,
    update: Option<&Path>,
    program_id: u64,
    name: &str,
    data_dir: Option<&Path>,
    compiler: Compiler,
    cancel: &AtomicBool,
    playing: &AtomicBool,
    events: &(dyn Fn(Event) + Sync),
) -> Result<PathBuf, String> {
    let changes = Changes::read(rom, update, program_id, data_dir);
    let files = |path: &str| changes.as_ref()?.module(path);
    log::info!("recompiling {name} with {}", compiler.describe());
    let pace = Pace::Background { playing: Some(playing) };
    let hot = PinnedProfiles::load();
    let profiles = hot.profiles();
    let pinned_hooks = PinnedHooks::load();
    let hooks = pinned_hooks.hooks();
    let mut options = build::Options { cancel: Some(cancel), compiler: Some(compiler), pace, pinned: PINNED, profiles: &profiles, hooks: &hooks, ..build::Options::default() };
    if let Some(changes) = &changes {
        log::info!(
            "recompiling {name} with its update or mods, which change {}. the library replaces one made without them, and should they go, the functions they changed run in the interpreter",
            changes.describe()
        );
        options.mods = recomp3ds::Mods { code: changes.code.as_deref(), exheader: changes.exheader.as_deref(), romfs: Some(&files) };
    }
    // 3dsrecomp reads the dump itself, a compressed one it gets unpacked
    let rom = zakuro_fs::z3ds::readable(rom).map_err(|error| format!("the compressed dump can't be unpacked, {error}"))?;
    build::build(&rom, &options, events)
}

/// the C Overrides recovered from Kid Icarus: Uprising (USA) and checked
/// against its code, the files kept in the repository's overrides folder.
/// 3dsrecomp puts them in a library only of the code with this hash, so an
/// update or a mod that changes the code gets the generated functions.
const PINNED_FILES: &[(&str, &str)] = &[
    ("input_sample.c", include_str!("../../../kiu/overrides/input_sample.c")),
    ("lz.c", include_str!("../../../kiu/overrides/lz.c")),
    ("memory.c", include_str!("../../../kiu/overrides/memory.c")),
    ("scalar.c", include_str!("../../../kiu/overrides/scalar.c")),
    ("string.c", include_str!("../../../kiu/overrides/string.c")),
];

/// hot executable functions for Kid Icarus: Uprising (USA), compiled optimized
/// while the rest compile cold (-O0) for faster builds. EUR and JPN builds
/// translate these addresses through `zakuro_core::aim_mouse::region::Build`.
const HOT_FUNCTIONS: &str = include_str!("../../../kiu/hot_functions.txt");

/// what a recompiled build was made w/: the 3dsrecomp, the C Overrides and the hot-function profile. a build stamped otherwise is outdated, though its generation is current
/// a recompile for a new stamp costs little when the C comes out the same: 3dsrecomp keeps the installed lib then
pub fn stamp() -> String {
    // FNV-1a, the same on every Rust
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, text) in PINNED_FILES {
        for byte in name.bytes().chain(text.bytes()) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    for byte in b"hot_functions.txt".iter().copied().chain(HOT_FUNCTIONS.bytes()) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    for byte in b"native_hooks_v1".iter().copied() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    for addr in zakuro_core::aim_mouse::hook_addresses(zakuro_core::aim_mouse::region::Build::Usa)
        .chain(zakuro_core::aim_mouse::hook_targets(zakuro_core::aim_mouse::region::Build::Usa))
        .chain(kiu_live::owners::hook_addresses())
    {
        for byte in addr.to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("3dsrecomp {} overrides {hash:016x}", env!("RECOMP3DS_REV"))
}

/// where the stamp of the build at `code` is kept, next to it
fn stamp_path(code: &Path) -> PathBuf {
    let mut name = code.as_os_str().to_owned();
    name.push(".stamp");
    PathBuf::from(name)
}

/// the build at `code` was made by this UprisingHack's 3dsrecomp and C Overrides. a build from b4 stamps were kept
/// has none, and is taken as this one's and stamped, so the player's recompile is kept; it's the generation that tells it's too old
pub fn stamped(code: &Path) -> bool {
    match std::fs::read_to_string(stamp_path(code)) {
        Ok(kept) => {
            let current = kept.trim() == stamp();
            if !current {
                log::info!("the recompiled build at {} was made with {}, this UprisingHack recompiles with {}", code.display(), kept.trim(), stamp());
            }
            current
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Err(error) = std::fs::write(stamp_path(code), stamp()) {
                log::warn!("the recompiled build's stamp can't be written, {error}");
            }
            true
        }
        Err(_) => false,
    }
}

const USA_CODE_HASH: u64 = 0xD6E0_28C6_175A_2B07;
const EUR_CODE_HASH: u64 = 0xE637_090B_0A67_D52D;
const JPN_CODE_HASH: u64 = 0xDD7A_4212_9D29_3681;

/// the USA cartridge's code, and the Undub's, which is the same bytes.
const PINNED: &[Pinned] = &[
    Pinned { program_id: zakuro_core::aim_mouse::PROGRAM_ID, code_hash: USA_CODE_HASH, files: PINNED_FILES },
    Pinned { program_id: zakuro_core::aim_mouse::UNDUB_PROGRAM_ID, code_hash: USA_CODE_HASH, files: PINNED_FILES },
];

/// hot-function lists for each supported Kid Icarus: Uprising build, pinned to
/// its program id and code hash so mods or updates fall back to full optimization.
struct PinnedProfiles {
    usa: Vec<u32>,
    eur: Vec<u32>,
    jpn: Vec<u32>,
}

impl PinnedProfiles {
    fn load() -> Self {
        use zakuro_core::aim_mouse::region::Build;
        let usa: Vec<u32> = HOT_FUNCTIONS
            .lines()
            .filter_map(|line| {
                let text = line.split('#').next()?.trim();
                if text.is_empty() {
                    return None;
                }
                let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
                u32::from_str_radix(hex, 16).ok()
            })
            .collect();
        let translate = |build: Build| -> Vec<u32> {
            usa.iter()
                .filter_map(|&addr| {
                    let thumb = addr & 1;
                    let mapped = build.game(addr & !1);
                    (mapped != u32::MAX).then_some(mapped | thumb)
                })
                .collect()
        };
        let eur = translate(Build::Eur);
        let jpn = translate(Build::Jpn);
        Self { usa, eur, jpn }
    }

    fn profiles(&self) -> [build::Profile<'_>; 4] {
        [
            build::Profile { program_id: zakuro_core::aim_mouse::PROGRAM_ID, code_hash: USA_CODE_HASH, hot: &self.usa },
            build::Profile { program_id: zakuro_core::aim_mouse::UNDUB_PROGRAM_ID, code_hash: USA_CODE_HASH, hot: &self.usa },
            build::Profile { program_id: zakuro_core::aim_mouse::EUR_PROGRAM_ID, code_hash: EUR_CODE_HASH, hot: &self.eur },
            build::Profile { program_id: zakuro_core::aim_mouse::JPN_PROGRAM_ID, code_hash: JPN_CODE_HASH, hot: &self.jpn },
        ]
    }
}

/// native host hook points and resume targets for each supported Kid Icarus: Uprising
/// build, pinned to its program id and code hash so mods or updates fall back cleanly.
struct PinnedHooks {
    usa_addrs: Vec<u32>,
    usa_targets: Vec<u32>,
    eur_addrs: Vec<u32>,
    eur_targets: Vec<u32>,
    jpn_addrs: Vec<u32>,
    jpn_targets: Vec<u32>,
}

impl PinnedHooks {
    fn load() -> Self {
        use zakuro_core::aim_mouse::{hook_addresses, hook_targets, region::Build};
        let usa_addrs: Vec<u32> = hook_addresses(Build::Usa).collect();
        let usa_targets: Vec<u32> = hook_targets(Build::Usa).collect();
        let translate = |list: &[u32], build: Build| -> Vec<u32> {
            list.iter()
                .filter_map(|&addr| {
                    let mapped = build.game(addr);
                    (mapped != u32::MAX).then_some(mapped)
                })
                .collect()
        };
        let eur_addrs = translate(&usa_addrs, Build::Eur);
        let eur_targets = translate(&usa_targets, Build::Eur);
        let jpn_addrs = translate(&usa_addrs, Build::Jpn);
        let jpn_targets = translate(&usa_targets, Build::Jpn);
        // The scene probe is specific to the US executable. Do not translate
        // these sites through the other regions' aim-hook mappings.
        let mut usa_addrs = usa_addrs;
        usa_addrs.extend(kiu_live::owners::hook_addresses());
        usa_addrs.sort_unstable();
        usa_addrs.dedup();
        Self { usa_addrs, usa_targets, eur_addrs, eur_targets, jpn_addrs, jpn_targets }
    }

    fn hooks(&self) -> [build::Hooks<'_>; 4] {
        [
            build::Hooks {
                program_id: zakuro_core::aim_mouse::PROGRAM_ID,
                code_hash: USA_CODE_HASH,
                addresses: &self.usa_addrs,
                targets: &self.usa_targets,
            },
            build::Hooks {
                program_id: zakuro_core::aim_mouse::UNDUB_PROGRAM_ID,
                code_hash: USA_CODE_HASH,
                addresses: &self.usa_addrs,
                targets: &self.usa_targets,
            },
            build::Hooks {
                program_id: zakuro_core::aim_mouse::EUR_PROGRAM_ID,
                code_hash: EUR_CODE_HASH,
                addresses: &self.eur_addrs,
                targets: &self.eur_targets,
            },
            build::Hooks {
                program_id: zakuro_core::aim_mouse::JPN_PROGRAM_ID,
                code_hash: JPN_CODE_HASH,
                addresses: &self.jpn_addrs,
                targets: &self.jpn_targets,
            },
        ]
    }
}

/// what a game's mods change in what gets recompiled.
struct Changes {
    /// the code, decompressed, when they change it
    code: Option<Vec<u8>>,
    /// the game's modules and static.crs they replace or patch, by their paths in the RomFS, w/ their bytes
    modules: Vec<(String, Vec<u8>)>,
    /// the exheader they give, it says where the code's segments lie
    exheader: Option<Vec<u8>>,
}

impl Changes {
    /// what the update at update and the mods in data_dir change for the game at rom, none when they leave its code and its modules alone
    fn read(rom: &Path, update: Option<&Path>, program_id: u64, data_dir: Option<&Path>) -> Option<Changes> {
        let modded = data_dir.is_some_and(|data_dir| zakuro_core::mods::present(data_dir, program_id));
        if !modded && update.is_none() {
            return None;
        }
        let mut title = zakuro_fs::Title::load(rom).inspect_err(|error| log::warn!("mods: {}: {error}", rom.display())).ok()?;
        let updated = update.is_some_and(|update| zakuro_core::loader::attach_update(&mut title, update));
        // the mods' exheader, or the update's, it says where its code's segments are
        let exheader = data_dir
            .and_then(|data_dir| zakuro_core::mods::exheader(&title, data_dir))
            .map(|(bytes, _)| bytes)
            .or_else(|| updated.then(|| title.exheader_bytes().to_vec()));
        zakuro_core::mods::lay(&mut title, data_dir);
        let code = match zakuro_core::mods::code(&title, data_dir) {
            Ok((code, modded)) => (modded || updated).then_some(code),
            Err(error) => {
                log::warn!("mods: the game's code can't be read: {error}");
                None
            }
        };
        // 3dsrecomp reads the modules the game has, the update's version of one, and the mods' over either,
        // one either adds is left to the interpreter
        let mut modules = match (title.update(), &title.romfs) {
            (Some(update), Some(game)) => update_modules(&update.title, game),
            _ => Vec::new(),
        };
        if let (Some(layered), Some(game)) = (&title.layered, &title.romfs) {
            for (path, bytes) in layered.modded_files(|path| is_module(path) && game.lookup(path).is_ok()) {
                modules.retain(|(at, _)| !at.eq_ignore_ascii_case(&path));
                modules.push((path, bytes));
            }
        }
        (code.is_some() || !modules.is_empty()).then_some(Changes { code, modules, exheader })
    }

    /// the bytes the mods put in place of the module at path
    fn module(&self, path: &str) -> Option<Vec<u8>> {
        self.modules.iter().find(|(at, _)| at.eq_ignore_ascii_case(path)).map(|(_, bytes)| bytes.clone())
    }

    /// what they change, the code and the modules by path
    fn describe(&self) -> String {
        let code = self.code.as_ref().map(|_| "the code");
        code.into_iter().chain(self.modules.iter().map(|(path, _)| path.as_str())).collect::<Vec<_>>().join(", ")
    }
}

/// the modules of the game an update has a version of, by their paths, w/ that version's bytes,
/// w/ the mods over the update when there are any
fn update_modules(update: &zakuro_fs::Title, game: &zakuro_fs::RomFs) -> Vec<(String, Vec<u8>)> {
    let Some(romfs) = &update.romfs else { return Vec::new() };
    let modded: Vec<(String, Vec<u8>)> = update.layered.as_ref().map(|layered| layered.modded_files(is_module)).unwrap_or_default();
    let mut modules = Vec::new();
    let Ok(root) = romfs.root() else { return modules };
    let mut pending = vec![(String::new(), root)];
    while let Some((path, dir)) = pending.pop() {
        for (_, file) in romfs.files(&dir) {
            let path = if path.is_empty() { file.name.clone() } else { format!("{path}/{}", file.name) };
            if !is_module(&path) || game.lookup(&path).is_err() {
                continue;
            }
            let bytes = match modded.iter().find(|(at, _)| at.eq_ignore_ascii_case(&path)) {
                Some((_, bytes)) => Some(bytes.clone()),
                None => update.read_romfs(&file, 0, file.data_size as usize).map(<[u8]>::to_vec),
            };
            modules.extend(bytes.map(|bytes| (path, bytes)));
        }
        for (_, child) in romfs.subdirs(&dir) {
            pending.push((if path.is_empty() { child.name.clone() } else { format!("{path}/{}", child.name) }, child));
        }
    }
    modules
}

/// is the RomFS file at path code 3dsrecomp reads, a CRO module or the static module that describes the executable
fn is_module(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path.ends_with(".cro") || path == "static.crs"
}

#[cfg(test)]
mod tests {
    use super::*;
    use zakuro_fs::romfs_build::{self, BuildFile};

    #[test]
    fn preview_hooks_are_pinned_once_to_the_usa_build() {
        let pinned = PinnedHooks::load();
        assert!(pinned.usa_addrs.windows(2).all(|pair| pair[0] < pair[1]));
        for address in kiu_live::owners::hook_addresses() {
            assert!(pinned.usa_addrs.binary_search(&address).is_ok());
        }
    }

    /// Every recovered function must be pinned to the matching game code.
    #[test]
    fn the_recovered_functions_are_pinned_to_their_code() {
        let [set, undub] = PINNED else { panic!("the cartridge's set and the Undub's") };
        let mut addresses: Vec<u32> = set.load().unwrap().iter().flat_map(|file| file.overrides.iter().map(|item| item.address)).collect();
        addresses.sort_unstable();
        let expected = [
            0x0010_C424,
            0x003B_50EC, 0x0042_5DB4, 0x0042_5F00, 0x0042_5F74, 0x0044_8770, 0x0091_9E90, 0x0091_9ED0, 0x0091_9EF4, 0x0091_9F38,
            0x0091_9F7C, 0x00B4_0F28, 0x00B4_9860,
        ];
        assert_eq!(addresses, expected);
        assert_eq!((set.program_id, set.code_hash), (0x0004_0000_0003_0100, 0xD6E0_28C6_175A_2B07));
        assert_eq!((undub.program_id, undub.code_hash, undub.files), (0x0004_0000_0085_4200, set.code_hash, set.files));
    }

    /// hot profiles cover USA, Undub, EUR and JPN, pinned to each cartridge's code hash
    #[test]
    fn the_hot_profiles_are_pinned_to_each_region() {
        let loaded = PinnedProfiles::load();
        let [usa, undub, eur, jpn] = loaded.profiles();
        assert_eq!((usa.program_id, usa.code_hash), (0x0004_0000_0003_0100, USA_CODE_HASH));
        assert_eq!((undub.program_id, undub.code_hash), (0x0004_0000_0085_4200, USA_CODE_HASH));
        assert_eq!((eur.program_id, eur.code_hash), (0x0004_0000_0003_0200, EUR_CODE_HASH));
        assert_eq!((jpn.program_id, jpn.code_hash), (0x0004_0000_0003_0000, JPN_CODE_HASH));
        assert_eq!(usa.hot, undub.hot);
        assert!(usa.hot.len() > 3000, "expected thousands of hot functions, got {}", usa.hot.len());
        // most USA hot functions map into EUR and JPN via region tables, keeping Thumb bit 0 intact
        assert!(eur.hot.len() * 100 / usa.hot.len() >= 80, "EUR mapped {}/{}", eur.hot.len(), usa.hot.len());
        assert!(jpn.hot.len() * 100 / usa.hot.len() >= 80, "JPN mapped {}/{}", jpn.hot.len(), usa.hot.len());
        assert!(usa.hot.iter().any(|&a| a & 1 == 1), "Thumb entries preserved in USA");
        assert!(eur.hot.iter().any(|&a| a & 1 == 1), "Thumb entries preserved in EUR");
        assert!(jpn.hot.iter().any(|&a| a & 1 == 1), "Thumb entries preserved in JPN");
    }

    /// they compile against the runtime's header, the way the build lays
    /// them out in hand/. a compiler that refuses something, as Zig's clang
    /// refuses a bare return in a function that returns where it went, fails
    /// every player's recompile.
    #[test]
    fn the_recovered_functions_compile() {
        let Ok(compiler) = recomp3ds::compile::check(None) else { return };
        let [set, _] = PINNED else { panic!("the cartridge's set and the Undub's") };
        let dir = std::env::temp_dir().join(format!("zakuro-recompile-{}-overrides", std::process::id()));
        std::fs::create_dir_all(dir.join("hand")).unwrap();
        std::fs::write(dir.join("recomp.h"), recomp3ds::abi::HEADER).unwrap();
        std::fs::write(dir.join("overrides.h"), "#include \"recomp.h\"\n").unwrap();
        let sources: Vec<String> = set.files.iter().map(|(name, _)| format!("hand/{name}")).collect();
        for ((_, source), name) in set.files.iter().zip(&sources) {
            std::fs::write(dir.join(name), source).unwrap();
        }
        let built = recomp3ds::compile::objects(&compiler, &dir, &sources, &|_, _| true, Pace::Full);
        std::fs::remove_dir_all(&dir).ok();
        built.unwrap();
    }

    #[test]
    fn the_build_moves_the_stage_along() {
        let generated = Event::Generated { files: 279, bytes: 1, overrides: 0 };
        assert_eq!(Stage::after(&generated), Some(Stage::Compiling { done: 0, total: 1 }));
        assert_eq!(Stage::after(&Event::Compiled { done: 140, total: 279 }), Some(Stage::Compiling { done: 140, total: 279 }));
        assert_eq!(Stage::after(&Event::Installed("/x".into())), Some(Stage::Installing));
        assert_eq!(Stage::after(&Event::Note("hm".to_owned())), None);
        assert!(Stage::Compiling { done: 140, total: 279 }.fraction() > 0.5);
    }

    /// the id of the game the tests make, no real game has it
    const PROGRAM_ID: u64 = 0x0004_0000_0FF3_DE00;

    fn put(out: &mut [u8], at: usize, bytes: &[u8]) {
        out[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// writes a decrypted .cxi to a file named after test, its code all text and its RomFS holding files
    fn rom(test: &str, code: &[u8], files: &[(&str, &[u8])]) -> PathBuf {
        // the NCCH header (never encrypted), the exheader after it, and the ExeFS at 0x600 w/ .code its only file
        let mut out = vec![0; 0x800];
        put(&mut out, 0x100, b"NCCH");
        put(&mut out, 0x118, &PROGRAM_ID.to_le_bytes());
        out[0x18F] = 0x04;
        put(&mut out, 0x1A0, &3u32.to_le_bytes());
        put(&mut out, 0x210, &[0x0010_0000, 1, code.len() as u32].map(u32::to_le_bytes).concat());
        put(&mut out, 0x600, b".code");
        put(&mut out, 0x60C, &(code.len() as u32).to_le_bytes());
        out.extend_from_slice(code);
        // the RomFS, an IVFC header w/o hashes and level 3 right after
        let files: Vec<_> = files.iter().map(|(path, data)| BuildFile { path: path.to_string(), data: data.to_vec() }).collect();
        let at = out.len().next_multiple_of(0x200);
        out.resize(at + 0x60, 0);
        put(&mut out, at, b"IVFC");
        put(&mut out, at + 0x04, &0x0001_0000u32.to_le_bytes());
        out[at + 0x4C] = 4;
        out.extend(romfs_build::build(&files));
        let size = (out.len() - at).div_ceil(0x200) as u32;
        put(&mut out, 0x1B0, &((at / 0x200) as u32).to_le_bytes());
        put(&mut out, 0x1B4, &size.to_le_bytes());
        let path = std::env::temp_dir().join(format!("zakuro-recompile-{}-{test}.cxi", std::process::id()));
        std::fs::write(&path, out).unwrap();
        path
    }

    fn write(path: &Path, data: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    /// what a mod does to the code and to the game's modules is what gets recompiled, and a mod of other files changes nothing recompiled
    #[test]
    fn the_code_and_the_modules_a_mod_changes_are_found() {
        let files: [(&str, &[u8]); 4] = [("static.crs", b"crs"), ("cro/Battle.cro", b"battle"), ("cro/Field.cro", b"field"), ("a.bin", b"a")];
        let rom = rom("found", &[0; 8], &files);
        let data_dir = std::env::temp_dir().join(format!("zakuro-recompile-{}-found", std::process::id()));
        let mods = zakuro_core::mods::dir(&data_dir, PROGRAM_ID);
        assert!(Changes::read(&rom, None, PROGRAM_ID, Some(&data_dir)).is_none());
        write(&mods.join("romfs/a.bin"), b"b");
        write(&mods.join("romfs/cro/Extra.cro"), b"extra");
        assert!(Changes::read(&rom, None, PROGRAM_ID, Some(&data_dir)).is_none(), "neither the code nor the game's modules changed");

        let ips = |data: &[u8]| [&b"PATCH"[..], &[0, 0, 0, 0, data.len() as u8], data, b"EOF"].concat();
        write(&mods.join("exefs/code.ips"), &ips(&[0xAA]));
        write(&mods.join("romfs/cro/battle.cro"), b"modded battle");
        write(&mods.join("romfs_ext/static.crs.ips"), &ips(b"C"));
        let changes = Changes::read(&rom, None, PROGRAM_ID, Some(&data_dir)).unwrap();
        assert_eq!(changes.code.as_deref(), Some(&[0xAA, 0, 0, 0, 0, 0, 0, 0][..]));
        assert_eq!(changes.module("cro/Battle.cro").as_deref(), Some(&b"modded battle"[..]));
        assert_eq!(changes.module("static.crs").as_deref(), Some(&b"Crs"[..]));
        assert_eq!(changes.module("cro/Field.cro"), None);
        assert_eq!(changes.module("cro/Extra.cro"), None);
        let mut described: Vec<String> = changes.describe().split(", ").map(str::to_owned).collect();
        described.sort();
        assert_eq!(described, ["cro/Battle.cro", "static.crs", "the code"]);

        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_file(rom).unwrap();
    }

    /// a mod's exheader.bin replaces the game's when it's the game's own w/ its code made longer,
    /// and goes to 3dsrecomp, one that looks like another game's, or still encrypted, gets left out
    #[test]
    fn a_mods_exheader_is_taken_when_it_is_the_games() {
        let rom = rom("exheader", &[0; 8], &[]);
        let data_dir = std::env::temp_dir().join(format!("zakuro-recompile-{}-exheader", std::process::id()));
        let mods = zakuro_core::mods::dir(&data_dir, PROGRAM_ID);
        let mut exheader = vec![0; 0x800];
        put(&mut exheader, 0x10, &[0x0010_0000, 1, 12].map(u32::to_le_bytes).concat());
        write(&mods.join("exheader.bin"), &exheader);
        write(&mods.join("code.bin"), &[0xAA; 12]);
        let laid = || {
            let mut title = zakuro_fs::Title::load(&rom).unwrap();
            zakuro_core::mods::lay(&mut title, Some(&data_dir));
            title.exheader.text.size
        };
        assert_eq!(laid(), 12);
        let changes = Changes::read(&rom, None, PROGRAM_ID, Some(&data_dir)).unwrap();
        assert_eq!(changes.exheader.as_deref().map(<[u8]>::len), Some(0x400));
        assert_eq!(changes.code.as_deref(), Some(&[0xAA; 12][..]));

        put(&mut exheader, 0x10, &0x0020_0000u32.to_le_bytes());
        write(&mods.join("exheader.bin"), &exheader);
        assert_eq!(laid(), 8, "another game's exheader is left out");
        assert!(Changes::read(&rom, None, PROGRAM_ID, Some(&data_dir)).unwrap().exheader.is_none());

        std::fs::remove_dir_all(data_dir).unwrap();
        std::fs::remove_file(rom).unwrap();
    }

    #[test]
    fn a_build_is_current_w_this_stamp_or_none_yet() {
        let dir = std::env::temp_dir().join(format!("zakuro-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let code = dir.join("0004000000030100.so");
        std::fs::write(&code, b"code").unwrap();
        assert!(stamped(&code), "a build from b4 stamps were kept is taken as this one's");
        assert_eq!(std::fs::read_to_string(stamp_path(&code)).unwrap(), stamp(), "and stamped");
        std::fs::write(stamp_path(&code), "3dsrecomp older overrides 0000000000000000").unwrap();
        assert!(!stamped(&code), "another 3dsrecomp or other C Overrides");
        std::fs::write(stamp_path(&code), stamp()).unwrap();
        assert!(stamped(&code));
        assert_eq!(stamp_path(&code), dir.join("0004000000030100.so.stamp"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn modules_are_cro_files_and_static_crs() {
        assert!(is_module("cro/Battle.cro") && is_module("Battle.CRO") && is_module("static.crs"));
        assert!(!is_module("cro/static.crs") && !is_module("cro/Battle.crr") && !is_module("a.bin"));
    }

    #[test]
    fn exports_android_arm64_library_with_embedded_dump_hash() {
        use sha2::{Digest, Sha256};
        if AndroidCompiler::find(crate::compiler::tools_dir(None).as_deref()).is_none() {
            return;
        }
        // ARM: mov r0, #42; bx lr
        let mut code = vec![0u8; 4096];
        code[..8].copy_from_slice(&[42, 0, 160, 227, 30, 255, 47, 225]);
        let dump = rom("android-export", &code, &[]);
        let expected_hash = {
            let title = zakuro_fs::Title::load(&dump).unwrap();
            format!("{:x}", Sha256::digest(title.image().data()))
        };
        let work = std::env::temp_dir().join(format!("zakuro-android-export-test-{}", std::process::id()));
        let out = work.join("test-android-arm64.so");
        let built = export_android(&dump, Some(&out), Some(&work));
        let bytes = built.as_ref().ok().and_then(|p| std::fs::read(p).ok());
        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_file(&dump);

        let path = built.expect("Android ARM64 export should succeed");
        assert_eq!(path, out);
        let bytes = bytes.expect("exported .so should exist");
        // ELF64 little-endian AArch64 shared object (e_machine == 183 == 0xB7, e_type == 3 == ET_DYN)
        assert_eq!(&bytes[0..4], b"\x7fELF", "not an ELF binary");
        assert_eq!(bytes[4], 2, "expected ELF64");
        assert_eq!(u16::from_le_bytes([bytes[16], bytes[17]]), 3, "expected ET_DYN shared object");
        assert_eq!(u16::from_le_bytes([bytes[18], bytes[19]]), 183, "expected EM_AARCH64");
        assert!(
            bytes.windows(expected_hash.len()).any(|w| w == expected_hash.as_bytes()),
            "exported .so must embed the dump's SHA-256 in uprising_dump_sha256"
        );
    }
}
