# 15. Portable Mode Keeps Everything in UserData, and Offers to Move the Player's Data There

The Windows zip ships `portable.txt`, so Portable Mode is the default and everything goes in `UserData\` beside `UprisingHack.exe`. A v0.1.0 player who unzips a newer release starts with an empty `UserData\`: their saves, save states, settings and Mods look gone, though they are still in `%APPDATA%\UprisingHack\`. We decided that a portable copy's first start shows the Move Data Window over the Setup Screen, offering to copy that data into UserData.

**When it shows.** No flag is stored. It shows when UserData has no `settings.toml` and the system's UprisingHack folders hold something to move. It never shows in RecompLauncher's folder (`RECOMPLAUNCHER_DATA`), or for `--headless`, `--test-pattern`, `--recompile` or a dump on the command line; those runs don't write `settings.toml` at start, so the window still comes on the next normal start. **Start fresh** writes `settings.toml`, so it doesn't come back.

**The recompiled game and the shader cache are in UserData too** ([#34](https://github.com/patricksmill/UprisingHack/issues/34)). Before, Portable Mode still sent them to `%APPDATA%\3dsrecomp\` and `%LOCALAPPDATA%\UprisingHack\pipelines\`, about 600 MB, because 3dsrecomp's `recomp_abi::library_dir` and `zakuro-gpu`'s `pipeline_cache` pick their folders themselves and can't call `zakuro::app_dir`. Neither re-detects Portable Mode now: the frontend passes the folders in once at start, before anything looks, through `recomp_abi::set_library_dir` (a 3dsrecomp fork change; installs, lookups and the hints beside the library all follow it) and `zakuro_gpu::set_pipeline_dir`. They are `UserData\3dsrecomp\` and `UserData\pipelines\`. Outside Portable Mode nothing moves. RecompLauncher's folder (`RECOMPLAUNCHER_DATA`) is Portable Mode to the port, so its recompile goes there too; Easy Setup recompiles once per release anyway.

**What moves.** `settings.toml`, `menu-layout.toml`, `user/`, `states/`, `mods/`, `cheats/` and `tools/`, from the places the port uses when it isn't portable (`%APPDATA%\UprisingHack` and `%LOCALAPPDATA%\UprisingHack\tools` on Windows; `~/.config/UprisingHack` and `~/.local/share/UprisingHack` on Linux); Kid Icarus's own files in 3dsrecomp's folder (the USA game's and the Undub's library, its stamp and its hints), into `3dsrecomp/`; and `pipelines/` from the UprisingHack cache folder. Logs and `*.old*` files stay behind. The old `zakuro` folders don't count. With the library and its stamp moved, the game boots without recompiling.

**How it moves.** A thread copies every file into `UserData.partial\` beside UserData, a megabyte at a time, so the bar counts bytes and Cancel stops it between pieces. It checks each copy's size, then renames each top-level entry into UserData with `settings.toml` last, so a move cut short shows the window again. Cancel or a failure removes the partial folder and leaves every source untouched; a failure shows the error with Retry and Start fresh. The window checks the free space on UserData's drive and disables Move when it's short, saying how much more is needed. After a move, the moved settings are loaded and put to use, and the remembered dump boots as on any start.

**Deleting.** Off by default. Only after a move that went through, and then only what moved, the old logs, and each UprisingHack folder that is then empty. In `3dsrecomp\` only Kid Icarus's copied files go, since other 3dsrecomp builds share that folder; it is removed only if it ends up empty.

## Considered options

- **Read the old folders in place when UserData is empty.** Rejected: two places for one setting, and the player's next save would land in UserData while the rest stayed behind.
- **Move without asking.** Rejected: a player may want a clean portable copy beside an installed one, and moving 900 MB unannounced is a surprise.
- **Set `APPDATA` or `XDG_DATA_HOME` for the process, so 3dsrecomp's own lookup lands in UserData.** Rejected: setting variables in a running program isn't thread-safe, and every program it starts (the compiler, the file manager) would inherit the wrong folder.
- **Build into a folder of the port's and install the library itself, leaving 3dsrecomp alone.** Rejected: `build::generate` reads the player's hints from `library_dir` only, so a portable recompile would lose them.
- **Store a "seen" flag.** Rejected: `settings.toml` already says whether UserData was set up, and a flag could disagree with it.

## Consequences

A portable copy writes nothing to the system's folders, and moving its folder moves the recompiled game with it. A player upgrading from v0.1.0 keeps their saves, save states, settings, Mods and recompiled game with one click. A portable player who ran an earlier release without moving anything recompiles once, unless they choose Move. Hosts other than UprisingHack that use 3dsrecomp see no change unless they call `set_library_dir`.
