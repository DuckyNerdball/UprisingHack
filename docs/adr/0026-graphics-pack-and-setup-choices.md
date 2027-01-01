# 26. Languages and Graphics Are Chosen Before the First Recompile, and the Graphics Pack Is Downloaded

The redrawn menu and HUD art was a Mod made by hand for one computer, and the languages of another dump were a button in the Settings Window. A new player met neither. We decided that the Setup Screen asks for both once it has the dump, then does everything that takes time at once: it copies the languages, downloads the graphics and recompiles the game, and starts it when all of that is done. **Play now** starts it as soon as the recompile is done, and a download that fails never holds the game back.

Languages come from the player's own dumps (ADR 0025), so the page asks for the European or Japanese dump of each language ticked and copies only those. The **Graphics Pack** has the lettering of the languages the player has and no others. Picking 1080p or 4K also sets Resolution to 5x or 9x, as either pack is wasted on the 3x a new install has. Settings, under Graphics and Game, has the same choices, where Resolution stays what it is.

A player who was set up before this, or who comes from RecompLauncher and never sees the Setup Screen, is offered the choices once, before a game starts.

## The Graphics Pack

Its pictures hold parts of the game's own art: the gradients, paper and portraits inside the drawn shapes, and lettering traced from the game. So it is in neither this repository nor the releases, and is kept on a host apart from both. `graphics_pack.rs` names the host and the key. While either is empty, UprisingHack never mentions a download.

The host has `graphics.toml`, which lists a zip for each size and part (`base`, and a language such as `ja`) with its size and SHA-256, and `graphics.toml.sig`, an Ed25519 signature of it. UprisingHack asks at launch whether there is something new, apart from its own updates, so the host alone would otherwise decide what players get. Only the maintainer's public key is built in. The list has a version that only goes up, which keeps an old list from replacing a newer pack. A part may hold PNG and JSON files for textures and Dynamic Input Textures, and nothing else.

It is laid in `graphics_pack/` in the data folder, a folder for each part, below every Mod, whatever region's game runs. A new one is unpacked beside it and moved in when a game starts, because a running game reads its pictures as it needs them. Parts that did not change are kept and not downloaded again.

## Considered options

- **Build the pictures on the player's computer from their dump.** It would put none of the game's art online. Rejected for now: the builder is a Python script that needs librsvg and takes minutes, and would have to become part of UprisingHack.
- **Install it as a Mod.** Rejected: it would be listed for one region's game, could be put above a player's own Mods, and would take over a folder of the same name.
- **Use the updater's signature.** Rejected: it is a hash with a key that has to be in UprisingHack to be checked, so whoever has UprisingHack could sign. It trusts no key today.
- **Name one pack in each release.** Simpler, and needs no signature, but new pictures would wait for a release.

## Consequences

The maintainer keeps the private key. Without it no new pack can be published until a release has another key built in.

Resolution goes up to 9x for a 4K window; it stopped at 8x.

`KIU_GRAPHICS_HOST` and `KIU_GRAPHICS_KEY` name another host and key, to try a pack before it is published.
