# Game Content Changes

The port changes how Kid Icarus: Uprising runs on a PC, not what is in it. New characters, weapons, stages, voice tracks or story changes are not built into the port.

## Why this is out of scope

The port's job is input, display, frame rate, settings and the recompiled code running the game's own logic. Its C Overrides are equivalence-checked copies of the game's routines and its hooks only touch input and display. Adding content would mean shipping changed game data or new game logic, which belongs to the people who make Mods, not to the port.

What the port does instead is load Mods. A game's mods folder takes Mods made for a 3DS, in the layout Luma3DS and Citra use, several at once in the Load Order the Mod List sets (see the README's Mods section and `docs/adr/0010-mod-load-order.md`):

- an asset Mod, such as an undub, is a `romfs/` folder of replacement files and runs without a recompile;
- a code Mod, such as a new weapon's behaviour or a playable character, is a `code.bin`, `code.ips` or `code.bps` (with an `exheader.bin` when the code grows), and the game gets recompiled for it.

Input requests are not content: a new button or binding, such as a dodge button, stays in scope.

## Prior requests

- #19: "undub support"
- #27: "More Playable characters"
- #30: "Custom weaponds + Dodge button" (the weapons; the dodge button is its own issue)
