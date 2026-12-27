//! Owned mesh geometry, checked once when it is built. Vertices keep the
//! game's bytes and layout, so a renderer can upload them unchanged.

/// What an attribute is. The number is the game's, and the vertex shader
/// input register it goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Usage {
    Position,
    Normal,
    Tangent,
    Color,
    Uv0,
    Uv1,
    Uv2,
    BoneIndex,
    BoneWeight,
}

impl Usage {
    pub const ALL: [Usage; 9] = [
        Usage::Position,
        Usage::Normal,
        Usage::Tangent,
        Usage::Color,
        Usage::Uv0,
        Usage::Uv1,
        Usage::Uv2,
        Usage::BoneIndex,
        Usage::BoneWeight,
    ];

    pub fn from_number(number: u32) -> Option<Usage> {
        Usage::ALL.get(number as usize).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Component {
    I8,
    U8,
    I16,
    F32,
}

impl Component {
    pub fn size(self) -> usize {
        match self {
            Component::I8 | Component::U8 => 1,
            Component::I16 => 2,
            Component::F32 => 4,
        }
    }

    fn read(self, bytes: &[u8]) -> f32 {
        match self {
            Component::I8 => f32::from(bytes[0] as i8),
            Component::U8 => f32::from(bytes[0]),
            Component::I16 => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])),
            Component::F32 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Attribute {
    pub usage: Usage,
    pub component: Component,
    pub count: usize,
    /// bytes from the start of a vertex
    pub offset: usize,
    /// what the vertex shader multiplies the stored number by
    pub scale: f32,
}

/// An attribute with one value for the whole mesh, already scaled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constant {
    pub usage: Usage,
    pub value: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skinning {
    /// every vertex follows the first bone, or the model if there is none
    Single,
    /// each vertex follows one bone
    Rigid,
    /// each vertex blends several
    Smooth,
}

/// A list of triangles drawn with one matrix palette.
#[derive(Clone, Debug, PartialEq)]
pub struct Submesh {
    pub skinning: Skinning,
    /// the skeleton's bone behind each palette slot
    pub bones: Vec<u32>,
    pub indices: Vec<u16>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    stride: usize,
    attributes: Vec<Attribute>,
    constants: Vec<Constant>,
    /// added to a scaled position
    offset: [f32; 3],
    vertices: Vec<u8>,
    submeshes: Vec<Submesh>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshError {
    Stride,
    /// an attribute has no components, more than four, or leaves the vertex
    Attribute(Usage),
    Repeated(Usage),
    NoPosition,
    NotFinite,
    /// a submesh's indices are not whole triangles
    Triangles(usize),
    /// a submesh names a vertex past the end
    Index(usize),
    /// a vertex of a submesh names a palette slot it has no bone for
    Bone(usize),
}

impl Mesh {
    pub fn new(
        stride: usize,
        attributes: Vec<Attribute>,
        constants: Vec<Constant>,
        offset: [f32; 3],
        vertices: Vec<u8>,
        submeshes: Vec<Submesh>,
    ) -> Result<Mesh, MeshError> {
        if stride == 0 || !vertices.len().is_multiple_of(stride) {
            return Err(MeshError::Stride);
        }
        let mut seen = Vec::new();
        for attribute in &attributes {
            let end = attribute.offset + attribute.count * attribute.component.size();
            if !(1..=4).contains(&attribute.count) || end > stride {
                return Err(MeshError::Attribute(attribute.usage));
            }
            if !attribute.scale.is_finite() {
                return Err(MeshError::NotFinite);
            }
            seen.push(attribute.usage);
        }
        seen.extend(constants.iter().map(|constant| constant.usage));
        seen.sort();
        if let Some(pair) = seen.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(MeshError::Repeated(pair[0]));
        }
        if !attributes.iter().any(|a| a.usage == Usage::Position) {
            return Err(MeshError::NoPosition);
        }
        let mesh = Mesh {
            stride,
            attributes,
            constants,
            offset,
            vertices,
            submeshes,
        };
        let finite = |values: &[f32]| values.iter().all(|value| value.is_finite());
        if !finite(&mesh.offset) || mesh.constants.iter().any(|c| !finite(&c.value)) {
            return Err(MeshError::NotFinite);
        }
        for (number, submesh) in mesh.submeshes.iter().enumerate() {
            if !submesh.indices.len().is_multiple_of(3) {
                return Err(MeshError::Triangles(number));
            }
            for &vertex in &submesh.indices {
                let vertex = usize::from(vertex);
                if vertex >= mesh.len() {
                    return Err(MeshError::Index(number));
                }
                if mesh
                    .attributes
                    .iter()
                    .any(|a| !finite(&mesh.stored(vertex, a)))
                {
                    return Err(MeshError::NotFinite);
                }
                if mesh
                    .influences(submesh, vertex)
                    .any(|(slot, _)| slot >= submesh.bones.len().max(1))
                {
                    return Err(MeshError::Bone(number));
                }
            }
        }
        Ok(mesh)
    }

    /// How many vertices there are.
    pub fn len(&self) -> usize {
        self.vertices.len() / self.stride
    }

    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty()
    }

    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn attributes(&self) -> &[Attribute] {
        &self.attributes
    }

    pub fn constants(&self) -> &[Constant] {
        &self.constants
    }

    pub fn offset(&self) -> [f32; 3] {
        self.offset
    }

    pub fn vertices(&self) -> &[u8] {
        &self.vertices
    }

    pub fn submeshes(&self) -> &[Submesh] {
        &self.submeshes
    }

    /// The numbers a vertex stores, as the shader's input. What it leaves out is (0, 0, 0, 1).
    pub fn stored(&self, vertex: usize, attribute: &Attribute) -> [f32; 4] {
        let start = vertex * self.stride + attribute.offset;
        let size = attribute.component.size();
        let mut value = [0.0, 0.0, 0.0, 1.0];
        for (i, value) in value.iter_mut().enumerate().take(attribute.count) {
            *value = attribute
                .component
                .read(&self.vertices[start + i * size..][..size]);
        }
        value
    }

    /// An attribute of a vertex, scaled. None if the mesh does not have it.
    pub fn value(&self, vertex: usize, usage: Usage) -> Option<[f32; 4]> {
        if let Some(constant) = self.constants.iter().find(|c| c.usage == usage) {
            return Some(constant.value);
        }
        let attribute = self.attributes.iter().find(|a| a.usage == usage)?;
        let mut value = self.stored(vertex, attribute);
        for value in &mut value[..attribute.count] {
            *value *= attribute.scale;
        }
        Some(value)
    }

    /// Where a vertex is before its bones move it.
    pub fn position(&self, vertex: usize) -> [f32; 3] {
        let value = self.value(vertex, Usage::Position).unwrap_or_default();
        std::array::from_fn(|i| value[i] + self.offset[i])
    }

    /// The palette slots a vertex follows and how much.
    pub fn influences<'a>(
        &'a self,
        submesh: &Submesh,
        vertex: usize,
    ) -> impl Iterator<Item = (usize, f32)> + 'a {
        let count = |usage| {
            let stored = self.attributes.iter().find(|a| a.usage == usage);
            stored.map_or(4, |a| a.count)
        };
        let slots = self
            .value(vertex, Usage::BoneIndex)
            .filter(|_| submesh.skinning != Skinning::Single)
            .unwrap_or_default();
        let (weights, used) = match submesh.skinning {
            Skinning::Smooth => (
                self.value(vertex, Usage::BoneWeight).unwrap_or_default(),
                count(Usage::BoneIndex).min(count(Usage::BoneWeight)),
            ),
            _ => ([1.0, 0.0, 0.0, 0.0], 1),
        };
        (0..used).map(move |i| (slots[i] as usize, weights[i]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attribute(usage: Usage, component: Component, count: usize, offset: usize) -> Attribute {
        Attribute {
            usage,
            component,
            count,
            offset,
            scale: 0.5,
        }
    }

    fn vertex(position: [i16; 3], slots: [u8; 2]) -> Vec<u8> {
        let mut bytes: Vec<u8> = position.iter().flat_map(|v| v.to_le_bytes()).collect();
        bytes.extend(slots);
        bytes
    }

    fn build(indices: Vec<u16>, bones: Vec<u32>) -> Result<Mesh, MeshError> {
        let vertices = [([2, -4, 6], [0, 1]), ([0; 3], [1, 0]), ([1; 3], [0, 0])];
        Mesh::new(
            8,
            vec![
                attribute(Usage::Position, Component::I16, 3, 0),
                Attribute {
                    scale: 1.0,
                    ..attribute(Usage::BoneIndex, Component::U8, 2, 6)
                },
            ],
            vec![Constant {
                usage: Usage::BoneWeight,
                value: [0.75, 0.25, 0.0, 0.0],
            }],
            [10.0, 0.0, 0.0],
            vertices
                .into_iter()
                .flat_map(|(p, s)| vertex(p, s))
                .collect(),
            vec![Submesh {
                skinning: Skinning::Smooth,
                bones,
                indices,
            }],
        )
    }

    #[test]
    fn values_are_scaled_and_moved() {
        let mesh = build(vec![0, 1, 2], vec![7, 9]).unwrap();
        assert_eq!(mesh.len(), 3);
        assert_eq!(mesh.stored(0, &mesh.attributes()[0]), [2.0, -4.0, 6.0, 1.0]);
        assert_eq!(mesh.position(0), [11.0, -2.0, 3.0]);
        assert_eq!(mesh.value(0, Usage::Normal), None);
        let found: Vec<_> = mesh.influences(&mesh.submeshes()[0], 0).collect();
        assert_eq!(found, [(0, 0.75), (1, 0.25)]);
    }

    #[test]
    fn a_single_bone_ignores_stored_slots() {
        let mesh = build(vec![0, 1, 2], vec![7, 9]).unwrap();
        let submesh = Submesh {
            skinning: Skinning::Single,
            bones: vec![],
            indices: vec![],
        };
        assert_eq!(mesh.influences(&submesh, 1).collect::<Vec<_>>(), [(0, 1.0)]);
    }

    #[test]
    fn what_cannot_be_drawn_is_refused() {
        assert_eq!(build(vec![0, 1], vec![7, 9]), Err(MeshError::Triangles(0)));
        assert_eq!(build(vec![0, 1, 3], vec![7, 9]), Err(MeshError::Index(0)));
        assert_eq!(build(vec![0, 1, 2], vec![7]), Err(MeshError::Bone(0)));
        let position = attribute(Usage::Position, Component::F32, 3, 0);
        let new = |stride, attributes, vertices| {
            Mesh::new(stride, attributes, vec![], [0.0; 3], vertices, vec![])
        };
        assert_eq!(new(0, vec![position], vec![]), Err(MeshError::Stride));
        assert_eq!(new(12, vec![position], vec![0; 13]), Err(MeshError::Stride));
        assert_eq!(
            new(8, vec![position], vec![]),
            Err(MeshError::Attribute(Usage::Position))
        );
        assert_eq!(
            new(24, vec![position, position], vec![]),
            Err(MeshError::Repeated(Usage::Position))
        );
        assert_eq!(new(12, vec![], vec![]), Err(MeshError::NoPosition));
    }

    #[test]
    fn a_number_that_is_not_one_is_refused() {
        let submesh = Submesh {
            skinning: Skinning::Single,
            bones: vec![],
            indices: vec![0, 0, 0],
        };
        let mesh = Mesh::new(
            12,
            vec![attribute(Usage::Position, Component::F32, 3, 0)],
            vec![],
            [0.0; 3],
            f32::NAN.to_le_bytes().repeat(3),
            vec![submesh],
        );
        assert_eq!(mesh, Err(MeshError::NotFinite));
    }
}
