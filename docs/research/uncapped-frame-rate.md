# High Refresh Mode by a variable time step: research

Research note, 2026-11-30. Question: can High Refresh Mode be done the game's own way, with the game updating once a
host refresh and moving each update by the time that really passed (delta time)? Today the 60 FPS patch locks the
game at 60 updates a second, and the presenter-interpolation version (ADR 0006) is switched off. This note covers what
the game does now, what native engines do, and what other recomps, ports and emulators did.

"Uncapped" is the word the request used. The glossary term is **High Refresh Mode**, and this note keeps it. The
two ways of building it are written **by interpolation** (ADR 0006) and **by a variable step** (this note).

**How to read the citations.** **Verified** means checked in this repo's code, decompilation (`kiu/analysis/all.c`)
or earlier measurements. **Asserted** means only a README, article or other project's code says it, read during
this session and not reproduced here.

## Summary

- **The game already has delta time, but it is a constant.** Each update, `0x00828D68` loads the "vblanks this
  update" literal (2.0, at `0x00828E30`) into a frame-count singleton. It then multiplies that by four per-channel
  scales into four time channels. Actors get `dt = frames / 60` (`ActorTaskUpdate`, `0x00A3DB84`). About 45
  functions read the singleton. A variable step means writing a per-update value there instead of the literal, plus
  driving the console refresh from host time. (Verified.)
- **The time step is not the hard part. Code that counts updates is.** Both 60 FPS patch bugs came from that kind of
  code. A script's last 2 frames went missing when its gimmick was deleted, and a step-up collision clamp needed two
  passes in a row. A variable step makes these bugs non-repeatable as well, because the step changes each frame.
  (Verified, FINDINGS.md.)
- **Sound is not one of them.** The sound library runs on its own thread, clocked by the DSP. At 30 and 60 updates a
  second, the same state plays bit-identical audio for 2.54 s and stays at 0 ms lag after that. The 120 Hz spike's
  dialogue desync was most likely frame drops: the game fell behind real time while the voice did not. (Verified,
  FINDINGS.md "Sound and the update rate"; the cause of the desync is inferred.)
- **Every extra picture costs a full guest update and draw.** At 120 updates the boss scene ran 1.79× the interpreted
  instructions per second and missed one refresh in 180. At 144 or 240 Hz the recompiled CPU, not the GPU, sets the
  ceiling. (Verified, 3 November spike.)
- **The closest outside example is Unleashed Recompiled.** It runs the game's own delta time at high frame rates and
  fixes the bugs that show up one site at a time: it clamps dt, rescales per-frame constants, rewrites lerps and runs
  one boss on a fixed 30 Hz accumulator. Zelda64Recomp, Ship of Harkinian and 2Ship keep logic at its native rate and
  interpolate the picture, which is ADR 0006's approach. (Asserted.)
