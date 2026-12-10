//! Room for the generated More Controls Rows. The Controls archive with
//! them is larger than the game makes room for, in two places:
//!
//! - menuResource: at startup (`MENU_BACKING`) the game allocates one
//!   backing, which it splits into two blocks by the table at
//!   `BLOCK_SIZES` (the first block's size, then the rest), and it
//!   decompresses each menu's archive into a block. With the Rows the
//!   Controls archive does not fit, its load fails and More Controls stays
//!   black. The port makes the backing `EXTRA` larger and each block half
//!   of it: the startup's `add r7, r7, #0xAF000` adds `EXTRA` more, and so
//!   does the `sub r7, r7, #0x51000` after it, so shaderResource keeps its
//!   own size. The reset descriptor (`str ip, [r2, #4]` at `RESET_SIZE`)
//!   gets the larger size. Its literal stays as it is, because
//!   sInfoResource reads it too.
//!
//!   The larger backing does not come from the game's heap, and the heap
//!   is laid out as the game has it. The heap has no room to spare, and at
//!   a chapter's start the game releases the menus' backing (`RELEASE_FREE`)
//!   and others, then resets resources into the holes (`RESET_CALL`), a
//!   0x3E8000-byte stage among them: with the backing larger, or in
//!   another place, that allocation fails and the battle draws black
//!   under the HUD (Chapter 25, Hades). So the menus live in FCRAM outside
//!   the game's 64 MiB (`outside_the_heap`), as `command_lists`' do, and
//!   wherever the game allocates the backing (`BACKING_CALL`,
//!   `RESET_CALL`) it allocates its native size as a stand-in, which the
//!   resource's free (`SETUP_FREE`, `RELEASE_FREE`, `TEARDOWN_FREE`) gets
//!   back in the menus' place. Save states keep the mapping, the block and
//!   its note of the stand-in (`STAND_IN`).
//! - The menu quota: the two menu policies (`MENU_POLICIES` in the
//!   resource manager) take turns, each with a quota of 0xB3333, and their
//!   parent account has no room for more. Controls with the Rows needs
//!   more than its policy's quota while the other policy is idle. So at an
//!   allocation from one of them (`ALLOCATE`(bytes, name, policy)) that
//!   would not fit, the other's unused quota moves over, the way the
//!   game's `quota` (0x00463634) sets a quota: the parent's account takes
//!   each change, and its total stays the same. Where the other is in use
//!   and can't spare enough, the quota grows within the account's capacity
//!   instead (`grown`), and goes back to the game's total once the menus
//!   no longer need it or a chapter starts (`give_back`).
//!
//! Credit: Darkshade's KIU v355 handoff (used with his permission) found
//! both: `build_controls_memory_repair_v216.py` (blocks of 1 MiB) and
//! `allocation_scroll244`, whose rule `moved` follows. The port has no
//! resident patch taking room, so its blocks are larger.
use super::port_arena;
use super::*;

/// the startup's `add r7, r7, #0xAF000`, the menuResource backing's size
pub(super) const MENU_BACKING: u32 = 0x0010_54A8;
/// the startup's `bl` to `ALLOCATE` for the menuResource backing, `r7`
/// bytes from the game's heap, and the instruction after it
pub(super) const BACKING_CALL: u32 = 0x0010_54B8;
pub(super) const BACKING_DONE: u32 = 0x0010_54BC;
/// a reset's `bl` to `ALLOCATE` for resource `r7` / 5 of the manager in
/// `r5`, its descriptor's (`r6` + 0x21C) size bytes, and the instruction
/// after it
pub(super) const RESET_CALL: u32 = 0x00A4_38E0;
pub(super) const RESET_DONE: u32 = 0x00A4_38E4;
const DESCRIPTOR_SIZE: u32 = 0x21C;
/// a resource's setup (0x001093A0): `bl` to free its old backing, in `r0`
pub(super) const SETUP_FREE: u32 = 0x0010_93E8;
/// a resource's release (0x00914A40), which a chapter's start runs before
/// the reset: `bl` to free its backing, in `r0`
pub(super) const RELEASE_FREE: u32 = 0x0091_4A74;
/// a resource's teardown (0x0012C6xx): `bl` to free its backing, in `r0`
pub(super) const TEARDOWN_FREE: u32 = 0x0012_C6DC;
/// in the manager, the first resource, as the startup has it; a resource's
/// size there and where it keeps its backing
const FIRST_RESOURCE: u32 = 0x14D8;
const RESOURCE_SIZE: u32 = 0xA0;
const RESOURCE_BACKING: u32 = 0x8C;
/// the startup's `sub r7, r7, #0x51000`, shaderResource's size from it
pub(super) const SHADER_BACKING: u32 = 0x0010_558C;
/// `str ip, [r2, #4]`: the menuResource reset descriptor's size
pub(super) const RESET_SIZE: u32 = 0x0010_A474;
pub(super) const ALLOCATE: u32 = 0x0047_4774;
/// the block sizes menuResource's setup reads: the first block's, then 0
const BLOCK_SIZES: u32 = 0x00D4_86E8;
/// the resource manager, which holds the two menu policies, and their
/// class's vtable
const RESOURCES: u32 = 0x00EF_D508;
const MENU_POLICIES: [u32; 2] = [0x350, 0x3D8];
const POLICY_VTABLE: u32 = 0x00D1_63A8;

