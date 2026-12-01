# 15. A Portable Copy Offers to Move the Player's Data into UserData

The Windows zip ships `portable.txt`, so Portable Mode is the default and everything goes in `UserData\` beside `UprisingHack.exe`. A v0.1.0 player who unzips a newer release starts with an empty `UserData\`: their saves, save states, settings and Mods look gone, though they are still in `%APPDATA%\UprisingHack\`. We decided that a portable copy's first start shows the Move Data Window over the Setup Screen, offering to copy that data into UserData.

**When it shows.** No flag is stored. It shows when UserData has no `settings.toml` and the system's UprisingHack folders hold something to move. It never shows in RecompLauncher's folder (`RECOMPLAUNCHER_DATA`), or for `--headless`, `--test-pattern`, `--recompile` or a dump on the command line; those runs don't write `settings.toml` at start, so the window still comes on the next normal start. **Start fresh** writes `settings.toml`, so it doesn't come back.

**What moves.** `settings.toml`, `menu-layout.toml`, `user/`, `states/`, `mods/`, `cheats/` and `tools/`, from the places the port uses when it isn't portable (`%APPDATA%\UprisingHack` and `%LOCALAPPDATA%\UprisingHack\tools` on Windows; `~/.config/UprisingHack` and `~/.local/share/UprisingHack` on Linux). Logs and `*.old*` files stay behind. The old `zakuro` folders don't count.

**What doesn't move, for now.** The recompiled game (`%APPDATA%\3dsrecomp\`) and the shader cache (`%LOCALAPPDATA%\UprisingHack\pipelines\`). In Portable Mode the port still reads both from the system's folders ([#34](https://github.com/patricksmill/UprisingHack/issues/34)): 3dsrecomp's `recomp_abi::library_dir` and `zakuro-gpu`'s `pipeline_cache` pick them, not `app_dir`. Moving them would make the game recompile again. They join the move once #34 sends them to UserData.

**How it moves.** A thread copies every file into `UserData.partial\` beside UserData, a megabyte at a time, so the bar counts bytes and Cancel stops it between pieces. It checks each copy's size, then renames each top-level entry into UserData with `settings.toml` last, so a move cut short shows the window again. Cancel or a failure removes the partial folder and leaves every source untouched; a failure shows the error with Retry and Start fresh. The window checks the free space on UserData's drive and disables Move when it's short, saying how much more is needed. After a move, the moved settings are loaded and put to use, and the remembered dump boots as on any start.

**Deleting.** Off by default. Only after a move that went through, and then only what moved, the old logs, and each UprisingHack folder that is then empty. `3dsrecomp\` and the shader cache are never touched, since the port still reads them and other 3dsrecomp builds share that folder.

## Considered options

- **Read the old folders in place when UserData is empty.** Rejected: two places for one setting, and the player's next save would land in UserData while the rest stayed behind.
- **Move without asking.** Rejected: a player may want a clean portable copy beside an installed one, and moving 900 MB unannounced is a surprise.
- **Delete the whole UprisingHack folders, as #35 first said.** Rejected while #34 is open: `%LOCALAPPDATA%\UprisingHack\` still holds the shader cache the portable copy uses.
- **Store a "seen" flag.** Rejected: `settings.toml` already says whether UserData was set up, and a flag could disagree with it.

## Consequences

A player upgrading from v0.1.0 keeps their saves, save states, settings and Mods with one click. Until #34 lands, a portable copy still uses `%APPDATA%\3dsrecomp\` and `%LOCALAPPDATA%\UprisingHack\pipelines\`, and the window says so.