- **Recommendation: a staged hybrid.** First make the refresh rate a runtime value apart from the CPU clock, and
  measure whether the recompiled update can keep up. Then run fixed 120 and compare against 60 at **equal elapsed time** in kiutrace to
  find update-counting bugs while the step is still repeatable. Make the step variable only after that, and clamp it.
  Details are in [Options](#options-for-kid-icarus).

## What the game does now

### Pacing chain (Verified: FINDINGS.md "Frame rate", decompilation)

1. **Vsync manager** (`FUN_003B6FE4`, global `0x00D63824`): +0x50 frame rate (30), +0x54 swap interval (2), set
   once at `0x0048A794`. The present/wait at `0x0091038C` waits until interval + leftover vblanks have passed.
   +0xB0 is the number of vblanks the last present covered.
2. **Update pacing** (`0x00828E34`): `updates = leftover + (vblanks >> 1)`. When the game falls behind it runs extra
   updates to catch up, capped at 3 by default (a global can raise the cap). Each update calls `0x00828D68`.
3. **Frame-count singleton** (`FUN_0054F06C` → constructor `FUN_00532584`, address `0x00E174E4`):

   | Word | Meaning | Default |
   | --- | --- | --- |
   | `[0]`–`[3]` | four time channels, "frames this update" | 2.0 |
   | `[4]`–`[7]` | per-channel scales (slow motion or hitstop, inferred) | 1.0 |
   | `[8]` | base vblanks an update covers, the `0x00828E30` literal | 2.0 → 1.0 patched |
   | `[9]`, `[10]` | extra factors on channels 0 and 2; `[9]` ramps through `[11]`/`[12]` | 1.0 |

   `[0] = [4]·[8]·[9]`, `[1] = [5]·[8]`, `[2] = [6]·[8]·[10]`, `[3] = [7]·[8]`.
4. **Actors**: `ActorTaskUpdate` writes a frame-info object, +0xC `dt = [0] / 60`, +0x14 1/60, +0x18 `[0]` frames.
   Every actor's tick receives it.

The game was written to be frame-rate independent across its 30 and 20 FPS slowdowns, which explains the catch-up
loop and float channels. It was never run with a step under 2 vblanks until the 60 FPS patch.

### Zakuro's side (Verified: `crates/zakuro-core/src/lib.rs`, `crates/zakuro/src/lib.rs`)

- Console refresh is a fixed number of guest cycles: `CYCLES_PER_FRAME = 4_481_136` (59.83 Hz).
  `end_frame` raises the PDC0/PDC1 vblank interrupts and updates the shared-page clock from `cpu.cycles`.
- The DSP's audio frames are cycle-driven too (`CYCLES_PER_AUDIO_FRAME`), so sound stays correct as long as guest
  cycles per real second stay constant.
- The frontend runs one console frame each `FRAME_TIME`. `step_at_host_rate` (High Refresh Mode, switched off) keeps
  that schedule and presents in-between pictures on every host refresh.

### Earlier attempts

| Attempt | What it changed | Outcome |
| --- | --- | --- |
| 60 FPS patch (shipped Mod) | 6 words: rate 60, interval 1, no parity, an update a vblank, step 1.0, lip clamp | Works. Needed the script-fade hook and the lip word. |
| Native 120 spike (3 Nov) | Step 0.5, update every vblank, `ZAKURO_REFRESH_HZ=120` (half the cycles a refresh, CPU and DSP clocks unchanged) | Movement, camera, menus and HUD matched 60 at equal time. Dialogue audio desynced. It was blamed on sound stepping per update, but sound is DSP-clocked (30 November), so frame drops are the likelier cause. 1.79× CPU, frames dropped on Windows. Parked. |
| High Refresh Mode by interpolation (ADR 0006) | Game at 60; GPU redraws matched draws with uniforms lerped | Slowed emulation until sound ran dry. Switched off 4 Nov. |

## What native engines do

These are the standard patterns. The trade-offs are well known (Glenn Fiedler, "Fix Your Timestep!", and Unity's
2020.2 delta-time fix):

| Pattern | How | Fits KIU? |
| --- | --- | --- |
| **Variable dt** | Every system scales by real elapsed time | Partly; KIU's actors already do. Fragile for physics thresholds, scripts and audio. |
| **Fixed step + interpolation** | Simulate at a fixed rate; render between the last two states | Interpolation has to happen at the game-state level. A recomp only has draws, which is ADR 0006. |
| **Semi-fixed / clamped dt** | Variable dt with a maximum step (and sometimes a minimum); bigger gaps are split into sub-steps | What KIU does today at 30/20 FPS with its catch-up loop. |
| **Split rates** | Physics, AI and audio at fixed rates; camera, animation and particles per frame | The likely end state: pin the subsystems that count updates at 60. |

Typical bugs when a fixed-step game is moved to a smaller step:

- **Exponential smoothing written per frame**: `x += (target - x) * k` has to become `1 - (1-k)^(dt·60)`. Cameras
  and UI ease too fast or too slow.
- **Frame-count timers and integer thresholds**: `WaitFrame`, invulnerability frames, combo windows, and fades that
  finish on an exact frame (KIU's script fade).
- **Collision that assumes a minimum move per update**: step-up, one-way platforms, tunnelling (KIU's lip).
- **Semi-implicit Euler with gravity**: jump height depends slightly on the step. KIU's peak was 85.9 at 1/60 vs
  84.5 unpatched.
- **Edge-triggered input read per update**: a press can last 0 or 2 updates.
- **Per-update RNG draws and audio sequencer ticks.**
- **Things that happen every frame**: effect spawns or "every 4th update" logic run twice as often.

## What other recomps, ports and emulators do

| Project | Approach | Notes | Source |
| --- | --- | --- | --- |
| **Unleashed Recompiled** (Xbox 360 → PC, XenonRecomp) | The game's own dt at the host rate, up to unlocked | `fps_patches.cpp` has mid-asm hooks: dt clamped (a 1/60 floor, so 30/60 behave as before), dt capped at 1/15 s; per-frame forces rescaled by `1/(dt·30)`; camera rescaled; lerps rewritten against a 30 FPS reference; the Tornado Defense boss run on a fixed 30 Hz accumulator. The README calls it beatable above 60 with some glitches left, and mentions transform interpolation as possible later work. | Asserted: [README](https://raw.githubusercontent.com/hedge-dev/UnleashedRecomp/main/README.md), [fps_patches.cpp](https://raw.githubusercontent.com/hedge-dev/UnleashedRecomp/main/UnleashedRecomp/patches/fps_patches.cpp), [enhancements](https://mintlify.wiki/hedge-dev/UnleashedRecomp/reference/enhancements) |
| **Zelda64Recomp** (N64Recomp + RT64) | Logic at its native 20/30 FPS; RT64 replays recorded draws at the display rate and interpolates matched transforms | Draws matched by render state, textures, position and tracked velocity. Transforms are decomposed before interpolating; texture scroll and per-vertex motion can be interpolated too. The game sends RT64's extended GBI commands, so the recomp tags its draws. | Asserted: [RT64 README](https://raw.githubusercontent.com/rt64/rt64/main/README.md), [Zelda64Recomp](https://github.com/Zelda64Recomp/Zelda64Recomp) |
| **Ship of Harkinian / 2Ship** (decomp ports) | Logic fixed (OoT 20, MM 20); matrix operations recorded with source-level tags and interpolated | Source access makes tagging easy; 2Ship's higher frame rate is visual only. | Asserted: [GamingOnLinux](https://www.gamingonlinux.com/2024/05/2-ship-2-harkinian-another-unofficial-pc-port-of-zelda-majoras-mask-is-out-now/page=1/) |
| **Perfect Dark port** (decomp) | The game already had a variable tick (`lvupdate`); "Uncap Tickrate" runs it per frame | 60 FPS needed fixes; up to 240 is experimental, with problems above about 165 FPS. | Asserted: [fgsfdsfgs/perfect_dark](https://github.com/fgsfdsfgs/perfect_dark) |
| **RPCS3 VBlank Frequency** (PS3 emulator) | Raise the emulated vblank rate; games that use real-time dt speed up only their frame rate | Fixed-step games speed up. The Demon's Souls patch halves the step (33.3 → 16.7 ms) and pairs it with vblank 120 and clock scale 200, the same shape as KIU's 60 FPS patch. | Asserted: [RPCS3 blog](https://rpcs3.net/blog/?p=1765), [Wccftech](https://wccftech.com/new-rpcs3-version-framerate-unlock-uncharted-tlou/) |

What they have in common:

- **Projects that run the game's own update faster** (Unleashed, Perfect Dark, RPCS3 patches) all needed hand fixes
  site by site, and all still list remaining glitches. None claims to be correct by construction.
- **Projects that interpolate** (RT64, SoH) are correct by construction for gameplay and sound. They pay with per-draw
  matching work and one frame of extra latency, and need the game to tag what it draws. RT64 decomposes transforms;
  zakuro's matcher lerps raw uniforms with jump heuristics (`crates/zakuro-gpu/src/interpolation.rs`).
- **Nobody runs audio at the variable rate.** Sound is pinned to its own clock, or the game already did that.

## Options for Kid Icarus

| | A. Fixed N Hz (generalise the 60 FPS patch) | B. Variable step | C. Interpolation (ADR 0006, fixed) |
| --- | --- | --- | --- |
| Game change | Step `60/N`, update every vblank | Step = elapsed host time in 60ths, clamped | None |
| Zakuro change | Refresh rate N from cycles | Vblank on host refresh; cycles per second constant | Fix the presenter's cost |
| Deterministic | Yes, per N | No | Yes |
| Audio | DSP-clocked already; the game has to keep up with real time | Same | Unchanged |
| CPU cost | N/60 × | Host Hz/60 × | ~1× guest, plus GPU redraws |
| Bugs to fix | Update-counting sites, once for each N | The same, plus bugs that depend on step size and won't repeat | Interpolation artefacts only |
| Latency | Lower than 60 | Lowest | +1/60 s |

Recommended order, so each stage teaches the next:

1. **Separate the refresh rate from the CPU clock in zakuro-core.** Make `CYCLES_PER_FRAME` a runtime value:
   `CPU_CLOCK_HZ / refresh_hz`. The 3 November spike had this as `ZAKURO_REFRESH_HZ`, uncommitted. Guest time and DSP
   frames stay cycle-driven, so sound and clocks stay correct.
2. **Rerun the 120 Hz spike's audio check on the recompiled build at equal elapsed time.** The sound library has no
   per-update step to pin (FINDINGS.md "Sound and the update rate"). Confirm the dialogue holds sync when no refreshes
   are missed. If it does, the remaining audio risk is the game falling behind real time, which is step 5's problem.
3. **Fixed 120 as a test harness.** Use the spike's IPS words with step 0.5, then a kiutrace mode that runs 60 and 120
   from the same state and diffs RAM, positions and the WAV at **equal elapsed time**. Each divergence is an
   update-counting site to fix with a hook, as was done for the fades and the lip. It can be repeated, so it can be
   bisected.
4. **Variable step.** Replace the literal load at `0x00828E30` with a hook that writes `clamp(elapsed vblanks, 0.25,
   2.0)`. Fire vblank on each host refresh, or at the presenter's cadence, and keep guest cycles a second constant.
   The game's own catch-up loop handles steps over 2.
5. **Cost.** Profile the per-update guest CPU before going past 120. Stage 3 measures what the recompiled update costs
   at N updates a second, and sets a realistic cap per machine.

C (fixing ADR 0006's presenter cost) stays open as an alternative. It avoids every gameplay risk, but it was dropped
for a performance problem, not a correctness one.

## Variable step prototype (30 November)

The goal is High Refresh Mode **by a variable step**, following the display at whatever rate it runs, VRR included.
A fixed N Hz is only a test setting, never a player option. The prototype skips stage 3 and goes straight to stage 4.

**How it works.** (Verified: code below.)

- **zakuro-core** (`crates/zakuro-core/src/lib.rs`): `set_next_frame_cycles(cycles)` sets how long the next guest
  frame lasts, so a vblank can come once a host refresh of any length. `end_frame` records the vblank's cycle
  (`vblank_cycle`). The CPU clock and the DSP's audio frames keep their pace.
- **The 60 FPS patch, built in** (1 December): turning the variable step on writes the patch's six words
  (`kiu/scripts/make_60fps_ips.py`) where the game holds its own, so the 60 FPS Mod isn't needed. The interpreter runs
  the four functions they are in, because their recompiled code is the unpatched game's. A game the Mod already patched
  is left as it is. A build the words don't match isn't patched, and the hooks stay off. Turning the step off puts the
  words back. Loading a state saved without the patch writes them again.
- **Game hooks** (`crates/zakuro-core/src/aim_mouse/variable_step.rs`, on only with the 60 FPS patch's 1.0 literal):
  - At `0x00828E90`, the pacing's `cmp r6,#1`, it sets `r6 = 1`, so the game runs one update a present. It
    computes the step as the guest time from the last vblank an update covered to the latest one, in console frames,
    clamped to 0.25–2.0.
  - At `0x00828E14` (`vstr s0,[r0,#0x20]`) that step goes into the frame-count singleton's base `[8]` in place of
    the literal.
  - The hooks run without the mouse-aiming state as well, so kiutrace can use them on its own.
- **Frontend** (`crates/zakuro/src/lib.rs`, `ZAKURO_VARIABLE_STEP=1`): `step_at_variable_rate` runs one guest frame
  per host refresh. The frame lasts as long as the real time since the last one, capped at 200 ms with a 1/480 s
  floor, then is presented. The pace is the display's, or the High Refresh Mode cap's; a display that doesn't wait
  (VRR, mailbox) gets frames as fast as the game runs, up to the cap. Fast forward and pauses run the console's fixed frames again (1 December: before that, fast forward kept
  the last refresh's length and ran n refreshes, not n console frames, in a frame's time).
- **kiutrace**: `variable 1` turns the variable step on; `refresh <hz>` sets a fixed refresh length;
  `vrun <frames> <name> <hz>...` cycles through refresh lengths as a VRR display might and writes out/<name>.wav.

**Results** (kiutrace, the user's slot 1 of 28 November: a Chapter 8 air battle, 60 FPS patch in memory):

| Run | Compared with | Outcome |
| --- | --- | --- |
| Variable step at the console's refresh, 300 frames | 60 FPS patch, 300 frames | Bit-identical: all 164,160 audio samples and both screens. The step is exactly 1.0. |
| Variable step, `refresh 120`, 600 frames (5.01 s) | 60 FPS patch, 300 frames (5.01 s) | Step 0.4986 a frame. Same camera, path, HUD and score in the final picture. 100 ms audio envelopes match within about 5% across the whole run, with no drift and 0 ms lag. |
| Single refreshes of 144, 90, 75, 40 Hz | step probe | Each update's step is the length of the refresh that just ended: 0.4155, 0.6648, 0.7977, 1.4958. |
| `vrun` cycling 144, 90, 165, 120, 75, 144 Hz, 570 frames (5.009 s) | 60 FPS patch, 300 frames (5.014 s) | 100 ms audio envelopes within 0.1% on average, 0.4% at most, correlation 1.000. The final picture is the same moment. |
| Slot 1 with the patch's words put back to the game's, then `variable 1`, 300 frames | `variable 1` on the Mod's words, 300 frames | Bit-identical audio and both screens. Also bit-identical after `load` of a state saved without the patch. |

That gives two results:
- The step reaches the game's time channels. At equal elapsed time, 120 Hz and an irregular VRR-like rate match 60 in what this test checks:
  movement, camera, HUD and sound sync. The 3 November spike's dialogue desync doesn't happen when no refreshes are
  missed.
- This state is an on-rails air battle. Land Battles, scripts, fades and the open questions below aren't covered yet.

**First playtest (1 December, Windows, RTX 3050 laptop, mailbox present).**
- The frame rate swung between about 40 and 125. A frame that ran past the display's refresh also waited one more
  whole refresh, which nearly doubled any frame slightly over 6.9 ms. With that fixed, battles run at 105–142 fps,
  and emulation takes 5–9 ms a frame.
- **Battle subtitles ran 2.4× fast.** They time by seconds the pacing code derives from the vblank count
  (`0x0082905C`, FINDINGS.md "Variable step hooks"), not by the step. The third hook now passes the guest time
  instead. This is the first update-counting site the variable step found, and it was counting vblanks rather than
  updates. Anything else that reads the vblank count has the same problem.

- **Enemy movement juddered** while the cursor stayed smooth. At equal time, 60 and 144 Hz put the camera, Pit and
  enemies in the same places (slots 2 and 3), so enemy speed isn't counted per update. Each update's step was the
  previous refresh's length, though, and the picture it drew was shown after the current refresh. The step now runs
  to the vblank that ends the update's own frame. Mailbox presenting without VRR still shows a 105–142 fps stream on
  a fixed refresh, holding some pictures for two refreshes; `ZAKURO_PRESENT_MODE=fifo` is there to compare.

- **FIFO looked smooth.** The laptop's panel runs only at 144 or 60 Hz, with VRR unknown. A **Frame rate** setting
  (Settings → Display, shown only under the variable step) now offers:
  - **Refresh locks**, every 1st, 2nd or 3rd refresh: 144, 72 or 48 fps on that panel. Each game frame lasts a whole
    number of refreshes, with the presents' jitter carried over, so motion matches how long each picture stays up.
  - **Caps** of 90, 120, 165 or 240 fps, and **Uncapped**, which judder without VRR.
  - A **Presentation** setting (Auto, V-Sync/FIFO, Adaptive V-Sync/FIFO relaxed, Fast V-Sync/Mailbox, Off/Immediate)
    changes the present mode while playing, by rebuilding the swapchain; OpenGL only switches V-Sync on or off.
    Under the variable step, Auto uses FIFO for locks and caps and mailbox for Uncapped. Otherwise Auto keeps the
    old default, mailbox where there is one. `ZAKURO_PRESENT_MODE` still overrides it.

**Fallback and save states (1 December, [ADR 0016](../adr/0016-high-refresh-mode-by-a-variable-step-on-by-default.md)).**
A build the patch's words don't match keeps the variable step off and the console's pacing; before, the frontend still
ran a guest frame a host refresh, and the unpatched game counted those vblanks as console frames (2.4× fast at 144 Hz).
The vsync manager's rate and interval are set once at boot, so a state saved at 30 FPS kept 30 and 2 under the patched
code and presented every other refresh; turning the step on, or loading such a state, now sets them to 60 and 1.
Refresh locks never run under 30 fps, the longest step: on a 60 Hz display Every 3rd refresh (20 fps) was clamped to a
two-frame step and ran the game at two thirds speed.

**Not yet done:** update-counting sites still need a 60-vs-variable diff harness to find, starting with the script
fades: `script_fades.rs` assumes a constant step under 2.0, and the lip clamp, whose word assumes the 1/60
step. The guest's CPU cost per update is unchanged, so high rates still need profiling (stage 5).

**Speed at every rate (29 December).** `kiu/scripts/rate_check.py` plays saved states for the same guest time at
each rate and compares every value in memory that advances steadily with 60 Hz.

- From 30 to 240 Hz the game keeps its speed in an air battle and two Land Battles: 126 to 555 values a state advance as
  fast as at 60 Hz, and none of the fractional ones counts updates.
- **Above 240 Hz it ran fast.** An update never moved the game by less than a quarter of a console frame, so at 360 Hz
  the air battle ran 1.504 times fast. The Land Battles didn't, as the guest's own CPU time only lets it present every
  2nd refresh there. The frontend now runs at most 240 updates a second: a lock on a faster display holds each picture
  for as many refreshes as that takes, and Uncapped waits. A step at 240 Hz is now exactly its refresh, 0.3% shorter.
- 25 to 65 whole numbers go up by one an update, most of them one an actor.

## Open questions

- ~~Where does the sound library step?~~ Nowhere per update: the sound thread runs on DSP time (answered 30 November).
  Still open: whether any game-side sound parameter (fades, 3D panning, Doppler) is counted in updates. In the test
  state no main-thread code wrote the voice or stream objects.
- **What are channels 1–3 of the frame-count singleton** (UI, camera, effects?), and who sets the scales `[4]`–`[7]`
  (hitstop, slow motion)? A variable step must be applied before the scales.
- **Who else reads the vsync manager's +0x50 (30)** as frames per second, for example to turn seconds into frames?
- **Does any code read the update count (`0x00828E34`'s integer) instead of the float channels?**
- **Input.** HID is sampled once a console frame (`run_frame`). At a variable rate, edge-triggered presses need to
  last one update, not one refresh.
- **Determinism.** A variable step breaks frame-exact kiutrace comparisons and any future lockstep multiplayer
  (ADR 0006's argument). Fixed N keeps both.

## Sources

- [Unleashed Recompiled README](https://raw.githubusercontent.com/hedge-dev/UnleashedRecomp/main/README.md)
- [Unleashed Recompiled `fps_patches.cpp`](https://raw.githubusercontent.com/hedge-dev/UnleashedRecomp/main/UnleashedRecomp/patches/fps_patches.cpp)
- [Unleashed Recompiled enhancements (mintlify)](https://mintlify.wiki/hedge-dev/UnleashedRecomp/reference/enhancements)
- [RT64 README](https://raw.githubusercontent.com/rt64/rt64/main/README.md)
- [Zelda64Recomp](https://github.com/Zelda64Recomp/Zelda64Recomp)
- [2 Ship 2 Harkinian on GamingOnLinux](https://www.gamingonlinux.com/2024/05/2-ship-2-harkinian-another-unofficial-pc-port-of-zelda-majoras-mask-is-out-now/page=1/)
- [Perfect Dark port](https://github.com/fgsfdsfgs/perfect_dark)
- [RPCS3 Demon's Souls 60 FPS patch](https://rpcs3.net/blog/?p=1765)
- [RPCS3 frame-rate unlocking (Wccftech)](https://wccftech.com/new-rpcs3-version-framerate-unlock-uncharted-tlou/)
- [Unity: fixing Time.deltaTime in 2020.2](https://unity.com/blog/engine-platform/fixing-time-deltatime-in-unity-2020-2-for-smoother-gameplay)
- [PC Gamer: Halo developers on unlocked frame rates in old ports](https://pcgamer.com/halos-developers-explain-what-can-go-wrong-with-unlocked-framerates-in-old-game-ports) (the article body could not be fetched)
