# 25. Another Dump's Language Stands In for the USA Game's English

The USA game has English, French and Spanish. Players wanted German, Italian or Japanese without moving to another region's game, whose saves are its own and which the native renderer does not draw. We decided to copy the localized files of the player's own European or Japanese dump into `language_packs/<folder>/` and lay them over the USA game's `us/` folder when it loads.

The game looks for each file in its language's folder and then in the region's first one: its code holds the search paths `us_fr;us`, `us_es;us` and `us`. A language folder such as `us_fr` has only what is localized (`0.arc`, `00.arc`, `info/`, `menu/`, 139 files); everything else is in `us/`. With an imported language picked, the console's language is English, so the game reads `us/` alone, and the pack's files are there.

The dialogue is the exception: `stage/*.zrc`, in `us/` alone, holds every language of its cartridge, a message table each. The importer takes the European game's stages, which are otherwise the same files, and puts the language's table in the English place. A pack holds 116 of them, and is about 310 MB for it.

The Japanese game has the same stages with the same message labels in the same order, and Japanese alone, in the English place. Two things differ. Twenty-four of its stages, and `0.arc`, also have sounds of their own, so the pack has only their messages, and they go into the USA game's archives when it loads, as with the credits below. And each message names the portrait shown beside it three times, for the Japanese, the USA and the European game: a chapter's `info/` file has only the portraits its own game asks for, and the Japanese choices are often others. The importer writes the choice of the dump's game in all three places, so the portraits asked for are the ones the pack has. The USA and European choices differ in three messages, of training and Together.

The European game numbers one chapter differently: its chapter 28 is the USA game's 27, which is chapter 26 in the Japanese game. The importer gives those files the USA number. That chapter's stage also lays out the credits, which are each game's own, so the pack has only its messages, and they go into the USA game's stage when it loads.

Otherwise only files that `us_fr/` also has are replaced. The rest of `us/` belongs to the USA game's code, and the Japanese folder holds the whole Japanese game.

A pack's files count as the game's own, not as a Mod's. Mods go over them, and the port's Rows and hints are still added to More Controls, in the pack's language: the edit is given the path the file had in its own dump (`eu_de/0.arc`).

## Considered options

- **Install the language as a Mod.** Rejected: it would sit in the Mod List and its order, and the port leaves a Mod's More Controls and messages alone, so the added Rows would lose their hints.
- **Add the folder under its own name and change the search path.** Rejected: that changes the game's code, which means a recompile.
- **Offer European French, Spanish and English too.** Left out: the USA game has its own, and Language has one entry for each.

- **Keep only the messages of every stage and put them in when the game loads.** Rejected: 116 archives would be compressed again at each start and kept in memory. Done once, at the import, it takes a few seconds. The Japanese stages that need it, 25 with the credits, add about a second to the start.
- **Take the Japanese stages whole, sounds and all.** Rejected: their voices would mix with the English ones, which are the Voice language setting's to choose.

## Consequences

The other build's messages and menus run on the USA game's code, so each source dump has to be checked against it. Both were: the messages have the same labels and order, and what else a stage has is the USA game's in every one the pack holds whole. Chapters 1, 4 and 7 were compared with English for the European one, 3 and 7 for the Japanese one. The USA game draws Japanese with its furigana as it is. Voices are not included: they are read from `us/voice/` by a fixed path, and are the Voice language setting's.
