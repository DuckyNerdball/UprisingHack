# Surfaces: what a draw is

Shadows, ambient occlusion and reflections have to know what they are looking at. `kiu_engine::surface` answers that once for each draw, so that no effect decides from blending, bones or names by itself.

`SceneSnapshotBuilder` makes a `Surface` for every mesh it is given. A renderer reads it with `EyeView::surface(place)`, where `place` is the draw's index in `EyeView::draws`.

## Where a property comes from

Each property is a `Known { value, origin }`. Origins are ordered, the least certain first:

| Origin | Meaning |
| --- | --- |
| `Default` | Nothing is known. The value is the one that changes the picture least. |
| `Inferred` | A rule of ours. It may be wrong. |
| `Label` | What the artists called it. The game's own data, but no code of the game is known to act on it. |
| `Recovered` | The game's own data, which its code or the GPU acts on in this way. |
| `Override` | A texture pack or a setting says so. |

## Properties

| Property | From | Origin |
| --- | --- | --- |
| `model`, `material` | Hash of the model's name, and of the model's and the material's | the names |
| `role` | How the model's name begins | Label |
| `motion` | Bone weights of the mesh, and the model's class | Recovered |
| `layer` | The material's queue kind | Recovered |
| `coverage` | Blending, alpha test and the pass's color writes | Recovered |
| `double_sided` | Culling | Recovered |
| `substance` | The last word of the material's name | Label |
| `receives_shadow`, `ambient_occlusion` | `Solid` if it writes depth unblended, `Floor` if it is a level see-through mesh | Inferred |
| `casts_shadow` | It is a mesh that writes depth unblended | Inferred |
| `reflects` | Sphere or cube mapping of a texture unit | Recovered |
| `reflectivity` | Reflection maps and highlights | Inferred |
| `roughness`, `emissive` | Nothing yet: 1 and 0 | Default |

`InstanceId` tells the copies of a model apart, `model` says that they are copies. `material` is the key for a pack that changes one material: it does not depend on addresses, chapters or the picture's bytes. Changing how it is made breaks such packs, so a test pins it.

## Evidence

