//! Owned native geometry, bounding volumes, material, and texture resources.
//!
//! Pure CPU-owned data structures with no guest pointers, Vulkan handles, or
//! Zakuro dependencies. Every resource validates counts, ranges, finiteness,
//! and allocation limits at construction time before entering the scene store.

use crate::identity::MeshKey;
use crate::material::{Mapping, Stencil};

/// Monotonic revision of an uploaded CPU resource.
///
/// Bumped whenever a resource at the same key is replaced so renderers can
/// detect stale GPU buffers or descriptor bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceVersion(pub u64);

/// Cache-invalidation provenance for a decoded native resource.
///
/// Follows `docs/reconstruction/asset-pipeline.md`: any change in source
/// content digest, converter version, or schema version invalidates cached data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResourceFingerprint {
    pub source_digest: [u8; 32],
    pub converter_version: u32,
    pub schema_version: u32,
}

/// Opaque native material identifier, independent of guest pointers and GPU handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MaterialKey(pub u64);

/// Opaque native texture identifier, independent of guest pointers and GPU handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TextureKey(pub u64);

/// Coordinate space of a mesh's vertex positions.
///
/// Chapter 1 probes showed terrain batches using world-space positions while
/// moving model batches use local-space positions transformed by model/bone
/// matrices. Keeping this explicit prevents double-applying camera or world
/// transforms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoordinateSpace {
    Local,
    World,
}

/// Primitive topology of an index stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Topology {
    Triangles,
    TriangleStrip,
    TriangleFan,
}

/// Per-vertex skeletal skinning weights (up to 4 joints, matching PICA / glTF).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkinWeights {
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

/// Axis-aligned bounding box in 3D space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    /// Computes the tight bounding box enclosing a non-empty slice of finite points.
    pub fn from_points(points: &[[f32; 3]]) -> Result<Self, GeometryError> {
        let Some(&first) = points.first() else {
            return Err(GeometryError::EmptyPositions);
        };
        if !first.iter().all(|v| v.is_finite()) {
            return Err(GeometryError::NonFiniteData);
        }
        let mut min = first;
        let mut max = first;
        for &p in &points[1..] {
            if !p.iter().all(|v| v.is_finite()) {
                return Err(GeometryError::NonFiniteData);
            }
            for axis in 0..3 {
                if p[axis] < min[axis] {
                    min[axis] = p[axis];
                }
                if p[axis] > max[axis] {
                    max[axis] = p[axis];
                }
            }
        }
        Ok(Self { min, max })
    }

    pub fn center(&self) -> [f32; 3] {
        [
            0.5 * (self.min[0] + self.max[0]),
            0.5 * (self.min[1] + self.max[1]),
            0.5 * (self.min[2] + self.max[2]),
        ]
    }

    pub fn extents(&self) -> [f32; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            min: [
                self.min[0].min(other.min[0]),
                self.min[1].min(other.min[1]),
                self.min[2].min(other.min[2]),
            ],
            max: [
                self.max[0].max(other.max[0]),
                self.max[1].max(other.max[1]),
                self.max[2].max(other.max[2]),
            ],
        }
    }

    /// Transforms the 8 corners of this box by a row-major 3x4 affine matrix
    /// and returns the enclosing axis-aligned bounding box.
    pub fn transform_3x4(&self, m: &[f32; 12]) -> Result<Self, GeometryError> {
        if !m.iter().all(|v| v.is_finite()) {
            return Err(GeometryError::NonFiniteData);
        }
        let xs = [self.min[0], self.max[0]];
        let ys = [self.min[1], self.max[1]];
        let zs = [self.min[2], self.max[2]];
        let mut corners = [[0.0f32; 3]; 8];
        let mut idx = 0;
        for &x in &xs {
            for &y in &ys {
                for &z in &zs {
                    corners[idx] = [
                        m[0] * x + m[1] * y + m[2] * z + m[3],
                        m[4] * x + m[5] * y + m[6] * z + m[7],
                        m[8] * x + m[9] * y + m[10] * z + m[11],
                    ];
                    idx += 1;
                }
            }
        }
        Self::from_points(&corners)
    }

    /// Computes a conservative enclosing bounding sphere.
    pub fn bounding_sphere(&self) -> BoundingSphere {
        let center = self.center();
        let dx = self.max[0] - center[0];
        let dy = self.max[1] - center[1];
        let dz = self.max[2] - center[2];
        BoundingSphere {
            center,
            radius: (dx * dx + dy * dy + dz * dz).sqrt(),
        }
    }
}

/// Conservative bounding sphere in 3D space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoundingSphere {
    pub center: [f32; 3],
    pub radius: f32,
}

/// Validation caps enforced before accepting decoded geometry or textures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceLimits {
    pub max_vertices: usize,
    pub max_indices: usize,
    pub max_texture_dimension: u32,
    pub max_mip_levels: usize,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_vertices: 1_000_000,
            max_indices: 3_000_000,
            max_texture_dimension: 8192,
            max_mip_levels: 14,
        }
    }
}

/// Validation failure when constructing native geometry, material, or texture resources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeometryError {
    EmptyPositions,
    EmptyIndices,
    TooManyVertices { count: usize, limit: usize },
    TooManyIndices { count: usize, limit: usize },
    InvalidIndexCount { topology: Topology, count: usize },
    IndexOutOfBounds { index: u32, vertex_count: usize },
    AttributeLengthMismatch {
        attribute: &'static str,
        expected: usize,
        actual: usize,
    },
    NonFiniteData,
    NegativeSkinWeight,
    InvalidAlphaCutoff,
    ZeroTextureDimension,
    TextureDimensionExceeded { width: u32, height: u32, limit: u32 },
    EmptyMipChain,
    TooManyMipLevels { count: usize, limit: usize },
    UnequalCubeFaces,
    MipByteLengthMismatch {
        level: usize,
        expected: usize,
        actual: usize,
    },
    InvalidStreamLayout,
    InvalidScale,
    BufferTooShort {
        required: usize,
        actual: usize,
    },
}

/// Scalar component encoding inside a raw PICA/CMDL vertex buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttributeComponent {
    I8,
    U8,
    I16,
    U16,
    F32,
}

impl AttributeComponent {
    pub const fn byte_size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::F32 => 4,
        }
    }
}

/// Layout of one strided attribute stream inside a raw little-endian vertex buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeStreamLayout {
    pub offset: usize,
    pub stride: usize,
    pub component: AttributeComponent,
    /// Per-attribute dequantization scale (e.g. CMDL attribute scale; use `1.0` for `F32`).
    pub scale: f32,
}

/// Raw index element encoding inside a PICA/CMDL index stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IndexFormat {
    U8,
    U16,
    U32,
}

