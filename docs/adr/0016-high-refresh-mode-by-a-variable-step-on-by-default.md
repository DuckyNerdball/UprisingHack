# High Refresh Mode by a variable step, on by default

High Refresh Mode now runs Kid Icarus's own update once a host refresh and moves it by the guest time that refresh took, instead of drawing pictures in between 60 fixed updates ([ADR 0006](0006-high-refresh-mode-by-presenter-interpolation.md)). The game already scales every actor by a frame count it loads from one literal, so hooks at three sites (`crates/zakuro-core/src/aim_mouse/variable_step.rs`) give it the measured step, clamped to 0.25–2 console frames, and give the battle's per-present seconds the same time. Each guest frame lasts as long in guest cycles as its refresh did in real time, so the CPU clock and the DSP keep the real pace and the sound stays in step at any rate, VRR included (`docs/research/uncapped-frame-rate.md`).

We turn it on by default for the builds it is checked against. When Kid Icarus starts, the port writes the 60 FPS patch's six words into the game's code if the game still holds its own, or uses the 60 FPS Mod's if it is installed. It also sets the vsync manager to 60 FPS, every vblank, when a running game or a loaded state still has 30 and 2. A build whose words match neither, another region or another mod's code, isn't patched, and the variable step stays off: the game keeps its own timing at the console's 59.83 Hz, exactly as without this change. Loading a state whose code no longer matches turns it off the same way.

## Status

Accepted, 1 December 2026. Supersedes ADR 0006 as the way High Refresh Mode works; ADR 0006's presenter interpolation stays in the code, unused by Kid Icarus.

## Considered options

- **Off by default, a PC Preference to turn it on.** Rejected: at the console's refresh the variable step is bit-identical to the 60 FPS patch in sound and both screens (research notes, Chapter 8 air battle), so on a 60 Hz display the default is the 60 FPS Mod's play, which players already install. Above 60 Hz the step is the point of the mode. A switch would mostly be found by players asking why the port runs at 60 on a 144 Hz display.
- **A fixed N updates a second** (stage 3 of the research plan). Rejected as a player option: it only fits displays whose rate is a multiple of N, and VRR not at all. It stays a research setting (`ZAKURO_REFRESH_HZ`).
- **Fix ADR 0006's presenter cost.** Still open, but it adds a frame of latency and was shelved for performance, not correctness.

## Pacing rules

- **Frame rate** (Settings, Display tab, shown only while the variable step is on) offers refresh locks (every 1st, 2nd or 3rd refresh), caps of 90 to 240 fps, and Uncapped. A lock never runs a game frame for less than 30 fps, the longest step the game takes (two console frames): on a 60 Hz display Every 3rd refresh isn't offered, and a saved one runs as Every 2nd. A lock with a presenter that doesn't wait for the display keeps the lock's rate on a timer.
- **Presentation** picks the present mode, and Auto picks FIFO for locks and caps and mailbox for Uncapped.
- **Fast forward and pauses** run the console's fixed frames, so fast forward's n times is n console frames, not n refreshes. The variable step starts over when play resumes, not owing the time it was away.
- **Save states** don't store the refresh length or the variable step's state. A state loads with the step starting over at one console frame, and a state saved without the 60 FPS patch or at 30 FPS gets them again.

Frame rate and Presentation are PC Preferences in the Display tab ([ADR 0014](0014-one-tabbed-settings-window.md)): host-owned, shared across save books, and not changed by loading a state.

## Consequences

- Gameplay timing changes by default for supported builds. Anything in the game that counts updates or vblanks instead of the step runs at the wrong speed above 60 Hz. The battle subtitles were one and are fixed; the script fades (`script_fades.rs`), the Chapter 8 lip clamp and Land Battles still need checking.
- Updates are no longer a fixed 1/60 s, so frame-exact kiutrace comparisons hold only at the console's refresh, and a lockstep multiplayer mode would need the variable step off.
- The guest's cost per update is unchanged, so a refresh rate the machine can't emulate drops frames. The step then covers the longer frame, up to two console frames, and slows down past that, as on the console.
