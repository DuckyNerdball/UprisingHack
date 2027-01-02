# Proposed FINDINGS section

Merged into `kiu/analysis/FINDINGS.md`. The heading must stay as it is, because the usa.json records name it.

## Chapter 1 meshes and materials

USA ARM, 26 December 2026, slots 2–9 of the player checkpoints. Method and
limits are in `docs/reconstruction/r4-resources.md`. "Relative" pointers count
from their own address, 0 for none.

Shape, from the CMDL's list at +0xC8 by mesh +0x18:

- Type 0x10000001 at +0, `SOBJ` at +4. The magic is shared: 0x01000000 is a
  mesh, 0x02000000 a skeleton and 0x10000002 a particle shape.
- Position offset +0x20 (three floats), submesh count +0x2C and relative list
  +0x30, vertex buffer count +0x38 and relative list +0x3C.
- Interleaved buffer 0x40000002: size +0x14, relative data +0x18, VRAM address
  +0x1C (0 when the file's data is used), stride +0x24, attribute count +0x28
  and list +0x2C.
- Attribute: usage +4, component type +0x24 (OpenGL's 0x1400 byte, 0x1401
  unsigned byte, 0x1402 short, 0x1406 float), count +0x28, scale +0x2C, offset
  +0x30. Constant 0x80000000: usage +4, count +0x18, relative values +0x1C.
- Submesh: bone count +0 and relative list +4, skinning +8 (0 single, 1 rigid,
  2 smooth), primitive count +0xC and list +0x10. The primitive's index
  streams are at +0 and +4. Stream: type +0 (0x1401 or 0x1403), mode +4,
  visible +5, size +8, relative data +0xC, VRAM address +0x20.
- 0x008DF884 writes a mesh's vertex layout, the commands at mesh +0x60, and its
  scales, the commands at mesh +0x30. Mesh +0x68 has the commands that undo it.

Uniform rows of the vertex shaders: 6 position offset, 7 scales of position,
normal, tangent and color, 8 scales of the three texture coordinates and bone
weight, 11, 14 and 17 texture matrices, 20 ambient, 21 diffuse, 29 on the
palette, 86 projection, 90 view. 95.z is 0.9989929, and a vertex with clip X
between -W and that much of -W comes out at -W.

Material, runtime record with vtable 0x00D1510C:

- 0x008E48D0 writes it. For each group it follows a pointer in the record to an
  `MTOB`, the file's or the instance's copy, and compares a hash there with the
  last one written, kept from context +0x100. Equal and not 0 skips the group,
  even if another material wrote it.

| Group | Pointer | Hash | State in the MTOB |
| --- | --- | --- | --- |
| Shader | +0x28 | +0x2A4 | Parameters +0x290, +0x294 |
| Settings | +0x2C | +0x2A0 | Flags +0x18, bit 0 for fragment lighting |
| Colors | +0x30 | +0x2B4 | 11 float colors +0x24, the same as bytes +0xD4 |
| Raster | +0x34 | +0x2B8 | Polygon offset +0x104 and +0x10C, commands +0x110 |
| Coordinates | +0x38 | +0x2A8 | Count +0x168, 0x58 bytes each from +0x16C |
| Textures | +0x3C | +0x2B0 | Relative list of three +0x274 |
| Lighting | +0x40 | +0x2BC | Relative +0x288, settings +0x10 in it |
| Light tables | +0x44 | +0x2C0 | Relative +0x288, then +0x28 |
| Combiners | +0x48 | +0x2C8 | Relative +0x288, six of 0x1C bytes from +0x2C |
| Alpha test | +0x4C | +0x2CC | Relative +0x288, commands +0xD4 |
| Output | +0x50 | +0x2D0 | Depth +0x118, blending +0x12C, stencil +0x158 |

- Colors are emission, ambient, diffuse, two speculars and six constants.
- Coordinate: source +0, mapping +4 (0 is plain), matrix 3×4 +0x28, stale while
  byte +0x24 is set. 0x008FBBB0 rebuilds and writes it.
- Texture unit: commands +0x10, their size +0x48.
- Combiner: its first word chooses the constant color, 0 to 5 for the six
  constants, then emission, ambient, diffuse and the speculars. 0x008E48D0
  fills it in from the colors' bytes.
- 0x00D4DC60 is the pass's color mask, over every material.
- 0x008E48D0 calls 0x008FB604 for the shader's parameters, 0x008FB224 for the
  colors and 0x008FC218 for the light tables.
- 0x008DF92C writes the scene's lights and fog, before the material.
- 0x008DF560 writes the matrices of a model without a skeleton to uniform rows
  0 and 3.
