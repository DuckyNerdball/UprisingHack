use sha2::{Digest, Sha256};
use std::ffi::c_void;
use std::path::Path;

#[cfg(target_os = "android")]
mod preview;

#[allow(dead_code)]
#[path = "../../../crates/zakuro/src/layout_file.rs"]
mod layout_file;

fn apply_port_layout(mouse: &mut zakuro_core::aim_mouse::AimMouse) {
    #[derive(serde::Deserialize)]
    struct Layout { screens: Vec<layout_file::SavedScreen> }
    let data: Layout = toml::from_str(include_str!("../../menu-layout.toml"))
        .expect("invalid bundled menu layout");
    let (rules, _) = layout_file::to_runtime(&data.screens);
    mouse.set_editor_overrides(rules.overrides);
    mouse.set_editor_parents(rules.parents);
    mouse.set_editor_navigation(rules.navigation);
    mouse.set_editor_hidden_layers(rules.hidden);
    mouse.set_editor_orders(rules.orders);
    mouse.set_pause_rules(layout_file::ruled_from(&data.screens));
    mouse.set_dialog_rules(layout_file::ruled_from(&data.screens));
    mouse.set_cauldron_rules(layout_file::ruled_from(&data.screens));
    mouse.set_loading_rules(layout_file::ruled_from(&data.screens));
}

#[test]
fn bundled_layout_loads() {
    apply_port_layout(&mut zakuro_core::aim_mouse::AimMouse::new(0.7, false, 0.5, false, false, false));
}

use zakuro_core::aim_mouse::{EUR_PROGRAM_ID, JPN_PROGRAM_ID, PROGRAM_ID, UNDUB_PROGRAM_ID};

// Export the same bytes used by the loader so package verification does not
// depend on how LLVM lowers a comparison against a constant string.
#[no_mangle]
pub static UPRISING_DUMP_SHA256: [u8; 64] = match option_env!("UPRISING_DUMP_HASH") {
    Some(hash) if !hash.is_empty() => {
        let bytes = hash.as_bytes();
        assert!(bytes.len() == 64);
        let mut result = [0; 64];
        let mut i = 0;
        while i < result.len() {
            result[i] = bytes[i];
            i += 1;
        }
        result
    }
    _ => [0; 64],
};

fn expected_hash() -> &'static str {
    std::str::from_utf8(&UPRISING_DUMP_SHA256)
        .expect("SHA-256 hex")
        .trim_end_matches('\0')
}

const LIBRARY: &str = "libuprising_code.so";

fn check_dump(path: &Path) -> i32 {
    inspect(path, expected_hash(), Path::new(LIBRARY))
}

fn load_checked(
    path: &Path,
    expected: &str,
    library: &Path,
    mut config: zakuro_core::Config,
) -> Result<(zakuro_core::System, i32), i32> {
    use zakuro_fs::{FsError, Title};
    let edition = match Title::load(path) {
        Err(FsError::Encrypted(_)) => return Err(1),
        Err(_) => return Err(2),
        Ok(title) if !zakuro_core::aim_mouse::kid_icarus(title.program_id()) => return Err(3),
        Ok(title) if title.romfs.is_none() => return Err(4),
        Ok(title)
            if !expected.is_empty()
                && format!("{:x}", Sha256::digest(title.image().data())) != expected =>
        {
            return Err(6)
        }
        Ok(title) => match title.program_id() {
            PROGRAM_ID => 10,
            EUR_PROGRAM_ID => 11,
            JPN_PROGRAM_ID => 12,
            UNDUB_PROGRAM_ID => 13,
            _ => return Err(3),
        },
    };
    if !expected.is_empty() {
        config.recompiled = Some(library.to_owned());
    }
    let system = match zakuro_core::loader::load(path, config) {
        Ok(system) if system.title.is_some() => system,
        _ => return Err(5),
    };
    if !expected.is_empty() && system.recompiled.is_none() {
        return Err(7);
    }
    Ok((system, edition))
}