impl IndexFormat {
    pub const fn byte_size(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16 => 2,
            Self::U32 => 4,
        }
    }
}

fn read_component(bytes: &[u8], offset: usize, component: AttributeComponent) -> f32 {
    match component {
        AttributeComponent::I8 => (bytes[offset] as i8) as f32,
        AttributeComponent::U8 => bytes[offset] as f32,
        AttributeComponent::I16 => {
            i16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as f32
        }
        AttributeComponent::U16 => {
            u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as f32
        }
        AttributeComponent::F32 => f32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]),
    }
}

fn decode_vec_stream<const N: usize>(
    bytes: &[u8],
    vertex_count: usize,
    layout: AttributeStreamLayout,
) -> Result<Vec<[f32; N]>, GeometryError> {
    if !layout.scale.is_finite() {
        return Err(GeometryError::InvalidScale);
    }
    let comp_size = layout.component.byte_size();
    let elem_bytes = comp_size
        .checked_mul(N)
        .ok_or(GeometryError::InvalidStreamLayout)?;
    if vertex_count == 0 {
        return Ok(Vec::new());
    }
    if layout.stride < elem_bytes {
        return Err(GeometryError::InvalidStreamLayout);
    }
    let last_offset = (vertex_count - 1)
        .checked_mul(layout.stride)
        .and_then(|span| layout.offset.checked_add(span))
        .and_then(|start| start.checked_add(elem_bytes))
        .ok_or(GeometryError::InvalidStreamLayout)?;
    if last_offset > bytes.len() {
        return Err(GeometryError::BufferTooShort {
            required: last_offset,
            actual: bytes.len(),
        });
    }

    let mut out = Vec::with_capacity(vertex_count);
    for i in 0..vertex_count {
        let base = layout.offset + i * layout.stride;
        let mut v = [0.0f32; N];
        for (c, slot) in v.iter_mut().enumerate() {
            let val = read_component(bytes, base + c * comp_size, layout.component) * layout.scale;
            if !val.is_finite() {
                return Err(GeometryError::NonFiniteData);
            }
            *slot = val;
        }
        out.push(v);
    }
    Ok(out)
}

/// Decodes a strided 2-component attribute stream (e.g. UVs) into finite `[f32; 2]`.
pub fn decode_vec2_stream(
    bytes: &[u8],
    vertex_count: usize,
    layout: AttributeStreamLayout,
) -> Result<Vec<[f32; 2]>, GeometryError> {
    decode_vec_stream::<2>(bytes, vertex_count, layout)
}

/// Decodes a strided 3-component attribute stream (e.g. positions or normals) into finite `[f32; 3]`.
pub fn decode_vec3_stream(
    bytes: &[u8],
    vertex_count: usize,
    layout: AttributeStreamLayout,
) -> Result<Vec<[f32; 3]>, GeometryError> {
    decode_vec_stream::<3>(bytes, vertex_count, layout)
}

/// Decodes a strided 4-component attribute stream (e.g. vertex colors) into finite `[f32; 4]`.
pub fn decode_vec4_stream(
    bytes: &[u8],
    vertex_count: usize,
    layout: AttributeStreamLayout,
) -> Result<Vec<[f32; 4]>, GeometryError> {
    decode_vec_stream::<4>(bytes, vertex_count, layout)
}

/// Decodes a raw little-endian index buffer (`U8`, `U16`, or `U32`) into `Vec<u32>`.
pub fn decode_index_stream(
    bytes: &[u8],
    index_count: usize,
    offset: usize,
    format: IndexFormat,
) -> Result<Vec<u32>, GeometryError> {
    let elem = format.byte_size();
    let required = index_count
        .checked_mul(elem)
        .and_then(|span| offset.checked_add(span))
        .ok_or(GeometryError::InvalidStreamLayout)?;
    if required > bytes.len() {
        return Err(GeometryError::BufferTooShort {
            required,
            actual: bytes.len(),
        });
    }
    let mut out = Vec::with_capacity(index_count);
    for i in 0..index_count {
        let base = offset + i * elem;
        let idx = match format {
            IndexFormat::U8 => u32::from(bytes[base]),
            IndexFormat::U16 => u32::from(u16::from_le_bytes([bytes[base], bytes[base + 1]])),
            IndexFormat::U32 => u32::from_le_bytes([
                bytes[base],
                bytes[base + 1],
                bytes[base + 2],
                bytes[base + 3],
            ]),
        };
        out.push(idx);
    }
    Ok(out)
}

/// Descriptor for one float attribute inside an interleaved GPU vertex buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedVertexAttribute {
    pub location: u32,
    pub offset: u32,
    pub component_count: u32,
}

/// Interleaved little-endian float vertex layout ready for Vulkan `VkVertexInputBindingDescription`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackedVertexLayout {
    pub stride: u32,
    pub attributes: &'static [PackedVertexAttribute],
}

/// R4 unlit vertex layout: `location 0 = position (vec3)` (stride 12 bytes).
pub const UNLIT_VERTEX_LAYOUT: PackedVertexLayout = PackedVertexLayout {
    stride: 12,
    attributes: &[PackedVertexAttribute {
        location: 0,
        offset: 0,
        component_count: 3,
    }],
};

/// Standard interleaved vertex layout: position (vec3), normal (vec3), uv0 (vec2), color (vec4) (stride 48 bytes).
pub const STANDARD_VERTEX_LAYOUT: PackedVertexLayout = PackedVertexLayout {
    stride: 48,
    attributes: &[
        PackedVertexAttribute {
            location: 0,
            offset: 0,
            component_count: 3,
        },
        PackedVertexAttribute {
            location: 1,
            offset: 12,
            component_count: 3,
        },
        PackedVertexAttribute {
            location: 2,
            offset: 24,
            component_count: 2,
        },
        PackedVertexAttribute {
            location: 3,
            offset: 32,
            component_count: 4,
        },
    ],
};

/// Validated, CPU-owned indexed mesh geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshGeometry {
    key: MeshKey,
    version: ResourceVersion,
    coordinate_space: CoordinateSpace,
    topology: Topology,
    positions: Vec<[f32; 3]>,
    normals: Option<Vec<[f32; 3]>>,
    tangents: Option<Vec<[f32; 3]>>,
    uv0: Option<Vec<[f32; 2]>>,
    uv_sets: [Option<Vec<[f32; 2]>>; 3],
    colors: Option<Vec<[f32; 4]>>,
    skin_weights: Option<Vec<SkinWeights>>,
    indices: Vec<u32>,
    bounds: Aabb,
    square_shares: [f32; 3],
    fingerprint: Option<ResourceFingerprint>,
    debug_name: Option<String>,
}

