---
status: accepted
---

# 11. Stick Aim and Gyro Aim Are the Port's Own, Through the Mouse's Aim Path

The game aims only with the stylus. Players got stick and gyro aiming from Darkshade's C-Stick & Gyro Patch, which the port told them to install as a Mod: the port passed the right stick to the console's C-stick and the controller's gyroscope to the console's gyroscope, and the patch's code in the game made them aim. We decided that the port aims with the stick and the gyro itself, through the same hooks Air Aim and Ground Look use: each frame the right stick's lean and the gyroscope's turning become reticle pixels, added to the mouse's, and the game takes them where it takes the mouse's. No game code is replaced, the patch is no longer needed, and the README stops sending players to it.

## Considered options

- **Ship the patch with the port.** Rejected: the patch is a whole `code.bin`, Nintendo's executable with Darkshade's code in it, and the port ships no game data. Its terms allow non-commercial use and grant no redistribution, and its new RomFS artwork is Darkshade's.
- **Ship the patch as a diff against the player's own `code.bin`.** Rejected: still Darkshade's work, redistributed without permission, and the port would carry about 2 MB of code it cannot read or change.
- **Keep the patch as a Mod the player installs.** Rejected: it replaces `code.bin`, so it cannot be combined with the 60 FPS patch or with any other code Mod, and it was never verified with the port's own aim hooks, which hook the same aim update.
- **Recreate the patch's code as C Overrides, reading the console's gyroscope in the game.** Rejected: the frontend already has the stick and the gyroscope, calibrated, in degrees a second; sending them through the console's sensors only for game code to turn them into reticle motion again adds a path to verify and nothing the player sees.

## Consequences

The patch's gameplay changes beyond aiming (lock-on and hopping assistance, the control presets, its menu repairs) are not carried over. Each needs its own decision, and none is assumed by "the patch did it".

Stick Aim and Gyro Aim work with the 60 FPS patch and with any other Mod, since no code is replaced. The port's widescreen, reticle box and pitch limits apply to them as they do to the mouse.

The right stick no longer reaches the game as the C-stick during a battle while it aims; outside battles (the Idol View, menus) it keeps its present bindings.

Darkshade stays credited: the aim hooks were found with the map their patch gave (`kiu/analysis/FINDINGS.md`).
