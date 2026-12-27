# R3A — draw ownership

**Answer.** Each observed queued mesh draw can be joined to one model instance, one mesh and one material, after sorting and in both Eyes. The renderer's queue record holds the mesh and model pointers, and the game writes that element's GPU commands into a contiguous range. The address of a draw's trigger command therefore identifies its owner. No proximity, draw order or index count is needed.

Verified on 26 December 2026 with the USA build, the interpreter and software rendering, in Air Battle (slot 3, `b4da7100e1b9`) and Land Battle (slot 6, `6fab68fb9bf9`). See [Chapter 1 draw ownership](../../kiu/analysis/FINDINGS.md#chapter-1-draw-ownership) and the [USA inventory](../../kiu/reconstruction/usa.json).

## From model to GPU

| Step | What happens | What identifies the owner |
| --- | --- | --- |
| Visit | Each model's callback tests a bounding sphere against six planes. A model that fails never enters the scene list. | Model pointer |
| Submit | Each visible mesh of each listed model is pushed on the queue | Mesh and model pointers |
| Sort | 16-byte records are sorted by a 64-bit key | The record moves whole, so the join survives |
| Record | Each element writes matrices, material changes and one draw per submesh | Command range between entry and return |
| Particles | Particle sets are drawn from their own list after the queue | Model pointer and shape index |
| Replay | One saved command list runs twice, once per Eye, at the same addresses | The queued request carries the Eye |

Both Eyes share one recording. An owner found once applies to both.

## Results

| Check | Air | Land |
| --- | ---: | ---: |
| Consecutive ticks, neutral input | 89 | 89 |
| Scene draws with an owner | 8,110 of 8,110 | 7,002 of 7,180 |
| Matrices compared with the GPU | 5,970 | 6,654 |
| Largest relative error | 1.92e-7 | 1.37e-7 |
| Distinct draw orders | 4 | 2 |
| Still meshes | 11 | 16 |
| Moving models | 10 | 8 |
| Moving copies of one mesh (`EnmMneye00`) | 5 | 2 |

A scene draw is any draw in a saved list that contains at least one owned draw. HUD lists are excluded.

- **Static meshes:** `stg_a01m02_01` shapes 3 and 1 in Air, `stg_g01m01_01` shapes 12 and 5 in Land. These are R2's 2928, 891, 3843 and 843 index batches, now identified by owner.
- **Two instances of one CMDL:** the `EnmMneye00` models share an asset and resource draw commands. Each has its own model, mesh, material and matrices.
- **Reordering:** a 59-tick Land run with camera input gave 12 draw orders, and a 69-tick Air run with stick input gave 2. Every check still passed.
- **Disappearance:** in that Land run nine models were culled and drawn again at the same address, with no constructor or destructor call between.
- **Other checkpoints:** slots 2, 4, 5, 7, 8 and 9 pass over five ticks. Slot 5 has only one moving model, so it needs `--moving 1`.

### Why this is more than the probe agreeing with itself

`check_draw_owners.py` compares two separate sources. The probe reads the owner's world matrix from game memory. The GPU trace gives the uniforms that the vertex shader used. For each mesh draw, the owner's matrix plus the camera offset must equal uniform rows 29–31. The per-list draw count, target, vertex count and draw type must also agree. Swapping two `EnmMneye00` owners in either real log is rejected, as is removing one owner.

The instrumented and ordinary runs gave identical images on both screens for all eight player slots, `transitiona` and `results` (five frames), and for both 90-frame runs and both input runs.

## Where one-to-one breaks

- **One mesh, several draws.** Each submesh and index stream has its own draw. `WpnBow11` shape 0 has two. Key draws by submesh too.
- **One mesh, several passes.** The opening flight (slot 2) draws one queue twice in the same view, with color writes off and then on. Key by pass too.
- **Material commands are skipped.** If an element uses the same material instance as the one before it, the game writes no material state. This held for all 5,940 elements sampled, 355 of them skips. A draw's own command range is not its full GPU state. Take the material from the owner, or replay state from the start of the list.
- **Sort keys are not identities.** Opaque keys hold layer, material and depth, near first. Translucent keys put depth first, far to near. They change as the camera moves.
- **Draws with no owner.** One draw per Eye in Land, texture `18142D80`, comes from an immediate drawer that runs after the pass. It has no model or queue record. It draws the [round shadows](r4-effects.md#round-shadows).
- **Particles** have a model and shape but no matrix check, because the GPU sampler does not cover draws with a geometry shader. [r4-effects.md](r4-effects.md) decodes them.

## Lifetime evidence for R3B

| Observation | Consequence |
| --- | --- |
| Air: `EnmMneye00` at `1428FAF8` was destroyed at frame 46. Another with the same asset was built there at frame 423. | Address plus asset is not an instance key. A generation is required. |
| Land: a particle set at `142586F4` was destroyed and another built there within frame 36 | A once-per-frame check of live addresses misses reuse |
| A culled model is absent from the scene, queue and draws but is not destroyed | Absence is not a despawn. Use the destructor. |
| A mesh can be culled while its model stays listed | Track visibility per mesh |
| Slot 4: stage models were destroyed at frames 480–481, as R1 saw the black loading screen | The destructor marks the area change before the stage label does |

Constructors and destructors were found for the three model classes seen in Chapter 1. The probe's `generation` counts observed constructor calls at an address. **It is not a game field.** Zero means the model was built before observation began, so a capture that starts mid-battle cannot tell what came before.

Suggested keys, all valid for one resource generation only:

- Asset mesh: `source`, the resource's own draw commands
- Instance: `model` and `generation`
- Draw: instance, mesh, submesh and pass within the tick, with Eye as an attribute

## Event format

`owners <frames>` in kiutrace prints `owner ` and one JSON object per line. It is a local diagnostic format, version 0.

| Event | Fields beyond `event` and `frame` |
| --- | --- |
| `created`, `destroyed` | `model`, `generation`, `class`, `asset` |
| `culled` | `model`, `generation`, `asset`. The model's callback rejected it. |
| `mesh_culled` | `model`, `generation`, `mesh`, `why`: `hidden` or `out_of_view` |
| `scene` | `context`, `queue`, `models` with their asset, class, parent and flags |
| `pass` | `pass`, `caller`, `elements`, `pushed` |
| `recorded` | Owner fields, `start`, `end`, `sets_material`, `draws` |
| `draw` | GPU state, `eye`, `recorded` tick, `submesh`, `source`, owner fields, `world`, `offset`. `model` is null with no owner. |
| `kicked`, `executed` | Draw counts expected and made by the GPU |
| `copied` | A saved list copied instead of run in place. Never seen in these captures. |

Owner fields are `pass`, `kind` (`mesh`, `particles` or `callback`), `order`, `key`, `model`, `generation`, `asset`, `name`, `mesh`, `shape`, `node`, `material`, `material_name` and `pushed` (place before sorting). Particles have only `pass`, `kind`, `model`, `generation`, `asset`, `name` and `shape`.

`world` is a row-major 3×4 matrix, the first palette entry's bone or the model's own for rigid meshes. `offset` is the camera position negated. R4 can draw from `world` with R2's source view.

## Reproduce

From `kiu/` in a checkout with the private slots, with `rom` set to the local dump:

```sh
rom=dumps/kiu.cci
d=trace/reconstruction/ch1-playthrough
cargo build --locked --profile iter -p kiutrace
for slot in 3 6; do (
    printf 'load %s/%s.state\nowners 6\nshot owners%s\n' "$d" "$slot" "$slot" > "$d/owners$slot"
    printf 'load %s/%s.state\nrun 6\nshot plain%s\n' "$d" "$slot" "$slot" > "$d/plain$slot"
    env -u KIUTRACE_LIB KIUTRACE_DATA_DIR="$d/owners$slot-data" ZAKURO_SHADE_AHEAD=0 RUST_LOG=vertex_sample=trace \
        ../target/iter/kiutrace "$rom" "$d/owners$slot" "$d" > "$d/owners$slot.log"
    env -u KIUTRACE_LIB KIUTRACE_DATA_DIR="$d/plain$slot-data" \
        ../target/iter/kiutrace "$rom" "$d/plain$slot" "$d" > "$d/plain$slot.log"
    python3 scripts/check_draw_owners.py "$d/owners$slot.log"
    cmp "$d/owners${slot}_top.ppm" "$d/plain${slot}_top.ppm"
    cmp "$d/owners${slot}_bottom.ppm" "$d/plain${slot}_bottom.ppm"
) & done; wait
python3 -m unittest scripts/tests/test_check_draw_owners.py
```

Use 90 instead of 6 for the table above. A log grows by about 0.8 MB per frame. The probe is slow, so the lifetime events came from the faster `calls` command with the recompiled library, at the constructor and destructor sites, with the fire button held and the stick and stylus moving.

## Confidence and open questions

| Claim | Confidence |
| --- | --- |
| Queue record, sort, command range, Eye replay | High. Decoded from the code and checked in eight checkpoints. |
| Mesh owner and matrix | High. Compared with the GPU's uniforms. |
| Material instance | High for the pointer. Textures and lighting were not compared field by field. |
| Constructors and destructors | High for the three classes seen. Other classes are untested. |
| Particle owner | Medium. Pointers and draw counts only. |
| Culling callback | Medium. One callback class was decoded, others may exist. |

Unresolved:

- Which game object owns a model. The culling callback has a pointer at +10 that is a candidate.
- Skeletal palettes beyond the first matrix of each submesh.
- Vulkan, stereo above slider zero, and Single View. The Eye join was tested only with both Eyes drawn.
- Lifetime across a checkpoint restore. The probe forgets everything when frames run unobserved.
- The callback and copied-list paths exist in the code but did not run in any capture.

**Next dependency.** R3B must treat generation zero as unverified. A positive observation counter requires continuous lifecycle coverage before promotion. R4 needs vertex buffers, attribute layout and index data from the mesh's shape, which this work locates but does not decode.
