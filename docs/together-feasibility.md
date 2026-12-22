# Together Local-Wireless Feasibility (`10a`)

## 1. Summary & Verdict

**Feasible without custom game-protocol reverse engineering.** Zakuro already provides:

- A TCP relay room (`crates/zakuro-core/src/room.rs`: `Server`, `Connection`, `Link`) that assigns locally administered MAC addresses and forwards framed packets between members.
- Full HLE of `nwm::UDS` (`crates/zakuro-core/src/services/uds.rs`) supporting `InitializeWithVersion`, `CreateNetwork2`, `DestroyNetwork`, `DisconnectNetwork`, `EjectClient`, `UpdateNetworkAttribute`, `GetConnectionStatus`, `GetNodeInformation`, `StartScan`, `SetApplicationData`, `GetApplicationData`, `Bind`, `Unbind`, `PullPacket`, `SendTo`, `GetChannel`, `ConnectNetwork2`, and `GetNodeInformationList`.

The `10a` foundation closes the main transport-layer gap (abrupt TCP peer disconnects), adds a privacy-safe `SessionState` contract for downstream consumers (`06 Controls` and `12 Discord`), and verifies the full two-client TCP room + UDS lifecycle in automated dump-free tests (`crates/zakuro-core/tests/together_room.rs`).

---

## 2. Region & Title ID Behavior

Kid Icarus: Uprising builds supported by UprisingHack (`crates/zakuro-core/src/aim_mouse.rs` and `crates/zakuro-core/src/aim_mouse/region.rs`):

| Build | Program ID | `aim_mouse::region::Build` | Local-Wireless Compatibility |
| --- | --- | --- | --- |
| USA | `0004000000030100` | `Build::Usa` | Compatible with USA and Undub |
| Undub | `0004000000854200` | `Build::Usa` | Runs the USA executable byte-for-byte; compatible with USA and Undub |
| EUR | `0004000000030200` | `Build::Eur` | Compatible with EUR only |
| JPN | `0004000000030000` | `Build::Jpn` | Compatible with JPN only |

Key constraints:

- **Per-region UDS `comm_id` filtering:** Retail 3DS builds pass their region-specific wireless communication ID to `CreateNetwork2` and `StartScan`. Peers on mismatched regions (for example, USA + EUR) can join the same TCP room, but the game's scan filter will not surface cross-region lobbies. Undub executes the USA binary and matches USA peers.
- **Distinct `console_id` required:** Each participating instance must have a distinct `Config::console_id` (config block `0x00090000`) and room nickname so the game's node table (`GetNodeInformation`) distinguishes players cleanly.

---

## 3. Simulation Timing & High Refresh Mode Constraints

- **Console cadence:** The 3DS screens refresh at `~59.83 Hz` (`CYCLES_PER_FRAME = 4_481_136` at `CPU_CLOCK_HZ = 268_111_856`), with DSP audio frames every `160 * 8192` cycles.
- **High Refresh Mode:**
  - Variable-step **High Refresh Mode** (`System::set_variable_step`) adjusts `vblank` cadence to host refresh intervals and scales game step deltas. In Together matches, variable-step timing or mismatched 60 FPS Mods across peers can introduce simulation drift or desyncs.
  - Presentation-only interpolation (`Config::interpolate`) keeps guest simulation at the console's fixed cadence and is safer for networked play, though peers should default to matched console cadence during initial Together bring-up.
- **Time-altering host actions:** Fast-forward (`Tab` / unassigned controller trigger), manual pause (`F1`), and save-state save/load (`F5` / `F8` or Frontend Menu actions) immediately break peer synchronization and must be disabled while `system.session_state().is_multiplayer()` is `true`.

---

## 4. Disconnect Handling (Gap #1 Fix)

Previously, `nwm::UDS` only removed a peer or ended a session when the remote console sent an explicit `Wireless::Leave` message (`DisconnectNetwork`, `DestroyNetwork`, or `EjectClient`) or when the entire room server closed (`!room.open()`). If a peer's process crashed or its TCP socket dropped abruptly, the host kept a ghost node in `uds.peers` and a client stayed stuck in `CLIENT` state until a game-level timeout.

`10a` closes this gap in two places:

1. **`crates/zakuro-core/src/room.rs` (`Link::member_macs`):**
   - `Shared::members` stores `Mutex<Option<Vec<Member>>>`: `None` for in-process `Link::pair()` and before the room server's first `FromRoom::Members` announcement arrives; `Some(members)` thereafter.
   - `Link::member_macs(&self) -> Option<Vec<Mac>>` exposes the currently connected room MACs without exposing nicknames or room metadata.
   - Because `room::Server` broadcasts `FromRoom::Members` while holding `Seats` before any `ToRoom::Packet` from a newly joined member can be relayed, `member_macs()` is guaranteed to include newly joined peers before `Wireless::Join` / `Wireless::Welcome` is processed, preventing false drops.
2. **`crates/zakuro-core/src/services/uds.rs` (`uds::tick`):**
   - When `room.member_macs()` returns `Some(present)`:
     - **`HOST`:** Any non-host peer in `uds.peers` whose MAC is no longer in `present` is removed via `drop_peer`, which updates `status`, `network[0x1C]`, broadcasts `Wireless::Peers` to remaining peers, and signals `status_event`.
     - **`CLIENT` / `SPECTATOR`:** If `uds.host` is no longer in `present`, `end(system, NOT_CONNECTED, LOST)` tears down the local UDS session and signals `status_event`.
   - When `!room.open()` (server teardown or local socket loss), `uds::tick` calls `end(system, NOT_CONNECTED, LOST)` and `System::session_state()` immediately reports `WirelessRole::Offline`.

