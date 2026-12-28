# R5: live data from the running game

`kiu-renderer` draws both screens of Chapter 1's battles in a window while the game runs, with sound. Meshes, materials, light, effects, HUD and the bottom screen come from the game's memory in the same process, with no capture files between. It is part of `kiutrace` only: the port does not use it, and nothing in shipped builds changes.

## Playing

From `kiu/`, with a save state made in a battle:

```sh
scripts/play_live.sh PATH/TO/battle.state
```

The battle controls are the port's defaults, for keyboard, mouse and controller. Settings made in the port are not read.

| Action | Keyboard and mouse | Controller |
| --- | --- | --- |
| Aim | Click the top screen, then move the mouse | Right stick, or its gyro while the left trigger is held |
| Move, slowly | W A S D, left Shift | Left stick |
| Attack | Left button, Space | Right trigger |
| Use a power | Right button, E | Right shoulder, D-pad down |
| Choose a power | Wheel, left and right | D-pad left and right |
| Dodge | Left Ctrl | Bottom face button |
| Vehicle: ability, exit | F, G | Left and right stick pressed |
| Change view, pause | V, Enter | Top face button, Start |
| Touch | Click or drag on the bottom screen while the mouse is free | |

Escape lets the mouse go, and again closes the window. Tab changes the view, B the place of the bottom screen, and M turns the sound off and on. `KIUTRACE_VOLUME` is the volume, from 0 to 1. The controller only counts while the window is in front.

The window's pictures are not read back, since that makes each wait for the GPU. In a script of your own, `play` with a name instead of `-` does read them all back, to write the last to `<name>.ppm`.

The script takes a view and a place too: `play_live.sh STATE auto right`. Places are `below`, `right`, `corner` and `hidden`.

`auto` shows the native picture, and the emulator's when there was no native one for 6 refreshes, as may be in menus. Each screen falls back on its own. `native` never falls back, and `game` is always the emulator's.

The game runs in a data folder of its own under `kiu/trace/`, so saves and settings of the port are not touched.

## How it works

