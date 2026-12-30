# R4: fragment lighting, reflections, fog and mipmaps

How Chapter 1's battles light their meshes, and how `kiu-renderer` reproduces it. Meshes and materials are in [r4-resources.md](r4-resources.md).

## Result

At tick 28 both battles match the emulator closely with the HUD and the picture filter turned off in a local emulator build. [r4-effects.md](r4-effects.md) has the comparison with the filter on.

| Largest channel difference per pixel, of 255 | Air | Land |
| --- | ---: | ---: |
| Median | 2 | 1 |
| 75th percentile | 3 | 2 |
| Pixels within 8 | 94.5% | 94.2% |

The rest is particles, target markers and Pit's round shadow, which came later. For this comparison the emulator was also taught to read cube maps, as explained [below](#the-emulator-and-cube-maps).

The formulas for vertex color and generated coordinates were checked separately, in Python, against traced shader output from slots 2 to 9. All agree within 0.00001: 31,460 vertices for color, 9,040 for sphere maps, 576 for projected maps and 512 for cube maps. Lists whose draw counts did not pair up, and unlit skinned vertices, were left out.

## The light on a pixel

Every lit draw in Chapter 1 has one directional light. `kiu_engine::lighting::Light::decode` reads it from the lighting registers and turns it into the world with the draw's view. A few draws in Chapters 5, 9 and 14 have two, whose colors add up. The tables, normal map and global ambient are the draw's, and the last light's Fresnel counts. It refuses what was not seen: more lights, spotlights with a cone, shadows, tangent maps, and table layouts other than 0, 1, 2, 3 and 5.

- **Primary color:** diffuse × cosine + ambient + global ambient. Two-sided lights use the cosine's absolute value.
- **Secondary color:** two specular colors, each times its table and scale. A color without a table is added in full. Some lights divide by the half vector's squared length, and some drop highlights where the light does not reach.
- **Tables:** 256 values with the step to the next. They are read by the cosine of normal and half, view and half, normal and view, or light and normal. A spotlight's cosine is read as well. The tangent's is always 0 in the layouts used. Some cover 0 to 1, others -1 to 1 with the negative half last.
- **Reflected colors:** up to three more tables scale the second specular color's red, green and blue. Green and blue use red's without their own.
- **Fresnel:** a table whose value replaces the alpha of the primary color, the secondary color or both.
- **Point lights:** the direction goes from the pixel to the light's place. A table over the distance can weaken both colors.
- **Normal maps:** in the frame of normal and tangent, with Z rebuilt if only X and Y are stored. Bump mode 2 changes only the tangent, which nothing used here reads. Without tangents the frame is half a turn around the axis between the view's Z and the normal. A mesh with normals of zero still has that frame, half a turn around Z itself (the rocks over Chapter 17's Land Battle).
- **Between the corners:** the game's shader hands over each corner's frame as a quaternion, and the console blends those, not the normals. On large triangles that face away the highlights differ a lot, as on a boss in Chapter 24. The software rasterizer also turns a corner's quaternion to the side of the first one's. We do not, and nor do the emulator's GPU shaders.

Chapter 1 has no reflected colors, Fresnel or point lights. They were added for later chapters, which [asset-census.md](asset-census.md) lists. A test compares all of the above with the emulator's lighting in 100 random cases over the five layouts, half with two lights, within 2 of 255.

A draw with its lights off gives its combiners black with an alpha of 0, as the emulator does.

A scene has one to four light directions, which stay fixed in the world. Only the game's registers are per view.

Shadows and ray-traced reflections need one sun. `SceneSun` in `kiu-renderer` takes the brightest direction of the lights on the stage (`Role::Stage`) and keeps it until the `SceneGeneration` changes. It can't be chosen anew for each picture, as the game draws only what is in view. Until December 2026 it was the direction with the most draws, of any model: in one room of a saved battle that was a tie between the room and Pit's bow, and three degrees of the camera turned the sun by 80. In a stage without lights it is the first direction that lights anything.

## The color of a vertex

One vertex shader draws every mesh. Uniform rows:

| Rows | Contents |
| --- | --- |
| 11-13, 14-16, 17-18 | Texture matrices of units 0, 1 and 2 |
| 19 | Offset of a projected texture |
| 20, 21 | The material's ambient and diffuse colors |
| 22, 23 | Hemisphere light: ground and sky colors |
| 24 | Direction of the sky in the view, and a bias |