/// Unvalidated inputs passed to [`MeshGeometry::new`].
#[derive(Clone, Debug, PartialEq)]
pub struct MeshGeometryDesc {
    pub key: MeshKey,
    pub version: ResourceVersion,
    pub coordinate_space: CoordinateSpace,
    pub topology: Topology,
    pub positions: Vec<[f32; 3]>,
    pub normals: Option<Vec<[f32; 3]>>,
    pub uv0: Option<Vec<[f32; 2]>>,
    pub colors: Option<Vec<[f32; 4]>>,
    pub skin_weights: Option<Vec<SkinWeights>>,
    pub indices: Vec<u32>,
}

impl MeshGeometry {
    /// Validates and constructs a [`MeshGeometry`] using [`ResourceLimits::default`].
    pub fn new(desc: MeshGeometryDesc) -> Result<Self, GeometryError> {
        Self::with_limits(desc, ResourceLimits::default())
    }

    /// Validates and constructs a [`MeshGeometry`] against explicit [`ResourceLimits`].
    pub fn with_limits(
        desc: MeshGeometryDesc,
        limits: ResourceLimits,
    ) -> Result<Self, GeometryError> {
        let vertex_count = desc.positions.len();
        if vertex_count == 0 {
            return Err(GeometryError::EmptyPositions);
        }
        if vertex_count > limits.max_vertices {
            return Err(GeometryError::TooManyVertices {
                count: vertex_count,
                limit: limits.max_vertices,
            });
        }
        let index_count = desc.indices.len();
        if index_count == 0 {
            return Err(GeometryError::EmptyIndices);
        }
        if index_count > limits.max_indices {
            return Err(GeometryError::TooManyIndices {
                count: index_count,
                limit: limits.max_indices,
            });
        }
        let valid_topology_count = match desc.topology {
            Topology::Triangles => index_count >= 3 && index_count.is_multiple_of(3),
            Topology::TriangleStrip | Topology::TriangleFan => index_count >= 3,
        };
        if !valid_topology_count {
            return Err(GeometryError::InvalidIndexCount {
                topology: desc.topology,
                count: index_count,
            });
        }

        let bounds = Aabb::from_points(&desc.positions)?;

        if let Some(ref normals) = desc.normals {
            validate_stream("normals", normals, vertex_count, |n| {
                n.iter().all(|v| v.is_finite())
            })?;
        }
        if let Some(ref uv0) = desc.uv0 {
            validate_stream("uv0", uv0, vertex_count, |uv| {
                uv.iter().all(|v| v.is_finite())
            })?;
        }
        if let Some(ref colors) = desc.colors {
            validate_stream("colors", colors, vertex_count, |c| {
                c.iter().all(|v| v.is_finite())
            })?;
        }
        if let Some(ref weights) = desc.skin_weights {
            if weights.len() != vertex_count {
                return Err(GeometryError::AttributeLengthMismatch {
                    attribute: "skin_weights",
                    expected: vertex_count,
                    actual: weights.len(),
                });
            }
            for sw in weights {
                if !sw.weights.iter().all(|v| v.is_finite()) {
                    return Err(GeometryError::NonFiniteData);
                }
                if sw.weights.iter().any(|&v| v < 0.0) {
                    return Err(GeometryError::NegativeSkinWeight);
                }
            }
        }

        for &index in &desc.indices {
            if (index as usize) >= vertex_count {
                return Err(GeometryError::IndexOutOfBounds {
                    index,
                    vertex_count,
                });
            }
        }

        let square_shares = crate::surface::square_shares(&desc.positions, &desc.indices);
        Ok(Self {
            square_shares,
            key: desc.key,
            version: desc.version,
            coordinate_space: desc.coordinate_space,
            topology: desc.topology,
            positions: desc.positions,
            normals: desc.normals,
            uv0: desc.uv0,
            tangents: None,
            uv_sets: [None, None, None],
            colors: desc.colors,
            skin_weights: desc.skin_weights,
            indices: desc.indices,
            bounds,
            fingerprint: None,
            debug_name: None,
        })
    }

    pub fn with_fingerprint(mut self, fingerprint: ResourceFingerprint) -> Self {
        self.fingerprint = Some(fingerprint);
        self
    }

    pub fn with_debug_name(mut self, name: impl Into<String>) -> Self {
        self.debug_name = Some(name.into());
        self
    }

    pub fn fingerprint(&self) -> Option<ResourceFingerprint> {
        self.fingerprint
    }

    pub fn debug_name(&self) -> Option<&str> {
        self.debug_name.as_deref()
    }

    pub fn key(&self) -> MeshKey {
        self.key
    }

    pub fn version(&self) -> ResourceVersion {
        self.version
    }

    pub(crate) fn set_version(&mut self, version: ResourceVersion) {
        self.version = version;
    }

    pub fn coordinate_space(&self) -> CoordinateSpace {
        self.coordinate_space
    }

    pub fn topology(&self) -> Topology {
        self.topology
    }

    pub fn positions(&self) -> &[[f32; 3]] {
        &self.positions
    }

    pub fn normals(&self) -> Option<&[[f32; 3]]> {
        self.normals.as_deref()
    }

    pub fn with_tangents(mut self, tangents: Option<Vec<[f32; 3]>>) -> Result<Self, GeometryError> {
        if let Some(ref tangents) = tangents {
            validate_stream("tangents", tangents, self.positions.len(), |t| {
                t.iter().all(|v| v.is_finite())
            })?;
        }
        self.tangents = tangents;
        Ok(self)
    }

    /// Along the texture's first coordinate, for normal maps.
    pub fn tangents(&self) -> Option<&[[f32; 3]]> {
        self.tangents.as_deref()
    }

    pub fn with_uv_sets(
        mut self,
        uv_sets: [Option<Vec<[f32; 2]>>; 3],
    ) -> Result<Self, GeometryError> {
        let vertex_count = self.positions.len();
        for (idx, stream) in uv_sets.iter().enumerate() {
            if let Some(ref uvs) = stream {
                let name = match idx {
                    0 => "uv0",
                    1 => "uv1",
                    _ => "uv2",
                };
                validate_stream(name, uvs, vertex_count, |uv| {
                    uv.iter().all(|v| v.is_finite())
                })?;
            }
        }
        self.uv_sets = uv_sets;
        Ok(self)
    }

    pub fn uv0(&self) -> Option<&[[f32; 2]]> {
        self.uv0.as_deref()
    }

    /// Returns raw texture coordinate channel `0..=2`. Falls back to `uv0` for channel `0`.
    pub fn uv_set(&self, channel: usize) -> Option<&[[f32; 2]]> {
        match self.uv_sets.get(channel) {
            Some(Some(v)) => Some(v.as_slice()),
            _ if channel == 0 => self.uv0.as_deref(),
            _ => None,
        }
    }

