//! Expanded Kid Icarus: Uprising Application FCRAM, `MemoryCenter` partition
//! scaling, native command-list sizing, and the legacy 64 MiB `PortArena`.
//!
//! Retail KIU boots with 64 MiB Application FCRAM (`sys_mode = 0`, Prod),
//! leaving only ~300 KiB spare in its linear heap after its boot setup creates
//! its 10 `MemoryCenter` partitions. On PC we boot KIU with 128 MiB FCRAM
//! redistributed as 112 MiB Application / 8 MiB System / 8 MiB Base:
//!
//! - `Application` linear VA `0x1400_0000..0x1B00_0000` (+48 MiB).
//! - `System` linear VA `0x1B00_0000..0x1B80_0000` (8 MiB).
//! - `Base` linear VA `0x1B80_0000..0x1C00_0000` (8 MiB; `SharedFont` sits at
//!   `0x1B80_2000`, strictly inside the Old3DS 128 MiB linear window
//!   `0x1400_0000..0x1C00_0000` so KIU's `osConvertVirtToPhys` and GSP
//!   linear-to-physical translation both resolve `SharedFont` textures).
//!
//! Boot heap initialization reads `CONFIG_MEM + 0x40` (`app_bytes`) and
//! automatically expands KIU's linear heap from ~48.9 MiB to ~96.9 MiB. We then
//! scale three key partitions at `CREATE_PARTITION` by +28 MiB total:
//! - `InstancePartition`: +4 MiB
//! - `ResourcePartition`: +16 MiB
//! - `VideoDevice`: +8 MiB
//!
//! With +16 MiB in `ResourcePartition` and +8 MiB in `VideoDevice`, both the
//! enlarged `menuResource` (`0x2C_0000`) and the two 2 MiB GPU command lists
//! (`CMDLIST_SIZE`) allocate natively inside KIU's own heap without stand-in
//! pointer swapping. See `kiu/analysis/FINDINGS.md` for the code anchors.
//!
//! The game reads the same size once more, to decide whether a library applet
//! (the software keyboard, the Mii picker, the error screens) fits beside it:
//! it allows them only up to 80 MiB. Zakuro runs them outside the guest's
//! memory, so `APPLETS_ALLOWED` keeps them allowed on expanded boots.
//!
//! When loading a legacy 64 MiB save state (or booting with
//! `ZAKURO_KIU_HEAP=native`), `expanded_heap(system)` returns `false` and
//! `PortArena` manages all port allocations in `MemoryRegion::System` through
//! a single header page at `system_start`, eliminating ordering fragility
//! between `menu_memory` and `command_lists`.

use zakuro_common::memory_map::FCRAM_PADDR;

use crate::memory::{MemoryRegion, MemoryState, Permission};
use crate::System;

/// Retail Old3DS Prod Application FCRAM size (64 MiB).
pub const NATIVE_APP_BYTES: u32 = 64 << 20;
/// Expanded KIU Application FCRAM size (112 MiB: +48 MiB over retail).
pub const KIU_APP_BYTES: u32 = 112 << 20;
/// KIU System FCRAM region size (8 MiB; unused on expanded boots).
pub const KIU_SYS_BYTES: u32 = 8 << 20;
/// KIU Base FCRAM region size (8 MiB; keeps SharedFont inside the 128 MiB Old3DS linear window).
pub const KIU_BASE_BYTES: u32 = 8 << 20;

/// Creates a `MemoryCenter` partition (`r1 = name`, `r2 = size`).
/// Anchor recorded in `kiu/analysis/FINDINGS.md`.
pub(super) const CREATE_PARTITION: u32 = 0x0010_F4D0;

/// Instruction immediately after loading the startup GPU command-list buffer
/// size (`0x4B000` into `r5`). Anchor recorded in `kiu/analysis/FINDINGS.md`.
pub(super) const CMDLIST_SIZE: u32 = 0x0010_18EC;

/// Sets a child policy's byte quota (`r0 = policy`, `r1 = quota`).
/// Anchor recorded in `kiu/analysis/FINDINGS.md`.
pub(super) const SET_QUOTA: u32 = 0x0046_3634;

/// The main loop's first read of the applet manager's `allowed` byte
/// (`r5 = manager`), once a frame. Stopping here rather than at the startup
/// check also repairs save states made while the byte was wrong.
/// Anchor recorded in `kiu/analysis/FINDINGS.md`.
pub(super) const APPLETS_ALLOWED: u32 = 0x0010_3968;

/// Whether the applet manager may start library applets, a byte in it.
const MANAGER_ALLOWED: u32 = 1;

