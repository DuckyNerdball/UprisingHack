# Dodge Calls the Game's Own Dash Through Hooks

Players dash and dodge by flicking the Circle Pad: the game's lean has to pass 0.95 within 3 updates of rest (`kiu/analysis/FINDINGS.md`, Dash and Dodge), which a controller's stick misses often and a held movement key can't do at all. We decided that the **Dodge** action (`GLOSSARY.md`) starts the dash through the game's own code from a hook, in Land Battles and Air Battles, rather than by playing a flick into the Circle Pad.

On land, the hook ORs the flick bit 0x800 into the result of the game's flick decision (0x0060F94C) for the one update after the press. Everything after it, Pit's input ring, the ground states and the dash starter, stays the game's code (`kiu/analysis/FINDINGS.md`, Dash and Dodge).

In the air the flick bit never reaches Pit, and the game's dodge is a quick reversal of the stick instead. There the hook sets the dodge request the flight update reads at 0x004E36AC, 1 or 2 as the game would, for the one update after the press. The flight state alone reaches that read, so a press during a dodge is already ignored.

- Dodge goes the way the movement input points. Neither dash goes anywhere without a lean, so when none is held the hook also writes a full lean for that update: backward on land; in the air, the way Pit last moved, or left if he hasn't moved yet in the battle.
- It is an Action Binding on keyboard and controller, by default Left Ctrl and South, and a Tap Action, so a Wheel Notch can trigger it. A press while a dodge is still starting is ignored; holding it does not repeat.
- Flick to Dash is on by default. Turning it off under Movement in the keyboard or controller controls suppresses native land flicks and air reversals at the same hook points.
- The tap is consumed on the next game update. When the virtual pad or input ring still holds an older sample, the hook uses the current Movement direction for the tap.
- The game's own rules still apply: forced dashes tire Pit as flicks do, in a vehicle Dodge does whatever a flick does there, and in the air Dodge does nothing while fire is held or while the reversal's own block ([r5+0x80] above 0) is on, since the hook skips the check that holds those.

## Status

Accepted, 4 December 2026.

## Considered options

- **A synthetic flick**: set the Circle Pad to rest for a few frames, then to full lean. Rejected: it depends on how many rest frames the game wants and on its 3-update window, and High Refresh Mode's variable step ([ADR 0016](0016-high-refresh-mode-by-a-variable-step-on-by-default.md)) makes an update shorter above 60 Hz. It would also overwrite the player's lean for those frames.
- **Forcing the flick bit in the air too.** Rejected: the air's input record never carries it, and making it do so froze Pit.
- **Calling the dash starter (0x004E6EE8) directly.** Rejected: it needs the ground state's context and skips the game's own checks.

## Consequences

- Each routine the hooks call or wrap is a USA address that needs its rows in `kiu/analysis/eur-hooks.md` and `jpn-hooks.md`, and regenerated region tables, or the recompiled code is dropped.
- The acceptance test is 100 presses giving 100 dashes while standing, walking and running, on the ground and in the air (including with no lean), at 60 Hz and 144 Hz.
