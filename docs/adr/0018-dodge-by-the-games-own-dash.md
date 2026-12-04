# Dodge Calls the Game's Own Dash Through Hooks

Players dash and dodge by flicking the Circle Pad: the lean has to reach 0.88 within 5 frames of rest (`kiu/analysis/FINDINGS.md`, Pit's ground movement), which a controller's stick misses often and a held movement key can't do at all. We decided that the **Dodge** action (`GLOSSARY.md`) starts the dash by calling the game's own dash code from a hook, in Land Battles and Air Battles, rather than by playing a flick into the Circle Pad.

- Dodge goes the way the movement input points, and backward when none is held.
- It is an Action Binding on keyboard and controller, by default Left Ctrl and South, and a Tap Action, so a Wheel Notch can trigger it. A press while a dodge is still starting is ignored; holding it does not repeat.
- Air Battles get it too. Their dodge may be a different routine from the ground's, with its own arguments.
- The game's own rules still apply: Pit tires from repeated dashes as he does from flicks.

## Status

Proposed, 4 December 2026. The dash routines for land and air are not yet found.

## Considered options

- **A synthetic flick**: set the Circle Pad to rest for a few frames, then to full lean. Rejected: it depends on how many rest frames the game wants and on its 5-frame window, which counts updates, and High Refresh Mode's variable step ([ADR 0016](0016-high-refresh-mode-by-a-variable-step-on-by-default.md)) makes an update shorter above 60 Hz. It would also overwrite the player's lean for those frames.

## Consequences

- Each routine the hooks call or wrap is a USA address that needs its rows in `kiu/analysis/eur-hooks.md` and `jpn-hooks.md`, and regenerated region tables, or the recompiled code is dropped.
- The acceptance test is 100 presses giving 100 dashes while standing, walking and running, on the ground and in the air, at 60 Hz and 144 Hz.
