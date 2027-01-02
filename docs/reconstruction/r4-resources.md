# R4 input — meshes, materials and textures

**Answer.** Every mesh drawn in the Chapter 1 captures can now be read into owned data: vertices with their layout and scales, triangle indices, bone palettes, material state and textures. Decoded again from the exported files, vertices land within 0.0001 px of where the GPU put them.

Checked on 26 December 2026 with the USA build, the interpreter and software rendering, on [player slots](progress.md) 2 to 9. Evidence for addresses is in the [proposed FINDINGS section](r4-resources-findings.md), with [proposed usa.json records](r4-resources-usa.json). Neither has been merged.

## Results

| Check | Air, slot 3 | Land, slot 6 | Air, stick input | Land, camera turning |
| --- | ---: | ---: | ---: | ---: |
| Frames | 30 | 30 | 70 | 60 |
| Mesh draws, all decoded | 1,914 | 2,204 | 4,610 | 4,144 |
| Distinct meshes | 28 | 36 | 29 | 55 |
| Textures | 32 | 53 | 35 | 62 |
| Vertices projected | 44,570 | 41,800 | 107,046 | 59,574 |
| Largest screen error, px | 0.000048 | 0.000071 | 0.000055 | 0.000053 |

Three-frame captures of slots 2, 4, 5, 7, 8 and 9 pass too. Single-bone, rigid and smooth skinning are all covered.

Two checks look at each draw:

1. **The probe, at the draw.** It fetches the draw's indices and vertices again, using only the GPU's registers, and compares every value. It also compares every register bit that the material should have set.
2. **`check_draw_resources.py`, offline.** It decodes the exported files itself. It compares them with the vertex shader's inputs, then with the scales, colors, texture matrices and bone matrices in the uniforms. Last, it moves up to 32 vertices per draw through the bones and camera and compares the shader's output.

In both battles' real logs the offline check refuses swapped palettes between two `EnmMneye00` copies, two swapped indices, and one vertex moved to the next bone. Images on both screens match uninstrumented runs for all eight slots and both input runs.

As a rough visual check, one frame of each battle was drawn from the exported files alone. Terrain, enemies, props and Pit appear in the right places with textures the right way up. It ignored lighting and texture combiners, so it says nothing about final color.

## Geometry

- **One interleaved vertex buffer per shape**, with constants for attributes that do not vary. All 2,260 geometry records in memory dumps of five checkpoints follow this, counting files loaded in more than one. So do their indices: 8 or 16 bits, one stream of plain triangles per submesh.
- **Two places.** Some buffers are copied to VRAM and have an address. For the rest the address is 0, and the GPU reads the model file in main memory. A decoder needs both cases.
- **Attribute numbers are shader inputs.** Position 0, normal 1, tangent 2, color 3, texture coordinates 4 to 6, bone index 7, bone weight 8.
- **Scales are applied by the shader.** Stored numbers are raw. Normals are bytes times 1/127, weights bytes times 0.01.
- **Position offset.** Each shape has one, added after scaling.
- **Palettes.** A bone index is a slot in its submesh's own bone list, not a skeleton index. A submesh with no bones follows the model's matrix.
- **Shapes stayed constant** in every capture. Upload each once per resource generation.

The game's vertex shader also moves any vertex within 0.1% of the bottom screen edge onto that edge. A native shader that omits this differs by at most 0.12 px there.

## Materials

A material has a pointer for each group of state, such as raster, textures or combiners. Each points to the model file's record or to that instance's own copy. Animated materials have copies.

- **State carries over between materials.** Each group has a content hash, and the game skips a group whose hash equals the last one sent. This is finer than R3A's rule about repeated materials. About 80% of mesh draws rely on something an earlier material set. Read a material from its record, never from one draw's commands.
- **Materials animate.** Texture matrices, colors and combiner constants changed during these captures. Read them each tick, after the element's commands are written, because the game updates texture matrices while writing them.
- **The pass can override color writes.** See the depth-only pass in [draw ownership](r3-ownership.md).

`kiu_engine::material::Material` has typed culling, depth, alpha test, blending, stencil, three texture units and six combiner stages. The scene's lights and fog are separate from the material.

## Using it for R4

`kiu_engine::mesh::Mesh` refuses bad strides, out-of-range indices and bones, partial triangles and non-finite values when it is built. Neither module has guest addresses, except that `Texture::address` is a key for the adapter to replace.

For a first unlit draw:

1. Upload `vertices()` unchanged. Map I8, U8, I16 and F32 to scaled vertex formats, or convert.
2. Multiply by each attribute's scale, then add `offset()` to the position.
3. Transform by the palette matrices, blended by weight for smooth skinning. These are world matrices.
4. Use R2's source view and projection. Clip Z runs from −W to 0, and the picture is rotated a quarter turn for the LCD.
5. Sample the unit `Material::picture` names, with coordinates transformed by the material's matrix. Front faces are counter-clockwise.

Exported texture rows run bottom to top, matching the coordinates.

## Scene resources

`kiu_engine::convert` makes the scene's types from these:

| Call | Result |
| --- | --- |
| `Mesh::geometry(key, submesh, uv)` | A `MeshGeometry` for one submesh, with only the vertices it uses. `uv` picks the texture coordinate set that becomes `uv0`. |
| `Material::picture(coordinates)` | The texture unit with the color picture, and the coordinate set it uses |
| `Material::resource(key, diffuse, coordinates, texture)` | A `MaterialResource` with its texture matrices. Set `vertex_color` for the game's rule. |

- **Texture matrix.** `MaterialResource::texture_matrix` is two rows of three, multiplied by (u, v, 1). `transform_uv` applies it.
- **The picture is not always texture 0.** Of the 147 materials captured, 9 have a reflection or cube map there and the picture in unit 1. Six use the mesh's second or third coordinate set. Pass the same set to `geometry`, and give a submesh one key for each set it is drawn with.
- **Skinned draws** use the palette in place of `transform`. `push_draw` now bounds them by the box around all their bones. Before, it moved bone-space positions by the model's matrix.
- **Color writes are the draw's.** Slot 2 draws one material twice in a tick, first with color writes off. Mark that draw `DepthOnly` and leave the material alone.

`replay_scene` runs whole captures through the resource store. The checker then holds its positions and texture coordinates against the GPU.

| Check | Result |
| --- | --- |
| Draws replayed, slots 2 to 9 and both input runs | 13,886, all equal |
| Largest screen error | 0.033 px |
| Texture coordinates against the shader's output, slots 3, 4, 6 and 8 | 602 draws equal |
| Most materials replaced in one tick | 14 |

The error is larger than in the table above because the replay adds up world positions in 32-bit floats, 38,000 units from the origin. The game subtracts the camera's place from each matrix first. The renderer should too.

The shader's texture coordinates came from a local trace line in `zakuro-gpu` that is not part of this change. Without it the checker compares with the material's matrix instead.

`kiu-renderer` draws these snapshots with the bones' matrices. At tick 28, the last one before the reference picture, outlines in both battles fit the game's best with no shift, among all shifts up to 4 pixels. That holds for the whole screen, for Pit alone and for the enemies. Compare that tick, not tick 0, since the reference is taken after the capture.

**Still approximate or missing:**

- Blending, depth, alpha test, wrap modes, texture units and combiners now carry over exactly. `AlphaMode` stays only as a summary of them.
- A mesh may lack a set of texture coordinates that its material reads. The game sends zeros for it, in all 2,064 cases looked at, so the texture shows one color.
- The renderer makes smaller sizes for a texture that has only one, if it minifies smoothly, as the emulator does on the GPU (`mips.rs`). The console has none, so fine patterns far away flicker there.
- The stencil carries over too. The game's materials do not set which of its bits may change, so `MeshDraw::stencil` comes from the registers at the draw. A material that differs between two draws of a picture, as in menus, is kept once for each. Captures have only the material's part, so `render_capture` marks nothing.
- Lighting, normal maps and vertex color follow the game. See [r4-lighting.md](r4-lighting.md). A draw without an environment still falls back to its picture times vertex color.
- Cube, reflection and projected textures are sampled. If one is missing, its unit stays on with no `texture`. An unlit blended draw whose color reads one is left out and counted in `draws_skipped`, as with `stg_a01m05_01 lambert1`. When only the alpha needs one, the draw counts as opaque: Air's water (`a01m02_mizu00_m`) and the sack of `EnmCario00` are both too solid.
- Border wrap reads the nearest to the unit's own border color of white, black and transparent black. None of the 147 materials uses it, but the port's own layout of the Idols menu does, with white.
- No `ResourceFingerprint` is set. The probe's keys are 64-bit content hashes, not the 32-byte digest it wants.

