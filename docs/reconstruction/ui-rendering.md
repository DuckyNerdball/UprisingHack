# Text and flat pictures in the native renderer

How `kiu-renderer` draws text, portraits, icons, counters and the pages of Scripted Menus, why they looked soft, and what a player's pack can improve. [renderer-pipeline.md](renderer-pipeline.md) has the frame as a whole, [r4-effects.md](r4-effects.md#the-hud) the game's draws.

## Why they looked soft

Flat draws were never the problem of the picture's resolution. Their quads always went straight to the finished picture at its own size, after every effect of the world. What they read was small, for four separate reasons.

| Cause | Whose | Now |
| --- | --- | --- |
| **Words are composed at the console's size.** The game does not draw most text from its font. It draws the letters into an image of 512×128 once, whenever the words change, and shows a part of that image each frame. The feed ignored draws that go to an image of the game's, so all the renderer saw was finished words of 1 texel per console pixel. | Ours | The draws are followed and done again at the picture's size |
| **The art is small.** Portraits, power icons, counters and titles have 1.00 texels per console pixel, in one size only. At 4× each texel covers 16 pixels. | The game's | Read by a better curve. Packs can replace it |
| **Packs were not asked.** The feed looked only for finer sheets of the shared font, so texture packs and Dynamic Input Textures did nothing in the native renderer. | Ours | One lookup for all three |
| **Pages took the world's settings.** Scripted Menus lay pages out from meshes, which were read with the world's anisotropy, LOD bias and antialiased cutouts. | Ours | Kept apart |

Sharper font sheets alone did not help dialogue, because the words had been composed from the small sheets before the renderer saw anything. That is why earlier fixes of the font missed it.

Alpha, blending and color space were not at fault. Flat draws use the game's own blending on an 8-bit picture without conversion, as the PICA200 does. Coordinates keep their fractions, where the emulator's software rasterizer rounds corners to whole pixels.

## From the game to the picture

1. **The probe** (`kiu-live`, `resources.rs`) sees each draw with its registers. `compose::Target::of` tells whether it goes to an image that a texture unit could read. Those draws go to the `Composer` and no others.
2. **The `Composer`** (`kiu-live/src/compose.rs`) keeps the draws of each image in order. A fill drops the steps it hides. A draw that later reads the image gets a `Composition`: what memory had before, and the steps since. Its `id` changes whenever the steps do.
3. **The feed** looks each texture up with `TextureCache::replacement` (`crates/zakuro-gpu`): Dynamic Input Textures first, then packs, then finer sheets of the font. That is the order of the emulator's own draws. Answers are kept until packs or prompts change.
4. **`OverlayBatch::kind`** (`kiu_engine::ui`) says what a batch shows.
5. **The renderer** (`kiu-renderer/src/ui.rs`) decides how to read it. `Wanted` lists the compositions a picture needs and at what size. `Reading` has the source, the filter and the curve for one batch.
6. **Words are composed again** before the scene, only if their `id` or size is new. The images belong to a screen's target and go away after 120 frames without use.
7. **Flat draws are last**, after antialiasing, shadows, reflections, ambient occlusion, the game's filters and post-processing. None of those can reach them.

## Kinds

As with [surfaces](surfaces.md), the engine says what a draw is and how that is known. The renderer has no rules of its own.

| Kind | Known by | Origin | Read |
| --- | --- | --- | --- |
| `Fill` | No texture | Recovered | Nothing to read |
| `Glyphs` | The game's shader for letters | Recovered | Font sheets, smooth between their sizes |
| `Text` | An image the game composed itself | Recovered | Composed again at the picture's size |
| `Backdrop` | One quad over the whole screen | Recovered | Curve |
| `Picture` | One quad that shows a whole texture | Inferred | Curve |
| `Sprite` | Anything else | Inferred | Curve |

`Picture` and `Sprite` are guesses at portraits and icons. They are read alike, so a wrong guess changes nothing.

Not flat draws, and not changed by any of this:

- **Effects in the world**, such as particles, ground marks and the reticle's parts that have a place in it. They take the world's settings.
- **The game's filters**, which keep the sizes of the game's work images.
- **Models in Scripted Menus.** A mesh is part of a page if its projection has no perspective (`ui::is_flat`). Others are figures and rooms, as in the Solo Hub's hall, and take the world's settings.

## Rules

