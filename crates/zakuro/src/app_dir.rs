//! The port's own folders, apart from Zakuro's, so stock Zakuro and other
//! Zakuro-based builds don't rewrite its settings or recompile its games.

use std::path::{Path, PathBuf};

/// the folder's name in each of the system's places (data, settings, cache, tools)
pub const NAME: &str = "UprisingHack";

/// the name the port used before, shared with stock Zakuro
const OLD: &str = "zakuro";

/// the file beside the program that makes it portable
pub const MARKER: &str = "portable.txt";

/// what RecompLauncher sets to the one folder it keeps with the game
pub const LAUNCHER_DATA: &str = "RECOMPLAUNCHER_DATA";

/// the one folder for everything when there is one: RecompLauncher's `RECOMPLAUNCHER_DATA`,
/// else the program's own folder when a `portable.txt` is beside it;
/// its settings, data and tools stay there, the system's places untouched
pub fn portable() -> Option<PathBuf> {
    if let Some(dir) = launcher_data(std::env::var_os(LAUNCHER_DATA)) {
        return Some(dir);
    }
    let exe = std::env::current_exe().ok()?;
    portable_beside(exe.parent()?)
}

fn launcher_data(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.filter(|value| !value.is_empty()).map(PathBuf::from)
}

fn portable_beside(dir: &Path) -> Option<PathBuf> {
    dir.join(MARKER).is_file().then(|| dir.to_path_buf())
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
        assert_eq!(portable_beside(&dir), None);
        std::fs::create_dir_all(dir.join(MARKER)).unwrap();
        assert_eq!(portable_beside(&dir), None, "a folder by the marker's name is not the marker");
        std::fs::remove_dir(dir.join(MARKER)).unwrap();
        std::fs::write(dir.join(MARKER), "").unwrap();
        assert_eq!(portable_beside(&dir), Some(dir.clone()));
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