    pub fn colors(&self) -> Option<&[[f32; 4]]> {
        self.colors.as_deref()
    }

    pub fn skin_weights(&self) -> Option<&[SkinWeights]> {
        self.skin_weights.as_deref()
    }

    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    pub fn bounds(&self) -> Aabb {
        self.bounds
    }

    /// The share of its area that is square to each of its axes, within about 18 degrees.
    pub fn square_shares(&self) -> [f32; 3] {
        self.square_shares
    }

    pub fn is_skinned(&self) -> bool {
        self.skin_weights.is_some()
    }

    /// Expands the index buffer into a flat triangle list, preserving winding
    /// order for strips and fans.
    pub fn to_triangle_indices(&self) -> Vec<u32> {
        match self.topology {
            Topology::Triangles => self.indices.clone(),
            Topology::TriangleStrip => {
                let tri_count = self.indices.len() - 2;
                let mut out = Vec::with_capacity(tri_count * 3);
                for i in 0..tri_count {
                    let (a, b, c) = if i % 2 == 0 {
                        (self.indices[i], self.indices[i + 1], self.indices[i + 2])
                    } else {
                        (self.indices[i + 1], self.indices[i], self.indices[i + 2])
                    };
                    if a != b && b != c && a != c {
                        out.extend_from_slice(&[a, b, c]);
                    }
                }
                out
            }
            Topology::TriangleFan => {
                let tri_count = self.indices.len() - 2;
                let mut out = Vec::with_capacity(tri_count * 3);
                let root = self.indices[0];
                for i in 1..self.indices.len() - 1 {
                    let b = self.indices[i];
                    let c = self.indices[i + 1];
                    if root != b && b != c && root != c {
                        out.extend_from_slice(&[root, b, c]);
                    }
                }
                out
            }
        }
    }

    /// Packs vertex positions into little-endian bytes matching [`UNLIT_VERTEX_LAYOUT`].
    pub fn pack_unlit_vertices_le(&self) -> Vec<u8> {
        let mut out =
            Vec::with_capacity(self.positions.len() * UNLIT_VERTEX_LAYOUT.stride as usize);
        for p in &self.positions {
            for &coord in p {
                out.extend_from_slice(&coord.to_le_bytes());
            }
        }
        out
    }

    /// Packs position, normal, uv0, and vertex color into little-endian bytes
    /// matching [`STANDARD_VERTEX_LAYOUT`]. Missing optional streams default to
    /// normal `[0, 0, 1]`, uv0 `[0, 0]`, and white color `[1, 1, 1, 1]`.
    pub fn pack_standard_vertices_le(&self) -> Vec<u8> {
        let mut out =
            Vec::with_capacity(self.positions.len() * STANDARD_VERTEX_LAYOUT.stride as usize);
        for i in 0..self.positions.len() {
            for &coord in &self.positions[i] {
                out.extend_from_slice(&coord.to_le_bytes());
            }
            let normal = self.normals.as_ref().map_or([0.0, 0.0, 1.0], |n| n[i]);
            for coord in normal {
                out.extend_from_slice(&coord.to_le_bytes());
            }
            let uv = self.uv0.as_ref().map_or([0.0, 0.0], |u| u[i]);
            for coord in uv {
                out.extend_from_slice(&coord.to_le_bytes());
            }
            let color = self
                .colors
                .as_ref()
                .map_or([1.0, 1.0, 1.0, 1.0], |c| c[i]);
            for coord in color {
                out.extend_from_slice(&coord.to_le_bytes());
            }
        }
        out
    }

    /// Triangulates and packs indices as little-endian `u32` bytes (`VK_INDEX_TYPE_UINT32`).
    pub fn pack_triangle_indices_le(&self) -> Vec<u8> {
        let tris = self.to_triangle_indices();
        let mut out = Vec::with_capacity(tris.len() * 4);
        for idx in tris {
            out.extend_from_slice(&idx.to_le_bytes());
        }
        out
    }
}

fn validate_stream<T>(
    attribute: &'static str,
    stream: &[T],
    expected: usize,
    is_finite: impl Fn(&T) -> bool,
) -> Result<(), GeometryError> {
    if stream.len() != expected {
        return Err(GeometryError::AttributeLengthMismatch {
            attribute,
            expected,
            actual: stream.len(),
        });
    }
    if !stream.iter().all(is_finite) {
        return Err(GeometryError::NonFiniteData);
    }
    Ok(())
}

/// Alpha blending mode for a native material.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlphaMode {
    Opaque,
    Mask { cutoff: f32 },
    Blend,
}

/// Back-face culling mode for a native material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CullMode {
    None,
    Back,
    Front,
}

/// Depth or alpha comparison operator matching PICA200 and Vulkan conventions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CompareOp {
    Never,
    Always,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

/// Blend equation matching PICA200 and Vulkan conventions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BlendOp {
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}

/// Blend factor matching PICA200 and Vulkan conventions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BlendFactor {
    Zero,
    One,
    SrcColor,
    OneMinusSrcColor,
    DstColor,
    OneMinusDstColor,
    SrcAlpha,
    OneMinusSrcAlpha,
    DstAlpha,
    OneMinusDstAlpha,
    ConstantColor,
    OneMinusConstantColor,
    ConstantAlpha,
    OneMinusConstantAlpha,
    SrcAlphaSaturate,
}

/// Exact per-channel blend configuration for a native material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlendState {
    pub enabled: bool,
    pub color_op: BlendOp,
    pub src_color: BlendFactor,
    pub dst_color: BlendFactor,
    pub alpha_op: BlendOp,
    pub src_alpha: BlendFactor,
    pub dst_alpha: BlendFactor,
}

impl BlendState {
    pub const OPAQUE: Self = Self {
        enabled: false,
        color_op: BlendOp::Add,
        src_color: BlendFactor::One,
        dst_color: BlendFactor::Zero,
        alpha_op: BlendOp::Add,
        src_alpha: BlendFactor::One,
        dst_alpha: BlendFactor::Zero,
    };

    pub const ALPHA_BLEND: Self = Self {
        enabled: true,
        color_op: BlendOp::Add,
        src_color: BlendFactor::SrcAlpha,
        dst_color: BlendFactor::OneMinusSrcAlpha,
        alpha_op: BlendOp::Add,
        src_alpha: BlendFactor::One,
        dst_alpha: BlendFactor::OneMinusSrcAlpha,
    };

    pub const ADDITIVE: Self = Self {
        enabled: true,
        color_op: BlendOp::Add,
        src_color: BlendFactor::SrcAlpha,
        dst_color: BlendFactor::One,
        alpha_op: BlendOp::Add,
        src_alpha: BlendFactor::One,
        dst_alpha: BlendFactor::One,
    };
}

