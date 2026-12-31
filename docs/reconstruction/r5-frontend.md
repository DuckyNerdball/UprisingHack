# R5: the native renderer in the port

The port can show the native renderer's pictures in its own window. This is a developer preview and is off by default. The [open R5 checks](../RECONSTRUCTION_ROADMAP.md#r5-acceptance-log) still stand.

## Turn it on

1. Turn on **Developer tools** in the Settings Window.
2. Open the Debug window with F7 during a battle.
3. Tick **Native renderer**. The setting is `native_preview` in `settings.toml`.

The Debug window names what each screen shows, and why it is not the native picture.

## What it does

- `kiu/crates/kiu-live` is the probe that `kiutrace` had. The port and `kiutrace` share it. `kiutrace` depends on the port, so the port could not depend on `kiutrace`.
- `crates/zakuro/src/native_preview.rs` runs the probe, holds the last native picture of each screen and picks the route.
- `UnlitRenderer::on_device` draws on the port's own Vulkan device and queue. `draw_for_shaders` leaves a picture where the presenter samples it. No picture goes through the CPU.
- Layouts, filters, menus and touch are the presenter's, as before.

## When the emulator's picture shows

The emulator leaves the top screen's 3D out while that has a native picture, and draws all else. A screen shows its picture when:

- the adapter refuses the frame, or a resource is missing;
- the scene changed;
- no native picture came for a tenth of a second of the game's time.

## Native only

**Native only** in the Debug window (`native_only`) stops the emulated drawing of the screens. It is on unless the player turned it off, but does nothing without the native renderer, which is off by default. `KIU_NATIVE_ONLY=0` or `1` overrides it for one launch. `Gpu::set_undrawn` still walks the command lists, since the probe reads their registers, and does the fills and the copies that are not for the display. It also still draws into pictures of their own, such as the image with a menu's words: the game draws those once and uses them for as long as the menu is open. What is made from a screen's picture is left out with it. The game gets its interrupts as before.

- **It starts** once shaders are made and both screens have a native picture. Until then the emulator draws, also after a state is loaded or a setting needs new shaders.
- **A refused picture** leaves the last one up. The log says for how many frames and why. After half a second of the game's time the emulator draws again, until both screens are native.
- **No emulated picture is missed.** `kiutrace` with `KIU_NATIVE_ONLY=1` drew 22,886 pictures of all 25 chapters and 2,968 of 36 menus the same to the bit as with the emulator drawing. In Land Battle the game shrinks its picture to 8 by 8 pixels in main memory, but the emulator never wrote that back where the game could read it.
- **What was refused** there and no longer is:

| Reason | Where | Cause and fix |
| --- | --- | --- |
| `Index(0)`, `NotFinite`, `Bone(0)` | 41 top pictures of the chapters, as models load | The game records a new model's draws while the copies of its buffers to VRAM still wait for the GPU. The probe read the mesh then. It now reads a new mesh again when the GPU gets the list (`Resources::settle`) |
| `a depth test` (bottom), `a draw without an owner` (top) | The first picture of each screen after a start | The game recorded the models in it before the probe watched, so nobody knows them. The first frame's pictures may now be missing without counting as refused (`Live::first_done`), and the next ones are complete |
| `a mesh reads a lost texture` | Every picture of File Select's top screen and of Profile | The first or last page of the texture also has a depth buffer that the host GPU holds, and `plain_page` refused all of that page. It now stops at the held bytes only |
| `an overlay reads a lost texture` | File Select and the main menu, up to 25 seconds at a time | `sync_gpu` had written back what the host GPU held of an old depth buffer, but the read guards on that memory stayed until the CPU read there. It lifts them now (`Memory::came_down`) |
| `a draw without an owner` (top) | The main menu and what follows it, up to 6 seconds at a time | Where no 3D is drawn, a draw that reads an image the GPU made was refused, for as long as anything had ever been drawn at that address. Captions are such images. Only one made from a scene or a screen is refused now (`Resources::is_of_scene`) |
| `unreadable shadows` | Idols, Music Gallery, Practice Range and the main menu, up to 4 seconds at a time | Shadows under some Idols are longer than wide, and only round ones were read ([r4-effects](r4-effects.md#round-shadows)) |
| `ConflictingDuplicateSubmission` | Menus, 1 to 3 pictures at a time | A model drawn at two places in a tick was taken for one object. It is two now ([r3-identity](r3-identity.md)) |
| `Unknown` register `144`, then `another projection` | The Idols menu's AR viewer | Its light has no direction at first, and gives its ambient only. Its camera picture has a projection that moves and scales it, which is applied now |

  The 22,886 pictures drawn before are the same to the bit. Six of the new ones were held against the emulator's of the same moment: 0 to 1.8 of 255 apart on average.

- **What is still refused**: the bottom screen for 0.2 to 0.4 seconds as a battle loads (`an effect without a scene`). It is black then, and the last picture is black too or on its way out.
- **Not reproduced**: a player's log had `a texture without coordinates` for 7 seconds before a battle. Letters are the only draws without coordinates, and they were only known under a screen's own projection. They are read under any that moves or scales them now, and the reason says more if that was not it.
- **Speed**: emulating took 1 to 2 ms less a frame in slots 6 and 8, and showing about as much longer, in single runs beside another program. The frame rate did not change.

The whole preview is off for another version than USA, in multiplayer, with Stereo 3D, with pictures drawn in between, and when the window and the 3D do not share a Vulkan device. An error of the device ends the preview until it is turned on again.

When the preview is off, there is no observer attached to the compiled callbacks. Older libraries can still require interpreter marks. Turning the preview off releases those marks.

## Checked

In the port, in a hidden window, at 60 Hz on an RX 6600, from Chapter 1 states:

- Native and emulator pictures of the same moment were compared by eye: Air, Land and the boss, at 5:3 and 21:9, on one screen and on two. Two differences were seen: the color of Air's river, and pale reflections in windows of Land's town (slot 6). Both were the emulator's, which read a cube map as a flat texture. It reads them right now, and both are gone (see [r4-lighting](r4-lighting.md#the-emulator-and-cube-maps)).
- 7,200 frames in three runs of 40 to 50 seconds showed native pictures on both screens, except for 5 frames of the top one: the first of each run, and 2 that the adapter refused.
- Another 2,300 frames from `transitiona` changed scene once. Both screens showed the emulator's picture for 2 frames, and native ones again after it.
- The preview was turned off and on, a state was saved and loaded, the layout changed, and Stereo 3D turned on and off while it ran.

| Emulating a frame | Off | On |
| --- | --- | --- |
| Air, slot 3 | 2.1 to 3.5 ms | 5.5 to 7.7 ms |
| Land, slot 6 | 4.4 to 5.6 ms | 7.9 to 9.3 ms |

Drawing took the CPU another 0.4 ms (median). After turning it off, emulating took 2.2 to 2.5 ms in Air again. The GPU draws both pictures. That extra time was not measured.

## Not checked

- A whole chapter, the change from Air to Land, and Chapter Results in the port. The preview does use `Live::observe_stage`, which looks for them.
- Rates over 60 Hz, where 3 ms more a frame matters more. Windows, and other GPUs.
- The resolution changed while the preview runs.
- The barriers between the renderer and the presenter by a tool. Vulkan validation found no error that is new with the preview on. Its synchronization checks did not notice a barrier that was wrong on purpose, so they say nothing here.

`kiutrace` draws the same as before the probe moved: 1,195 pictures from slots 3, 6 and 8 have the same digests.

## Measuring the frontend

Set `KIU_PREVIEW_TIMING=1` for one launch with the native preview enabled. The release log then includes `zakuro::preview` next to the FPS samples. The counters are off by default. Pair each row with the FPS line that follows it and weight times by the row's frame count.

- `game` includes the emulator, the probe's per-step dispatch and time outside the named probe stages. It can include waits. It is not a measure of simulation alone.
- `sites`, `models`, `materials`, `lists`, `sync`, `textures` and `adapter` are exclusive CPU wall times from the shared probe stopwatch. The sync counter measures explicit GPU synchronization requested by the probe.
- `fence` and `upload` describe the native renderer during presentation. These are CPU measurements and exclude waits elsewhere on the shared device. Do not add them to the FPS line's showing time.
- Each screen reports counts of newly drawn native pictures, cached native pictures and requests that returned no native picture. A hidden screen receives no requests. Fatal renderer errors are logged separately. These counters measure route selection before the host presents the image.

### Host timing

Set `KIU_HOST_TIMING=1` for one launch to add `zakuro::host` rows with or without the preview. This enables the core's existing host timers. Use separate runs for timing and throughput because these timers also read the clock around individual interpreter steps. The row reports average CPU wall milliseconds per emulation call for compiled execution, interpretation, hooks, audio, end-of-frame work, system calls and GPU command processing. The spans overlap. For example, compiled execution can call hooks and GPU commands can run inside system calls. Compare each column independently. GPU command time includes host waits and does not measure device execution directly.
