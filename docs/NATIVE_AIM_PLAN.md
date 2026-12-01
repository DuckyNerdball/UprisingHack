# Plan: native Stick Aim and Gyro Aim

Goal: a controller aims in battle with its right stick and, if the player
turns it on, its gyroscope, without Darkshade's C-Stick & Gyro Patch. Both go
through the port's own aim hooks, the ones Air Aim and Ground Look use
([ADR 0011](adr/0011-native-stick-and-gyro-aim.md)). The patch stops being
needed, so Stick Aim and Gyro Aim work alongside the 60 FPS patch and any
other Mod.

Addresses are for the USA build. Anchors stay in `kiu/analysis/FINDINGS.md`.

## Progress (30 November 2026)

Slices 2, 3, 5 and 6 are built, and slice 4's sensitivity split. Stick and
gyro reach `AimMouse::analog` as a speed (`AnalogAim`, `STICK_TURN` 120°/s in
the air and 225°/s on the ground at full lean, 1.5 times the first guess
after play-testing, and up and down on the ground at 2/3 of that
(`LAND_PITCH`), response curve power 2) and
`add_delta` adds it beside the mouse. In a Kid Icarus battle the game gets
no C-stick and no gyroscope. Measured in the air on a Chapter 8 state:
half a lean for 0.5 s moved the reticle 99.8 px (101 expected), 20°/s of
gyro 51.3 px (50.6 expected), with 5.06 px a degree. Not yet checked: a
Land Battle (no state in the current format loads one), the Exo Tank, and
a physical gyroscope's signs on Windows.

## Where things stood before this plan

Kept as a record: the patch rows below no longer hold, since the game gets
no C-stick and no gyroscope in a Kid Icarus battle (see Progress).

| Piece | Today | Where |
| --- | --- | --- |
| Mouse aim, air | pending reticle pixels added to the game's aim delta | `AimMouse::add`, `AFTER_AIM_DELTA` in `crates/zakuro-core/src/aim_mouse.rs` |
| Mouse look, ground | reticle held in the middle, the camera turns by all of the motion; pitch limits widened | `captured`, `BEFORE_CAMERA_TURN`, `PITCH_LIMITS` |
| Right stick | sent to the game as the C-stick, scaled by Stick sensitivity; the unpatched game does not aim with it | `crates/zakuro/src/gamepad.rs`, `crates/zakuro-core/src/services/ir_rst.rs` |
| Gyroscope | read through SDL, calibrated, Off/Always/Hold, given to the console's gyroscope in a battle; aims only with the patch | `crates/zakuro/src/gyro.rs`, `crates/zakuro-core/src/services/hid.rs` |
| Aim preferences | Stick sensitivity and inversion, dead zone, Gyro mode, sensitivity, inversion, calibration | `crates/zakuro/src/preferences.rs` (`Aim`) |
| Bindings | Aim Up/Down/Left/Right (right stick), Gyro Aim (hold, ZL) | `crates/zakuro/src/bindings.rs` |
| Harness | `kiutrace aim`, `mouse`, `cstick` | `kiu/tools/kiutrace` |

## Slices

Each slice ends with the Windows release built and `kiu/dist/UprisingHack.exe`
replaced, as `AGENTS.md` asks.

### 1. Measure the stick's reach

Before writing Stick Aim, find what a full lean should do, so the default
sensitivity feels like the game and not a guess.

- Air: how many reticle pixels a second the stylus moves the reticle at a
  comfortable flick, and how long the reticle takes to cross its box.
- Ground: how many degrees a second the camera turns when the reticle sits at
  the box's edge (the game's own turn rate), measured on `trace/s8.state`.
- The patch's feel, as a reference only: what its C-stick turns at full lean
  in air and on the ground, from a run of it with the port (it still loads as
  a Mod).

Record the numbers in `FINDINGS.md`. **Acceptance:** the turn rates for air
and ground at full lean are written down with the save state they came from.

### 2. Stick Aim

The frontend turns the Aim Up/Down/Left/Right bindings' lean into reticle
pixels a frame and hands them to `AimMouse` beside the mouse's.

- Lean past the dead zone, through a response curve (start with a power of
  about 2 so small leans are fine), times Stick sensitivity and the frame's
  time, so the rate holds at 30 and 60 FPS and under High Refresh Mode.
- Air: the reticle moves; the game keeps it in its box as it does the mouse's.
- Ground: as Ground Look, the reticle stays in the middle and the camera
  turns, with the same widened pitch limits. Stick Aim makes the aim
  `captured` while it leans, the way the mouse does while it moves.
