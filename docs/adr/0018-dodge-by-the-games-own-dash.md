# Dodge Calls the Game's Own Dash Through Hooks

Players dash and dodge by flicking the Circle Pad: the lean has to reach 0.88 within 5 frames of rest (`kiu/analysis/FINDINGS.md`, Pit's ground movement), which a controller's stick misses often and a held movement key can't do at all. We decided that the **Dodge** action (`GLOSSARY.md`) starts the dash through the game's own code from a hook, in Land Battles and Air Battles, rather than by playing a flick into the Circle Pad.

On land, the hook ORs the flick bit 0x800 into the result of the game's flick decision (0x0060F94C) for the one update after the press. Everything after it, Pit's input ring, the ground states and the dash starter, stays the game's code (`kiu/analysis/FINDINGS.md`, Dash and Dodge).

- Dodge goes the way the movement input points. The game won't dash without a lean, so when none is held the hook also writes a full backward lean into that update's stick.
- It is an Action Binding on keyboard and controller, by default Left Ctrl and South, and a Tap Action, so a Wheel Notch can trigger it. A press while a dodge is still starting is ignored; holding it does not repeat.
- Air Battles get it too, as a child issue of #39: air flicks set the same bit but no air code reads it, so the air dodge needs its own hook, found from a free-flight state.
- The game's own rules still apply: forced dashes tire Pit as flicks do, and in a vehicle Dodge does whatever a flick does there.

## Status

Accepted for Land Battles, 4 December 2026. The air hook is proposed until its routine is found.

## Considered options

- **A synthetic flick**: set the Circle Pad to rest for a few frames, then to full lean. Rejected: it depends on how many rest frames the game wants and on its 5-frame window, which counts updates, and High Refresh Mode's variable step ([ADR 0016](0016-high-refresh-mode-by-a-variable-step-on-by-default.md)) makes an update shorter above 60 Hz. It would also overwrite the player's lean for those frames.
- **Calling the dash starter (0x004E6EE8) directly.** Rejected: it needs the ground state's context and skips the game's own checks.

## Consequences

- Each routine the hooks call or wrap is a USA address that needs its rows in `kiu/analysis/eur-hooks.md` and `jpn-hooks.md`, and regenerated region tables, or the recompiled code is dropped.
- The acceptance test is 100 presses giving 100 dashes while standing, walking and running, on the ground and in the air, at 60 Hz and 144 Hz.