/// the game's backing and first block
const GAME_BACKING: u32 = 0x001A_F000;
const GAME_BLOCK: u32 = 0xD_4800;
/// the port's backing, the first block half of it and the second the rest
const BACKING: u32 = 0x002C_0000;
const BLOCK: u32 = BACKING / 2;
const EXTRA: u32 = BACKING - GAME_BACKING;

/// past the menus' block outside the heap, a page of notes: `MAGIC`, the
/// stand-in the game's heap holds for the menus now, and the one a reset
/// has just allocated while the setup still has the old to free
const NOTES: u32 = BACKING;
const MAGIC: u32 = 0x4D45_4E55;
const STAND_IN: u32 = NOTES + 4;
const NEXT_STAND_IN: u32 = NOTES + 8;

/// a policy's parent account, quota and use, and the account's capacity
/// and total
const PARENT: u32 = 0x50;
const QUOTA: u32 = 0x54;
const USED: u32 = 0x58;
const CAPACITY: u32 = 4;
const TOTAL: u32 = 8;
/// the most an allocation borrows for, as Darkshade's rule has it
const LARGEST: u32 = 0x18_0000;

/// the places, for `PLACES`
pub(super) const PLACES: [u32; 11] = [
    MENU_BACKING,
    BACKING_CALL,
    BACKING_DONE,
    SHADER_BACKING,
    RESET_SIZE,
    ALLOCATE,
    RESET_CALL,
    RESET_DONE,
    SETUP_FREE,
    RELEASE_FREE,
    TEARDOWN_FREE,
];

