//! the Move Data Window's work: bringing a player's data from the system's folders into UserData
//! the first time a portable copy starts, so saves, settings and mods don't look gone after unzipping a new release.
//! see docs/adr/0015-portable-mode-and-moving-data.md

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// the system's UprisingHack folders data comes from
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Places {
    /// where settings.toml is
    pub config: Option<PathBuf>,
    /// where menu-layout.toml, the saves, save states, mods and cheats are
    pub data: Option<PathBuf>,
    /// where the downloaded C compiler is
    pub tools: Option<PathBuf>,
    /// 3dsrecomp's folder, where the recompiled game is, shared w/ other 3dsrecomp builds
    pub recompiled: Option<PathBuf>,
    /// the UprisingHack cache folder, where the pipeline caches are
    pub cache: Option<PathBuf>,
}

impl Places {
    /// the folders the port uses when it isn't portable, from this system's variables
    pub fn of_system() -> Places {
        Places::from_vars(|name| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from))
    }

    /// the same places settings::path, default_data_dir and compiler::tools_dir pick, from the variables `var` gives.
    /// the old zakuro folders don't count: app_dir::in_place copies them over only when the port isn't portable
    fn from_vars(var: impl Fn(&str) -> Option<PathBuf>) -> Places {
        let name = crate::app_dir::NAME;
        // the recompiled game where recomp_abi::library_dir puts it, the pipelines where zakuro-gpu's pipeline_cache does
        if cfg!(windows) {
            let roaming = var("APPDATA");
            let local = var("LOCALAPPDATA");
            Places {
                config: roaming.as_ref().map(|dir| dir.join(name)),
                data: roaming.as_ref().map(|dir| dir.join(name)),
                tools: local.as_ref().map(|dir| dir.join(name).join("tools")),
                recompiled: roaming.map(|dir| dir.join("3dsrecomp")),
                cache: local.map(|dir| dir.join(name)),
            }
        } else if cfg!(target_os = "macos") {
            let support = var("HOME").map(|home| home.join("Library/Application Support"));
            let data = support.as_ref().map(|dir| dir.join(name));
            Places {
                config: data.clone(),
                tools: data.as_ref().map(|dir| dir.join("tools")),
                data,
                recompiled: support.map(|dir| dir.join("3dsrecomp")),
                cache: var("HOME").map(|home| home.join("Library/Caches").join(name)),
            }
        } else {
            let share = var("XDG_DATA_HOME").or_else(|| var("HOME").map(|home| home.join(".local/share")));
            let data = share.as_ref().map(|dir| dir.join(name));
            let config = var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config"))).map(|dir| dir.join(name));
            let cache = var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|home| home.join(".cache"))).map(|dir| dir.join(name));
            Places { config, tools: data.as_ref().map(|dir| dir.join("tools")), data, recompiled: share.map(|dir| dir.join("3dsrecomp")), cache }
        }
    }

    /// each thing that moves, where it is and where it goes in UserData
    fn sources(&self) -> Vec<(PathBuf, PathBuf)> {
        let mut sources = Vec::new();
        if let Some(config) = &self.config {
            sources.push((config.join(SETTINGS), SETTINGS.into()));
        }
        if let Some(data) = &self.data {
            for name in ["menu-layout.toml", "user", "states", "mods", "cheats"] {
                sources.push((data.join(name), name.into()));
            }
        }
        if let Some(tools) = &self.tools {
            sources.push((tools.clone(), "tools".into()));
        }
        // only Kid Icarus's own files: other 3dsrecomp builds keep their games' code in the same folder
        if let Some(recompiled) = &self.recompiled {
            let to = Path::new(crate::app_dir::RECOMPILED_DIR);
            for program_id in [zakuro_core::aim_mouse::PROGRAM_ID, zakuro_core::aim_mouse::UNDUB_PROGRAM_ID] {
                let library = format!("{program_id:016X}.{}", std::env::consts::DLL_EXTENSION);
                for name in [format!("{library}.stamp"), format!("{program_id:016X}.hints"), library] {
                    sources.push((recompiled.join(&name), to.join(name)));
                }
            }
        }
        if let Some(cache) = &self.cache {
            sources.push((cache.join(crate::app_dir::PIPELINES_DIR), crate::app_dir::PIPELINES_DIR.into()));
        }
        sources
    }
}

/// the file whose absence makes UserData fresh, and which goes in last
const SETTINGS: &str = "settings.toml";

