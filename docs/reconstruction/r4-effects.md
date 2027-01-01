# R4: shadows, particles, markers, the picture filter, the lens flare and the HUD

What Chapter 1 draws in its battles besides meshes: round shadows on the ground, particles, target markers, the trails of shots, and passes over the finished picture. Verified on 26 December 2026 with the USA build in all eight Chapter 1 captures.

## Result

Compared with a local emulator build that leaves out only the HUD and reads cube maps ([why](r4-lighting.md#the-emulator-and-cube-maps)), at tick 28:

| Largest channel difference per pixel, of 255 | Air | Land |
| --- | ---: | ---: |
| Median | 4 | 3 |
| 90th percentile | 6 | 5 |
| Pixels within 8 | 97.0% | 96.3% |
| Pixels within 8, without particles, markers and trails | 93.9% | 94.2% |
| Pixels within 8, without shadows and filter either | 8.5% | 8.3% |

Our picture is 2 to 3 steps brighter. The emulator's software renderer cuts each result down to 8 bits where Vulkan rounds to the nearest, and the filter's passes add that up. With the same cut in our shader, both medians are 1, and 98.9% and 98.2% are within 8. The shader cuts since 27 December 2026 (`whole_bytes`), after bloom in Chapter 19 came out 8 to 13 steps too bright without it. The tables here are from before that. Which of the two a 3DS does is not known.

The other six captures were compared by eye and match, except for:

- a gray overlay over a cutscene in slot 9, since [added](#the-hud)
- Pit in slot 2, whom the emulator's software rasterizer hides by mistake ([why](#pits-fade-in))

## Round shadows

`0x0080AD38` draws all of an Eye's shadows with one draw and no model. The draw is between the opaque and the blended meshes. Each vertex is one shadow:

| Offset | Value |
| ---: | --- |
| `00` | Center, relative to the camera, and 1 |
| `10` | The ground's normal, and the distance from the center to the sides across the axis |
| `20` | An axis, and the distance to the sides along it |
| `30` | Color. Its alpha is how dark the shadow is. |

A geometry shader, entry `2C`, makes a quad of each: one side along axis × normal, the other along the ground at a right angle to it. `GroundQuad::corners` does the same and is within 0.00005 units of all 280 corners traced. The texture is a quarter of a disc and is mirrored.

In battle the axis is z and both distances are the same. Under some Idols they are not, as 15 by 12 under Magnus and Gaol and 18 by 20 under Twinbellows, and the axis turns with the Idol. Which distance goes with which side was read from the corners that the game's own shader gives.

The draw uses whatever fog the last mesh left on, as the game does. Air Battle has no shadows.

## Particles, markers and trails

These also reach a geometry shader as points. Register `28A` has the entry point, in hexadecimal here. Uniforms are in decimal.

| Entry | Draws | One point is |
| ---: | --- | --- |
| `114` | Particles, from the lists at `0x008DC470` | A particle |
| `B6` | Target markers, texture `22515300`, and the glow of shots | A sprite |
| `59` | Trails of shots | One side of a piece. Two make a piece. |
| `4B` | Grind rails in Chapter 16, as tubes along a curve | Four make a tube. |

**Particles.** Inputs 0 to 8 are the place, size, angles, color, alpha, the texture part's corner and size, its turn, and a second size. Uniforms 38 to 40 bring the place to the world, relative to the camera. Uniforms 29 to 31 bring directions to the view, 42 is a scale and 41 a pivot in halves of the size. Bools 1 to 4 choose how a particle is turned:

| Bools set | Seen on | In `Facing` |
| --- | --- | --- |
| None | Smoke, sparks, most others | `Camera`: upright on the screen, turned by the third angle |
| 1 and 2 | Wing light, flames | `Axis`: upright along its own y, and turned about it to the camera |
| 1 and 3 | One smoke set in slot 9 | `Plane`: as its three angles say |
| 4 | The end of Magnus's combo | `Plane` made for the camera in use: faces it with its space's y up, turned by the third angle |

The boss's flames are in a space stretched along one axis. `Axis` therefore has the space's three directions and not only a size. The shader asks for bool 3 first, then 2, then 4. Bool 1 only makes the turn that 2 and 3 use, so the probe refuses 2 or 3 without it and nothing else. A particle that faces the camera in a stretched space becomes a `Plane` made for the camera in use, as the shader's instructions 138 to 189 flatten it. One with bool 4 does too, in any space (instructions 119 to 137). On 34 draws of a fight as Magnus, run through the game's shader with each set of bools, the corners of particles that face the camera, level or not, are within 0.03 pixels.

**Markers.** A place, a size, an angle, two opposite corners, a color and a part of the texture. A marker is above its target because both corners are. A turn of 8 or more, 16 too much, makes it a beam from the place to another, as thick as its size and longer by half of that at each end. Seen from its end it is a round sprite at its beginning, with the picture left of the beam's, and in between it is some of both. No capture has a beam. They are in fights, for example after a power, and were found and checked [live](r5-live.md). They are made for the camera in use.

**Trails.** Each side is a cubic Bézier curve: a place and three others relative to it. The second point of a pair has the number of steps. A piece goes on from the one before unless the first point's w is negative. A trail is invisible up to 12 units in front of the camera and whole from 30. Another near plane, or a depth scaled by almost 1, moves that along.

**Tubes.** Four points are a cubic Bézier curve. Each also has the two directions that a ring of corners spans. The first and last have the colors and radii of the ends. The second and third have how many corners the nearer half's rings have, and the texture's place along the tube. The places are not relative to the camera, and each rail's view has its own origin. The fade by distance is in the geometry shader's own uniform 4. `tubes_are_where_the_games_shader_puts_them` runs the game's shader on six tubes and compares every corner, color and texture coordinate, within 0.001. It needs `resident/10.bin` and is skipped without it.

**Check.** The corners were compared with those that the emulated geometry shaders made: 14,364 corners of 2,582 sprites and six draws of a trail in eight captures. The largest difference is 0.37 pixels, on wing light seen almost from its end, and 260 corners are more than 0.05 pixels off. The shader uses a polynomial for sine and cosine. Markers and trails are within 0.001 pixels.

With the 3D slider up, all three shaders also move what is near the camera toward its place in a second view, probably that of the middle between the Eyes. Captures have the slider down, so this is not done.

## Pit's fade-in

At the start of the flight Pit is see-through. The game draws him twice: his depth only, then his colors where the depth is less or equal.

- **The emulator's software rasterizer drops most of the second draw.** It stores a depth cut down to the buffer's 24 bits and compares the next one before cutting it. The same depth is then often greater than itself. The probe uses this rasterizer, so the reference pictures lack Pit. The GPU backend compares equal precisions and passes the same test.
- With the comparison done in the buffer's steps, the emulator shows Pit as the renderer draws him. No other capture's picture changes, but for 52 pixels in slot 3. The fix and its test are in `crates/zakuro-gpu/src/raster.rs`.
- **The renderer had a mistake too.** A `DepthOnly` draw always wrote depth. The blades of Pit's bow do not write theirs, so only the nearest of their layers was drawn. The material now decides.

## The picture filter

After both Eyes' scenes, one command list draws a series of quads over whole pictures. Each reads one picture and draws another through the combiners:

1. The Eye's picture is drawn over itself with other saturation and contrast. The strengths differ between captures.
2. Its bright parts go to a picture of 256 by 128, which is made smaller twice, to 64 by 32.
3. That is blurred along one axis, then the other. Each takes two passes of three texels.
4. The blurred copy is added to the Eye's picture, times a color. In Land, a glow from an ordinary texture is added in the same pass, and its color changes from tick to tick.

Land Battle also shrinks one Eye's picture to 8 by 8 pixels in main memory. Nothing on the GPU reads that. The game may use it to set the strengths, which was not followed.

`PictureFilter::new` checks the passes and leaves out those that the Eye's picture does not depend on. The pictures are on their side in the game's textures; `upright` turns the coordinates.

## The lens flare

After the filter, a geometry shader at entry `5` adds five sprites to the picture. Each has a place on the screen, a size in pixels and a quarter of a texture. There is no depth test.

- They are on a line from the sun through the middle of the screen, at 1, 0.6, 0.1, -1.2 and -1.4 of the sun's distance from it. The factors are the same in every capture. That the last is at the sun is inferred from them and from its size.
- The strength is the alpha of a combiner constant: 0.2 in slot 4 and 0.09 in slot 8. In slots 5 and 7 it is 0, so nothing is seen.
- `LensFlare` has the sun's direction, so the flare also follows an `InspectionCamera`. The direction is worked out from the sprites and the camera. It drifts by a few degrees from tick to tick in slots 4 and 8, for a reason not looked into. How the game sets it and the strength is not known.
- **Check.** All 720 corners are within 0.17 pixels of the emulated shader's. Where our combiners' results are cut down to 8 bits as the emulator does, the pixels within 4 of 255 go from 45.4% to 83.8% in slot 4 and from 60.0% to 78.3% in slot 8, HUD included. Without the cutting, slot 8 has fewer pixels within 8 than before, 82.5% from 87.6%: the picture is a little too bright from rounding, which the missing flare had hidden.

## The HUD

After the filter and the flare, the game draws quads flat over the picture: the health bar, the score, subtitles, and the gray wash over slot 9's cutscene. These are indexed draws without a geometry shader. An `OverlayBatch` is one such draw.

- Corners are in pixels of a 400 by 240 screen, from the upper left. The vertex shader (entry `0`) only applies a fixed projection. Colors are bytes, and the uvs are used as they are. Four corners make the triangles 0 1 2 and 1 3 2.
- The wash has no colors in its vertices. It is white there, and its material makes the gray. The start of Chapter 6 has a picture without colors, whose uvs are then the second input and not the third.
- Each batch has its own texture and material. There is no depth test, and batches are drawn in order. The game writes subtitles into one texture in place, so the event names the image and not only its address.
- The game composes words into an image and shows parts of it. The live renderer follows those draws and does them again at the size of its picture. [ui-rendering.md](ui-rendering.md) explains it. Dialogue composed before it watched is drawn anew from the active line with the host's font.
- The two Eyes have their own corners. The probe describes both.
- A draw may be clipped to a part of the screen (registers `065` to `067`) and may write only some of the color channels (`107`). Both are in the batch. Captures from before 27 December 2026 lack the clip.
- The probe refuses other projections, several texture units and triangles that are not quads. None of the captures has them.
- **Check.** All 200 batches of each capture's first ticks have the places, uvs and colors that the emulated shader gives them, within 0.0000001. This looks at the first quad of each batch.

Against the emulator with nothing left out:

| Slot | within 8 of 255 | within 4 | within 8, both cut to 8 bits | within 4, both cut |
| --- | ---: | ---: | ---: | ---: |
| 2 | 65.0% | 12.7% | 98.3% | 70.3% |
| 3 (Air) | 95.5% | 61.4% | 96.9% | 93.8% |
| 4 | 88.3% | 41.1% | 94.7% | 87.8% |
| 5 | 97.8% | 91.8% | 98.0% | 97.3% |
| 6 (Land) | 96.6% | 87.6% | 98.2% | 94.9% |
| 7 | 99.6% | 97.6% | 99.6% | 99.1% |
| 8 | 86.7% | 51.4% | 96.2% | 82.4% |
| 9 | 99.1% | 94.9% | 99.2% | 98.2% |

- Slot 9 was at 0.4% without the wash.
- Slots 2, 4 and 8 are low mostly from rounding: the emulator cuts each combiner result down to 8 bits. The last two columns are from a trial build of ours that does the same.
- **Subtitles are sharper than the emulator's.** Its software rasterizer moves the corners of 2D draws to whole pixels, which stretches the text by up to half a pixel and blurs it. In slots 2, 3, 4, 5 and 8, every well covered text pixel of the emulator fits rounded corners, and every one of ours fits the exact corners. Which of the two the console does was not tested.

## The bottom screen

In battles the game draws all of it in one command list, after the one with the HUD: 15 to 18 flat draws, and no models. [Menus](#menus) have models there too. The flat draws are `OverlayBatch`es as above, in pixels of 320 by 240, and make a scene of their own.

- **Clip.** The powers at the lower left are clipped to their box, as registers `066` and `067` have it: the first and last pixel, turned like the screen.
- **Masks.** The battle results write a shape into the alpha channel only, then blend a picture by the alpha that is there.
- **Fill.** One draw without texture or colors makes the screen black before the letters of a loading screen. The top half of loading screens begins with the same fill, for each Eye.
- **Letters.** Loading screens use another shader for text, on both screens. Its vertices only have the letter's number and the corner's. The rest is in uniforms, read from the last component to the first: 0 and 1 are the projection, 32 and 33 move the text, and 6 on has one for each of up to 16 letters. That one names three places: where its four corners' colors start, counted from 32, and which numbers from 64 on have the edges of its image and its place. The edges are left, top, right and bottom, and the place is width, height, x and y. The height is negative. Letters use only the full size of their texture, since smaller ones blur them.
- **Refused.** Flat draws with a depth test or several texture units, and draws that read a finished picture.

The comparison is in [R5](r5-live.md#result).

## Menus

Menus draw models on both screens with the same code as battles, so their owners are known the same way.

- **Eyes.** A menu's models do not say which Eye they are for. Those on the top screen count as the left one's.
- **Order.** Words come between models, and some backdrops are flat and come before them. `OverlayBatch::after` says how many of the Eye's draws come first.
- **End.** A menu has many lists a frame, and may go back to the top screen after the bottom one, as for a dialog. Lists of a frame are at most 54,000 cycles of the CPU apart, and frames 3 million or more. A gap of 500,000 ends a menu's pictures.
- **Parts.** In its own layout the port draws each part of a menu with a viewport and a scissor of its own. `DrawCamera` has the projection moved to that part, and the only part of the picture that may change. The size of the picture tells which screen a draw is for, not the viewport's.
- **Bottom words on top.** Words made for the bottom screen keep its projection when the port draws them on the top one, and are scaled from it.
- **No texture.** A unit may be on without a texture. It reads as transparent.

## Using it

- `SceneSnapshotBuilder::push_effect` puts an `Effect` after the Eye's draws so far: `GroundQuad`s, `Sprite`s or `Strip`s. `Effect::quads` makes the corners for the camera in use, so sprites also face an `InspectionCamera`.
- `SceneSnapshotBuilder::set_filter` sets an Eye's filter. It also applies to an `InspectionCamera`.
- `SceneSnapshotBuilder::set_flare` sets the `LensFlare` added after the filter, with or without one.
- `SceneSnapshotBuilder::push_overlay` adds an `OverlayBatch` over everything else. It stays on the screen with an `InspectionCamera` too. One whose texture is missing is left out.
- The renderer makes work images when a filter first needs them. `RenderedFrame::filter_passes` counts the passes drawn. One whose texture is missing is left out.
- The `resources` probe writes a `ground`, `effect`, `filter` or `overlay` event for each such draw, with the registers that make its material. `examples/capture/effects.rs` reads them. Older captures have none and still load.

## Not done

- **The HUD's logic.** The game still positions and times each batch, and decides where each letter goes. Only the draws that compose words are known, not the code behind them.
- **Particle simulation.** Particles are taken as the game has them each frame. How it moves them was not looked at.
- **Larger pictures.** Work images keep the game's sizes. At more than 400 by 240 the first shrink would skip pixels and may shimmer.
- **Fades** of the whole screen by scripts. No capture has one, so it is not known if they are overlays like slot 9's wash.
- Vulkan's validation layer is not installed here, so the image barriers were not checked by it.