- **Words** are composed at the smallest whole multiple of the console's size that the picture can show, up to 8. Placement, line breaks, spacing, outlines, shadows, fades and colors are the game's own draws. Nothing looks at what the words say, so no language needs rules of its own. Only English was compared.
- **At 1× the game's own image is used.** Battles are the same as before, byte for byte.
- **Art drawn larger** is read by a Catmull-Rom curve in place of a line. Results stay within the four nearest texels, so edges do not ring and a neighbor on the same sheet shows no more than before. Where alpha is coverage (`ui::alpha_is_coverage`), clear texels lend no color to an edge.
- **Not curved:** art at its own size or smaller, art with sizes of its own, and art that the game shows in blocks on purpose.
- **Finer pictures** from a pack or the font are smooth between their sizes and ignore the LOD bias of the game's texture, which was made for one size.
- **The world's settings are never used.** Anisotropy, LOD bias and smoothed cutouts are left out of the sampler's key.

## Limits

- **The art has no more detail.** The curve gives cleaner edges, not new lines. A portrait at 8× is still 1 texel for 64 pixels. Only a pack can change that.
- **Words from before the renderer watched** stay the game's, until it composes them again: a save state loaded with text on screen, or the renderer turned on in the middle of a line. The active dialogue line has a fallback, `Live::narration`.
- **Finer sheets need the same font.** They are made from the port's stand-in for the shared font, if the letters in memory match it. A dumped font, or a save state from a computer with another system font, keeps its letters of 24×24. They are still composed at the picture's size, and look smoother but not sharp.
- **A texture with sizes of its own** is not replaced by a pack.
- **A pack's font sheet still being loaded** when words are composed counts only from the next words on.
- **Antialiasing** changes pixels where two quads of a page meet, as it does for any edge. No pixel inside a letter changes.
- Images of other formats than RGBA8, or with a depth test, are not followed.

## What was tried for text

| Way | Result |
| --- | --- |
| Drawing the active line with the host's font | Sharp, but only for dialogue, and only for text whose memory layout is known. Kept as the fallback |
| **Doing the game's draws again with finer sheets** | Chosen. Covers every composed text, keeps the layout by construction |
| Distance fields | Not worth it now. Sheets have 96×96 pixels for each letter, and subtitles made from them still look sharp at 8×. Fields would round corners, need their own shader and could not show a pack's bitmap letters |
| Sharpening filter | Rejected. It cannot add detail, and draws halos around letters |

## HD fonts and textures

What works now, through the [mod system](../adr/0010-mod-load-order.md):

- **Art.** A texture pack made for the emulator works as it is. Icons and counters share sheets of 256×256, so a sheet is replaced as a whole. Make pictures a power of two larger, 4× or 8×, and with smaller sizes, or they shimmer at low resolutions.
- **Fonts.** A pack can replace a font sheet, and words are then composed from the replacement on every Screen. This follows from the code and was not tried with a real font. Keep each letter where it is in its cell, because its width comes from the game.

What would help next:

1. **Replace a font by a file**, not by sheets. `shared_font.rs` already makes sheets from outlines. Letting a Mod name the font file would need no change here.
2. **Wait for a pack's sheets** before composing, or compose again once they are there.
3. **Portraits first.** They are the largest art on the screen and the softest at 4× and more.
4. **Names for kinds.** If a pack ever needs to say that a texture is a portrait, that belongs in `kiu_engine::ui` as an `Override`, as for surfaces.

## Checks

```sh
cd kiu
KIU_RENDERER_REQUIRE_GPU=1 cargo test --locked -p kiu-renderer ui::
cargo test --locked -p kiu-engine ui::
cargo test --locked -p kiu-live compose::
```

These cover kinds, composition, size, clean edges, blocks left alone, and that the world's settings change the world but no page or overlay. In a `kiutrace` script, `overlays <refreshes> [x,y]` lists what is drawn flat, its kind and its texels per console pixel.

Compared on 28 December 2026, before against after, on an RX 6600:

- At 1×, both screens of a Chapter 18 line and of Chapter 1's boss are identical. Letters in Scripted Menus differ by at most 16 of 255, as their sheets are now smooth between sizes.
- At 4×, every block of 40×40 console pixels without a flat draw is identical, explosions and the reticle included.
- With LOD bias, anisotropy, 8× antialiasing, post-processing, ambient occlusion, or ray-traced shadows and reflections on, the bottom screen in battle is identical. Of 7,477 white pixels in a subtitle, at most 23 change. Those are nearly opaque, and show the world behind them.
- Chapter 18 at 2400×1440: 7.58 ms of GPU time a frame before and 7.78 after, on average.

When `kiutrace` draws both screens with one target, as for saved pictures, it composes words anew for each, which adds about 0.6 ms that the app does not have. Set `KIU_NATIVE_TOP_ONLY=1` to measure.
