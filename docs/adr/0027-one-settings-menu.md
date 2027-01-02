# 27. One Settings Menu in Each Place

A player could meet four settings menus: the game's Options, the list under the battle's Pause → Options, the Settings Window and the Frontend Menu over a game. The first two are the game's own, and the port had added its rows to both of them as well, so most settings were in three or four places and no menu had all of them. We decided that the port's menus stand in for the game's. Options on the Main Menu opens the Settings Window, and Options on the battle's Pause opens the Frontend Menu at its settings. Both have the same pages and take after the menu they stand in for (the game's Options and its Pause Screen). F12 and Home open the Frontend Menu anywhere, as before.

The settings the game keeps in its save, the **Game Preferences**, are on the same pages: Guide Arrow, Aim Assist, Shot Homing and Autofire under Game, and the three volumes, Subtitles and Dialogue under Sound and interface. The save stays the one place they are kept. They show only once a file is picked, because the save holds defaults before that. A change made outside a battle has the game write its save half a second after the last one, as leaving its Volume page does. In a battle it waits for the next autosave, as it did in the game's Pause.

Profile and SpotPass are the game's alone. **Profile and SpotPass** on the Game page opens the game's Options Screen when Settings was opened from the Main Menu. Controls there opens Settings again.

The game goes on behind Settings when a page of the Main Menu's opened it, without input, because its music plays on through its own Options too. Everywhere else it stands still, as it did: the battle's Pause is silent in the game itself. The menus' buttons have the four sounds of the game's own menus, read from the player's dump, so they are heard over a game standing still and on the Setup Screen as well.

## Considered options

- **Put everything in the game's menus and drop the port's.** Rejected: ADR 0007 tried it. Its pages can't hold two inputs an action, file pickers, voice packs, Mods or save states, the words of the battle's list share one 512x128 picture, and there is no game menu before the game runs.
- **Keep the game's menus without the port's rows.** Rejected: most settings would be gone from the menu a player opens first, and the volumes would still be somewhere else than the master volume.

## Consequences

Stylus speeds, reticle inversion and Control Configuration's choices have no page. They only ever changed the stylus, or are replaced by bindings and the sensitivities of each device.

The rows added to the battle's list (`pause_settings.rs`) and to the game's Controls Screen (`generated_rows.rs`) can no longer be reached and are to be removed. The separate PC Settings window is gone.