/// UserData when it's a portable copy's (not RecompLauncher's folder) and it has no settings.toml yet
pub fn fresh_portable() -> Option<&'static Path> {
    if std::env::var_os(crate::app_dir::LAUNCHER_DATA).is_some_and(|value| !value.is_empty()) {
        return None;
    }
    let root = crate::app_dir::portable()?;
    (!root.join(SETTINGS).exists()).then_some(root)
}

/// a file to copy, where it is, where it goes under UserData, and how big it is
#[derive(Debug, Clone)]
struct File {
    from: PathBuf,
    to: PathBuf,
    size: u64,
}

/// what moving would copy
#[derive(Debug, Clone)]
pub struct Plan {
    places: Places,
    files: Vec<File>,
    /// all the files together
    pub bytes: u64,
}

impl Plan {
    /// what there is to move from `places`, none when they hold nothing
    pub fn find(places: &Places) -> Option<Plan> {
        let mut files = Vec::new();
        for (from, to) in places.sources() {
            if let Err(error) = gather(&from, &to, &mut files) {
                log::warn!("could not read {}, {error}, it isn't moved", from.display());
            }
        }
        let bytes = files.iter().map(|file| file.size).sum();
        (!files.is_empty()).then(|| Plan { places: places.clone(), files, bytes })
    }

    /// the same places looked at again, for files that changed, came or went since
    pub fn again(&self) -> Option<Plan> {
        Plan::find(&self.places)
    }
}

/// logs, and the files 3dsrecomp and the program step aside to (`*.old*`), stay behind
fn skipped(name: &str) -> bool {
    name.ends_with(".log") || name.contains(".old")
}

/// the files at `from`, a file or a folder, to go to `to`
fn gather(from: &Path, to: &Path, files: &mut Vec<File>) -> std::io::Result<()> {
    let Ok(meta) = std::fs::metadata(from) else { return Ok(()) };
    if meta.is_dir() {
        let mut entries = std::fs::read_dir(from)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            gather(&entry.path(), &to.join(entry.file_name()), files)?;
        }
    } else if !from.file_name().and_then(|name| name.to_str()).is_some_and(skipped) {
        files.push(File { from: from.to_path_buf(), to: to.to_path_buf(), size: meta.len() });
    }
    Ok(())
}

/// how far a move is, and a way to stop it, shared w/ the thread doing it
#[derive(Debug, Default)]
pub struct Progress {
    pub copied: AtomicU64,
    pub cancel: AtomicBool,
}

/// why a move didn't happen
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    Cancelled,
    Failed(String),
}

/// the folder the copy is made in, beside UserData
fn partial_dir(root: &Path) -> PathBuf {
    let name = root.file_name().map_or_else(|| "UserData".into(), |name| name.to_string_lossy().into_owned());
    root.with_file_name(format!("{name}.partial"))
}

/// copies the plan into a folder beside `root`, checks the sizes, then moves each thing into `root`, settings.toml last
/// so a move cut short shows the window again. the sources stay as they were unless `delete`, and then only once it's all in.
/// a failure or a cancel removes the copy and leaves the sources untouched
pub fn move_into(plan: &Plan, root: &Path, delete: bool, progress: &Progress) -> Result<(), Failure> {
    let partial = partial_dir(root);
    let copied = remove(&partial).and_then(|()| copy_all(plan, &partial, progress)).and_then(|sizes| check(plan, &partial, &sizes));
    if let Err(error) = copied {
        let _ = remove(&partial);
        return Err(if progress.cancel.load(Ordering::Relaxed) { Failure::Cancelled } else { Failure::Failed(error.to_string()) });
    }
    if let Err(error) = commit(&partial, root) {
        let _ = remove(&partial);
        return Err(Failure::Failed(format!("could not move the copy into {}, {error}", root.display())));
    }
    log::info!("moved {} files, {} bytes, into {}", plan.files.len(), plan.bytes, root.display());
    if delete {
        remove_sources(plan);
    }
    Ok(())
}

/// copies each file, giving back how many bytes each one had when it was read, which may not be what the plan saw:
/// a file can change after the window opened (another UprisingHack running writes its hints)
fn copy_all(plan: &Plan, partial: &Path, progress: &Progress) -> std::io::Result<Vec<u64>> {
    let mut sizes = Vec::with_capacity(plan.files.len());
    for file in &plan.files {
        let to = partial.join(&file.to);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let size = copy_file(&file.from, &to, progress).map_err(|error| std::io::Error::new(error.kind(), format!("{}: {error}", file.from.display())))?;
        sizes.push(size);
    }
    Ok(sizes)
}