fn inspect(path: &Path, expected: &str, library: &Path) -> i32 {
    std::panic::catch_unwind(|| {
        let (mut system, edition) = match load_checked(path, expected, library, Default::default())
        {
            Ok(loaded) => loaded,
            Err(code) => return code,
        };
        if expected.is_empty() {
            return edition;
        }
        // One scheduler slice, with a guest-cycle deadline. Interpreter fallbacks
        // inside a native dispatch count toward both counters.
        let deadline = system.cpu.cycles.saturating_add(4096);
        let outcome = system.step(Some(deadline));
        if outcome == zakuro_core::StepOutcome::Faulted
            || !system
                .recompiled
                .as_ref()
                .is_some_and(|lib| system.recompiled_instructions > lib.fallbacks())
        {
            return 8;
        }
        edition + 10
    })
    .unwrap_or(2)
}

// Java keeps the app-private regular file open for the whole synchronous call.
#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_MainActivity_checkDump(
    _env: *mut c_void,
    _class: *mut c_void,
    fd: i32,
) -> i32 {
    check_dump(Path::new(&format!("/proc/self/fd/{fd}")))
}

#[test]
fn validates_dump_before_import() {
    use zakuro_fs::testing::ncch;
    let file = std::env::temp_dir().join(format!("uprising-import-{}.cxi", std::process::id()));
    let code = [0u8; 4096];
    let image = |id, suffix| {
        let mut bytes = ncch(id, Some(&code), &[("sample", b"test")]);
        bytes[0x150..0x15a].copy_from_slice(b"CTR-P-TEST");
        bytes[0x159] = suffix;
        bytes
    };
    for (bytes, expected) in [
        (vec![0; 512], 2),
        (image(1, b'E'), 3),
        (image(PROGRAM_ID, b'E'), 10),
        (image(EUR_PROGRAM_ID, b'P'), 11),
        (image(JPN_PROGRAM_ID, b'J'), 12),
        (image(UNDUB_PROGRAM_ID, b'E'), 13),
    ] {
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(inspect(&file, "", Path::new("unused")), expected);
        if expected >= 10 {
            assert_eq!(inspect(&file, "wrong", Path::new("unused")), 6);
            let hash = format!("{:x}", Sha256::digest(std::fs::read(&file).unwrap()));
            assert_eq!(inspect(&file, &hash, Path::new("missing-test-library")), 7);
        }
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
#[ignore = "requires a host library built from the generated sample"]
fn executes_matching_sample() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("build");
    let mut image = std::fs::read(dir.join("sample/sample.cxi")).unwrap();
    image[0x118..0x120].copy_from_slice(&PROGRAM_ID.to_le_bytes());
    let path = dir.join("startup-test.cxi");
    std::fs::write(&path, &image).unwrap();
    let hash = format!("{:x}", Sha256::digest(&image));
    let lib = std::env::var_os("SAMPLE_HOST_LIBRARY").unwrap();
    assert_eq!(inspect(&path, &hash, Path::new(&lib)), 20);
    image[0x800] ^= 1;
    let other = dir.join("changed-test.cxi");
    std::fs::write(&other, image).unwrap();
    assert_eq!(inspect(&other, &hash, Path::new(&lib)), 6);
}

// Static JNI method. No Java references are accessed or retained.
#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_MainActivity_probeCore(
    _env: *mut c_void,
    _class: *mut c_void,
) -> i64 {
    let system = zakuro_core::System::new(Default::default());
    system.cycles_per_frame() as i64
}

#[test]
fn core_reports_positive_frame_timing() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let unused = std::ptr::null_mut();
            assert!(
                Java_io_github_patricksmill_uprising_MainActivity_probeCore(unused, unused) > 0
            );
        })
        .unwrap()
        .join()
        .unwrap();
}
