# 10. A Game's Mods Are Subfolders Laid in a Load Order Kept in `mods.toml`

A game's mods folder (`mods/<title id>/`) held one Mod: Luma3DS and Citra take mods that way, and two Mods had to be merged by hand. We decided that each subfolder of it is a Mod, laid out inside the way Luma and Citra take one, and that the files loose at the top are one more Mod, "(loose files)", so the installs made before keep working. The Mod List enables each Mod and ranks it in the Load Order, and keeps both in `mods/<title id>/mods.toml`, next to the Mods, not in `settings.toml`: the runtime and the recompile know only the data folder, the file follows Portable Mode, and a player can edit it by hand. A Mod the file does not name is enabled and goes to the top.

Where two enabled Mods change the same thing, the higher one wins whole: a `romfs/` file, a `code.bin` with its `exheader.bin`, a texture. Patches stack instead: every enabled Mod's `romfs_ext/` patches and `code.ips`/`code.bps` apply, lowest Mod first, on top of what won, so a small patch such as the 60 FPS one stays on whatever Mod is under it. A `.stub` removes a file from the Mods under it, and a higher Mod can give it back. The Mod List warns where two enabled Mods replace the same file or both bring a `code.bin`, and lays them anyway.

## Considered options

- **One folder per game, as before.** Rejected: players asked to switch Mods on and off, and merging folders by hand loses which file came from which Mod.
- **Enabled Mods and their order in `settings.toml`.** Rejected: the frontend owns that file, the runtime's mod loading and the recompile would need it passed in, and it would not travel with the Mods.
- **A `mod.toml` per Mod with a name, author and version.** Left out: 3DS Mods come without one, and the folder name serves the Mod List.

## Consequences

Turning a code Mod on or off changes the game's code, so the library recompiles the game; one recompiled build is kept, not one per set of Mods. Cheats stay in `cheats/` and out of the Load Order.
