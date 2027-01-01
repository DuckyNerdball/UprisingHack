# Settings menus and Mod settings

## Using the menus

The Setup Screen and the paused Frontend Menu both have a **Mods** button. Expand a Mod's settings below its name, change values and select **Apply**. **Restore defaults** changes the draft. Apply it to save. Closing the list or refreshing discards unapplied edits.

Each Mod has separate preferences under the data directory in `mod-settings/<title ID>/<installed folder>/values.toml`. Removing or replacing a Mod preserves these values. Reinstall it under the same folder name to use them again. A renamed folder gets its own settings.

## Adding settings to a Mod

Put `settings.toml` beside the Mod's `textures/`, `romfs/` or other standard folders. A texture-only Mod can also ship just the manifest and a populated `variants/` folder. See the [sample manifest](../kiu/examples/marker-pack/settings.toml), which has no game assets.

For example, a Mod offering a second set of textures can use this layout.

```text
MyPack/
  settings.toml
  textures/
  variants/
    contrast/
      textures/
```

```toml
[menu]
version = 1
title = "Marker options"

[[settings]]
id = "contrast"
type = "toggle"
label = "High contrast"
default = false

[[variants]]
setting = "contrast"
equals = true
folder = "contrast"
```

Keep the ordinary pictures in the base texture pack. Put only the changed pictures in the contrast pack, with the same texture names. The game loads the base first, then matching variants in declaration order. A later matching variant wins within that Mod. The existing Load Order decides conflicts between Mods. Disabled Mods contribute no textures. Enable texture packs in the game settings to see the result.

Version 1 provides these controls.

| Type | Required properties | Saved value |
| --- | --- | --- |
| `toggle` | `id`, `label`, `default` | Boolean |
| `choice` | Common properties and `choices` with 2–64 unique strings | One of the strings |
| `slider` | Common properties and `min`, `max`, `step` | Number on the step grid |

- Use stable IDs and variant folder names with 1–64 ASCII letters, digits, underscores or hyphens. Each menu supports 1–128 settings. The manifest and saved values each have a 256 KiB limit.
- Add an optional `description` for hover help. Use `requires = "another_id"` to show a field only while an earlier toggle is on. Hidden fields keep their values and their variants are inactive.
- The slider range must contain a whole number of positive steps, up to 100,000. Defaults and variant matches must be valid values.
- Use `[translations.fr]` and similar tables for `en`, `es`, `it`, `de` and `ja`. Use `title` for the panel title, the field ID for its label, `"id.help"` for help and `"id.option"` for choice text. Missing entries use the original strings. Keep IDs and saved options stable when translating.
- An invalid manifest shows an error in the Mod List. The base pack remains available. Missing or obsolete individual values revert to their declared defaults. Back up a malformed values file before repairing it.
- A field needs a consumer to change gameplay. Version 1 includes conditional texture packs. Engine integrations can call `ModSettings::load` and inspect resolved values and `Schema::enabled`. The manifest runs no scripts and cannot set the player's built-in preferences.

## Adding a built-in HUD setting

Edit [the HUD catalogue](../crates/zakuro-core/src/hud_settings.rs). Each entry supplies the saved field, default, short title, desktop label and help. Stepped settings use a slider range or a typed choice. Toggles also specify the Controls body key, runtime flag and artwork. Keep existing names stable to preserve settings files. Connect the generated field or flag to the runtime behavior.

The catalogue supplies the Presentation fields and defaults, desktop controls, Solo Pause titles and steps, Controls toggle rows, synchronization and launcher data. The game still owns its native navigation, hit testing, original save data and artwork. Controls has eleven shared On/Off slots and a fixed label atlas. Solo Pause supports stepped values and has a separate text atlas. Test both layouts when adding rows. Mod manifests use the scrolling Frontend Menu to avoid those limits.

## Adding controls and camera settings

The [input and camera catalogue](../crates/zakuro-core/src/settings_catalogue.rs) feeds the desktop menus, native Rows and launcher. For a slider, choose the Solo Pause page or Desktop, then specify the Row key, preference path, range, step, percentage display, update effect, desktop group, short title, label and help. The Row key can differ from the saved field. For example, Walk Speed uses `walk_speed` in Solo Pause and `pc.movement/walk_lean` in the launcher. The desktop slider accepts values between native steps.

For a toggle shared with Controls, include its native body and short title and place the generated Row in the appropriate Solo Pause page. Flick to Dash and Motion Control keep their special handling. Motion Control must preserve Hold to aim until switched off.

The binding catalogue lists each action, section, device restriction, label and optional Solo Pause position, key, short title, icon and hint. An empty device list means both devices. Keep the saved key stable. Capture, conflict resolution and the mapping to console inputs live in [bindings.rs](../crates/zakuro/src/bindings.rs).

## Game Preferences

The settings the game keeps in its save are in [game_preferences.rs](../crates/zakuro-core/src/aim_mouse/game_preferences.rs), and their rows in [menus/own.rs](../crates/zakuro/src/menus/own.rs). The frontend reads them while its menu is open and hands back what changed. Most work from the save alone. One that the game applies itself also needs a `Call`, which the main loop makes.

The same file has the doorways: the places where the game would open its own settings pages and the Settings Window opens instead ([ADR 0027](adr/0027-one-settings-menu.md)). The rows once added to the battle's Options list and the game's Controls Screen can't be reached any more. Add new settings to the catalogues and the Settings Window only.

## Adding host settings

Edit `host_fields!` in [settings.rs](../crates/zakuro/src/settings.rs). Each group lists general controls before and after a block of per-game fields. The block generates the general editor, override editor and application of overrides. Add the typed storage and default separately. Register simple toggles and choices in [menus/host.rs](../crates/zakuro/src/menus/host.rs). Use a custom editor for dynamic choices or related changes such as switching screen layouts. File selection, voice pack management, input capture, calibration and update actions stay with the window.

## Generating RecompLauncher settings

The entire settings array in `recomplauncher.json` is generated. [Launcher host entries](../crates/zakuro/src/menus/launcher.json) describe the host subset, compound writes and command-line switches. The generator adds the HUD, camera and controls from their catalogues. Run these commands from `kiu/` after changing definitions.

```sh
cargo test --locked -p zakuro --lib regenerate_launcher_settings -- --ignored
cargo test --locked -p zakuro -p zakuro-core --lib -- settings_registry settings_schema settings::tests preferences row_settings pause_settings generated_rows hud_display mods:: mod_import menus::tests menus::host bindings
```

The [shared schema](../crates/zakuro-core/src/settings_schema.rs) and [frontend registry](../crates/zakuro/src/settings_registry.rs) provide the HUD and Mod widgets. Mod authors only need the manifest described above. Mods cannot supply Rust callbacks or change the native atlas.