/// a file copied a piece at a time, so the bar moves and a cancel stops it
fn copy_file(from: &Path, to: &Path, progress: &Progress) -> std::io::Result<u64> {
    let mut reader = std::fs::File::open(from)?;
    let mut writer = std::fs::File::create(to)?;
    let mut buffer = vec![0; 1 << 20];
    let mut size = 0;
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled"));
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buffer[..read])?;
        size += read as u64;
        progress.copied.fetch_add(read as u64, Ordering::Relaxed);
    }
    writer.sync_all()?;
    Ok(size)
}

/// each copy on disk has all the bytes read from its source
fn check(plan: &Plan, partial: &Path, sizes: &[u64]) -> std::io::Result<()> {
    for (file, &read) in plan.files.iter().zip(sizes) {
        let size = std::fs::metadata(partial.join(&file.to))?.len();
        if size != read {
            let message = format!("the copy of {} came out {size} bytes, not {read}", file.from.display());
            return Err(std::io::Error::other(message));
        }
    }
    Ok(())
}

/// moves each thing in `partial` into `root`, settings.toml last; one UserData already has goes first,
/// it's from a copy that was never set up (it has no settings.toml)
fn commit(partial: &Path, root: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    let mut names = std::fs::read_dir(partial)?.map(|entry| entry.map(|entry| entry.file_name())).collect::<Result<Vec<_>, _>>()?;
    names.sort_by_key(|name| (name == SETTINGS, name.clone()));
    for name in names {
        let target = root.join(&name);
        remove(&target)?;
        std::fs::rename(partial.join(&name), &target)?;
    }
    std::fs::remove_dir(partial)
}

/// removes a file or a folder, nothing there is fine
fn remove(path: &Path) -> std::io::Result<()> {
    let removed = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// after a move that went thru: what moved, the old logs, and the UprisingHack and 3dsrecomp folders once nothing else is in them.
/// in 3dsrecomp's folder only Kid Icarus's files go, other 3dsrecomp builds share it
fn remove_sources(plan: &Plan) {
    for (from, _) in plan.places.sources() {
        if let Err(error) = remove(&from) {
            log::warn!("could not delete {}, {error}", from.display());
        }
    }
    let places = &plan.places;
    let folders = [
        places.config.clone(),
        places.data.clone(),
        places.tools.as_ref().and_then(|tools| tools.parent().map(Path::to_path_buf)),
        places.cache.clone(),
        places.recompiled.clone(),
    ];
    for folder in folders.into_iter().flatten() {
        if let Ok(entries) = std::fs::read_dir(&folder) {
            for entry in entries.flatten() {
                if entry.file_name().to_str().is_some_and(|name| name.ends_with(".log")) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        // only when it's empty
        if std::fs::remove_dir(&folder).is_ok() {
            log::info!("deleted {}", folder.display());
        }
    }
}

/// the bytes free on the drive `dir` is on
pub fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: path is a C string, stat is written by the call before it's read
        if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return None;
        }
        // SAFETY: statvfs returned 0, so it filled stat in
        let stat = unsafe { stat.assume_init() };
        #[allow(clippy::unnecessary_cast)]
        Some(stat.f_bavail as u64 * stat.f_frsize as u64)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(directory: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
        }
        let wide = dir.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<u16>>();
        let mut available = 0u64;
        // SAFETY: wide ends in a 0, available is a u64 the call writes, the others may be null
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(available)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = dir;
        None
    }
}

