# What the game's files ask of the native renderer

`kiu-census` opens every archive of the USA version, rebuilds each material's PICA200 registers and runs the renderer's own decoder over them. It finds what would be refused, and what would be accepted and drawn wrong, without playing. It takes a few seconds.

```sh
cargo run --release -p kiu-census -- kiu/dumps/kiu.cci --csv census.csv
```

Sound, films and the French and Spanish copies are left out. Nothing of the game is written except names and counts.

## Result

1,566 files hold 22,390 materials, 31,135 meshes and 13,286 particle emitters. Copies in several files count each time.

- **Every material uses one vertex shader**, `DefaultShader` program 0, which the renderer already follows.
- **Every texture format, blend mode and vertex layout found is accepted.** No model uses stencil, logic operations, procedural textures or shadow textures.
- **Nothing found in the files is refused any more.** The first count found the gaps below, which the renderer now draws as [r4-lighting.md](r4-lighting.md#the-light-on-a-pixel) explains.

| Was a gap | Count | Where |
| --- | ---: | --- |
| Tables for reflected colors | 53 materials | |
| Table layouts 1, 3 and 5 | 18 materials | |
| Fresnel, ignored without a word | 11 materials | |
| Highlights read by the tangent's cosine | 7 materials | the hair (`HairMT`) in some scenes and dolls, such as `demo/069` and `doll/013` |
| Highlights read by a spotlight's cosine | 1 material | `a0701 seawall02` |
| Bump mode 2 | 1 material | `b0903 cloud_b` |
| Point lights | 21 lights | Chapters 4, 8, 9, 10, 12 and 23, 9 scenes, 2 menus |
| Cube maps with another mapping | 4 materials | `a2203`, `g1601` twice, doll `386` |
| Projection on the second unit | about 9 names | `a0400` and `a0800 ZakiCb`, `g1201 HuyuuAshiba`, some items and dolls |

- **Vertex lighting does nothing.** 122 materials switch it on, but the vertex shader never reads the switch.
- **Shaders.** The game has six geometry shaders, at entries 5, 44, 75, 89, 182 and 276, and the renderer knows all of them. Entry 75, from `resident/10.bin`, draws the grind rails of Chapter 16. See [tubes](r4-effects.md).
- The shader files name their uniforms, such as `HslGCol`, `TexTran` and `IsVertL`. They agree with the rows found by tracing.

## Check

The registers were compared with 767 materials recorded in Chapter 1, slots 2 to 9. All are in the files by name. Addresses, sizes, formats, constants and lighting settings were left out. The rest agree but for what the game changes as it runs:

- the sampler's bit 5 for ETC1 textures, and the texture's kind;
- the last two combiner stages of 24 materials, mostly of characters;
- the depth test of the same, from less to less or equal, and passes without color;
- the blending of two materials.

## Compared with the emulator in every chapter

`kiutrace` can warp to each part of each chapter with `debugwarp`, and `live` draws a picture with the native renderer. 88 parts were sampled five times each, about three seconds apart, with neutral input and the 3D slider down. Each native picture was compared with the emulator's of the same or the next two refreshes, on its GPU renderer at 1×. "Matching" is the share of pixels within 8 of 255 in every channel.

| | Before | With the gaps filled |
| --- | ---: | ---: |
| Samples drawn natively, of 440 | 361 | 435 |
| Parts with all samples drawn, of 88 | 71 | 87 |
| Drawn samples at least 90% matching | 261 | 435 |
| Drawn samples under 80% matching | 37 | 0 |
| Worst drawn sample | 2% | 97% |

The median went from 94% to 100%, and no part got worse. The five samples without a native picture are the last part of Chapter 25, where the emulator's screen is black after the warp too. The largest gains are Chapter 10's Land Battle, from 2-69% to 100%, and Chapter 24's, from 53-67% to 98-100%.

This also found what the files cannot show, because the game sets it as it runs. These gaps are filled too:

- **Two lights on one draw** (`1C2`), in Chapters 5, 9 and 14. They were refused, and now match on 93-99%.
- **The stencil test**, for the cracks into another world in Chapter 21's Air Battle. It was ignored, which drew the other world over this one.
- **Texture coordinates that the mesh lacks**, on a floor in Chapter 9's Land Battle, area 0. They were refused, and are zeros.
- **Highlights between the corners** of a triangle, most visible in Chapters 17 and 24 (see [r4-lighting.md](r4-lighting.md)).
- **Bloom**, too bright by up to 13 steps in Chapter 19. Every draw cuts its color down to 8 bits now, as the emulator does.
- **Smaller sizes of textures that have one**, such as a floor in Chapter 19. The emulator makes them, and now we do.
- **A picture over the screen without colors**, at the start of Chapter 6. It was refused.

Nothing in the samples is refused any more. A refused draw would send the whole picture to the emulator while it is there.

## Not covered

- What code changes or draws by itself: the edits above, the HUD, picture filters, fades, `EZBB` effects and which lights shine on what.
- Whether a file is ever loaded. Some may be left over.
- Most of each chapter. The samples are the first 20 seconds or so of a part, without fighting.
- Scenes and dolls. None of their pictures was compared. Those of 35 menus were, in [R5](r5-live.md#result).
- A real 3DS. The emulator is the only reference.
- Other versions of the game.
