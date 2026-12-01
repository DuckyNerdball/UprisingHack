# 13. UprisingHack Boots the Remembered Dump, with a Setup Screen in Place of the Library

UprisingHack opened on Zakuro's game library: the player chose a games folder, pressed Recompile next to Kid Icarus, waited about ten minutes, and pressed Play, every launch. The port plays one game. We decided that UprisingHack remembers the player's dump (`dump` in `settings.toml`) and boots it on launch when its recompiled build is current. When there is no dump yet, the build is missing or out of date, or a recompile failed, it opens the Setup Screen: one card in UprisingHack's navy under its winged-arrow icon, that takes the dump by file picker or drag and drop, recompiles it with a progress bar, and boots the game when the recompile is done. Back to setup, in the Frontend Menu over the game, returns to the card, which also opens the Mod List, Settings and the UprisingHack Window.

A build is current when 3dsrecomp's generation is this one's and its stamp, a file next to the installed build, names this build's 3dsrecomp revision and C Override sources. A build from before stamps has none; it is taken as current and stamped, so the first launch keeps the player's recompile. The generation alone missed C Override changes, which a player recompiling by hand had to know about; booting without asking would otherwise run old overrides after an update.

## Considered options

- **Keep the library and add a "boot last game" switch.** Rejected: the port has one game, and the library's folder, rescan and per-game rows only stood between the player and it.
- **Delete the library code.** Rejected: `lib.rs` and `menus.rs` are upstream files, and removing the library from them would conflict on every upstream merge. It stays compiled and unreachable, except that a player with a games folder and no remembered dump has the folder scanned once for a Kid Icarus dump to remember.
- **Copy the dump into the data folder, as UprisingRecompiled does.** Rejected: it is 1.6 GB, and the update and DLC are found next to the dump where it is.
- **Recompile in the background and boot the interpreter at once.** Not the default: the interpreter is well below full speed. The card offers it as "Play now, slower until it's done", and the game moves to the new code when the recompile finishes.

## Consequences

Every release whose 3dsrecomp or C Overrides changed recompiles the game once, by itself, on the first launch. A command-line dump (`UprisingHack <dump>`, and RecompLauncher's Play) still boots that file without the card. Multi-game use of the Zakuro frontend is gone from the port.