`replay_scene` now needs a `resources` log and its folder. The older `owners3.log` and `owners6.log` commands no longer work with it. Use the ones [below](#reproduce).

## Files and events

`resources <frames> <dir>` in kiutrace does what `owners` does and adds lines that start with `resource `. Files go in `<dir>`, under the output folder. This is a local format, version 0. **Exports contain game assets. Keep them private.**

| Event | Contents |
| --- | --- |
| `mesh` | Key, asset, layout, constants, offset and submeshes. `<key>.mesh` holds the vertices, then each submesh's 16-bit indices at `at`. |
| `material` | Key, name, colors, texture matrices, and the register values and bits it sets |
| `texture` | Key, size, format, address, `faces` and `levels`. `<key>.rgba` holds every level, biggest first, for a cube one face after another. |
| `ground`, `effect`, `filter`, `overlay` | A draw of [round shadows, of particles, markers or trails, a pass over the finished picture, or the HUD](r4-effects.md). |
| `table` | Key and the 256 words of a lighting table, or 128 of a fog table |
| `draw` | Follows the matching `owner` line. Mesh and material keys, submesh, palette, [`environment`](r4-lighting.md#using-it), `inherited` registers and `wrong`, which should be empty. |

Keys are content hashes, so equal content has one key in any capture.

## Reproduce

From `kiu/` in a checkout with the private slots, with `rom` set to the local dump:

```sh
d=trace/reconstruction/ch1-playthrough
cargo build --locked --profile iter -p kiutrace
cargo build --locked --profile iter -p kiu-recon --example replay_scene
for slot in 3 6; do (
    printf 'load %s/%s.state\nresources 30 meshes%s\nshot meshes%s\n' "$d" "$slot" "$slot" "$slot" > "$d/meshes$slot.script"
    printf 'load %s/%s.state\nrun 30\nshot bare%s\n' "$d" "$slot" "$slot" > "$d/bare$slot.script"
    env -u KIUTRACE_LIB KIUTRACE_DATA_DIR="$d/meshes$slot-data" ZAKURO_SHADE_AHEAD=0 \
        RUST_LOG=vertex_sample=trace,zakuro_gpu::raster=trace \
        ../target/iter/kiutrace "$rom" "$d/meshes$slot.script" "$d" > "$d/meshes$slot.log" 2>&1
    env -u KIUTRACE_LIB KIUTRACE_DATA_DIR="$d/bare$slot-data" \
        ../target/iter/kiutrace "$rom" "$d/bare$slot.script" "$d" > "$d/bare$slot.log" 2>&1
    case $slot in 3) phase=air;; 6) phase=land;; esac
    ../target/iter/examples/replay_scene $phase "$d/meshes$slot.log" "$d/meshes$slot" "$d/scene$slot.jsonl"
    python3 scripts/check_draw_resources.py "$d/meshes$slot.log" "$d/meshes$slot" --scene "$d/scene$slot.jsonl"
    cmp "$d/meshes${slot}_top.ppm" "$d/bare${slot}_top.ppm"
    cmp "$d/meshes${slot}_bottom.ppm" "$d/bare${slot}_bottom.ppm"
) & done; wait
python3 -m unittest scripts/tests/test_check_draw_resources.py
```

A log grows by about 1.1 MB per frame.

## Confidence and open questions

| Claim | Confidence |
| --- | --- |
| Vertex layout, scales, indices, skinning | High. Values equal and positions reproduced. |
| Texture matrices | High. Equal to the shader's output in four slots. |
| Material register state | High. Every bit compared at the draw. |
| Typed material fields | Medium. Unit tested, but no native renderer has used them. |
| Texture address, size and format | High. Compared at the draw. |
| Texture pixels | Medium. Decoded by Zakuro's own code and checked by eye. |
| The snap at the bottom edge | Medium. Inferred from 16 snapped vertices and a constant of 0.9989929, not from the shader's code. |

Not recovered:

- **Textures the game redraws in place.** An address is hashed again only when its material changes.
- Shapes with several index streams or separate vertex buffers are refused, since none was loaded. Vulkan, stereo above slider zero and other chapters are untested.

R3A's one unowned Land draw is the [round shadows](r4-effects.md#round-shadows). It has no mesh to decode.

**Next dependency.** R4 can build its offscreen ash renderer on the scene snapshots that `replay_scene` makes from a capture.

## Added for live drawing

- Slots 12 to 15 of a vertex buffer's layout are padding of 4 to 16 bytes, and hold no attribute.
- `resources` works with recompiled code too: only functions with a site of the probe are interpreted. In slots 3 and 6 the interpreter still gives the same 4,536 events and 168 files as before the reading was split from the printing.
- The host GPU may hold a texture the game copied, such as a subtitle, that memory does not have yet. The probe has it written back before it reads.