/// Texture sampler wrapping mode per axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WrapMode {
    Clamp,
    Border,
    Repeat,
    Mirror,
}

/// Binding description for one of the PICA200's three texture units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureUnitBinding {
    /// `None` if the image is missing or its coordinates cannot be made.
    pub texture: Option<TextureKey>,
    /// Coordinates made from the normal or the place use no `uv_channel`.
    pub mapping: Mapping,
    pub texture_matrix: [f32; 6],
    pub wrap: [WrapMode; 2],
    pub filter: TextureFilter,
    pub uv_channel: u8,
    /// reads the six faces of a cube map, with the coordinates as a direction
    pub cube: bool,
}

/// How a unit blends texels and picks among a texture's sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextureFilter {
    pub linear_magnify: bool,
    pub linear_minify: bool,
    /// blends two sizes, or else takes the nearer one
    pub linear_mipmaps: bool,
    /// added to the level, in 256ths
    pub bias: i16,
    /// The first and last level it may use. With the same for both, it magnifies.
    pub levels: [u8; 2],
    /// what is past an edge that wraps to the border
    pub border: BorderColor,
}

/// The colors Vulkan's samplers have for a border. The game has any, of which these are the nearest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BorderColor {
    #[default]
    Transparent,
    Black,
    White,
}

impl BorderColor {
    pub fn nearest([r, g, b, a]: [u8; 4]) -> BorderColor {
        match (u32::from(r) + u32::from(g) + u32::from(b)) / 3 {
            _ if a < 128 => BorderColor::Transparent,
            0..128 => BorderColor::Black,
            _ => BorderColor::White,
        }
    }
}

/// Linear, and only the first level.
impl Default for TextureFilter {
    fn default() -> Self {
        Self {
            linear_magnify: true,
            linear_minify: true,
            linear_mipmaps: false,
            bias: 0,
            levels: [0, 0],
            border: BorderColor::Transparent,
        }
    }
}

/// Decoded 6-stage PICA200 TEV texture combiner state attached to a material.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TevState {
    pub stages: [crate::material::Stage; 6],
    pub buffer_color: [u8; 4],
}

/// Leaves texture coordinates as they are.
pub const IDENTITY_TEXTURE_MATRIX: [f32; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

/// Applies a [`MaterialResource::texture_matrix`], as the vertex shader should.
pub fn transform_uv(m: &[f32; 6], [u, v]: [f32; 2]) -> [f32; 2] {
    [m[0] * u + m[1] * v + m[2], m[3] * u + m[4] * v + m[5]]
}

/// Validated, CPU-owned material description.
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialResource {
    pub key: MaterialKey,
    pub version: ResourceVersion,
    pub base_color: [f32; 4],
    pub albedo_texture: Option<TextureKey>,
    /// Row-major 2x3 matrix from the mesh's `uv0` to `albedo_texture`,
    /// multiplied by (u, v, 1). It changes each tick when a texture scrolls.
    pub texture_matrix: [f32; 6],
    pub alpha_mode: AlphaMode,
    pub cull_mode: CullMode,
    /// Exact blend equation and factors (independent of `alpha_mode`).
    pub blend: BlendState,
    pub blend_constant: [f32; 4],
    pub depth_test: Option<CompareOp>,
    pub depth_write: bool,
    pub stencil: Option<Stencil>,
    /// Independent alpha test (kept even when blending is enabled).
    pub alpha_test: Option<(CompareOp, f32)>,
    pub wrap: [WrapMode; 2],
    pub texture_units: [Option<TextureUnitBinding>; 3],
    pub tev: Option<TevState>,
    /// How a vertex's color comes from the material's, the mesh's and the scene's.
    /// Without it, `base_color` times the mesh's.
    pub vertex_color: Option<VertexColor>,
    /// `true` for R4 unlit comparison passes; `false` when lit shading is enabled.
    pub unlit: bool,
    pub fingerprint: Option<ResourceFingerprint>,
    pub debug_name: Option<String>,
}

/// What the game's vertex shader does for the color it gives the combiners.
///
/// The alpha is `base_color`'s, times the mesh's if it has any. The color is the
/// mesh's times `mesh_share`, plus `base_color` times the scene's hemisphere light.
/// A mesh with neither gets `base_color`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VertexColor {
    /// the alpha of the material's ambient color
    pub mesh_share: f32,
    pub hemisphere: bool,
    /// the hemisphere light is multiplied by the vertex's alpha, as shade
    pub shaded: bool,
}

impl VertexColor {
    /// `ambient` and `flags` are the material's own.
    pub fn new(ambient: [f32; 4], flags: u32) -> VertexColor {
        VertexColor {
            mesh_share: ambient[3],
            hemisphere: flags & 4 != 0,
            shaded: flags & 8 != 0,
        }
    }
}

impl MaterialResource {
    pub fn new(
        key: MaterialKey,
        version: ResourceVersion,
        base_color: [f32; 4],
        albedo_texture: Option<TextureKey>,
        alpha_mode: AlphaMode,
        cull_mode: CullMode,
        unlit: bool,
    ) -> Result<Self, GeometryError> {
        if !base_color.iter().all(|v| v.is_finite()) {
            return Err(GeometryError::NonFiniteData);
        }
        if let AlphaMode::Mask { cutoff } = alpha_mode {
            if !cutoff.is_finite() || !(0.0..=1.0).contains(&cutoff) {
                return Err(GeometryError::InvalidAlphaCutoff);
            }
        }
        let (blend, depth_write, alpha_test) = match alpha_mode {
            AlphaMode::Opaque => (BlendState::OPAQUE, true, None),
            AlphaMode::Mask { cutoff } => (
                BlendState::OPAQUE,
                true,
                Some((CompareOp::GreaterEqual, cutoff)),
            ),
            AlphaMode::Blend => (BlendState::ALPHA_BLEND, false, None),
        };
        Ok(Self {
            key,
            version,
            base_color,
            albedo_texture,
            texture_matrix: IDENTITY_TEXTURE_MATRIX,
            alpha_mode,
            cull_mode,
            blend,
            blend_constant: [0.0; 4],
            depth_test: Some(CompareOp::Less),
            depth_write,
            stencil: None,
            alpha_test,
            wrap: [WrapMode::Repeat; 2],
            texture_units: [None; 3],
            tev: None,
            vertex_color: None,
            unlit,
            fingerprint: None,
            debug_name: None,
        })
    }

    /// Takes the game's 3x4 matrix, whose third column meets a coordinate that is 0.
    pub fn with_texture_matrix(mut self, matrix: [f32; 12]) -> Result<Self, GeometryError> {
        let [a, b, _, c, d, e, _, f, ..] = matrix;
        self.texture_matrix = [a, b, c, d, e, f];
        if !self.texture_matrix.iter().all(|v| v.is_finite()) {
            return Err(GeometryError::NonFiniteData);
        }
        Ok(self)
    }

