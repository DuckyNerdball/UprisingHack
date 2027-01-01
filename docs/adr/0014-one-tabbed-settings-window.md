# 14. One Tabbed Settings Window for the Emulator's Settings and the PC Preferences

The Frontend Menu had two windows for settings: Zakuro's Settings, one long scrolling list, and the UprisingHack Window, the PC Preferences in three tabs. A player looking for the field of view or the window scale had to guess which. We decided on one Settings Window in UprisingHack's navy, its tabs down the side: Game (the dump and emulation), Display (graphics, screen layout and Kid Icarus's presentation), Keyboard and mouse, Controller, and Sound and interface. The Frontend Menu and the Setup Screen have one Settings button.

## Considered options

- **Keep two windows and restyle them.** Rejected: the split followed whose code it was, not what the player looks for.
- **Tabs across the top.** Rejected: five tab names don't fit across a small window, and a column leaves room to add more.

## Consequences

The Settings window is upstream code, so upstream changes to it conflict and are merged by hand into the tab they belong to. The library background row is gone from the window, since only the hidden library drew it.

The Paused menu is the same window: a Paused tab (reset, save states, back to setup, quit) first, the five settings tabs, and More (cheats, multiplayer, the camera picture, the report, the layout editor) last, w/ Resume at the foot of the tabs. Settings changed there apply at once. Both windows now stand in for the game's own settings pages too ([ADR 0027](0027-one-settings-menu.md)).
