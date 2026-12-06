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
//! - The menu quota: the two menu policies (`MENU_POLICIES` in the
//!   resource manager) take turns, each with a quota of 0xB3333, and their
//!   parent account has no room for more. Controls with the Rows needs
//!   more than its policy's quota while the other policy is idle. So at an
//!   allocation from one of them (`ALLOCATE`(bytes, name, policy)) that
//!   would not fit, the other's unused quota moves over, the way the
//!   game's `quota` (0x00463634) sets a quota: the parent's account takes
//!   each change, and its total stays the same.
//!
//! Credit: Darkshade's KIU v355 handoff (used with his permission) found
//! both: `build_controls_memory_repair_v216.py` (blocks of 1 MiB) and
//! `allocation_scroll244`, whose rule `moved` follows. The port has no
//! resident patch taking room, so its blocks are larger.
use super::*;

/// the startup's `add r7, r7, #0xAF000`, the menuResource backing's size
pub(super) const MENU_BACKING: u32 = 0x0010_54A8;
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
pub(super) const PLACES: [u32; 4] = [MENU_BACKING, SHADER_BACKING, RESET_SIZE, ALLOCATE];

pub(super) fn apply(system: &mut System, pc: u32) {
    match pc {
        MENU_BACKING => {
            let sizes = region::game(system, BLOCK_SIZES);
            if read_word(system, sizes) == GAME_BLOCK {
                system.memory.write32_privileged(sizes, BLOCK);
                system.cpu.regs[7] = system.cpu.regs[7].wrapping_add(EXTRA);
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

fn make_room(system: &mut System, bytes: u32, policy: u32) {
    let resources = region::game(system, RESOURCES);
    let [first, second] = MENU_POLICIES.map(|offset| resources + offset);
    let other = if policy == first {
        second
    } else if policy == second {
        first
    } else {
        return;
    };
    let vtable = region::game(system, POLICY_VTABLE);
    if read_word(system, policy) != vtable || read_word(system, other) != vtable {
        return;
    }
    let mut quota = |at: u32| Quota { quota: read_word(system, at + QUOTA), used: read_word(system, at + USED) };
    let (this, that) = (quota(policy), quota(other));
    let Some((other_quota, quota)) = moved(bytes, this, that) else { return };
    if set_quota(system, other, other_quota) {
        set_quota(system, policy, quota);
    }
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
    fn the_parent_account_takes_a_change_within_its_capacity() {
        assert_eq!(accounted(0xF_FFFF, 0xF_0000, 0xB3333, 0xB0000), Some(0xF_0000 - 0x3333));
        assert_eq!(accounted(0xF_FFFF, 0xF_0000, 0xB3333, 0xD0000), None);
    }
}