pub(super) fn apply(system: &mut System, pc: u32) {
    match pc {
        MENU_BACKING => {
            let sizes = region::game(system, BLOCK_SIZES);
            if read_word(system, sizes) == GAME_BLOCK {
                system.memory.write32_privileged(sizes, BLOCK);
                system.cpu.regs[7] = system.cpu.regs[7].wrapping_add(EXTRA);
            }
        }
        // On expanded-heap boots ResourcePartition has +16 MiB, so menuResource allocates
        // its full BACKING natively from the game's heap without stand-in pointer swapping.
        // Legacy 64 MiB boots/save-states fall back to PortArena in MemoryRegion::System.
        BACKING_CALL => {
            if port_arena::expanded_heap(system) {
                return;
            }
            let ours = system.cpu.regs[0] == BACKING && read_word(system, region::game(system, BLOCK_SIZES)) == BLOCK;
            if ours && outside_the_heap(system).is_some() {
                system.cpu.regs[0] = GAME_BACKING;
            }
        }
        BACKING_DONE => {
            if let Some(menus) = menus(system).filter(|_| system.cpu.regs[7] == BACKING && system.cpu.regs[0] != 0) {
                let stand_in = system.cpu.regs[0];
                write_stand_in(system, menus, stand_in, 0);
                system.cpu.regs[0] = menus;
            }
        }
        RESET_CALL => {
            if system.cpu.regs[0] == BACKING && menus(system).is_some() {
                system.cpu.regs[0] = GAME_BACKING;
            }
        }
        // the setup frees the old stand-in after, unless the resource had
        // none: the released menus
        RESET_DONE => {
            let size = read_word(system, system.cpu.regs[6] + DESCRIPTOR_SIZE);
            if let Some(menus) = menus(system).filter(|_| size == BACKING && system.cpu.regs[0] != 0) {
                let resource = system.cpu.regs[5] + FIRST_RESOURCE + system.cpu.regs[7] * (RESOURCE_SIZE / 5);
                let stand_in = system.cpu.regs[0];
                let (cur, _) = read_stand_in(system, menus);
                if read_word(system, resource + RESOURCE_BACKING) == menus {
                    write_stand_in(system, menus, cur, stand_in);
                } else {
                    write_stand_in(system, menus, stand_in, 0);
                }
                system.cpu.regs[0] = menus;
            }
        }
        // the game's heap frees the stand-in in the menus' place, and one
        // a reset allocated becomes the menus' stand-in
        SETUP_FREE | RELEASE_FREE | TEARDOWN_FREE => {
            if pc == RELEASE_FREE {
                let first = region::game(system, RESOURCES) + MENU_POLICIES[0];
                if let Some(policies) = menu_policies(system, first) {
                    give_back(system, policies, 0);
                }
            }
            let freed = system.cpu.regs[0];
            if let Some(menus) = menus(system).filter(|&menus| menus == freed) {
                let (stand_in, next_saved) = read_stand_in(system, menus);
                let next = if pc == SETUP_FREE { next_saved } else { 0 };
                write_stand_in(system, menus, next, 0);
                if stand_in != 0 {
                    system.cpu.regs[0] = stand_in;
                } else {
                    system.cpu.regs[15] = region::game(system, pc + 4);
                }
            }
        }
        SHADER_BACKING => {
            if read_word(system, region::game(system, BLOCK_SIZES)) == BLOCK {
                system.cpu.regs[7] = system.cpu.regs[7].wrapping_sub(EXTRA);
            }
        }
        RESET_SIZE => {
            let (size, at) = (system.cpu.regs[12], system.cpu.regs[2].wrapping_add(4));
            if size == GAME_BACKING && read_word(system, region::game(system, BLOCK_SIZES)) == BLOCK {
                system.memory.write_bytes(at, &BACKING.to_le_bytes());
                system.cpu.regs[15] = region::game(system, RESET_SIZE + 4);
            }
        }
        ALLOCATE => {
            let (bytes, policy) = (system.cpu.regs[0], system.cpu.regs[2]);
            make_room(system, bytes, policy);
        }
        _ => {}
    }
}

fn write_word(system: &mut System, at: u32, value: u32) {
    system.memory.write_bytes(at, &value.to_le_bytes());
}

/// Allocates the menus' backing in `MemoryRegion::System` via `PortArena` for
/// legacy 64 MiB boots; `None` leaves the menus to the game's heap.
fn outside_the_heap(system: &mut System) -> Option<u32> {
    let Some(vaddr) = port_arena::alloc_menu_backing(system, BACKING) else {
        log::warn!("no room outside the game's memory for the menus; they take it from the game's heap");
        return None;
    };
    log::info!("the menus have {BACKING:#X} bytes at {vaddr:08X}, outside the game's heap");
    Some(vaddr)
}

/// The menus' block outside the heap when running in legacy 64 MiB mode.
/// Checks `PortArena` first, then falls back to the pre-`PortArena` save-state
/// marker at `system_start + NOTES`.
fn menus(system: &mut System) -> Option<u32> {
    if port_arena::expanded_heap(system) {
        return None;
    }
    if let Some(addr) = port_arena::menu_backing(system) {
        return Some(addr);
    }
    let legacy = port_arena::system_start(system);
    (system.memory.is_readable(legacy + NOTES, 4) && read_word(system, legacy + NOTES) == MAGIC).then_some(legacy)
}

fn read_stand_in(system: &mut System, menus: u32) -> (u32, u32) {
    if let Some(pair) = port_arena::menu_stand_in(system) {
        return pair;
    }
    (read_word(system, menus + STAND_IN), read_word(system, menus + NEXT_STAND_IN))
}

fn write_stand_in(system: &mut System, menus: u32, stand_in: u32, next_stand_in: u32) {
    if !port_arena::set_menu_stand_in(system, stand_in, next_stand_in) {
        write_word(system, menus + STAND_IN, stand_in);
        write_word(system, menus + NEXT_STAND_IN, next_stand_in);
    }
}

/// a policy's quota and use
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Quota {
    quota: u32,
    used: u32,
}

