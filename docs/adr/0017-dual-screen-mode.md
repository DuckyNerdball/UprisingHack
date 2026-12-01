# Dual Screen Mode

The port moves the bottom screen's parts onto the top one: the Scripted Menus, the pause menu and its dialogs, the Fiend's Cauldron, the narration, and the hearts, item box and power icon. Players who want the 3DS's two screens back could only set five environment variables to `0` ([ADR 0004](0004-compatibility-fallback-and-pointer-lifecycle.md)), and the top screen then lost its width, since a top screen that fits the window did so only with the top screen alone.

We decided on one checkbox, **Dual screen mode**, in the Settings Window's Display tab under Screens ([ADR 0014](0014-one-tabbed-settings-window.md)):

- On, it turns all five moves off, whatever the environment says; off, each follows its environment flag as before. It applies at once, also from the Paused menu, and clears any pointer the top screen held.
- Turning it on with the top or bottom screen alone switches **Screens** to the top over the bottom; turning it off goes back to the top screen alone. Any other arrangement can be picked after.
- **Top screen shape**'s window-fitting choice now fits every arrangement: the top screen is as wide as the window leaves it over or beside the bottom one, still 5:3 to 32:9. A window resized for another arrangement keeps the top screen's width, so a wide one stays wide.
- The pause menu left on the bottom screen still counts as shown, so a battle under it lets go of the mouse to touch it there, as on the top screen. The top screen then has nothing of it to touch.

## Status

Accepted, 1 December 2026.

## Considered options

- **A Screens arrangement of its own** ("Both screens, as on the 3DS"). Rejected: the arrangement is the presenter's and the moves are the game's, and a player may want the top over the bottom, side by side, or the big top screen with them.
- **A checkbox per part**, as the environment flags have. Rejected for the Settings Window: a part left below without the others (the hearts, say) is a debugging aid, not a way to play. The flags stay for that.

## Consequences

- Screen layouts for wide windows (Chapter Select, the Fiend's Cauldron, the Armory) only apply in single-screen play: they are Screen Transform placements, and the mode turns the Screen Transform off.
- Dual screen mode is a general setting, not a per-game one.