- Vehicles: through the same local-ownership check the mouse uses.
- While a battle is on, the aiming stick no longer reaches the game as the
  C-stick (it would double the aim with the patch, and does nothing without).
  Outside a battle it does, so the Idol View and menus keep their behaviour.
- Mouse and stick add: either may aim at any moment, neither switches the
  other off.

Add `kiutrace stick <x> <y> <frames>`, the bound stick's lean for that many
frames through the frontend's path.

**Acceptance:** on an air battle save state, `stick 1 0 30` moves the reticle
right and stops at the box edge; on `trace/s8.state`, `stick 1 0 30` turns the
camera right by the rate from slice 1 with the reticle in the middle; on State
2, the Exo Tank turns with it.

### 3. Gyro Aim

`Gyro::turning` already gives degrees a second, inverted and scaled. Turn
them into reticle pixels instead of the console's gyroscope.

- Degrees to pixels: from the game camera's view (fovy at camera+0x2B8,
  measured 45° over the top screen's 240 pixels), so a one-degree turn of the
  controller turns the view about one degree at sensitivity 1 on the ground.
  In the air the reticle moves by the same pixels.
- Axes: yaw from the controller's turn about its up axis, pitch about its
  side axis; roll left out at first. Check against real readings, not the
  axis names.
- Off/Always/Hold as now; Gyro Aim supplements the stick and the mouse.
- No first-sample jump: the turning is dropped for the frame a controller
  connects, focus returns, a load ends or Hold starts.
- Stop giving the console's gyroscope the controller's turning for this
  title, so a patch still installed cannot aim a second time. Other titles
  keep it.

Add `kiutrace gyro <yaw> <pitch> <frames>` in degrees a second.

**Acceptance:** on `trace/s8.state`, `gyro 30 0 30` turns the camera 30° in a
second at sensitivity 1 (±10%); with Gyro set to Off it does not move.

### 4. Preferences and bindings

- Split Stick sensitivity into Air and Land Battle, as the mouse's are,
  keeping the old value for both on load.
- Reword the Gyro row and its status line: no mention of a patch.
- Response curve and dead zone stay single values unless slice 2 shows they
  need splitting.

**Acceptance:** an old `settings.toml` loads with its Stick sensitivity in
both new fields, and the UprisingHack Window shows the new rows.

### 5. The patch as a Mod

Players who installed it have it in `mods/0004000000030100/Gyro/`.

- The Mod List names a loose C-Stick & Gyro `code.bin` by its own name, not
  "Gyro" (`loose_name` in `crates/zakuro-core/src/mods.rs`).
- When it is enabled, the Mod List says Stick Aim and Gyro Aim are built in
  now and the patch would aim twice; it is left as the player has it.

**Acceptance:** a mods folder with the patch's `code.bin` shows the notice and
still recompiles with it when the player keeps it on.

### 6. Docs

- README: replace "Gyro aim" with a short section on Stick Aim and Gyro Aim;
  drop the install steps and the 60 FPS conflict note; keep Darkshade in the
  credits for the hook map.
- `PLAN.md`: add Stick Aim and Gyro Aim rows to "Where things stand".
- `docs/KIU_SETTINGS_PLAN.md`: note slice 4 of that plan is replaced here.
- ADR 0011 to `accepted` once slices 2 and 3 land.

## Left out, each its own decision

- **Aim assist.** The patch adds passive and shooting lock and hopping
  assistance to analogue aim. The game has its own Aim Assist for the stylus;
  whether it applies to Stick Aim, and whether more is wanted, is decided
  after slice 2 is played.
- **The patch's control presets and menu repairs.** Not aiming; not carried.
- **Gyro roll** as yaw (for players who hold the controller flat).
- **Flick stick.**

## Verification

`cargo test` for the conversions (lean to pixels, degrees to pixels, frame
time). The kiutrace runs above for the game's response. The real
application on Windows with a DualShock 4 or DualSense and a Switch Pro
Controller for the gyroscope: axes, Hold, calibration, reconnect and focus
loss. Gyro hardware has not been checked on Windows yet; until it is, the
README calls Gyro Aim untested on hardware rather than experimental.

## Open questions

- Does the unpatched game do anything with the C-stick in a battle (Circle
  Pad Pro left-handed controls)? If so, slice 2's "no longer reaches the game"
  needs a binding that still sends it.
- Should Stick Aim on the ground hold the reticle in the middle (as Ground
  Look) or move it in its box and turn past the edge (as the stylus)? The plan
  assumes the middle; slice 2 tries both on `trace/s8.state`.