/// Darkshade's rule: an allocation of `bytes` that `policy`'s quota has no
/// room for, with 0x12000 to spare and to the page, takes the difference
/// from `other`'s unused quota if it has that much. The two new quotas,
/// the other's first; None leaves both
fn moved(bytes: u32, policy: Quota, other: Quota) -> Option<(u32, u32)> {
    if bytes > LARGEST {
        return None;
    }
    let desired = policy.used.checked_add(bytes)?.checked_add(0x1_1FFF)? & !0xFFF;
    let more = desired.checked_sub(policy.quota).filter(|&more| more > 0)?;
    let free = other.quota.checked_sub(other.used)?;
    (more <= free).then(|| (other.quota - more, desired))
}

/// the two menu policies, `policy` first, if it is one of them and both
/// are as the game makes them
fn menu_policies(system: &mut System, policy: u32) -> Option<[u32; 2]> {
    let resources = region::game(system, RESOURCES);
    let [first, second] = MENU_POLICIES.map(|offset| resources + offset);
    let other = if policy == first {
        second
    } else if policy == second {
        first
    } else {
        return None;
    };
    let vtable = region::game(system, POLICY_VTABLE);
    (read_word(system, policy) == vtable && read_word(system, other) == vtable).then_some([policy, other])
}

fn quota_of(system: &mut System, policy: u32) -> Quota {
    Quota { quota: read_word(system, policy + QUOTA), used: read_word(system, policy + USED) }
}

/// the two menu quotas as the game has them together
const GAME_QUOTAS: u32 = 2 * 0xB_3333;

/// how much of `policy`'s quota it can give back of `excess`, keeping room
/// for `bytes` with the rule's 0x12000 to spare
fn spare(policy: Quota, bytes: u32, excess: u32) -> u32 {
    let needed = policy.used.saturating_add(bytes).saturating_add(0x1_1FFF) & !0xFFF;
    policy.quota.saturating_sub(needed).min(excess)
}

/// what `grown` took from the parent's account, given back where the menus
/// no longer need it: the two quotas back toward the game's total, so the
/// account is as the game keeps it for whatever else it holds (a
/// chapter's start, `RELEASE_FREE`, gives it back before the reset)
fn give_back(system: &mut System, [policy, other]: [u32; 2], bytes: u32) {
    let (this, that) = (quota_of(system, policy), quota_of(system, other));
    let Some(mut excess) = (this.quota + that.quota).checked_sub(GAME_QUOTAS).filter(|&excess| excess > 0) else { return };
    for (at, quota, bytes) in [(other, that, 0), (policy, this, bytes)] {
        let back = spare(quota, bytes, excess);
        if back > 0 && set_quota(system, at, quota.quota - back) {
            excess -= back;
        }
    }
}

fn make_room(system: &mut System, bytes: u32, policy: u32) {
    let Some(policies @ [policy, other]) = menu_policies(system, policy) else { return };
    give_back(system, policies, bytes);
    let (this, that) = (quota_of(system, policy), quota_of(system, other));
    if let Some((other_quota, quota)) = moved(bytes, this, that) {
        if set_quota(system, other, other_quota) {
            set_quota(system, policy, quota);
        }
    } else if let Some(quota) = grown(bytes, this) {
        // the other menu in use, its spare too small: the parent's account
        // takes the difference if its capacity has room (`set_quota`)
        set_quota(system, policy, quota);
    }
}

/// with the generated Rows (eleven since Hearts), Controls also needs more
/// than the two menus' quotas hold together while Options is loaded beside
/// it, and their parent account has room under its capacity (about 150 KiB
/// in kiutrace): an allocation `moved` can't make room for gets the
/// quota it needs by the same rule, the difference from the account, until
/// `give_back`. None where it fits, or is left to fail as the game's would
fn grown(bytes: u32, policy: Quota) -> Option<u32> {
    if bytes > LARGEST {
        return None;
    }
    let desired = policy.used.checked_add(bytes)?.checked_add(0x1_1FFF)? & !0xFFF;
    (desired > policy.quota).then_some(desired)
}

/// the parent account's new total when a quota changes from `old` to
/// `new`, as the game's account takes it: None past its capacity
fn accounted(capacity: u32, total: u32, old: u32, new: u32) -> Option<u32> {
    let total = total.wrapping_sub(old).wrapping_add(new);
    (capacity >= total).then_some(total)
}