---

## 5. Settings Window & Frontend Menu Non-Pausing Requirements

In single-player play, opening the **Settings Window** or another **Frontend Menu** pauses emulation (`crates/zakuro/src/lib.rs`: `playing = self.game.is_some() && !self.paused && !self.menus.over_game() && !typing;`).

In a connected multiplayer session (`system.session_state().is_multiplayer() == true`):

- **Emulation must keep running** while the **Settings Window** or **Frontend Menu** is open (`playing` must not be suppressed by `self.menus.over_game()`), so the console continues servicing UDS beacons, keepalives, and match packets without timing out peers.
- **Game input must still be suppressed** while any **Frontend Menu** is open (`!self.menus.any_open()` already gates keyboard, mouse, and controller forwarding to the game).
- **Pause (`F1`), fast-forward (`Tab` / trigger), and save-state save/load (`F5` / `F8` and Frontend Menu buttons)** must be blocked with a non-intrusive toast while `session_state().is_multiplayer()` is `true`.

---

## 6. `SessionState` Contract (for `06 Controls` and `12 Discord`)

Re-exported at `zakuro_core::{SessionState, WirelessRole}` and queried via `System::session_state(&self) -> SessionState`:

```rust
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WirelessRole {
    #[default]
    Offline,
    InRoom,
    Hosting,
    Connecting,
    Client,
    Spectator,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionState {
    pub role: WirelessRole,
    pub peer_count: u8,
    pub max_peers: u8,
}

impl SessionState {
    pub fn is_multiplayer(self) -> bool { self.role != WirelessRole::Offline }
    pub fn in_uds_network(self) -> bool {
        matches!(
            self.role,
            WirelessRole::Hosting
                | WirelessRole::Connecting
                | WirelessRole::Client
                | WirelessRole::Spectator
        )
    }
}
```

Design guarantees:

- **Zero extra mutable state:** Derived directly from `self.room` and `self.services.uds` on every call.
- **Privacy-safe by construction:** Never exposes IP addresses, ports, room names, passwords, MAC addresses, or nicknames.
- **Consumer usage:**
  - **`06 Controls` / frontend loop:** Gate pause, fast-forward, save-states, and Frontend Menu non-pausing on `session_state().is_multiplayer()`; optionally warn or lock variable-step **High Refresh Mode** when `in_uds_network()`.
  - **`12 Discord`:** Show generic role text (e.g., "In Local Wireless Room", "Hosting Together", "Playing Together") and party capacity `(peer_count, max_peers)` when `in_uds_network() && max_peers > 0`, without leaking room secrets.

---

## 7. Verification Plan

### Tier 1 — Automated, Dump-Free TCP Room + UDS Test (`crates/zakuro-core/tests/together_room.rs`)

Runs in CI with no game dump required:

```powershell
cargo test -p zakuro-core room
cargo test -p zakuro-core uds
cargo test -p zakuro-core --test together_room
```

Coverage:

- Loopback `room::Server::start(0, ...)` with two TCP `room::Connection`s (`Host`, `Client`) attached to two `System`s with distinct `console_id`s.
- `SessionState` transitions: `Offline` -> `InRoom` -> `Hosting` / `Connecting` / `Client` (`peer_count == 2, max_peers == 6`) -> `Offline`.
- Full UDS IPC sequence: `InitializeWithVersion`, `CreateNetwork2`, `SetApplicationData`, `StartScan`, `ConnectNetwork2`, `GetConnectionStatus`, `GetNodeInformation`, `GetApplicationData`.
- Bidirectional `Bind` / `SendTo` / `PullPacket` for both unicast and broadcast payloads.
- Abrupt client TCP drop (dropping `Connection` without `DisconnectNetwork`) decrements host `peer_count` to `1` and signals `status_event`.
- Abrupt host TCP drop (dropping `Connection` without `DestroyNetwork`) ends the client's UDS session cleanly with `NOT_CONNECTED` / `LOST` and signals `status_event`.
- Server teardown transitions remaining peers back to `WirelessRole::Offline`.

### Tier 2 — Dump-Gated Two-Process Integration Test Plan (Desktop Manual / Harness)

Requires a legal USA (`0004000000030100`) or EUR (`0004000000030200`) dump and rebuilt `UprisingHack.exe` (matching regions on both instances):

1. **Launch two isolated instances** with separate data folders (`--data-dir <dir1>` and `--data-dir <dir2>`), distinct nicknames, and distinct `console_id` values.
2. **Create and join a loopback room:** Instance A hosts a room on `127.0.0.1:24873`; Instance B joins `127.0.0.1:24873`. Verify `SessionState::role == InRoom` on both.
3. **Enter Together -> Nearby:** Instance A creates a Light vs. Dark or Free-for-All room (`Hosting`, `peer_count == 1, max_peers == 6`); Instance B scans and joins (`Client`, `peer_count == 2`).
4. **Match & Settings Window check:** Start a match, open the **Settings Window** on Instance B for 10+ seconds, verify emulation continues running and neither peer disconnects; verify `F1`, `Tab`, `F5`, and `F8` are gated off.
5. **Abrupt kill recovery:** Terminate Instance B's process forcefully (`Stop-Process -Force`). Verify Instance A's lobby/match receives the UDS status change immediately instead of hanging, and returns cleanly to hosting or solo state.
6. **Repeat with High Refresh Mode:** Compare fixed console cadence vs. interpolation vs. variable-step to record any battle desync threshold before enabling **High Refresh Mode** in Together.
