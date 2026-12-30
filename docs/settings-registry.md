# Settings menus and Mod settings

## Using the menus

The Setup Screen and the paused Frontend Menu both have a **Mods** button. Solo Pause → Options → System → Mods opens the same Mod List over the game. Expand a Mod's settings below its name, change values and select **Apply**. **Restore defaults** changes the draft. Apply it to save. Closing the list or refreshing discards unapplied edits.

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

## Testing Options → Controls

Launch with `KIU_ORIGINAL_CONTROLS=1`, then open Options → Controls from the Main Menu. This uses the game’s Controls Screen, including its own background, Hint and Outline. The [button definitions](../crates/zakuro-core/src/aim_mouse/menu_top/controls.rs) provide the source rectangles and game actions. The test leaves the two additional HUD and System buttons off this page. Launch normally to restore them. No saved layout edits are needed.

Check that Up and Down cycle through Control Configuration, Reticle/Camera, More Controls and Back. Compare the mouse targets to the Outline in both screen modes. Control Configuration opens PC bindings as usual. Solo Pause and its PC Settings window are independent.

## Adding a PC Settings page

Open Solo Pause → Options → System → **PC Settings**. Choose Movement, Aim, Camera or HUD. Changes use the same preferences as the desktop menus. Done or controller Back closes the window over System.

The Frontend Menu draws these pages with the PC font. Only the entry button uses the game’s text atlas. To group existing Controls on a new page, edit the `pages!` list in [menus/pc.rs](../crates/zakuro/src/menus/pc.rs). For example, to give Idol View its own tab, move its section out of Camera and add this entry.

```rust
Idols, "Idol View" => [
    "Orbit" => Controls(Idols),
];
```

Use distinct tab names and distinct section headings within a page. The tab list, title and scroll area come from the definition. To add a new kind of section, extend `Section` and its match in `Page::show`. Edit the shared catalogue to add a setting to an existing group. The window reports edits through the standard Settings action. No extra game hooks or storage are needed for a new page of existing Controls.

Run `cargo test --locked -p zakuro --lib pc_pages` to draw every page at 800 × 360 and check that opening it leaves preferences unchanged.

## Extending Solo Pause → Options

For an existing desktop slider, move its catalogue entry from Desktop to Behavior, Aim or Camera and give it a short title. Keep the saved field and desktop group. For example, Idol View Orbit lives on Camera and still belongs to Idols on the desktop. The slider uses the same range, step and preference in both places.

For a new page, edit [pause_settings.rs](../crates/zakuro-core/src/aim_mouse/pause_settings.rs). Declare its Rows in `pages!` and link it from exactly one parent with `row("Title", Action::Open(Page::Name), Icon::Gear, "Describe what opens.")`. The order of the parent Rows sets the return Cursor. Give each custom Row a short Hint strip description and an icon that represents its action. The page list supplies the text atlas and every `Action::Step` supplies a value slot. New setting behavior still needs a frontend handler or a catalogue entry. Keep each stepped key unique.

### Choosing a Row

The [shared menu module](../crates/zakuro-core/src/aim_mouse/native_menu.rs) defines the following actions. Solo Pause supplies the page and command types. For ordinary settings, use the catalogue first so the desktop and native Controls stay in sync.

| Control | Example action | Where to put new behavior |
| --- | --- | --- |
| Button | `Action::Button(Command::Mods)` | Add a command and handle it in the frontend’s `PauseCommand` match. Both activation hooks queue it through `Command::run`. |
| Toggle | `Action::Toggle("mute")` | Use an existing setting key or register it in the shared toggle catalogue. |
| Slider or choice | `Action::Step("frame_rate")` | Supply the range or choices and update effect in the catalogue or `row_settings.rs`. |
| Binding | `Action::Bind("attack")` | Use the binding catalogue to specify the device and saved action. |
| Submenu | `Action::Open(Page::Camera)` | Define the child in `pages!`. |
| Existing game page | `Action::NativePage(VOLUME)` | Keep the destination and return behavior in the Screen adapter. |

### Reusing scrolling on another Screen

Create `List::new(row_count, visible_slots)` with at least one slot. Keep the offset, fractional wheel motion and drag state on the Screen. Call `reveal` when the selection changes. Use the same zero-based `window` for drawing and hit testing, including after the list shrinks. Pass the drawn thumb and track to `drag`. Clear the grab on release. Keep fixed Controls such as Back outside the scrolling Rows. Solo Pause uses six slots and More Controls uses four.

Run the checks below and try opening the page, changing values and going Back with both mouse and controller. The atlas tests check the space shared during page transitions.

```sh
cargo test --locked -p zakuro-core -p zakuro --lib -- native_menu pause_settings row_settings settings_registry menu_top generated_rows
```

## Adding host settings

Edit `host_fields!` in [settings.rs](../crates/zakuro/src/settings.rs). Each group lists general controls before and after a block of per-game fields. The block generates the general editor, override editor and application of overrides. Add the typed storage and default separately. Register simple toggles and choices in [menus/host.rs](../crates/zakuro/src/menus/host.rs). Use a custom editor for dynamic choices or related changes such as switching screen layouts. File selection, voice pack management, input capture, calibration and update actions stay with the window.

## Generating RecompLauncher settings

The entire settings array in `recomplauncher.json` is generated. [Launcher host entries](../crates/zakuro/src/menus/launcher.json) describe the host subset, compound writes and command-line switches. The generator adds the HUD, camera and controls from their catalogues. Run these commands from `kiu/` after changing definitions.

```sh
cargo test --locked -p zakuro --lib regenerate_launcher_settings -- --ignored
cargo test --locked -p zakuro -p zakuro-core --lib -- settings_registry settings_schema settings::tests preferences row_settings pause_settings generated_rows hud_display mods:: mod_import menus::tests menus::host bindings
```

The [shared schema](../crates/zakuro-core/src/settings_schema.rs) and [frontend registry](../crates/zakuro/src/settings_registry.rs) provide the HUD and Mod widgets. Mod authors only need the manifest described above. Mods cannot supply Rust callbacks or change the native atlas.