    pub fn with_fingerprint(mut self, fingerprint: ResourceFingerprint) -> Self {
        self.fingerprint = Some(fingerprint);
        self
    }

    pub fn with_debug_name(mut self, name: impl Into<String>) -> Self {
        self.debug_name = Some(name.into());
        self
    }

    pub fn fingerprint(&self) -> Option<ResourceFingerprint> {
        self.fingerprint
    }

    pub fn debug_name(&self) -> Option<&str> {
        self.debug_name.as_deref()
    }
}

/// Pixel format of a decoded CPU texture resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextureFormat {
    Rgba8Unorm,
    Rgba8Srgb,
    R8Unorm,
}

impl TextureFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8Unorm | Self::Rgba8Srgb => 4,
            Self::R8Unorm => 1,
        }
    }
}

/// Validated, CPU-owned texture mip chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextureResource {
    key: TextureKey,
    version: ResourceVersion,
    width: u32,
    height: u32,
    format: TextureFormat,
    mip_levels: Vec<Vec<u8>>,
    cube_faces: Vec<Vec<Vec<u8>>>,
    fingerprint: Option<ResourceFingerprint>,
    debug_name: Option<String>,
    /// It replaces one of the game's that has a single size, and its smaller sizes are not the game's.
    stands_in: bool,
}

impl TextureResource {
    pub fn new(
        key: TextureKey,
        version: ResourceVersion,
        width: u32,
        height: u32,
        format: TextureFormat,
        mip_levels: Vec<Vec<u8>>,
    ) -> Result<Self, GeometryError> {
        Self::with_limits(
            key,
            version,
            width,
            height,
            format,
            mip_levels,
            ResourceLimits::default(),
        )
    }

    pub fn with_limits(
        key: TextureKey,
        version: ResourceVersion,
        width: u32,
        height: u32,
        format: TextureFormat,
        mip_levels: Vec<Vec<u8>>,
        limits: ResourceLimits,
    ) -> Result<Self, GeometryError> {
        if width == 0 || height == 0 {
            return Err(GeometryError::ZeroTextureDimension);
        }
        if width > limits.max_texture_dimension || height > limits.max_texture_dimension {
            return Err(GeometryError::TextureDimensionExceeded {
                width,
                height,
                limit: limits.max_texture_dimension,
            });
        }
        if mip_levels.is_empty() {
            return Err(GeometryError::EmptyMipChain);
        }
        if mip_levels.len() > limits.max_mip_levels {
            return Err(GeometryError::TooManyMipLevels {
                count: mip_levels.len(),
                limit: limits.max_mip_levels,
            });
        }

        let bpp = format.bytes_per_pixel();
        let mut mip_w = width;
        let mut mip_h = height;
        for (level, bytes) in mip_levels.iter().enumerate() {
            let expected = (mip_w as usize)
                .saturating_mul(mip_h as usize)
                .saturating_mul(bpp);
            if bytes.len() != expected {
                return Err(GeometryError::MipByteLengthMismatch {
                    level,
                    expected,
                    actual: bytes.len(),
                });
            }
            mip_w = (mip_w / 2).max(1);
            mip_h = (mip_h / 2).max(1);
        }

        Ok(Self {
            key,
            version,
            width,
            height,
            format,
            mip_levels,
            stands_in: false,
            cube_faces: Vec::new(),
            fingerprint: None,
            debug_name: None,
        })
    }

    pub fn with_fingerprint(mut self, fingerprint: ResourceFingerprint) -> Self {
        self.fingerprint = Some(fingerprint);
        self
    }

    pub fn with_debug_name(mut self, name: impl Into<String>) -> Self {
        self.debug_name = Some(name.into());
        self
    }

    pub fn fingerprint(&self) -> Option<ResourceFingerprint> {
        self.fingerprint
    }

    pub fn debug_name(&self) -> Option<&str> {
        self.debug_name.as_deref()
    }

    pub fn key(&self) -> TextureKey {
        self.key
    }

    pub fn version(&self) -> ResourceVersion {
        self.version
    }

    pub(crate) fn set_version(&mut self, version: ResourceVersion) {
        self.version = version;
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn format(&self) -> TextureFormat {
        self.format
    }

    /// A cube map of six square images with their mipmaps: +X, -X, +Y, -Y, +Z and -Z.
    pub fn cube(
        key: TextureKey,
        version: ResourceVersion,
        size: u32,
        format: TextureFormat,
        faces: [Vec<Vec<u8>>; 6],
    ) -> Result<Self, GeometryError> {
        let [first, rest @ ..] = faces;
        let count = first.len();
        let mut made = Self::new(key, version, size, size, format, first)?;
        for face in &rest {
            // each is as good as the first
            Self::new(key, version, size, size, format, face.clone())?;
            if face.len() != count {
                return Err(GeometryError::UnequalCubeFaces);
            }
        }
        made.cube_faces = rest.into();
        Ok(made)
    }

    /// `bytes` has `faces` images, 1 or 6 for a cube, one after another. Each has its
    /// `levels` one after another, biggest first.
    pub fn from_bytes(
        key: TextureKey,
        version: ResourceVersion,
        [width, height]: [u32; 2],
        format: TextureFormat,
        [faces, levels]: [usize; 2],
        bytes: &[u8],
    ) -> Result<Self, GeometryError> {
        let mut rest = bytes;
        let mut image = || -> Vec<Vec<u8>> {
            let level = |level: usize| {
                let side = |size: u32| (size as usize >> level).max(1);
                let size = side(width) * side(height) * format.bytes_per_pixel();
                // too few bytes make a level that is refused below
                let (level, after) = rest.split_at(size.min(rest.len()));
                rest = after;
                level.to_vec()
            };
            (0..levels.min(32)).map(level).collect()
        };
        let made = if faces == 6 && width == height {
            let images = std::array::from_fn(|_| image());
            Self::cube(key, version, width, format, images)
        } else {
            Self::new(key, version, width, height, format, image())
        }?;
        if !rest.is_empty() {
            return Err(GeometryError::MipByteLengthMismatch {
                level: levels,
                expected: bytes.len() - rest.len(),
                actual: bytes.len(),
            });
        }
        Ok(made)
    }

    /// The levels of the five images after `mip_levels`' in a cube map, or nothing.
    pub fn cube_faces(&self) -> &[Vec<Vec<u8>>] {
        &self.cube_faces
    }

    /// Marks a picture of a player's pack or a finer sheet of the font, which stands in for a texture of the game's with
    /// a single size.
    pub fn standing_in(mut self) -> Self {
        self.stands_in = true;
        self
    }

    /// How many sizes it has that the game knows nothing of, or else none.
    pub fn finer_levels(&self) -> usize {
        if self.stands_in { self.mip_levels.len() } else { 0 }
    }

    pub fn mip_levels(&self) -> &[Vec<u8>] {
        &self.mip_levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{AssetKey, MeshPart};

    fn sample_key() -> MeshKey {
        MeshKey {
            asset: AssetKey(0x1716_8490),
            part: MeshPart(0),
        }
    }

    fn unit_quad_desc(topology: Topology, indices: Vec<u32>) -> MeshGeometryDesc {
        MeshGeometryDesc {
            key: sample_key(),
            version: ResourceVersion(1),
            coordinate_space: CoordinateSpace::Local,
            topology,
            positions: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 4.0, 0.0],
                [2.0, 4.0, 0.0],
            ],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices,
        }
    }