/// Hook sites owned by `port_arena`, for `aim_mouse::PLACES`.
pub(super) const PLACES: [u32; 4] = [CREATE_PARTITION, CMDLIST_SIZE, SET_QUOTA, APPLETS_ALLOWED];

/// Extra capacity added to KIU `MemoryCenter` partitions on expanded-heap boots.
const PARTITION_BONUSES: [(&str, u32); 3] = [
    ("InstancePartition", 4 << 20),
    ("ResourcePartition", 16 << 20),
    ("VideoDevice", 8 << 20),
];

/// Extra quota added to named child policies on expanded-heap boots (must fit
/// inside their parent partition's bonus above).
const POLICY_QUOTA_BONUSES: [(&str, u32); 1] = [
    ("commandVideo", 6 << 20),
];

/// Snapshot of a KIU `MemoryCenter` partition observed at boot, for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionInfo {
    pub name: String,
    pub native_bytes: u32,
    pub scaled_bytes: u32,
}

/// Header page placed at `system_start(system)` on legacy 64 MiB boots.
const ARENA_HEADER_SIZE: u32 = 0x1000;
const ARENA_MAGIC: u32 = 0x504F_5254; // "PORT"
const HDR_MAGIC: u32 = 0x00;
const HDR_VERSION: u32 = 0x04;
const HDR_MENU_ADDR: u32 = 0x08;
const HDR_MENU_STAND_IN: u32 = 0x0C;
const HDR_MENU_NEXT_STAND_IN: u32 = 0x10;
const HDR_CMDLIST_COUNT: u32 = 0x14;
const ARENA_VERSION: u32 = 1;

/// Whether fresh KIU boots should use the expanded 128 MiB FCRAM layout (112/8/8 MiB).
pub fn use_expanded_heap() -> bool {
    std::env::var("ZAKURO_KIU_HEAP").as_deref() != Ok("native")
}

/// Whether the currently running (or state-loaded) system has expanded KIU FCRAM.
pub fn expanded_heap(system: &System) -> bool {
    system.memory.phys.region_size(MemoryRegion::Application) > NATIVE_APP_BYTES
}

/// Start of the `System` region in the linear heap window.
pub(super) fn system_start(system: &System) -> u32 {
    system.kernel.linear_base + system.memory.phys.region_size(MemoryRegion::Application)
}

/// Extra bytes granted to a named `MemoryCenter` partition on expanded-heap boots.
pub(super) fn partition_bonus(name: &str) -> u32 {
    PARTITION_BONUSES
        .iter()
        .find_map(|&(target, bonus)| (target == name).then_some(bonus))
        .unwrap_or(0)
}

pub(super) fn apply(system: &mut System, pc: u32) {
    match pc {
        CREATE_PARTITION => {
            let name_ptr = system.cpu.regs[1];
            let native_bytes = system.cpu.regs[2];
            let name = read_c_string(system, name_ptr, 64);
            let mut scaled_bytes = native_bytes;
            if expanded_heap(system) {
                let bonus = partition_bonus(&name);
                if bonus > 0 {
                    scaled_bytes = native_bytes.saturating_add(bonus);
                    system.cpu.regs[2] = scaled_bytes;
                    log::info!(
                        "expanded KIU partition {name}: {native_bytes:#X} -> {scaled_bytes:#X} (+{} MiB)",
                        bonus >> 20
                    );
                }
            }
            if !name.is_empty() {
                if let Some(aim_mouse) = &mut system.aim_mouse {
                    if let Some(existing) = aim_mouse.partitions.iter_mut().find(|p| p.name == name) {
                        existing.native_bytes = native_bytes;
                        existing.scaled_bytes = scaled_bytes;
                    } else {
                        aim_mouse.partitions.push(PartitionInfo {
                            name,
                            native_bytes,
                            scaled_bytes,
                        });
                    }
                }
            }
        }
        CMDLIST_SIZE => {
            if expanded_heap(system) && system.cpu.regs[5] == super::command_lists::NATIVE_SIZE {
                let roomy = super::command_lists::ROOMY_SIZE;
                system.cpu.regs[5] = roomy;
                log::info!("sized KIU GPU command lists natively to {roomy:#X} bytes in VideoDevice");
            }
        }
        SET_QUOTA => {
            if expanded_heap(system) {
                let policy = system.cpu.regs[0];
                let name_ptr = if policy != 0 && system.memory.is_readable(policy + 8, 4) {
                    let p = read_word(system, policy + 8);
                    if p != 0 { p } else { policy + 0x10 }
                } else {
                    0
                };
                let name = read_c_string(system, name_ptr, 64);
                let bonus = POLICY_QUOTA_BONUSES
                    .iter()
                    .find_map(|&(target, bonus)| (target == name).then_some(bonus))
                    .unwrap_or(0);
                if bonus > 0 && system.cpu.regs[1] < bonus {
                    let orig = system.cpu.regs[1];
                    let scaled = orig.saturating_add(bonus);
                    system.cpu.regs[1] = scaled;
                    log::info!(
                        "expanded KIU policy quota {name}: {orig:#X} -> {scaled:#X} (+{} MiB)",
                        bonus >> 20
                    );
                }
            }
        }
        APPLETS_ALLOWED => {
            if expanded_heap(system) {
                let allowed = system.cpu.regs[5].wrapping_add(MANAGER_ALLOWED);
                if system.memory.is_writable(allowed, 1) {
                    system.memory.write_bytes(allowed, &[1]);
                }
            }
        }
        _ => {}
    }
}