/// the game's `quota`: the parent's account takes the change, then the
/// policy has its new quota; whether it took it
fn set_quota(system: &mut System, policy: u32, quota: u32) -> bool {
    let parent = read_word(system, policy + PARENT);
    if parent != 0 {
        let old = read_word(system, policy + QUOTA);
        let (capacity, total) = (read_word(system, parent + CAPACITY), read_word(system, parent + TOTAL));
        let Some(total) = accounted(capacity, total, old, quota) else { return false };
        system.memory.write_bytes(parent + TOTAL, &total.to_le_bytes());
    }
    system.memory.write_bytes(policy + QUOTA, &quota.to_le_bytes());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blocks_are_larger_and_shader_resource_keeps_its_size() {
        assert_eq!(BLOCK * 2, BACKING);
        assert!(BLOCK > GAME_BLOCK && BACKING - BLOCK > GAME_BACKING - GAME_BLOCK);
        let r7 = GAME_BACKING - 0xAF000;
        let menu = r7 + EXTRA + 0xAF000;
        assert_eq!(menu, BACKING);
        assert_eq!(menu - EXTRA - 0x51000, GAME_BACKING - 0x51000, "shaderResource's size as the game has it");
    }

    #[test]
    fn a_menu_borrows_the_idle_policys_quota() {
        let full = Quota { quota: 0xB3333, used: 0xB0F5C };
        let idle = Quota { quota: 0xB3333, used: 0 };
        // what fits, with 0x12000 to spare, borrows nothing
        assert_eq!(moved(0x100, Quota { used: 0x9_0000, ..full }, idle), None);
        // what does not takes just the difference, to the page
        let (other, this) = moved(0x8000, full, idle).unwrap();
        assert_eq!(this, (0xB0F5C + 0x8000 + 0x1_1FFF) & !0xFFF);
        assert_eq!(other + this, 0xB3333 * 2, "the total stays");
        // the other's quota in use stays its own
        assert_eq!(moved(0x8000, full, Quota { used: 0xB0000, ..idle }), None);
        // and a huge allocation is left to fail as the game's would
        assert_eq!(moved(LARGEST + 1, full, idle), None);
    }

    #[test]
    fn a_menu_the_other_cant_lend_to_grows_by_the_same_rule() {
        // Controls beside Options, as kiutrace has them: Options' spare is
        // 0x9D2, too little for 0xB300 (sizes in pages, to keep them apart
        // from the game addresses the hook tables count)
        let page = |pages: u32| pages << 12;
        let controls = Quota { quota: page(0x10E), used: page(0x106) + 0x774 };
        let options = Quota { quota: 0x5_8666, used: 0x5_7C94 };
        assert_eq!(moved(0xB300, controls, options), None);
        assert_eq!(grown(0xB300, controls), Some(page(0x123)));
        assert_eq!(grown(0x100, Quota { used: 0x9_0000, ..controls }), None, "what fits needs nothing");
        assert_eq!(grown(LARGEST + 1, controls), None);
        // 0x15000 more fits the account kiutrace shows
        let (capacity, total) = (page(0x900) - 1, page(0x8D9) + 0x998);
        assert_eq!(accounted(capacity, total, page(0x10E), page(0x123)), Some(total + 0x1_5000));
    }

    #[test]
    fn a_menu_gives_back_what_it_no_longer_needs() {
        let page = |pages: u32| pages << 12;
        // grown 0x15000 past the game's total, then closed: all of it back
        let excess = 0x1_5000;
        let closed = Quota { quota: page(0x123), used: 0x2_0000 };
        assert_eq!(spare(closed, 0, excess), excess);
        // still open, nothing more than its room keeps
        let open = Quota { quota: page(0x123), used: page(0x106) + 0x774 };
        assert_eq!(spare(open, 0, excess), page(0x123) - ((page(0x106) + 0x774 + 0x1_1FFF) & !0xFFF));
        assert_eq!(spare(open, 0xB300, excess), 0, "nor while it allocates");
        assert_eq!(spare(closed, 0, 0), 0, "nothing past the game's total, nothing back");
    }

    #[test]
    fn the_parent_account_takes_a_change_within_its_capacity() {
        assert_eq!(accounted(0xF_FFFF, 0xF_0000, 0xB3333, 0xB0000), Some(0xF_0000 - 0x3333));
        assert_eq!(accounted(0xF_FFFF, 0xF_0000, 0xB3333, 0xD0000), None);
    }
}