- **`kiutrace`** has all the guest access. The probe of [draw ownership](r3-ownership.md) follows models to their draws, and reads what a list needs when the game gives it to the GPU. It changes nothing the game can see.
- **`kiu-adapter`** turns typed events of the probe into scenes. The examples that read captures use it too, so both paths make the same scene.
- **`kiu-engine` and `kiu-renderer`** see only owned data, without guest addresses.
- **Recompiled code** calls the preview at its 32 observation sites. The runtime falls back to interpreting the containing functions only where an older library lacks a callback. Ordinary CPU fallback for changed or unsupported code remains enabled.
- **A picture is done** when the list for the bottom screen ends, which is a game frame's last in battles. It is then shown at once. [A menu's](r4-effects.md#menus) is done when no list follows for a while.
- **A top picture without meshes**, as on loading screens, begins with a fill of the whole screen that hides what was there. Flat draws without a scene and without such a fill are left alone: they may be over a picture that the feed does not know. The left Eye's comes first. It ends with the frame, not with its command list: the opening movie is one such quad, and a later list draws the Skip icon's model over it.
- **What cannot be drawn** makes the adapter drop that picture and say why. The next one starts afresh.
- **The bottom screen** is a scene of its own, in battles with nothing but flat draws ([layout](r4-effects.md#the-bottom-screen)). `UnlitRenderer::draw_beside` draws it to images of its own, as large as its place in the window. If something in it cannot be drawn, that screen alone shows the emulator's picture, with `show_beside`.
- **Sound, controllers and bindings** are the port's own code: `zakuro::audio`, `gamepad`, `gyro`, `input` and `bindings`, which `kiutrace` now depends on. For that they became public, and its stick aim a function that both call.
- **What was not used for 240 pictures** is dropped, and its GPU memory given back after the last frame that used it.

## Result

| Check | Result |
| --- | --- |
| Live against the captures' path, 8 states, 8 refreshes each | 64 of 64 pictures the same, byte for byte |
| 900 refreshes from each state without input | Slots 2, 3 and 5 to 9: all 598 pictures drawn. Slot 4: 3 left out as the battle ends and a loading screen starts |
| Slots 3, 6 and 9 with moving, shooting, dodging and powers, 756 refreshes each | None left out |
| Sound over 150 refreshes, muted | 2.51 s, as long as the refreshes last, and none of it silence |
| The bottom screen against the emulator's, 10 states with 60 refreshes each, three of them also with 250 or 400 | None left out. In the last picture 99.0% to 100% of pixels are within 8 of 255. The rest are lines one pixel wide and the edges of rays |
| The bottom screen in the window, in three of its four places, with a loading screen and battle results | Drawn natively, and looks as the emulator's |
| The top half of a loading screen against the emulator's, 60 pictures | None left out. In the last one 99.8% of pixels are within 8 of 255 |
| From battle through loading into the landing, slot 4 and `transitiona`, 260 to 860 refreshes | Drawn natively, but for 2 pictures at the landing, which have a mesh with an index past its vertices |
| The loading screen in the window, `native` view, 100 refreshes | 67 of 67 pictures of each screen |
| Pictures of 9 states in battle before and after loading screens were added | 369 of 369 the same, byte for byte |
| 35 menus on both screens, in the 3DS layout and in the port's own, against Zakuro's GPU renderer | All drawn natively. 97.9% to 100% of pixels are within 8 of 255. The rest are the edges of words |
| The pause menu, slot 3 | Drawn natively. 99.7% of the bottom screen is within 8 of 255 of the software renderer's. Zakuro's GPU renderer lacks a shade that is blended by reverse subtraction on the Options bar, and gives 94.5% |
| A controller made by a test | Moves, aims, attacks and confirms, and does nothing behind another window |
| Against the emulator's screen during a power's beams, slot 6 | 89% to 95% of pixels within 8 of 255, as without beams |

Low shares against the emulator elsewhere have two causes that are not faults of the picture. One frame off gives about 50% in a fast flight, and the right one 93%. And Air's river differed because Zakuro then read cube maps as flat ([lighting](r4-lighting.md)).

**Speed.** On a Radeon RX 6600, the game with the probe took 10.7 ms for each refresh, of 16.7 there are. Without the probe it is 8 to 9 ms. This was measured without a window.

In a window of 1400 by 851, with nothing else on the GPU, 600 refreshes (10.0 s on the console) without input took:

| Slot | Time | Game, median | 95th percentile | Drawing both screens, median |
| --- | ---: | ---: | ---: | ---: |
| 3 | 10.0 s | 10.3 ms | 20.6 ms | 1.4 ms |
| 6 | 10.7 s | 13.0 ms | 27.5 ms | 1.5 ms |
| 8 | 10.3 s | 23.0 ms | 25.4 ms | 1.2 ms |

The native bottom screen adds about 1 ms, since the renderer waits for it before it draws the top one. The time is the game's and the probe's, not the drawing's.

[Frame pacing](r5-pacing.md) has what the parts take. One wait of the probe made most of the late refreshes and is fixed since, so the times above are too high now.

## Not done

- The first 2 pictures of a landing are the emulator's (`Index(0)`). Why was not looked into.
- The sound was not listened to. On a busy computer it runs dry, since the game falls behind.
- The game makes about 40 pictures a second with recompiled code, against 60 with the interpreter. That is the same without the probe, and the reason is not known.
- Only Chapter 1's battles were tried. Other places may use shaders or layouts that the probe refuses, and then show the emulator's picture.
- Touch, mouse and keys were tried in tests and scripts, not by hand in the window. A real controller did steer the game in it.
- Only the left Eye is drawn.

## Reproduce

```sh
cargo test --locked -p kiu-adapter -p kiutrace
```

In a `kiutrace` script, `live <refreshes> [name]` after a `load` draws without a window and writes each picture to `<name>_<tick>.ppm`, those without meshes to `<name>_flat_<refresh>.ppm`, and those of the bottom screen to `<name>_bottom_<refresh>.ppm`, and `shot` writes the emulator's screen. Use `KIUTRACE_LIB` for recompiled code and `KIUTRACE_SCALE=1` for the emulator's GPU renderer.

The probe is in `kiu/crates/kiu-live` now, and the port can show its pictures too: see [r5-frontend](r5-frontend.md).