    #[test]
    fn mesh_geometry_computes_bounds_and_triangulates_strip_and_fan() {
        let strip =
            MeshGeometry::new(unit_quad_desc(Topology::TriangleStrip, vec![0, 1, 2, 3])).unwrap();
        assert_eq!(
            strip.bounds(),
            Aabb {
                min: [0.0, 0.0, 0.0],
                max: [2.0, 4.0, 0.0],
            }
        );
        assert_eq!(strip.bounds().center(), [1.0, 2.0, 0.0]);
        assert_eq!(strip.to_triangle_indices(), vec![0, 1, 2, 2, 1, 3]);

        let fan =
            MeshGeometry::new(unit_quad_desc(Topology::TriangleFan, vec![0, 1, 3, 2])).unwrap();
        assert_eq!(fan.to_triangle_indices(), vec![0, 1, 3, 0, 3, 2]);
    }

    #[test]
    fn mesh_geometry_rejects_invalid_indices_attributes_and_limits() {
        let mut bad_idx = unit_quad_desc(Topology::Triangles, vec![0, 1, 9]);
        assert_eq!(
            MeshGeometry::new(bad_idx.clone()),
            Err(GeometryError::IndexOutOfBounds {
                index: 9,
                vertex_count: 4,
            })
        );

        bad_idx.indices = vec![0, 1, 2, 3];
        assert_eq!(
            MeshGeometry::new(bad_idx),
            Err(GeometryError::InvalidIndexCount {
                topology: Topology::Triangles,
                count: 4,
            })
        );

        let mut bad_uv = unit_quad_desc(Topology::Triangles, vec![0, 1, 2]);
        bad_uv.uv0 = Some(vec![[0.0, 0.0]]);
        assert_eq!(
            MeshGeometry::new(bad_uv),
            Err(GeometryError::AttributeLengthMismatch {
                attribute: "uv0",
                expected: 4,
                actual: 1,
            })
        );

        let mut bad_weight = unit_quad_desc(Topology::Triangles, vec![0, 1, 2]);
        bad_weight.skin_weights = Some(vec![
            SkinWeights {
                joints: [0, 0, 0, 0],
                weights: [-0.5, 1.5, 0.0, 0.0],
            };
            4
        ]);
        assert_eq!(
            MeshGeometry::new(bad_weight),
            Err(GeometryError::NegativeSkinWeight)
        );

        let limited = MeshGeometry::with_limits(
            unit_quad_desc(Topology::Triangles, vec![0, 1, 2]),
            ResourceLimits {
                max_vertices: 2,
                ..ResourceLimits::default()
            },
        );
        assert_eq!(
            limited,
            Err(GeometryError::TooManyVertices { count: 4, limit: 2 })
        );
    }

    #[test]
    fn aabb_transform_and_sphere_work_for_3x4_matrices() {
        let box_local = Aabb {
            min: [-1.0, -2.0, -3.0],
            max: [1.0, 2.0, 3.0],
        };
        let translate = [1.0, 0.0, 0.0, 10.0, 0.0, 1.0, 0.0, 20.0, 0.0, 0.0, 1.0, 30.0];
        let world = box_local.transform_3x4(&translate).unwrap();
        assert_eq!(
            world,
            Aabb {
                min: [9.0, 18.0, 27.0],
                max: [11.0, 22.0, 33.0],
            }
        );
        let sphere = world.bounding_sphere();
        assert_eq!(sphere.center, [10.0, 20.0, 30.0]);
        assert!((sphere.radius - (1.0f32 + 4.0 + 9.0).sqrt()).abs() < 1e-6);
    }

    #[test]
    fn material_and_texture_validate_inputs() {
        assert_eq!(
            MaterialResource::new(
                MaterialKey(1),
                ResourceVersion(1),
                [1.0, 1.0, 1.0, 1.0],
                None,
                AlphaMode::Mask { cutoff: 1.5 },
                CullMode::Back,
                true,
            ),
            Err(GeometryError::InvalidAlphaCutoff)
        );
        let plain = MaterialResource::new(
            MaterialKey(1),
            ResourceVersion(0),
            [1.0; 4],
            None,
            AlphaMode::Opaque,
            CullMode::None,
            true,
        )
        .unwrap();
        assert_eq!(plain.texture_matrix, IDENTITY_TEXTURE_MATRIX);
        let mut matrix = [0.0; 12];
        matrix[7] = f32::NAN;
        assert_eq!(
            plain.with_texture_matrix(matrix),
            Err(GeometryError::NonFiniteData)
        );

        let tex = TextureResource::new(
            TextureKey(7),
            ResourceVersion(1),
            4,
            2,
            TextureFormat::Rgba8Srgb,
            vec![vec![0u8; 4 * 2 * 4], vec![0u8; 2 * 4], vec![0u8; 4]],
        )
        .unwrap();
        assert_eq!(tex.mip_levels().len(), 3);

        assert_eq!(
            TextureResource::new(
                TextureKey(8),
                ResourceVersion(1),
                4,
                2,
                TextureFormat::Rgba8Unorm,
                vec![vec![0u8; 4 * 2 * 4], vec![0u8; 3]],
            ),
            Err(GeometryError::MipByteLengthMismatch {
                level: 1,
                expected: 8,
                actual: 3,
            })
        );
    }

