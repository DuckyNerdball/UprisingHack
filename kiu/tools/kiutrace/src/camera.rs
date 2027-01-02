//! Read-only USA probes. See the camera submission notes in kiu/analysis/FINDINGS.md.
use super::System;

const MODEL: u32 = 0x008E0610;
const LEFT: u32 = 0x0099F4A4;
const RIGHT: u32 = 0x0099F4EC;
const VIEW: u32 = 0x009112C8;
const TRANSFORM: u32 = 0x009112F0;
const SUBMIT: u32 = 0x00916234;
const BATTLE: u32 = 0x0099F46C;

pub fn check(system: &System) {
    assert!(
        system.recompiled.is_none(),
        "cameras needs the interpreter. Unset KIUTRACE_LIB"
    );
    assert_eq!(
        system.title.as_ref().unwrap().program_id(),
        0x0004000000030100,
        "cameras requires the USA build"
    );
    for (site, word) in [
        (MODEL, 0xE92D4070),
        (LEFT, 0xEBFDDC6E),
        (RIGHT, 0xEBFDDC5C),
        (VIEW, 0xEC900A08),
        (TRANSFORM, 0xED908A03),
        (SUBMIT, 0xE92D43F0),
        (BATTLE, 0xE92D41F0),
    ] {
        assert_eq!(
            system.memory.plain_read32(site),
            Some(word),
            "unexpected instruction at {site:08X}"
        );
    }
}

fn matrix<const N: usize>(system: &System, ptr: u32) -> Option<[f32; N]> {
    let len = (N * 4) as u32;
    ptr.checked_add(len)?;
    if ptr == 0 || !ptr.is_multiple_of(4) || !system.memory.is_readable(ptr, len) {
        return None;
    }
    let mut values = [0.; N];
    for (i, value) in values.iter_mut().enumerate() {
        *value = f32::from_bits(system.memory.plain_read32(ptr + i as u32 * 4)?);
    }
    values.iter().all(|x| x.is_finite()).then_some(values)
}

pub fn observe(system: &System, frame: u64) {
    let r = &system.cpu.regs;
    let site = r[15];
    let label = match site {
        MODEL => {
            let base = r[0];
            if let Some((asset, world)) = model(system, base) {
                println!("model {frame} {base:08X} {asset:08X} {world:?}");
            } else {
                println!("model {frame} {base:08X} invalid");
            }
            return;
        }
        LEFT | RIGHT => {
            let eye = if site == LEFT { "left" } else { "right" };
            println!("camera {frame} eye {eye} {:08X}", r[5]);
            return;
        }
        VIEW => "source",
        TRANSFORM => "transform",
        SUBMIT => "submit",
        BATTLE => {
            println!("camera {frame} battle {:08X} lr={:08X}", r[2], r[14]);
            return;
        }
        _ => return,
    };
    let ptr = if site == SUBMIT { r[2] } else { r[0] };
    let Some(view) = matrix::<12>(system, ptr) else {
        println!("camera {frame} {label} invalid view");
        return;
    };
    if site == SUBMIT {
        let Some(projection) = matrix::<16>(system, r[3]) else {
            println!("camera {frame} submit invalid projection");
            return;
        };
        println!(
            "camera {frame} submit {:08X} lr={:08X} {view:?} {projection:?}",
            r[0], r[14]
        );
    } else {
        println!("camera {frame} {label} {:08X} {view:?}", r[6]);
    }
}

// Only accept the CMDL layout seen in battle. These pointers are
// diagnostic identifiers scoped to the capture, not persistent IDs.
fn model(system: &System, base: u32) -> Option<(u32, [f32; 12])> {
    let memory = &system.memory;
    let asset = memory.plain_read32(base.checked_add(8)?)?;
    if memory.plain_read32(asset.checked_add(4)?)? != u32::from_le_bytes(*b"CMDL") {
        return None;
    }
    Some((asset, matrix(system, base.checked_add(0x8c)?)?))
}