- Alpha is the diffuse alpha, times the mesh's if it has colors.
- Color is ambient alpha × the mesh's color, plus diffuse × hemisphere light. A draw with neither gets the diffuse color.
- The share of sky is bias × (1 + cosine). Material flag 4 turns the hemisphere on, and flag 8 multiplies it by the vertex's alpha.

## Generated coordinates

| Mapping | Coordinates |
| --- | --- |
| Sphere | The material's matrix on normal.xy × 0.5 + 0.5, in view space |
| Cube | The view mirrored at the normal, turned into the world |
| Projected | Rows 11-13 on the place in the world, divided by the third |

The mapping and the kind of texture are independent. A cube map on the first unit takes any of these as a direction, with a third value of 0 where there is none. The second unit can project too, with rows 14-16 and the other half of row 19.

The material's switch for vertex lighting does nothing: the shader never reads `IsVertL`. With the 3D slider up, the shader also moves what is near the camera toward its place in a middle view (rows 25-28). This is not done, as for [particles](r4-effects.md).

### The emulator and cube maps

Zakuro read a cube map as a flat texture until December 2026: its first face, at the vector's X and Y. Its older pictures of Air's water (`a01m02_mizu00_m`) and Land's `g01m01_matome00_m` are therefore not a reference.

It now samples all six faces (`cube_faces` in `crates/zakuro-gpu/src/raster.rs`), on the CPU and the GPU. In slot 3 the share of pixels within 8 of 255 of the native picture went from 59-82% to 93-95%. The faces follow OpenGL and Vulkan in order and orientation, with rows counted from the bottom as for other textures. Neighboring faces of Air's cube meet without a seam that way. This has not been compared with a real 3DS. Texture packs do not replace the faces.

## Fog

Materials with flag 16 take fog, though the scene can leave it off. After the combiners, the color is mixed with the fog's by a table of 128 values over the depth from 0 to 1.

- `Fog::decode` reads mode, color and depth range from the registers, and the last two rows of the projection from the uniforms. Slots 2 to 4 store depth multiplied by w, slots 5 to 9 do not. Gas, the PICA200's other mode, is refused.
- **Distance, not depth.** `Fog::depth` turns a distance in the view into the depth the game's camera would store. An `InspectionCamera` with other near and far planes gets the same fog at the same distance.
- A table that starts at the far end is supported but was not seen.

## Mipmaps

A texture's sizes follow each other in memory, each half the last and none under 8 texels. `Texture::levels` counts them. The probe exports them all and the renderer uploads them, for cubes too.

`TextureFilter` holds a unit's filters, bias and range of levels. Before, every unit was sampled as linear, though some ask for the nearest texel. One Air texture is used both with and without its smaller sizes, so an image is found by address and count of levels together.

## Using it

- `SceneSnapshotBuilder::push_environment` takes a `DrawEnvironment`: light, hemisphere, projectors and fog, independent of the camera. A `SceneInstanceDraw` refers to it. The renderer turns it into the view of whichever camera draws, so `InspectionCamera` works too.
- `MaterialResource::vertex_color` selects the game's rule for vertex color. Without it the color is `base_color` times the mesh's.
- `TextureResource::cube` takes six images with their levels. `TextureUnitBinding::cube` says which kind a unit reads. A unit whose texture is of the other kind counts as missing.
- A draw without an environment falls back as before: its picture times vertex color, if its combiners need the light.

The `resources` probe adds an `environment` to each `draw` event and a `table` event for each lighting or fog table. Captures without them, or without mipmaps, still load and lack those effects. `check_draw_resources.py` compares view, hemisphere, projectors and fog rows with the shader's uniforms. The light registers come from the draw itself.

## A combiner fix

The combiner operation "add, then multiply" clamps the sum to 1 first. The renderer did not, which made Land's floor about 20% too bright once it was lit.

## Not done

- Shadows, particles, markers, the picture filter and the HUD are in [r4-effects.md](r4-effects.md).
- Three or more lights on one draw. A light that `decode` does not know is an error, not a guess. Other gaps are in [asset-census.md](asset-census.md#compared-with-the-emulator-in-every-chapter).