fn read_word(system: &mut System, at: u32) -> u32 {
    let mut word = [0u8; 4];
    system.memory.read_bytes(at, &mut word);
    u32::from_le_bytes(word)
}

fn write_word(system: &mut System, at: u32, value: u32) {
    system.memory.write_bytes(at, &value.to_le_bytes());
}

fn read_c_string(system: &mut System, ptr: u32, max_len: usize) -> String {
    if ptr == 0 || !system.memory.is_readable(ptr, 1) {
        return String::new();
    }
    let mut out = Vec::with_capacity(max_len);
    for offset in 0..max_len as u32 {
        let addr = ptr.wrapping_add(offset);
        if !system.memory.is_readable(addr, 1) {
            break;
        }
        let mut byte = [0u8; 1];
        system.memory.read_bytes(addr, &mut byte);
        if byte[0] == 0 {
            break;
        }
        out.push(byte[0]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Ensures the legacy `PortArena` header page exists at `system_start(system)`.
/// Returns the header's virtual address, or `None` if `system_start` is already
/// occupied by a pre-`PortArena` save state (or `MemoryRegion::System` is full).
fn ensure_header(system: &mut System) -> Option<u32> {
    let base = system_start(system);
    if system.memory.is_readable(base, 8) && read_word(system, base + HDR_MAGIC) == ARENA_MAGIC {
        return Some(base);
    }
    if system.memory.is_readable(base, 4) {
        // Already mapped by an older save state's layout; do not overwrite it.
        return None;
    }
    let block = system.memory.phys.allocate(MemoryRegion::System, ARENA_HEADER_SIZE)?;
    let vaddr = system.kernel.linear_base + (block.addr - FCRAM_PADDR);
    if vaddr != base {
        system.memory.phys.free(block);
        return None;
    }
    system.memory.map(vaddr, block.addr, ARENA_HEADER_SIZE, Permission::RW, MemoryState::Continuous);
    for (field, value) in [
        (HDR_MAGIC, ARENA_MAGIC),
        (HDR_VERSION, ARENA_VERSION),
        (HDR_MENU_ADDR, 0),
        (HDR_MENU_STAND_IN, 0),
        (HDR_MENU_NEXT_STAND_IN, 0),
        (HDR_CMDLIST_COUNT, 0),
    ] {
        write_word(system, vaddr + field, value);
    }
    Some(vaddr)
}

/// Returns the `PortArena` header address if initialized in `system`.
pub(super) fn header(system: &mut System) -> Option<u32> {
    let base = system_start(system);
    (system.memory.is_readable(base, 8) && read_word(system, base + HDR_MAGIC) == ARENA_MAGIC).then_some(base)
}

/// Allocates a linear-mapped `MemoryRegion::System` block for legacy 64 MiB mode.
pub(super) fn alloc_system(system: &mut System, size: u32) -> Option<u32> {
    let _ = ensure_header(system);
    let block = system.memory.phys.allocate(MemoryRegion::System, size)?;
    let vaddr = system.kernel.linear_base + (block.addr - FCRAM_PADDR);
    system.memory.map(vaddr, block.addr, size, Permission::RW, MemoryState::Continuous);
    Some(vaddr)
}

/// Allocates (or returns the existing) legacy `menuResource` backing block via `PortArena`.
pub(super) fn alloc_menu_backing(system: &mut System, size: u32) -> Option<u32> {
    let hdr = ensure_header(system)?;
    let existing = read_word(system, hdr + HDR_MENU_ADDR);
    if existing != 0 {
        return Some(existing);
    }
    let vaddr = alloc_system(system, size)?;
    write_word(system, hdr + HDR_MENU_ADDR, vaddr);
    write_word(system, hdr + HDR_MENU_STAND_IN, 0);
    write_word(system, hdr + HDR_MENU_NEXT_STAND_IN, 0);
    Some(vaddr)
}

/// Returns the `PortArena`-tracked menu backing address, if any.
pub(super) fn menu_backing(system: &mut System) -> Option<u32> {
    let hdr = header(system)?;
    let addr = read_word(system, hdr + HDR_MENU_ADDR);
    (addr != 0).then_some(addr)
}

pub(super) fn menu_stand_in(system: &mut System) -> Option<(u32, u32)> {
    let hdr = header(system)?;
    Some((
        read_word(system, hdr + HDR_MENU_STAND_IN),
        read_word(system, hdr + HDR_MENU_NEXT_STAND_IN),
    ))
}

pub(super) fn set_menu_stand_in(system: &mut System, stand_in: u32, next_stand_in: u32) -> bool {
    let Some(hdr) = header(system) else { return false };
    write_word(system, hdr + HDR_MENU_STAND_IN, stand_in);
    write_word(system, hdr + HDR_MENU_NEXT_STAND_IN, next_stand_in);
    true
}

/// Allocates a legacy 64 MiB command-list buffer from `MemoryRegion::System` via `PortArena`.
pub(super) fn alloc_command_list(system: &mut System, size: u32) -> Option<u32> {
    let vaddr = alloc_system(system, size)?;
    if let Some(hdr) = header(system) {
        let count = read_word(system, hdr + HDR_CMDLIST_COUNT).saturating_add(1);
        write_word(system, hdr + HDR_CMDLIST_COUNT, count);
    }
    Some(vaddr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zakuro_common::memory_map::{linear_heap_base, LINEAR_HEAP_SIZE_OLD3DS, VRAM_VADDR};

    #[test]
    fn expanded_fcram_layout_fits_old3ds_linear_window_below_vram() {
        let linear_base = linear_heap_base(0x220);
        let total = KIU_APP_BYTES + KIU_SYS_BYTES + KIU_BASE_BYTES;
        // All three regions (including Base/SharedFont) must fit inside the 128 MiB Old3DS
        // linear window (0x1400_0000..0x1C00_0000) so osConvertVirtToPhys resolves font sheets.
        assert!(total <= LINEAR_HEAP_SIZE_OLD3DS);
        assert!(linear_base + total <= VRAM_VADDR);
        let extra_app = KIU_APP_BYTES - NATIVE_APP_BYTES;
        let total_bonus: u32 = PARTITION_BONUSES.iter().map(|&(_, b)| b).sum();
        assert!(total_bonus + (16 << 20) <= extra_app, "leave >=16 MiB linear headroom");
    }

    #[test]
    fn library_applets_stay_allowed_on_an_expanded_heap() {
        const MANAGER: u32 = 0x0800_0000;
        for (app_bytes, allowed) in [(KIU_APP_BYTES, 1), (NATIVE_APP_BYTES, 0)] {
            let mut system = System::new(crate::Config::default());
            system.memory = crate::memory::Memory::new_with_regions(app_bytes, KIU_SYS_BYTES, KIU_BASE_BYTES);
            let block = system.memory.phys.allocate(MemoryRegion::Application, 0x1000).expect("a page");
            system.memory.map(MANAGER, block.addr, 0x1000, Permission::RW, MemoryState::Private);
            system.memory.write_bytes(MANAGER, &[1, 0, 5, 2]);
            system.cpu.regs[5] = MANAGER;

            apply(&mut system, APPLETS_ALLOWED);

            // only the byte itself, and the native heap keeps the game's own answer
            let mut manager = [0; 4];
            system.memory.read_bytes(MANAGER, &mut manager);
            assert_eq!(manager, [1, allowed, 5, 2]);
        }
    }

    #[test]
    fn legacy_port_arena_allocates_command_list_and_menu_in_any_order() {
        let mut system = System::new(crate::Config::default());
        system.memory = crate::memory::Memory::new(false, NATIVE_APP_BYTES);
        system.kernel.linear_base = linear_heap_base(0x220);
        assert!(!expanded_heap(&system));

        // Allocating command lists first used to break menu_memory's `vaddr == system_start` check.
        let cmd1 = alloc_command_list(&mut system, 0x20_0000).expect("cmd1");
        let cmd2 = alloc_command_list(&mut system, 0x20_0000).expect("cmd2");
        let menu = alloc_menu_backing(&mut system, 0x2C_0000).expect("menu");
        assert_ne!(cmd1, cmd2);
        assert_ne!(menu, cmd1);
        assert_eq!(menu_backing(&mut system), Some(menu));
        assert!(set_menu_stand_in(&mut system, 0x1500_1234, 0x1500_5678));
        assert_eq!(menu_stand_in(&mut system), Some((0x1500_1234, 0x1500_5678)));
    }
}