    #[test]
    fn raw_vertex_and_index_stream_decoders_handle_quantized_pica_formats() {
        // Interleaved stride-10 buffer: 3x i16 position (6 bytes) + 2x u8 uv (2 bytes) + 2 bytes pad.
        let mut raw = Vec::new();
        for (pos, uv) in [([100i16, -200, 300], [64u8, 128]), ([400, 0, -100], [255, 0])] {
            for p in pos {
                raw.extend_from_slice(&p.to_le_bytes());
            }
            raw.extend_from_slice(&uv);
            raw.extend_from_slice(&[0u8; 2]);
        }

        let positions = decode_vec3_stream(
            &raw,
            2,
            AttributeStreamLayout {
                offset: 0,
                stride: 10,
                component: AttributeComponent::I16,
                scale: 0.01,
            },
        )
        .unwrap();
        assert!((positions[0][0] - 1.0).abs() < 1e-6);
        assert!((positions[0][1] + 2.0).abs() < 1e-6);
        assert!((positions[1][2] + 1.0).abs() < 1e-6);

        let uvs = decode_vec2_stream(
            &raw,
            2,
            AttributeStreamLayout {
                offset: 6,
                stride: 10,
                component: AttributeComponent::U8,
                scale: 1.0 / 255.0,
            },
        )
        .unwrap();
        assert!((uvs[1][0] - 1.0).abs() < 1e-6);
        assert_eq!(uvs[1][1], 0.0);

        // Short buffer rejected cleanly.
        assert_eq!(
            decode_vec3_stream(
                &raw[..12],
                2,
                AttributeStreamLayout {
                    offset: 0,
                    stride: 10,
                    component: AttributeComponent::I16,
                    scale: 1.0,
                },
            ),
            Err(GeometryError::BufferTooShort {
                required: 16,
                actual: 12,
            })
        );

        // Non-finite scale and undersized stride rejected cleanly.
        assert_eq!(
            decode_vec4_stream(
                &raw,
                1,
                AttributeStreamLayout {
                    offset: 0,
                    stride: 16,
                    component: AttributeComponent::F32,
                    scale: f32::NAN,
                },
            ),
            Err(GeometryError::InvalidScale)
        );
        assert_eq!(
            decode_vec3_stream(
                &raw,
                1,
                AttributeStreamLayout {
                    offset: 0,
                    stride: 4,
                    component: AttributeComponent::I16,
                    scale: 1.0,
                },
            ),
            Err(GeometryError::InvalidStreamLayout)
        );

        // U8, U16, and U32 index decoding.
        assert_eq!(
            decode_index_stream(&[0u8, 2, 1], 3, 0, IndexFormat::U8).unwrap(),
            vec![0, 2, 1]
        );
        let idx16: Vec<u8> = [3u16, 1, 2].into_iter().flat_map(u16::to_le_bytes).collect();
        assert_eq!(
            decode_index_stream(&idx16, 3, 0, IndexFormat::U16).unwrap(),
            vec![3, 1, 2]
        );
        let idx32: Vec<u8> = [10u32, 20, 30].into_iter().flat_map(u32::to_le_bytes).collect();
        assert_eq!(
            decode_index_stream(&idx32, 3, 0, IndexFormat::U32).unwrap(),
            vec![10, 20, 30]
        );
    }

    #[test]
    fn interleaved_gpu_packing_and_provenance_work() {
        let fp = ResourceFingerprint {
            source_digest: [0xAB; 32],
            converter_version: 1,
            schema_version: 2,
        };
        let mesh = MeshGeometry::new(unit_quad_desc(Topology::TriangleStrip, vec![0, 1, 2, 3]))
            .unwrap()
            .with_debug_name("stg_a01m02_01_shape3")
            .with_fingerprint(fp);

        let unlit = mesh.pack_unlit_vertices_le();
        assert_eq!(unlit.len(), 4 * UNLIT_VERTEX_LAYOUT.stride as usize);

        let standard = mesh.pack_standard_vertices_le();
        assert_eq!(standard.len(), 4 * STANDARD_VERTEX_LAYOUT.stride as usize);
        // Vertex 1 position starts at byte 48: [2.0, 0.0, 0.0]
        assert_eq!(
            f32::from_le_bytes(standard[48..52].try_into().unwrap()),
            2.0
        );
        // Default normal Z for vertex 0 at offset 12 + 8 = 20 is 1.0
        assert_eq!(
            f32::from_le_bytes(standard[20..24].try_into().unwrap()),
            1.0
        );
        // Default color alpha for vertex 0 at offset 32 + 12 = 44 is 1.0
        assert_eq!(
            f32::from_le_bytes(standard[44..48].try_into().unwrap()),
            1.0
        );

        let idx_bytes = mesh.pack_triangle_indices_le();
        // 4-index strip expands to 2 triangles = 6 u32s = 24 bytes.
        assert_eq!(idx_bytes.len(), 24);
        assert_eq!(mesh.debug_name(), Some("stg_a01m02_01_shape3"));
        assert_eq!(mesh.fingerprint(), Some(fp));

        let mat = MaterialResource::new(
            MaterialKey(1),
            ResourceVersion(1),
            [1.0, 1.0, 1.0, 1.0],
            None,
            AlphaMode::Opaque,
            CullMode::Back,
            true,
        )
        .unwrap()
        .with_debug_name("a01m02_bg00_m")
        .with_fingerprint(fp);
        assert_eq!(mat.debug_name(), Some("a01m02_bg00_m"));
        assert_eq!(mat.fingerprint(), Some(fp));

        let tex = TextureResource::new(
            TextureKey(9),
            ResourceVersion(1),
            1,
            1,
            TextureFormat::R8Unorm,
            vec![vec![128u8]],
        )
        .unwrap()
        .with_debug_name("tex_9")
        .with_fingerprint(fp);
        assert_eq!(tex.debug_name(), Some("tex_9"));
        assert_eq!(tex.fingerprint(), Some(fp));
    }

    #[test]
    fn packed_levels_are_split() {
        let made = |sides, counts, size: usize| {
            let bytes: Vec<u8> = (0..size).map(|i| i as u8).collect();
            let format = TextureFormat::Rgba8Unorm;
            TextureResource::from_bytes(TextureKey(1), ResourceVersion(0), sides, format, counts, &bytes)
        };
        let flat = made([4, 2], [1, 2], 40).unwrap();
        assert_eq!(flat.mip_levels()[1], [32, 33, 34, 35, 36, 37, 38, 39]);
        let cube = made([2, 2], [6, 2], 120).unwrap();
        assert_eq!(cube.cube_faces()[4][1], [116, 117, 118, 119]);
        for size in [36, 44] {
            assert!(made([4, 2], [1, 2], size).is_err());
        }
    }

    #[test]
    fn a_cubes_images_are_alike() {
        let made = |last: usize| {
            let faces = [16, 16, 16, 16, 16, last].map(|size| vec![vec![0; size]]);
            let format = TextureFormat::Rgba8Unorm;
            TextureResource::cube(TextureKey(1), ResourceVersion(0), 2, format, faces)
        };
        assert_eq!(made(16).unwrap().cube_faces().len(), 5);
        let wrong = GeometryError::MipByteLengthMismatch {
            level: 0,
            expected: 16,
            actual: 12,
        };
        assert_eq!(made(12), Err(wrong));
    }
}