/// a size as the window says it
pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{} MB", bytes.div_ceil(1_000_000)),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("uprisinghack-move-data-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// a v0.1.0 player's folders on Linux under a fake HOME, w/ 3dsrecomp's and the pipeline cache beside them
    fn old_install(home: &Path) -> Places {
        let vars = |name: &str| match name {
            "HOME" => Some(home.to_path_buf()),
            _ => None,
        };
        let places = Places {
            config: Some(home.join(".config/UprisingHack")),
            data: Some(home.join(".local/share/UprisingHack")),
            tools: Some(home.join(".local/share/UprisingHack/tools")),
            recompiled: Some(home.join(".local/share/3dsrecomp")),
            cache: Some(home.join(".cache/UprisingHack")),
        };
        if cfg!(all(unix, not(target_os = "macos"))) {
            assert_eq!(Places::from_vars(vars), places);
        }
        let data = places.data.clone().unwrap();
        write(&places.config.clone().unwrap().join("settings.toml"), "dump = \"kiu.3ds\"");
        write(&data.join("menu-layout.toml"), "layout");
        write(&data.join("user/sdmc/save.bin"), "save");
        write(&data.join("states/0004000000030100/1.state"), "state");
        write(&data.join("mods/0004000000030100/60 FPS/code.ips"), "ips");
        write(&data.join("cheats/0004000000030100.txt"), "cheat");
        write(&data.join("tools/zig-0.14/zig"), "zig");
        write(&data.join("tools/zig-0.14/zig.old0"), "stepped aside");
        write(&data.join("UprisingHack.log"), "log");
        write(&data.join("other.txt"), "not ours to move");
        write(&home.join(format!(".local/share/3dsrecomp/{KIU}")), "code");
        write(&home.join(format!(".local/share/3dsrecomp/{KIU}.stamp")), "stamp");
        write(&home.join(".local/share/3dsrecomp/0004000000030100.hints"), "hints");
        write(&home.join(format!(".local/share/3dsrecomp/{KIU}.old0")), "stepped aside");
        write(&home.join(".local/share/3dsrecomp/0004000000999900.so"), "another game");
        write(&home.join(".cache/UprisingHack/pipelines/0004000000030100.bin"), "pipelines");
        places
    }

    /// the recompiled game's file name on this system
    const KIU: &str = if cfg!(windows) { "0004000000030100.dll" } else if cfg!(target_os = "macos") { "0004000000030100.dylib" } else { "0004000000030100.so" };

    fn untouched(home: &Path) {
        assert_eq!(read(&home.join(format!(".local/share/3dsrecomp/{KIU}"))), "code");
        assert_eq!(read(&home.join(".cache/UprisingHack/pipelines/0004000000030100.bin")), "pipelines");
        let data = home.join(".local/share/UprisingHack");
        assert_eq!(read(&home.join(".config/UprisingHack/settings.toml")), "dump = \"kiu.3ds\"");
        assert_eq!(read(&data.join("user/sdmc/save.bin")), "save");
        assert_eq!(read(&data.join("states/0004000000030100/1.state")), "state");
        assert_eq!(read(&data.join("mods/0004000000030100/60 FPS/code.ips")), "ips");
        assert_eq!(read(&data.join("tools/zig-0.14/zig")), "zig");
        assert_eq!(read(&data.join("UprisingHack.log")), "log");
    }

    #[test]
    fn nothing_to_move() {
        let home = scratch("nothing");
        let places = Places { config: Some(home.join("a")), data: Some(home.join("b")), tools: Some(home.join("b/tools")), recompiled: Some(home.join("c")), cache: Some(home.join("d")) };
        assert!(Plan::find(&places).is_none());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn move_copies_the_table_and_keeps_the_sources() {
        let home = scratch("copies");
        let places = old_install(&home);
        let root = home.join("portable/UserData");
        // a fresh portable start leaves its log there
        write(&root.join("UprisingHack.log"), "new log");
        let plan = Plan::find(&places).unwrap();
        assert_eq!(plan.files.len(), 11);
        let texts = ["dump = \"kiu.3ds\"", "layout", "save", "state", "ips", "cheat", "zig", "code", "stamp", "hints", "pipelines"];
        assert_eq!(plan.bytes, texts.iter().map(|text| text.len() as u64).sum::<u64>());
        let progress = Progress::default();
        move_into(&plan, &root, false, &progress).unwrap();
        assert_eq!(progress.copied.load(Ordering::Relaxed), plan.bytes);
        assert_eq!(read(&root.join("settings.toml")), "dump = \"kiu.3ds\"");
        assert_eq!(read(&root.join("menu-layout.toml")), "layout");
        assert_eq!(read(&root.join("user/sdmc/save.bin")), "save");
        assert_eq!(read(&root.join("states/0004000000030100/1.state")), "state");
        assert_eq!(read(&root.join("mods/0004000000030100/60 FPS/code.ips")), "ips");
        assert_eq!(read(&root.join("cheats/0004000000030100.txt")), "cheat");
        assert_eq!(read(&root.join("tools/zig-0.14/zig")), "zig");
        assert!(!root.join("tools/zig-0.14/zig.old0").exists(), "*.old* files stay behind");
        assert_eq!(read(&root.join(format!("3dsrecomp/{KIU}"))), "code");
        assert_eq!(read(&root.join(format!("3dsrecomp/{KIU}.stamp"))), "stamp");
        assert_eq!(read(&root.join("3dsrecomp/0004000000030100.hints")), "hints");
        assert!(!root.join(format!("3dsrecomp/{KIU}.old0")).exists());
        assert!(!root.join("3dsrecomp/0004000000999900.so").exists(), "only Kid Icarus's code moves");
        assert_eq!(read(&root.join("pipelines/0004000000030100.bin")), "pipelines");
        assert!(!root.join("other.txt").exists(), "only the table moves");
        assert_eq!(read(&root.join("UprisingHack.log")), "new log", "logs stay behind");
        assert!(!partial_dir(&root).exists());
        untouched(&home);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn move_and_delete_takes_only_what_moved() {
        let home = scratch("deletes");
        let places = old_install(&home);
        std::fs::remove_file(home.join(".local/share/UprisingHack/other.txt")).unwrap();
        let root = home.join("portable/UserData");
        let plan = Plan::find(&places).unwrap();
        move_into(&plan, &root, true, &Progress::default()).unwrap();
        assert_eq!(read(&root.join("user/sdmc/save.bin")), "save");
        assert!(!home.join(".config/UprisingHack").exists());
        assert!(!home.join(".local/share/UprisingHack").exists());
        assert_eq!(read(&root.join(format!("3dsrecomp/{KIU}"))), "code");
        // 3dsrecomp's folder is shared w/ other builds: only Kid Icarus's files go, and the folder stays for the rest
        assert!(!home.join(format!(".local/share/3dsrecomp/{KIU}")).exists());
        assert!(!home.join(".local/share/3dsrecomp/0004000000030100.hints").exists());
        assert_eq!(read(&home.join(".local/share/3dsrecomp/0004000000999900.so")), "another game");
        assert!(!home.join(".cache/UprisingHack").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_folder_left_alone_stays_when_something_else_is_in_it() {
        let home = scratch("keeps-others");
        let places = old_install(&home);
        let root = home.join("portable/UserData");
        move_into(&Plan::find(&places).unwrap(), &root, true, &Progress::default()).unwrap();
        assert_eq!(read(&home.join(".local/share/UprisingHack/other.txt")), "not ours to move");
        assert!(!home.join(".local/share/UprisingHack/user").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_file_that_changes_after_the_plan_still_moves() {
        let home = scratch("changes");
        let places = old_install(&home);
        let root = home.join("portable/UserData");
        let plan = Plan::find(&places).unwrap();
        // another UprisingHack still running adds to its hints while the window is open
        write(&home.join(".local/share/3dsrecomp/0004000000030100.hints"), "hints and more");
        move_into(&plan, &root, false, &Progress::default()).unwrap();
        assert_eq!(read(&root.join("3dsrecomp/0004000000030100.hints")), "hints and more");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn cancel_leaves_everything_as_it_was() {
        let home = scratch("cancel");
        let places = old_install(&home);
        let root = home.join("portable/UserData");
        let plan = Plan::find(&places).unwrap();
        let progress = Progress::default();
        progress.cancel.store(true, Ordering::Relaxed);
        assert_eq!(move_into(&plan, &root, true, &progress), Err(Failure::Cancelled));
        assert!(!root.join("settings.toml").exists());
        assert!(!partial_dir(&root).exists());
        untouched(&home);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_failure_leaves_everything_as_it_was() {
        let home = scratch("fails");
        let places = old_install(&home);
        let root = home.join("portable/UserData");
        let plan = Plan::find(&places).unwrap();
        // a file gone between the window and the move
        std::fs::remove_file(home.join(".local/share/UprisingHack/cheats/0004000000030100.txt")).unwrap();
        let failed = move_into(&plan, &root, true, &Progress::default());
        assert!(matches!(failed, Err(Failure::Failed(_))), "{failed:?}");
        assert!(!root.join("settings.toml").exists());
        assert!(!root.join("user").exists());
        assert!(!partial_dir(&root).exists());
        untouched(&home);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn sizes() {
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(885_000_000), "885 MB");
        assert_eq!(size_text(2_400_000_000), "2.4 GB");
    }

    #[test]
    fn free_space_is_read() {
        assert!(free_space(&std::env::temp_dir()).is_some_and(|free| free > 0));
    }
}