Addresses are in [FINDINGS](../../kiu/analysis/FINDINGS.md#materials-by-kind-and-models-by-name). The counts are of all 31,135 meshes in the game's files:

```sh
cargo run --release -p kiu-census -- kiu/dumps/kiu.cci --surfaces surfaces.tsv
```

- **Queue kind.** A material has a number from 0 to 3. The game uses it to choose one of four functions that make the key its draws are sorted by. The GPU's state agrees: 97% of kind 0 replaces the picture, 96% of kind 1 blends in some way and 85% of kind 3 adds light. Kind 2 is rare, and only 15% of it subtracts. It says how a draw is queued, not how it blends: 578 meshes of kind 1 are solid and 465 of kind 0 are not. Use `coverage` for the picture and `layer` for the intent.
- **Names.** 4,129 models share about 25 beginnings, the same in every chapter. `Chr`, `Bos` and `Enm` are characters, `stg_` the stage, `YAK_` what is placed on it, and so on. Beginnings with an unclear meaning (`Gen`, `Spw`, `Info`, `Cel`, `Dem`, `Md`) are left `Unknown`.
- **Identity.** Of 15,523 pairs of a model's and a material's name, 25 stand for materials with different state. By itself a material's name says little: 2,326 of 5,011 are used by several models, `Body` above all.
- **No notes.** Models and materials can carry notes from the artists. None does, so there is no hidden "casts a shadow" to find in them.

## The special cases

**The girl in Chapter 18.** Ray-traced shadows treat skinned meshes with a finer offset, or her clothes shade themselves in patches. That is about her size and shape, not about bones. Bones miss parts of a body: 94 of the 273 character models mix skinned meshes with rigid ones, as the dog's eyes. `role.is_figure()` covers a whole body. `is_skinned()` is there for what the renderer does now.

**See-through floors.** `market_floor1` and `market_floor2` in Chapter 18 are blended and write no depth, so effects found the pit below. `Receiver::Floor` marks them, by shape and state and not by name. The names tell what was intended: the solid part of the floor is `market_floor_notrans1`, and blended geometry of the room is called `utsurikomi`, a reflection. It reads as a polished floor with its reflection modelled below, so what lies on it belongs on the floor.

**Reflectivity.** The guess takes any sphere map for a mirror. 188 of the 273 character models have one, on skin and cloth, where it paints shine or shade. This is kept for now, as changing it changes pictures. `reflects` has the fact without the guess.

## For the renderer

| Now in `kiu-renderer` | Read instead |
| --- | --- |
| Opaque surface: writes depth and does not blend | `receives_shadow.value == Receiver::Solid` |
| `is_see_through` with `lies_level` | `receives_shadow.value == Receiver::Floor` |
| The same for ambient occlusion | `ambient_occlusion.value` |
| `MeshGeometry::is_skinned` | `surface.is_skinned()`, later `role.value.is_figure()` |
| `auto_pica_reflectivity` and the packs' values | `reflectivity.value`, overrides are in it |
| Writes depth, no blending, full color, for casters | `casts_shadow.value` |

- **It gives the same answers.** A temporary build of the renderer worked out its own answers beside these for every mesh it drew: solid, floor, skinned, reflectivity (to the bit) and caster. All 17,974 agreed. They came from two moments in each of the 88 parts of the chapters, with both battles, bosses and cutscenes, from 35 menus, and from the saved states. So reading them changes no picture, as long as the limits below stay. Texture packs were tested only with made-up data.
- **It costs** about 0.05 ms for each picture (0.51 to 0.57 ms and 0.56 to 0.60 ms of the adapter's time, in slots 1 and 6).
- **It is decided when a draw is added** to the snapshot, from the materials and packs of that moment. A material changed later needs a new snapshot, which live play builds for every picture.
- **What stays with the renderer:** its limits of size for casters (2,000 units for ray tracing, 300 for the shadow map), the least alpha of a floor (0.5), and menus, which no effect touches (`SceneSnapshot::is_menu`).
- **Particles and flat pictures** have no `Surface` in the view. `Surface::classify` takes a material without a mesh for a particle batch.
- Keep the reflectivity numbers in the engine. A second copy in the renderer would drift.

## Texture packs

`Feed::overrides` has an `Override` for each texture (by `TextureKey`, the hash of its content) or material (by `StableId`). A pack's reflectivity goes there already. Of a material's textures the highest value counts, and a material's own entry beats them. Roughness, emission and shadow casting can be given in the same way, but no pack format sets them yet and no effect reads them.

## Looking at it

`surfaces <frames> [place]` in kiutrace prints one line for each kind of draw, with its names and properties:

```sh
printf 'load STATE\nsurfaces 4 here\n' > script
```

## Remaining heuristics and open questions

- **Casting and receiving** are rules, not recovered. The game has round shadows under some models, but which object asks for one is not known. It would be real evidence of a caster. Cutscenes have painted ones instead, the model `DemShadow`, which stay when the renderer casts its own.
- **Skies and backdrops** are found by size in the renderer. The names do not mark them well enough: a sky may be `sky`, `bg`, `env_torus` or `wall`.
- **Cutouts** cast the shadow of their whole triangles.
- **A level cloud or light that blends by alpha** counts as a floor, as it did.
- **Substance** misses names such as `lambert3`, and joined words such as `kumokage` (a cloud's shadow). It is a hint for people and packs, and nothing draws by it.
- **What stands still** is not known. `Whole` and `Jointed` say how a mesh can move. Proving that it does not needs the lifetimes of [r3-identity.md](r3-identity.md).
- **Emission** is in the game's materials, but which of them show it is not checked, so `emissive` stays 0.
- **Real roughness** may follow from the lighting tables. Not tried.
