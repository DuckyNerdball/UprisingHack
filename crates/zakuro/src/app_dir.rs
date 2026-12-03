//! The port's own folders, apart from Zakuro's, so stock Zakuro and other
//! Zakuro-based builds don't rewrite its settings or recompile its games.

use std::path::{Path, PathBuf};

/// the folder's name in each of the system's places (data, settings, cache, tools)
pub const NAME: &str = "UprisingHack";

/// the name the port used before, shared with stock Zakuro
const OLD: &str = "zakuro";

/// the file beside the program that makes it portable
pub const PORTABLE_MARKER: &str = "portable.txt";

/// what RecompLauncher sets to the one folder it keeps with the game
pub const LAUNCHER_DATA: &str = "RECOMPLAUNCHER_DATA";

/// the folder beside the program that holds everything when it's portable
const PORTABLE_DIR: &str = "UserData";

/// the one folder for data, settings and tools when there is one, worked out once:
/// RecompLauncher's `RECOMPLAUNCHER_DATA`, else `UserData` beside the program when a `portable.txt` is there
pub fn portable() -> Option<&'static Path> {
    static ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let root = match launcher_data(std::env::var_os(LAUNCHER_DATA)) {
            Some(dir) => Some(dir),
            None => {
                let exe = std::env::current_exe().ok()?;
                portable_in(exe.parent()?)
            }
        };
        if let Some(root) = &root {
            log::info!("portable, keeping everything in {}", root.display());
        }
        root
    })
    .as_deref()
}

/// in Portable Mode, the recompiled game (and its hints), the pipeline caches and unpacked compressed dumps go in the
/// one folder too, `3dsrecomp/`, `pipelines/` and `unpacked/` there, in place of the system's app data and cache folders.
/// once, before anything looks
pub fn keep_code_and_caches_here() {
    let Some(root) = portable() else { return };
    zakuro_core::recompiled::set_library_dir(root.join(RECOMPILED_DIR));
    zakuro_gpu::set_pipeline_dir(root.join(PIPELINES_DIR));
    zakuro_fs::z3ds::set_unpack_dir(root.join(UNPACKED_DIR));
}

/// where the recompiled game and the pipeline caches go in the one folder
pub const RECOMPILED_DIR: &str = "3dsrecomp";
pub const PIPELINES_DIR: &str = "pipelines";
pub const UNPACKED_DIR: &str = "unpacked";

fn launcher_data(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// `dir`/UserData when `dir` holds the marker and the folder can be written,
/// else none, so a portable copy unzipped somewhere read-only still runs from the system's places
fn portable_in(dir: &Path) -> Option<PathBuf> {
    if !dir.join(PORTABLE_MARKER).is_file() {
        return None;
    }
    let root = dir.join(PORTABLE_DIR);
    let probe = root.join(".write-test");
    match std::fs::create_dir_all(&root).and_then(|()| std::fs::write(&probe, b"")) {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            Some(root)
        }
        Err(error) => {
            log::warn!("{} is there but {} can't be written, {error}, using the system's folders", PORTABLE_MARKER, root.display());
            None
        }
    }
}

/// `base`/UprisingHack, first copied from `base`/zakuro when only that one exists,
/// so a player's settings, mods and recompiled games come along; Zakuro's stays
pub fn in_place(base: &Path) -> PathBuf {
    let dir = base.join(NAME);
    let old = base.join(OLD);
    if !dir.exists() && old.is_dir() {
        // copied under another name first, a copy cut short is never taken for a finished one
        let partial = base.join(format!("{NAME}.partial"));
        let _ = std::fs::remove_dir_all(&partial);
        match copy_dir(&old, &partial).and_then(|()| std::fs::rename(&partial, &dir)) {
            Ok(()) => log::info!("copied {} to {}", old.display(), dir.display()),
            Err(error) => {
                log::warn!("could not copy {} to {}, {error}, starting afresh", old.display(), dir.display());
                let _ = std::fs::remove_dir_all(&partial);
            }
        }
    }
    dir
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("uprisinghack-app-dir-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn copies_zakuro_s_folder_once() {
        let base = scratch("copies");
        std::fs::create_dir_all(base.join("zakuro/mods/x")).unwrap();
        std::fs::write(base.join("zakuro/settings.toml"), "a").unwrap();
        std::fs::write(base.join("zakuro/mods/x/code.ips"), "b").unwrap();
        let dir = in_place(&base);
        assert_eq!(dir, base.join("UprisingHack"));
        assert_eq!(std::fs::read_to_string(dir.join("settings.toml")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(dir.join("mods/x/code.ips")).unwrap(), "b");
        assert!(base.join("zakuro/settings.toml").exists());
        // later changes to Zakuro's don't come across again
        std::fs::write(base.join("zakuro/settings.toml"), "c").unwrap();
        in_place(&base);
        assert_eq!(std::fs::read_to_string(dir.join("settings.toml")).unwrap(), "a");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn portable_only_with_the_marker() {
        let dir = scratch("portable");
        assert_eq!(portable_in(&dir), None);
        assert!(!dir.join(PORTABLE_DIR).exists());
        std::fs::write(dir.join(PORTABLE_MARKER), "").unwrap();
        assert_eq!(portable_in(&dir), Some(dir.join(PORTABLE_DIR)));
        assert!(dir.join(PORTABLE_DIR).is_dir());
        assert!(!dir.join(PORTABLE_DIR).join(".write-test").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn portable_falls_back_when_the_folder_cant_be_made() {
        let dir = scratch("portable-blocked");
        std::fs::write(dir.join(PORTABLE_MARKER), "").unwrap();
        // a file where the folder would go stands in for a read-only place
        std::fs::write(dir.join(PORTABLE_DIR), "").unwrap();
        assert_eq!(portable_in(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn launcher_data_only_when_set() {
        assert_eq!(launcher_data(None), None);
        assert_eq!(launcher_data(Some("".into())), None);
        assert_eq!(launcher_data(Some("/games/kiu/recompdata".into())), Some(PathBuf::from("/games/kiu/recompdata")));
    }

    #[test]
    fn nothing_to_copy() {
        let base = scratch("fresh");
        assert_eq!(in_place(&base), base.join("UprisingHack"));
        assert!(!base.join("UprisingHack").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
