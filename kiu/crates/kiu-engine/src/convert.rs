//! Turns recovered meshes and materials into the scene's resources.
//!
//! Positions stay in the space their palette matrices start from. Triangles
//! are counter-clockwise seen from the front, as the game draws them.

use crate::{
    geometry::{
        AlphaMode, BlendFactor, BlendOp, BlendState, BorderColor, CompareOp, CoordinateSpace,
        CullMode, GeometryError, MaterialKey, MaterialResource, MeshGeometry, MeshGeometryDesc,
        ResourceVersion, SkinWeights, TevState, TextureFilter, TextureKey, TextureUnitBinding,
        Topology, WrapMode, IDENTITY_TEXTURE_MATRIX,
    },
    identity::MeshKey,
    material::{
        BlendEquation, BlendPart, Compare, Coordinates, Cull, Factor, Mapping, Material, Output,
        Texture, Wrap,
    },
    mesh::{Mesh, Skinning, Usage},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConvertError {
    NoSubmesh(usize),
    /// the texture coordinates asked for are not a set of them
    NoCoordinates(Usage),
    Resource(GeometryError),
}

impl From<GeometryError> for ConvertError {
    fn from(error: GeometryError) -> ConvertError {
        ConvertError::Resource(error)
    }
}

impl Mesh {
    /// One submesh, with only the vertices it uses. `uv` is the set its
    /// material's picture is drawn with, from [`Material::picture`], and becomes `uv0`.
    pub fn geometry(
        &self,
        key: MeshKey,
        submesh: usize,
        uv: Option<Usage>,
    ) -> Result<MeshGeometry, ConvertError> {
        let part = self
            .submeshes()
            .get(submesh)
            .ok_or(ConvertError::NoSubmesh(submesh))?;
        let mut used: Vec<usize> = part.indices.iter().map(|&i| usize::from(i)).collect();
        used.sort_unstable();
        used.dedup();
        let mut place = vec![0; self.len()];
        for (new, &old) in used.iter().enumerate() {
            place[old] = new as u32;
        }
        let values = |usage| -> Option<Vec<[f32; 4]>> {
            used.iter()
                .map(|&vertex| self.value(vertex, usage))
                .collect()
        };
        let directions = |usage| -> Option<Vec<[f32; 3]>> {
            values(usage).map(|all| all.into_iter().map(|[x, y, z, _]| [x, y, z]).collect())
        };
        // the game sends zeros for a set that the mesh does not have
        let raw_uv = |set: Usage| -> Vec<[f32; 2]> {
            values(set).map_or(vec![[0.0; 2]; used.len()], |vals| {
                vals.into_iter().map(|[u, v, ..]| [u, v]).collect()
            })
        };
        let uv0 = match uv {
            None => None,
            Some(set @ (Usage::Uv0 | Usage::Uv1 | Usage::Uv2)) => Some(raw_uv(set)),
            Some(other) => return Err(ConvertError::NoCoordinates(other)),
        };
        let uv_sets = [Usage::Uv0, Usage::Uv1, Usage::Uv2].map(|set| Some(raw_uv(set)));
        let skin_weights = (part.skinning != Skinning::Single).then(|| {
            used.iter()
                .map(|&vertex| {
                    let mut skin = SkinWeights {
                        joints: [0; 4],
                        weights: [0.0; 4],
                    };
                    for (i, (slot, weight)) in self.influences(part, vertex).enumerate() {
                        skin.joints[i] = slot as u16;
                        skin.weights[i] = weight;
                    }
                    skin
                })
                .collect()
        });
        Ok(MeshGeometry::new(MeshGeometryDesc {
            key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::Local,
            topology: Topology::Triangles,
            positions: used.iter().map(|&vertex| self.position(vertex)).collect(),
            normals: directions(Usage::Normal),
            uv0,
            colors: values(Usage::Color),
            skin_weights,
            indices: part
                .indices
                .iter()
                .map(|&i| place[usize::from(i)])
                .collect(),
        })?
        .with_uv_sets(uv_sets)?
        .with_tangents(directions(Usage::Tangent))?)
    }
}

impl Material {
    /// The texture unit an unlit draw takes its color from, and the mesh's
    /// coordinates for it. Units before it may hold reflections.
    pub fn picture(&self, coordinates: &[Coordinates]) -> Option<(usize, Usage)> {
        let units = self.textures.iter().zip(coordinates).enumerate();
        units.into_iter().find_map(|(unit, (texture, set))| {
            let plain = texture.is_some_and(|t| t.kind == 0) && set.mapping == Mapping::Uv;
            plain.then_some((unit, set.source))
        })
    }

    /// The scene's material. `texture` finds a texture's image.
    ///
    /// Any blending becomes [`AlphaMode::Blend`], also additive. A blended
    /// material's alpha test is lost.
    pub fn resource(
        &self,
        key: MaterialKey,
        diffuse: [f32; 4],
        coordinates: &[Coordinates],
        texture: impl Fn(&Texture) -> Option<TextureKey>,
    ) -> Result<MaterialResource, ConvertError> {
        let picture = self.picture(coordinates).map(|(unit, _)| unit);
        let replaces = BlendPart {
            equation: crate::material::BlendEquation::Add,
            source: Factor::One,
            target: Factor::Zero,
        };
        let alpha_mode = match (self.output, self.alpha_test) {
            (Output::Blend { color, .. }, _) if color != replaces => AlphaMode::Blend,
            // the least alpha that passes, for a test of "at least"
            (_, Some((Compare::Greater, value))) => AlphaMode::Mask {
                cutoff: (f32::from(value) + 1.0).min(255.0) / 255.0,
            },
            (_, Some((Compare::GreaterEqual, value))) => AlphaMode::Mask {
                cutoff: f32::from(value) / 255.0,
            },
            (_, Some((Compare::NotEqual, 0))) => AlphaMode::Mask {
                cutoff: 1.0 / 255.0,
            },
            _ => AlphaMode::Opaque,
        };
        let mut material = MaterialResource::new(
            key,
            ResourceVersion(0),
            diffuse,
            picture.and_then(|unit| texture(self.textures[unit].as_ref()?)),
            alpha_mode,
            match self.cull {
                Cull::None => CullMode::None,
                Cull::Front => CullMode::Front,
                Cull::Back => CullMode::Back,
            },
            true,
        )?;
        if let Some(unit) = picture {
            material = material.with_texture_matrix(coordinates[unit].matrix)?;
            if let Some(tex) = self.textures[unit] {
                material.wrap = tex.wrap.map(map_wrap);
            }
        }
        material.blend = match self.output {
            Output::Blend { color, alpha, .. } => BlendState {
                enabled: color != replaces || alpha != replaces,
                color_op: map_blend_op(color.equation),
                src_color: map_blend_factor(color.source),
                dst_color: map_blend_factor(color.target),
                alpha_op: map_blend_op(alpha.equation),
                src_alpha: map_blend_factor(alpha.source),
                dst_alpha: map_blend_factor(alpha.target),
            },
            Output::Logic(_) => BlendState::OPAQUE,
        };
        material.blend_constant = match self.output {
            Output::Blend { constant, .. } => constant.map(|c| f32::from(c) / 255.0),
            Output::Logic(_) => [0.0; 4],
        };
        material.depth_test = self.depth_test.map(CompareOp::from);
        material.depth_write = self.depth_write;
        material.stencil = self.stencil;
        material.alpha_test = self
            .alpha_test
            .map(|(cmp, value)| (cmp.into(), f32::from(value) / 255.0));

        let mut units = [None; 3];
        for (unit, slot) in units.iter_mut().enumerate() {
            let Some(tex) = self.textures[unit] else {
                continue;
            };
            let coord_idx = if unit == 2 && self.unit2_uses_uv1 {
                1
            } else {
                unit
            };
            let mapping = coordinates
                .get(coord_idx)
                .map_or(Mapping::Uv, |set| set.mapping);
            // Any coordinates may read any texture. The game projects the first unit's by the
            // PICA200's own division, and the second's by the vertex shader's.
            let made = match (tex.kind, mapping) {
                (0, Mapping::Projected) => coord_idx == 1,
                (0, _) => true,
                (1, _) => unit == 0,
                (kind, mapping) => kind == 3 && mapping == Mapping::Projected,
            };
            let (tex_matrix, uv_channel) = match coordinates.get(coord_idx) {
                Some(coord) => {
                    let [a, b, _, c, d, e, _, f, ..] = coord.matrix;
                    let m = [a, b, c, d, e, f];
                    if !m.iter().all(|v| v.is_finite()) {
                        return Err(ConvertError::Resource(GeometryError::NonFiniteData));
                    }
                    let ch = match coord.source {
                        Usage::Uv0 => 0,
                        Usage::Uv1 => 1,
                        Usage::Uv2 => 2,
                        _ => 0,
                    };
                    (m, ch)
                }
                None => (IDENTITY_TEXTURE_MATRIX, 0),
            };
            *slot = Some(TextureUnitBinding {
                texture: made.then(|| texture(&tex)).flatten(),
                texture_matrix: tex_matrix,
                wrap: tex.wrap.map(map_wrap),
                filter: filter(&tex),
                uv_channel,
                mapping,
                cube: tex.kind == 1,
            });
        }
        material.texture_units = units;
        material.tev = Some(TevState {
            stages: self.stages,
            buffer_color: self.buffer,
        });
        Ok(material)
    }
}

/// The renderer makes the smaller sizes of a texture that has only one. They blend, so that a fine
/// pattern far away averages out instead of flickering.
fn filter(texture: &Texture) -> TextureFilter {
    let last = texture.levels() as u8 - 1;
    let filter = TextureFilter {
        linear_magnify: texture.linear_magnify,
        linear_minify: texture.linear_minify,
        linear_mipmaps: texture.linear_mipmaps,
        bias: (texture.bias * 256.0) as i16,
        levels: [texture.first_level.min(last), last],
        border: match texture.wrap.contains(&Wrap::Border) {
            true => BorderColor::nearest(texture.border),
            false => BorderColor::default(),
        },
    };
    if last > 0 || texture.kind == 1 {
        return filter;
    }
    let size = u32::from(texture.linear_minify) * (texture.width | texture.height);
    TextureFilter {
        linear_mipmaps: texture.linear_minify,
        bias: 0,
        levels: [0, size.checked_ilog2().unwrap_or(0) as u8],
        ..filter
    }
}

impl From<Compare> for CompareOp {
    fn from(cmp: Compare) -> CompareOp {
        match cmp {
            Compare::Never => CompareOp::Never,
            Compare::Always => CompareOp::Always,
            Compare::Equal => CompareOp::Equal,
            Compare::NotEqual => CompareOp::NotEqual,
            Compare::Less => CompareOp::Less,
            Compare::LessEqual => CompareOp::LessEqual,
            Compare::Greater => CompareOp::Greater,
            Compare::GreaterEqual => CompareOp::GreaterEqual,
        }
    }
}

fn map_blend_op(op: BlendEquation) -> BlendOp {
    match op {
        BlendEquation::Add => BlendOp::Add,
        BlendEquation::Subtract => BlendOp::Subtract,
        BlendEquation::ReverseSubtract => BlendOp::ReverseSubtract,
        BlendEquation::Min => BlendOp::Min,
        BlendEquation::Max => BlendOp::Max,
    }
}

fn map_blend_factor(f: Factor) -> BlendFactor {
    match f {
        Factor::Zero => BlendFactor::Zero,
        Factor::One => BlendFactor::One,
        Factor::SourceColor => BlendFactor::SrcColor,
        Factor::OneMinusSourceColor => BlendFactor::OneMinusSrcColor,
        Factor::TargetColor => BlendFactor::DstColor,
        Factor::OneMinusTargetColor => BlendFactor::OneMinusDstColor,
        Factor::SourceAlpha => BlendFactor::SrcAlpha,
        Factor::OneMinusSourceAlpha => BlendFactor::OneMinusSrcAlpha,
        Factor::TargetAlpha => BlendFactor::DstAlpha,
        Factor::OneMinusTargetAlpha => BlendFactor::OneMinusDstAlpha,
        Factor::ConstantColor => BlendFactor::ConstantColor,
        Factor::OneMinusConstantColor => BlendFactor::OneMinusConstantColor,
        Factor::ConstantAlpha => BlendFactor::ConstantAlpha,
        Factor::OneMinusConstantAlpha => BlendFactor::OneMinusConstantAlpha,
        Factor::SourceAlphaSaturate => BlendFactor::SrcAlphaSaturate,
    }
}

fn map_wrap(w: Wrap) -> WrapMode {
    match w {
        Wrap::Clamp => WrapMode::Clamp,
        Wrap::Border => WrapMode::Border,
        Wrap::Repeat => WrapMode::Repeat,
        Wrap::Mirror => WrapMode::Mirror,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::transform_uv,
        identity::{AssetKey, MeshPart},
        mesh::{Attribute, Component, Constant, Submesh},
    };

    const KEY: MeshKey = MeshKey {
        asset: AssetKey(1),
        part: MeshPart(0),
    };

    /// five vertices: a position in bytes, a bone, then two sets of coordinates
    fn mesh() -> Mesh {
        let attribute = |usage, count, offset, scale| Attribute {
            usage,
            component: Component::U8,
            count,
            offset,
            scale,
        };
        let vertices = (0..5u8)
            .flat_map(|i| [i, i * i, 1, i % 2, i, 0, 0, i])
            .collect();
        let submesh = |skinning, bones: &[u32], indices: &[u16]| Submesh {
            skinning,
            bones: bones.to_vec(),
            indices: indices.to_vec(),
        };
        Mesh::new(
            8,
            vec![
                attribute(Usage::Position, 3, 0, 2.0),
                attribute(Usage::BoneIndex, 1, 3, 1.0),
                attribute(Usage::Uv0, 2, 4, 0.5),
                attribute(Usage::Uv1, 2, 6, 0.25),
            ],
            vec![Constant {
                usage: Usage::Color,
                value: [0.5, 0.25, 1.0, 1.0],
            }],
            [10.0, 0.0, 0.0],
            vertices,
            vec![
                submesh(Skinning::Single, &[], &[4, 1, 2, 2, 1, 4]),
                submesh(Skinning::Rigid, &[7, 9], &[0, 3, 4]),
            ],
        )
        .unwrap()
    }

    #[test]
    fn keeps_only_a_submeshs_vertices() {
        let part = mesh().geometry(KEY, 0, Some(Usage::Uv0)).unwrap();
        assert_eq!(
            part.positions(),
            [[12.0, 2.0, 2.0], [14.0, 8.0, 2.0], [18.0, 32.0, 2.0]]
        );
        assert_eq!(part.indices(), [2, 0, 1, 1, 0, 2]);
        assert_eq!(part.uv0().unwrap(), [[0.5, 0.0], [1.0, 0.0], [2.0, 0.0]]);
        assert_eq!(part.colors().unwrap(), [[0.5, 0.25, 1.0, 1.0]; 3]);
        assert!(part.normals().is_none() && !part.is_skinned());
    }

    #[test]
    fn joints_are_the_submeshs_slots() {
        let part = mesh().geometry(KEY, 1, None).unwrap();
        let skin = part.skin_weights().unwrap();
        assert_eq!(
            skin.iter().map(|s| s.joints[0]).collect::<Vec<_>>(),
            [0, 1, 0]
        );
        assert!(skin.iter().all(|s| s.weights == [1.0, 0.0, 0.0, 0.0]));
        assert!(part.uv0().is_none());
    }

    #[test]
    fn takes_the_coordinates_asked_for() {
        let part = mesh().geometry(KEY, 0, Some(Usage::Uv1)).unwrap();
        assert_eq!(part.uv0().unwrap(), [[0.0, 0.25], [0.0, 0.5], [0.0, 1.0]]);
        // a set that is not there is all zeros, and not another one
        assert_eq!(part.uv_set(2).unwrap(), [[0.0; 2]; 3]);
        let part = mesh().geometry(KEY, 0, Some(Usage::Uv2)).unwrap();
        assert_eq!(part.uv0().unwrap(), [[0.0; 2]; 3]);
        let error = mesh().geometry(KEY, 0, Some(Usage::Color)).unwrap_err();
        assert_eq!(error, ConvertError::NoCoordinates(Usage::Color));
        let error = mesh().geometry(KEY, 2, None).unwrap_err();
        assert_eq!(error, ConvertError::NoSubmesh(2));
    }

    const SCROLLED: [f32; 12] = [2.0, 0.0, 0.0, 0.5, 0.0, 1.0, 0.0, -3.0, 0.0, 0.0, 1.0, 0.0];

    /// `units` are the texture units that are on, at addresses 8, 16 and 24
    fn material(units: u32, registers: &[(usize, u32)]) -> Material {
        Material::decode(|register| {
            let given = registers.iter().find(|(r, _)| *r == register);
            given.map_or_else(
                || match register {
                    0x080 => units,
                    0x085 => 1,
                    0x095 => 2,
                    0x09D => 3,
                    // blending that replaces
                    0x100 => 0x100,
                    0x101 => 0x0101_0000,
                    _ => 0,
                },
                |(_, value)| *value,
            )
        })
        .unwrap()
    }

    fn set(source: Usage, mapping: Mapping, matrix: [f32; 12]) -> Coordinates {
        Coordinates {
            source,
            mapping,
            matrix,
        }
    }

    fn convert(material: &Material, sets: &[Coordinates]) -> MaterialResource {
        let find = |texture: &Texture| Some(TextureKey(texture.address.into()));
        material
            .resource(MaterialKey(1), [1.0; 4], sets, find)
            .unwrap()
    }

    #[test]
    fn the_picture_is_past_a_reflection() {
        let sets = [
            set(Usage::Uv0, Mapping::Sphere, SCROLLED),
            set(Usage::Uv1, Mapping::Uv, SCROLLED),
        ];
        let both = material(0b11, &[]);
        assert_eq!(both.picture(&sets), Some((1, Usage::Uv1)));
        let made = convert(&both, &sets);
        assert_eq!(made.albedo_texture, Some(TextureKey(16)));
        assert_eq!(transform_uv(&made.texture_matrix, [1.0, 1.0]), [2.5, -2.0]);

        let none = convert(&material(0b1, &[]), &sets);
        assert_eq!(none.albedo_texture, None);
        // the reflection is there for the combiners
        let reflection = none.texture_units[0].unwrap();
        assert_eq!(reflection.mapping, Mapping::Sphere);
        assert_eq!(reflection.texture, Some(TextureKey(8)));
        // a flat texture can be read by a reflection, but the first unit has to divide a projection
        let read_by = |mapping| {
            let made = convert(&material(0b1, &[]), &[set(Usage::Uv0, mapping, SCROLLED)]);
            made.texture_units[0].unwrap()
        };
        assert!(read_by(Mapping::Cube).texture.is_some() && !read_by(Mapping::Cube).cube);
        assert!(read_by(Mapping::Projected).texture.is_none());
        let second = [set(Usage::Uv0, Mapping::Projected, SCROLLED); 2];
        assert!(convert(&both, &second).texture_units[1]
            .unwrap()
            .texture
            .is_some());
        assert_eq!(
            made.texture_units[1].and_then(|unit| unit.texture),
            Some(TextureKey(16))
        );
        assert_eq!(
            none.texture_matrix,
            crate::geometry::IDENTITY_TEXTURE_MATRIX
        );
    }

    #[test]
    fn a_unit_keeps_its_filters() {
        let detail = 0x0100_0000 | 9 << 16 | 0x1D80;
        let state = [(0x082, 64 << 16 | 32), (0x083, 1 << 2), (0x084, detail)];
        let made = convert(&material(0b1, &state), &[]);
        let want = TextureFilter {
            linear_magnify: false,
            linear_minify: true,
            linear_mipmaps: false,
            bias: -640,
            // no smaller than a tile
            levels: [1, 2],
            ..TextureFilter::default()
        };
        assert_eq!(made.texture_units[0].unwrap().filter, want);
    }

    #[test]
    fn a_texture_of_one_size_gets_smaller_ones() {
        let made = |sampler| {
            let state = [(0x082, 64 << 16 | 32), (0x083, sampler), (0x084, 0x1D80)];
            let made = convert(&material(0b1, &state), &[]);
            made.texture_units[0].unwrap().filter
        };
        let smooth = made(1 << 2);
        assert!(smooth.linear_mipmaps);
        assert_eq!((smooth.bias, smooth.levels), (0, [0, 6]));
        // not where the game wants hard texels
        assert_eq!(made(0).levels, [0, 0]);
        // nor with a cube map
        assert_eq!(made(1 << 28 | 1 << 2).levels, [0, 0]);
    }

    #[test]
    fn alpha_and_culling() {
        let mode = |registers: &[(usize, u32)]| convert(&material(0, registers), &[]).alpha_mode;
        let test = |compare: u32, value: u32| (0x104, 1 | compare << 4 | value << 8);
        let mask = |cutoff: f32| AlphaMode::Mask {
            cutoff: cutoff / 255.0,
        };
        assert_eq!(mode(&[]), AlphaMode::Opaque);
        assert_eq!(mode(&[test(1, 0)]), AlphaMode::Opaque);
        assert_eq!(mode(&[test(6, 77)]), mask(78.0));
        assert_eq!(mode(&[test(7, 77)]), mask(77.0));
        assert_eq!(mode(&[test(3, 0)]), mask(1.0));
        assert_eq!(mode(&[(0x101, 0x7676_0000), test(6, 77)]), AlphaMode::Blend);
        let cull = convert(&material(0, &[(0x040, 2)]), &[]).cull_mode;
        assert_eq!(cull, CullMode::Back);
    }

    #[test]
    fn preserves_blend_depth_alpha_wrap_and_tev() {
        let sets = [
            set(Usage::Uv0, Mapping::Uv, SCROLLED),
            set(Usage::Uv1, Mapping::Uv, SCROLLED),
        ];
        // Additive blend (src=One, dst=SrcAlpha), alpha test Greater 0x4D, depth LessEqual + write off,
        // unit 0 wrap = [Clamp, Mirror] (bits 12..14 = 0, bits 8..10 = 3).
        let mat = material(
            0b11,
            &[
                (0x083, 0x0300),
                (0x101, 0x0116_0000),
                (0x104, 1 | 6 << 4 | 0x4D << 8),
                (0x107, 0x0F51),
            ],
        );
        let res = convert(&mat, &sets);
        assert!(res.blend.enabled);
        assert_eq!(res.blend.src_color, BlendFactor::SrcAlpha);
        assert_eq!(res.blend.dst_color, BlendFactor::One);
        assert_eq!(
            res.alpha_test,
            Some((CompareOp::Greater, 0x4D as f32 / 255.0))
        );
        assert_eq!(res.depth_test, Some(CompareOp::LessEqual));
        assert!(!res.depth_write);
        assert_eq!(res.wrap, [WrapMode::Clamp, WrapMode::Mirror]);
        assert!(res.texture_units[0].is_some());
        assert!(res.texture_units[1].is_some());
        assert!(res.tev.is_some());
    }
}
