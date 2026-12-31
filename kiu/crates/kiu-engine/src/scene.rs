//! Native scene resource store, deferred GPU retirement, and immutable per-tick snapshots.
//!
//! `ResourceStore` holds CPU-owned meshes, materials, and textures keyed by
//! opaque native IDs and tagged with [`SceneGeneration`]. Retired or replaced
//! resources stay queued until the renderer reports that a [`GpuFenceToken`]
//! has completed, preventing use-after-free and handle leaks across reloads.
//!
//! `SceneSnapshot` is the immutable per-tick payload crossing from `kiu-engine`
//! to a native Vulkan renderer, carrying validated per-Eye cameras and owned
//! mesh draws with explicit motion history.

use std::collections::{BTreeMap, BTreeSet};

use crate::effect::{Effect, EffectBatch};
use crate::filter::PictureFilter;
use crate::flare::LensFlare;
use crate::lighting::DrawEnvironment;
use crate::overlay::OverlayBatch;
use crate::surface::{Facts, Overrides, Surface, Told};
use crate::ui::Content;
use crate::{
    geometry::{
        Aabb, CoordinateSpace, MaterialKey, MaterialResource, MeshGeometry, ResourceVersion,
        TextureKey, TextureResource,
    },
    identity::{AssetKey, Eye, InstanceMeshKey, MeshKey, MotionHistory, SceneGeneration},
    CameraSample, Shot,
};

/// Monotonic fence/submission token reported by the renderer when GPU work completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GpuFenceToken(pub u64);

/// One retired resource awaiting GPU completion before device memory can be freed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RetiredResource {
    Mesh {
        key: MeshKey,
        version: ResourceVersion,
    },
    Material {
        key: MaterialKey,
        version: ResourceVersion,
    },
    Texture {
        key: TextureKey,
        version: ResourceVersion,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingRetirement {
    retire_after: GpuFenceToken,
    resource: RetiredResource,
}

#[derive(Clone, Debug)]
struct StoredEntry<T> {
    generation: SceneGeneration,
    resource: T,
}

/// CPU-side scene resource registry with versioned updates and fence-deferred retirement.
#[derive(Default)]
pub struct ResourceStore {
    next_version: u64,
    meshes: BTreeMap<MeshKey, StoredEntry<MeshGeometry>>,
    materials: BTreeMap<MaterialKey, StoredEntry<MaterialResource>>,
    textures: BTreeMap<TextureKey, StoredEntry<TextureResource>>,
    pending_retirements: Vec<PendingRetirement>,
}

impl ResourceStore {
    pub fn new() -> Self {
        Self {
            next_version: 1,
            meshes: BTreeMap::new(),
            materials: BTreeMap::new(),
            textures: BTreeMap::new(),
            pending_retirements: Vec::new(),
        }
    }

    fn alloc_version(&mut self) -> ResourceVersion {
        let v = self.next_version.max(1);
        self.next_version = v.saturating_add(1);
        ResourceVersion(v)
    }

    /// Inserts or replaces a mesh resource, assigning a fresh [`ResourceVersion`].
    ///
    /// If an older version existed at `mesh.key()`, it is queued for deferred
    /// retirement after `retire_replaced_after`.
    pub fn upsert_mesh(
        &mut self,
        generation: SceneGeneration,
        mut mesh: MeshGeometry,
        retire_replaced_after: GpuFenceToken,
    ) -> ResourceVersion {
        let version = self.alloc_version();
        let key = mesh.key();
        mesh.set_version(version);
        if let Some(old) = self.meshes.insert(
            key,
            StoredEntry {
                generation,
                resource: mesh,
            },
        ) {
            self.pending_retirements.push(PendingRetirement {
                retire_after: retire_replaced_after,
                resource: RetiredResource::Mesh {
                    key,
                    version: old.resource.version(),
                },
            });
        }
        version
    }

    /// Inserts or replaces a material resource, assigning a fresh [`ResourceVersion`].
    pub fn upsert_material(
        &mut self,
        generation: SceneGeneration,
        mut material: MaterialResource,
        retire_replaced_after: GpuFenceToken,
    ) -> ResourceVersion {
        let version = self.alloc_version();
        let key = material.key;
        material.version = version;
        if let Some(old) = self.materials.insert(
            key,
            StoredEntry {
                generation,
                resource: material,
            },
        ) {
            self.pending_retirements.push(PendingRetirement {
                retire_after: retire_replaced_after,
                resource: RetiredResource::Material {
                    key,
                    version: old.resource.version,
                },
            });
        }
        version
    }

    /// Inserts or replaces a texture resource, assigning a fresh [`ResourceVersion`].
    pub fn upsert_texture(
        &mut self,
        generation: SceneGeneration,
        mut texture: TextureResource,
        retire_replaced_after: GpuFenceToken,
    ) -> ResourceVersion {
        let version = self.alloc_version();
        let key = texture.key();
        texture.set_version(version);
        if let Some(old) = self.textures.insert(
            key,
            StoredEntry {
                generation,
                resource: texture,
            },
        ) {
            self.pending_retirements.push(PendingRetirement {
                retire_after: retire_replaced_after,
                resource: RetiredResource::Texture {
                    key,
                    version: old.resource.version(),
                },
            });
        }
        version
    }

    pub fn mesh(&self, key: MeshKey) -> Option<&MeshGeometry> {
        self.meshes.get(&key).map(|entry| &entry.resource)
    }

    pub fn material(&self, key: MaterialKey) -> Option<&MaterialResource> {
        self.materials.get(&key).map(|entry| &entry.resource)
    }

    pub fn texture(&self, key: TextureKey) -> Option<&TextureResource> {
        self.textures.get(&key).map(|entry| &entry.resource)
    }

    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    pub fn material_count(&self) -> usize {
        self.materials.len()
    }

    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    pub fn pending_retirement_count(&self) -> usize {
        self.pending_retirements.len()
    }

    /// Retires all resident meshes belonging to the given [`AssetKey`]s.
    pub fn retire_assets(&mut self, assets: &[AssetKey], retire_after: GpuFenceToken) -> usize {
        let asset_set: BTreeSet<AssetKey> = assets.iter().copied().collect();
        let keys: Vec<MeshKey> = self
            .meshes
            .keys()
            .copied()
            .filter(|k| asset_set.contains(&k.asset))
            .collect();
        let count = keys.len();
        for key in keys {
            if let Some(old) = self.meshes.remove(&key) {
                self.pending_retirements.push(PendingRetirement {
                    retire_after,
                    resource: RetiredResource::Mesh {
                        key,
                        version: old.resource.version(),
                    },
                });
            }
        }
        count
    }

    /// Retires every mesh, material, and texture loaded in `generation`.
    pub fn retire_generation(
        &mut self,
        generation: SceneGeneration,
        retire_after: GpuFenceToken,
    ) -> usize {
        self.retire_where(retire_after, |_, loaded_in| loaded_in == generation)
    }

    /// Retires each resource that `unwanted` picks, given the generation it was loaded in.
    pub fn retire_where(
        &mut self,
        retire_after: GpuFenceToken,
        unwanted: impl Fn(&RetiredResource, SceneGeneration) -> bool,
    ) -> usize {
        let mut retired = Vec::new();
        self.meshes.retain(|&key, entry| {
            let version = entry.resource.version();
            let resource = RetiredResource::Mesh { key, version };
            let retires = unwanted(&resource, entry.generation);
            retired.extend(retires.then_some(resource));
            !retires
        });
        self.materials.retain(|&key, entry| {
            let version = entry.resource.version;
            let resource = RetiredResource::Material { key, version };
            let retires = unwanted(&resource, entry.generation);
            retired.extend(retires.then_some(resource));
            !retires
        });
        self.textures.retain(|&key, entry| {
            let version = entry.resource.version();
            let resource = RetiredResource::Texture { key, version };
            let retires = unwanted(&resource, entry.generation);
            retired.extend(retires.then_some(resource));
            !retires
        });
        let count = retired.len();
        let queued = retired.into_iter().map(|resource| PendingRetirement {
            retire_after,
            resource,
        });
        self.pending_retirements.extend(queued);
        count
    }

    /// Reclaims all retired resources whose fence token is `<= completed_fence`.
    ///
    /// Returns the reclaimed resources so the renderer can destroy their
    /// corresponding GPU buffers and images.
    pub fn reclaim_completed(&mut self, completed_fence: GpuFenceToken) -> Vec<RetiredResource> {
        let mut reclaimed = Vec::new();
        let mut remaining = Vec::with_capacity(self.pending_retirements.len());
        for item in self.pending_retirements.drain(..) {
            if item.retire_after <= completed_fence {
                reclaimed.push(item.resource);
            } else {
                remaining.push(item);
            }
        }
        self.pending_retirements = remaining;
        reclaimed
    }

    /// Returns the currently resident [`ResourceVersion`] for every mesh,
    /// material, and material-referenced texture required by `snapshot`.
    pub fn snapshot_versions(&self, snapshot: &SceneSnapshot) -> ResourceVersions {
        let mut versions = ResourceVersions::default();
        for &mesh_key in &snapshot.required_meshes {
            if let Some(mesh) = self.mesh(mesh_key) {
                versions.meshes.insert(mesh_key, mesh.version());
            }
        }
        for &mat_key in &snapshot.required_materials {
            if let Some(mat) = self.material(mat_key) {
                versions.materials.insert(mat_key, mat.version);
                if let Some(tex_key) = mat.albedo_texture {
                    if let Some(tex) = self.texture(tex_key) {
                        versions.textures.insert(tex_key, tex.version());
                    }
                }
                for unit in mat.texture_units.iter().flatten() {
                    if let Some(tex_key) = unit.texture {
                        if let Some(tex) = self.texture(tex_key) {
                            versions.textures.insert(tex_key, tex.version());
                        }
                    }
                }
            }
        }
        for key in snapshot.picture_textures() {
            if let Some(texture) = self.texture(key) {
                versions.textures.insert(key, texture.version());
            }
        }
        versions
    }
}

/// Snapshot of resident [`ResourceVersion`]s needed to diff against a GPU upload cache.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResourceVersions {
    pub meshes: BTreeMap<MeshKey, ResourceVersion>,
    pub materials: BTreeMap<MaterialKey, ResourceVersion>,
    pub textures: BTreeMap<TextureKey, ResourceVersion>,
}

/// Index into [`SceneSnapshot::environments`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnvironmentIndex(pub u32);

/// Slice into a [`SceneSnapshot::bone_palettes`] buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BonePaletteRange {
    pub offset: u32,
    pub count: u16,
}

/// Maximum number of bones accepted in a single skeletal palette.
pub const MAX_BONE_PALETTE_SIZE: usize = 128;

/// Render pass classification for a scene draw, kept separate from instance identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RenderPassKind {
    Opaque,
    Translucent,
    DepthOnly,
    Shadow,
}

/// One resolved native mesh draw inside an [`EyeView`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneInstanceDraw {
    pub key: InstanceMeshKey,
    pub material: Option<MaterialKey>,
    pub pass_kind: RenderPassKind,
    /// Game pass index when one mesh is drawn across multiple passes in the same tick.
    pub pass_index: u32,
    /// Row-major 3x4 model-to-world transform. A skinned mesh does not use it.
    pub transform: [f32; 12],
    pub motion: MotionHistory,
    pub world_bounds: Option<Aabb>,
    /// Matrices from a skinned mesh's positions to the world.
    pub skin_palette: Option<BonePaletteRange>,
    pub previous_skin_palette: Option<BonePaletteRange>,
    /// The scene's light on it.
    pub environment: Option<EnvironmentIndex>,
}

/// Validated camera and draw list for one Eye on one simulation tick.
#[derive(Clone, Debug, PartialEq)]
pub struct EyeView {
    pub eye: Eye,
    pub camera: CameraSample,
    pub draws: Vec<SceneInstanceDraw>,
    /// What each of the draws is, in the same order. See [`EyeView::surface`].
    pub surfaces: Vec<Surface>,
    /// Shadows, sprites and strips, each batch at its place among the draws.
    pub effects: Vec<EffectBatch>,
    /// What to do to the finished picture.
    pub filter: Option<PictureFilter>,
    /// What to add to the picture after that.
    pub flare: Option<LensFlare>,
    /// What to draw over the picture last, in order.
    pub overlays: Vec<OverlayBatch>,
}

impl EyeView {
    /// What the draw at this place is.
    pub fn surface(&self, place: usize) -> Surface {
        self.surfaces.get(place).copied().unwrap_or(Surface::UNKNOWN)
    }
}

/// Resources referenced by a [`SceneSnapshot`] that are not currently resident in a [`ResourceStore`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MissingResources {
    pub meshes: Vec<MeshKey>,
    pub materials: Vec<MaterialKey>,
    pub textures: Vec<TextureKey>,
}

impl MissingResources {
    pub fn is_empty(&self) -> bool {
        self.meshes.is_empty() && self.materials.is_empty() && self.textures.is_empty()
    }
}

/// Validation failure while assembling a [`SceneSnapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotError {
    NonFiniteCamera,
    NonFiniteTransform,
    CameraShotMismatch { expected: Shot, observed: Shot },
    CameraTickMismatch { expected: u64, observed: u64 },
    DuplicateEye(Eye),
    NoEyesProvided,
    EmptyBonePalette,
    BonePaletteTooLarge { count: usize, limit: usize },
    InvalidBonePaletteRange,
    NonFiniteEnvironment,
    InvalidEnvironment,
    InvalidCameraParameters,
}

/// Immutable per-tick scene snapshot crossing from `kiu-engine` into a native renderer.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneSnapshot {
    pub scene_generation: SceneGeneration,
    pub shot: Shot,
    pub tick: u64,
    pub left_eye: Option<EyeView>,
    pub right_eye: Option<EyeView>,
    pub bone_palettes: Vec<[f32; 12]>,
    pub environments: Vec<DrawEnvironment>,
    pub required_meshes: BTreeSet<MeshKey>,
    pub required_materials: BTreeSet<MaterialKey>,
    /// A menu's models are laid out as flat pictures are, so nothing may shade them that the game does not.
    pub is_menu: bool,
}

impl SceneSnapshot {
    /// Checks whether every mesh, material, and material-referenced texture
    /// required by this snapshot is currently resident in `store`.
    pub fn missing_resources(&self, store: &ResourceStore) -> MissingResources {
        let mut missing = MissingResources::default();
        let mut missing_textures = BTreeSet::new();

        for &mesh in &self.required_meshes {
            if store.mesh(mesh).is_none() {
                missing.meshes.push(mesh);
            }
        }
        for &mat_key in &self.required_materials {
            match store.material(mat_key) {
                Some(mat) => {
                    if let Some(tex_key) = mat.albedo_texture {
                        if store.texture(tex_key).is_none() {
                            missing_textures.insert(tex_key);
                        }
                    }
                    for unit in mat.texture_units.iter().flatten() {
                        if let Some(tex_key) = unit.texture {
                            if store.texture(tex_key).is_none() {
                                missing_textures.insert(tex_key);
                            }
                        }
                    }
                }
                None => missing.materials.push(mat_key),
            }
        }
        let lost = |key: &TextureKey| store.texture(*key).is_none();
        missing_textures.extend(self.picture_textures().filter(lost));
        missing.textures.extend(missing_textures);
        missing
    }

    /// The textures that the Eyes' filters, flares and overlays read.
    pub fn picture_textures(&self) -> impl Iterator<Item = TextureKey> + '_ {
        let views = self.left_eye.iter().chain(&self.right_eye);
        views.flat_map(|view| {
            let filter = view.filter.iter().flat_map(PictureFilter::textures);
            let flare = view.flare.iter().map(|flare| flare.texture);
            let overlays = view.overlays.iter().filter_map(|batch| batch.texture);
            let composed = view
                .overlays
                .iter()
                .filter_map(|batch| match &batch.content {
                    Content::Composed(composition) => Some(composition.textures()),
                    _ => None,
                });
            filter
                .chain(flare)
                .chain(overlays)
                .chain(composed.flatten())
        })
    }

    pub fn eye_view(&self, eye: Eye) -> Option<&EyeView> {
        match eye {
            Eye::Left => self.left_eye.as_ref(),
            Eye::Right => self.right_eye.as_ref(),
        }
    }

    /// Returns the slice of 3x4 bone matrices referenced by `range`, if in bounds.
    pub fn environment(&self, index: Option<EnvironmentIndex>) -> Option<&DrawEnvironment> {
        self.environments.get(index?.0 as usize)
    }

    pub fn bone_palette(&self, range: BonePaletteRange) -> Option<&[[f32; 12]]> {
        let start = range.offset as usize;
        let end = start.checked_add(range.count as usize)?;
        self.bone_palettes.get(start..end)
    }
}

/// Incremental builder that validates camera consistency, finiteness, and
/// resource references before sealing an immutable [`SceneSnapshot`].
pub struct SceneSnapshotBuilder {
    scene_generation: SceneGeneration,
    shot: Shot,
    tick: u64,
    left_eye: Option<EyeView>,
    right_eye: Option<EyeView>,
    bone_palettes: Vec<[f32; 12]>,
    environments: Vec<DrawEnvironment>,
    required_meshes: BTreeSet<MeshKey>,
    required_materials: BTreeSet<MaterialKey>,
    is_menu: bool,
}

impl SceneSnapshotBuilder {
    pub fn new(scene_generation: SceneGeneration, shot: Shot, tick: u64) -> Self {
        Self {
            scene_generation,
            shot,
            tick,
            left_eye: None,
            right_eye: None,
            bone_palettes: Vec::new(),
            environments: Vec::new(),
            required_meshes: BTreeSet::new(),
            required_materials: BTreeSet::new(),
            is_menu: false,
        }
    }

    pub fn set_menu(&mut self, is_menu: bool) {
        self.is_menu = is_menu;
    }

    /// Appends a validated skeletal bone palette (1..=128 finite 3x4 matrices)
    /// to this snapshot's flat palette buffer.
    pub fn push_bone_palette(
        &mut self,
        bones: &[[f32; 12]],
    ) -> Result<BonePaletteRange, SnapshotError> {
        if bones.is_empty() {
            return Err(SnapshotError::EmptyBonePalette);
        }
        if bones.len() > MAX_BONE_PALETTE_SIZE {
            return Err(SnapshotError::BonePaletteTooLarge {
                count: bones.len(),
                limit: MAX_BONE_PALETTE_SIZE,
            });
        }
        for bone in bones {
            if !bone.iter().all(|v| v.is_finite()) {
                return Err(SnapshotError::NonFiniteTransform);
            }
        }
        let offset = u32::try_from(self.bone_palettes.len())
            .map_err(|_| SnapshotError::InvalidBonePaletteRange)?;
        let count =
            u16::try_from(bones.len()).map_err(|_| SnapshotError::InvalidBonePaletteRange)?;
        offset
            .checked_add(u32::from(count))
            .ok_or(SnapshotError::InvalidBonePaletteRange)?;
        self.bone_palettes.extend_from_slice(bones);
        Ok(BonePaletteRange { offset, count })
    }

    pub fn push_environment(
        &mut self,
        environment: DrawEnvironment,
    ) -> Result<EnvironmentIndex, SnapshotError> {
        if !environment.is_finite() {
            return Err(SnapshotError::NonFiniteEnvironment);
        }
        let index = u32::try_from(self.environments.len());
        let index = index.map_err(|_| SnapshotError::InvalidEnvironment)?;
        self.environments.push(environment);
        Ok(EnvironmentIndex(index))
    }

    fn validate_palette_range(&self, range: BonePaletteRange) -> Result<(), SnapshotError> {
        let start = range.offset as usize;
        let end = start
            .checked_add(range.count as usize)
            .ok_or(SnapshotError::InvalidBonePaletteRange)?;
        if end > self.bone_palettes.len() {
            return Err(SnapshotError::InvalidBonePaletteRange);
        }
        Ok(())
    }

    /// Registers the validated camera for one Eye before adding its draws.
    pub fn set_eye_camera(
        &mut self,
        eye: Eye,
        camera: CameraSample,
    ) -> Result<&mut Self, SnapshotError> {
        if !camera
            .view
            .iter()
            .chain(&camera.projection)
            .all(|v| v.is_finite())
        {
            return Err(SnapshotError::NonFiniteCamera);
        }
        if camera.shot != self.shot {
            return Err(SnapshotError::CameraShotMismatch {
                expected: self.shot,
                observed: camera.shot,
            });
        }
        if camera.tick != self.tick {
            return Err(SnapshotError::CameraTickMismatch {
                expected: self.tick,
                observed: camera.tick,
            });
        }

        let slot = match eye {
            Eye::Left => &mut self.left_eye,
            Eye::Right => &mut self.right_eye,
        };
        if slot.is_some() {
            return Err(SnapshotError::DuplicateEye(eye));
        }
        *slot = Some(EyeView {
            eye,
            camera,
            draws: Vec::new(),
            surfaces: Vec::new(),
            effects: Vec::new(),
            filter: None,
            flare: None,
            overlays: Vec::new(),
        });
        Ok(self)
    }

    fn view(&mut self, eye: Eye) -> Result<&mut EyeView, SnapshotError> {
        let view = match eye {
            Eye::Left => self.left_eye.as_mut(),
            Eye::Right => self.right_eye.as_mut(),
        };
        view.ok_or(SnapshotError::NoEyesProvided)
    }

    fn validate_environment(&self, index: Option<EnvironmentIndex>) -> Result<(), SnapshotError> {
        match index {
            Some(EnvironmentIndex(i)) if i as usize >= self.environments.len() => {
                Err(SnapshotError::InvalidEnvironment)
            }
            _ => Ok(()),
        }
    }

    /// Draws an effect after the draws the Eye has so far, and before later ones.
    pub fn push_effect(
        &mut self,
        eye: Eye,
        material: MaterialKey,
        environment: Option<EnvironmentIndex>,
        effect: Effect,
    ) -> Result<&mut Self, SnapshotError> {
        if !effect.is_finite() {
            return Err(SnapshotError::NonFiniteTransform);
        }
        self.validate_environment(environment)?;
        let view = self.view(eye)?;
        view.effects.push(EffectBatch {
            material,
            environment,
            effect,
            after: view.draws.len(),
            surface: Surface::UNKNOWN,
        });
        self.required_materials.insert(material);
        Ok(self)
    }

    /// Decides what each effect is, once their materials are in `store`. Until then they are unknown.
    pub fn classify_effects(&mut self, store: &ResourceStore, overrides: &Overrides) -> &mut Self {
        let views = self.left_eye.iter_mut().chain(&mut self.right_eye);
        for batch in views.flat_map(|view| &mut view.effects) {
            let Some(material) = store.material(batch.material) else { continue };
            let environment = batch.environment;
            let facts = Facts {
                material: Some(material),
                environment: environment.and_then(|index| self.environments.get(index.0 as usize)),
                is_blended: true,
                ..Facts::default()
            };
            batch.surface = Surface::classify(&facts, overrides);
        }
        self
    }

    /// Sets what is done to the Eye's finished picture.
    pub fn set_filter(
        &mut self,
        eye: Eye,
        filter: PictureFilter,
    ) -> Result<&mut Self, SnapshotError> {
        self.view(eye)?.filter = Some(filter);
        Ok(self)
    }

    /// Sets the flare that is added to the Eye's picture after its filter.
    pub fn set_flare(&mut self, eye: Eye, flare: LensFlare) -> Result<&mut Self, SnapshotError> {
        if !flare.is_finite() {
            return Err(SnapshotError::NonFiniteTransform);
        }
        self.view(eye)?.flare = Some(flare);
        Ok(self)
    }

    /// Draws a batch over the Eye's picture, after its filter, its flare and earlier batches.
    pub fn push_overlay(
        &mut self,
        eye: Eye,
        batch: OverlayBatch,
    ) -> Result<&mut Self, SnapshotError> {
        if !batch.is_finite() {
            return Err(SnapshotError::NonFiniteTransform);
        }
        self.view(eye)?.overlays.push(batch);
        Ok(self)
    }

    /// Appends one validated draw to an Eye's draw list.
    ///
    /// If `store` has the mesh resident and `draw.world_bounds` is `None`,
    /// computes `world_bounds` automatically according to the mesh's
    /// [`CoordinateSpace`].
    pub fn push_draw(
        &mut self,
        eye: Eye,
        draw: SceneInstanceDraw,
        store: Option<&ResourceStore>,
    ) -> Result<&mut Self, SnapshotError> {
        self.push_told_draw(eye, draw, store, None, &Overrides::default())
    }

    /// The same for a draw of which the game says more than its state shows. What the draw is gets
    /// decided here: changing its material in `store` afterwards does not change its [`Surface`].
    pub fn push_told_draw(
        &mut self,
        eye: Eye,
        mut draw: SceneInstanceDraw,
        store: Option<&ResourceStore>,
        told: Option<&Told>,
        overrides: &Overrides,
    ) -> Result<&mut Self, SnapshotError> {
        if !draw.transform.iter().all(|v| v.is_finite()) {
            return Err(SnapshotError::NonFiniteTransform);
        }
        if let Some(range) = draw.skin_palette {
            self.validate_palette_range(range)?;
        }
        if let Some(range) = draw.previous_skin_palette {
            self.validate_palette_range(range)?;
        }
        self.validate_environment(draw.environment)?;
        let view = match eye {
            Eye::Left => self.left_eye.as_mut(),
            Eye::Right => self.right_eye.as_mut(),
        }
        .ok_or(SnapshotError::NoEyesProvided)?;

        if draw.world_bounds.is_none() {
            if let Some(mesh) = store.and_then(|s| s.mesh(draw.key.mesh)) {
                draw.world_bounds = match mesh.coordinate_space() {
                    CoordinateSpace::World => Some(mesh.bounds()),
                    // each vertex is a blend of where the bones put it, so it is inside the
                    // box around all of them
                    CoordinateSpace::Local if mesh.is_skinned() => {
                        let bones = draw.skin_palette.map_or(&[][..], |range| {
                            &self.bone_palettes[range.offset as usize..][..range.count.into()]
                        });
                        bones
                            .iter()
                            .map(|bone| mesh.bounds().transform_3x4(bone).ok())
                            .reduce(|a, b| Some(a?.union(b?)))
                            .flatten()
                    }
                    CoordinateSpace::Local => mesh.bounds().transform_3x4(&draw.transform).ok(),
                };
            }
        }

        self.required_meshes.insert(draw.key.mesh);
        if let Some(mat) = draw.material {
            self.required_materials.insert(mat);
        }
        let material = store.and_then(|store| store.material(draw.material?));
        let is_resident = draw.material.is_some() == material.is_some();
        let surface = match store {
            Some(store) if is_resident => Surface::classify(
                &Facts {
                    told,
                    mesh: store.mesh(draw.key.mesh),
                    material,
                    environment: draw
                        .environment
                        .and_then(|index| self.environments.get(index.0 as usize)),
                    transform: Some(&draw.transform),
                    is_hidden: draw.pass_kind == RenderPassKind::DepthOnly,
                    is_blended: draw.pass_kind == RenderPassKind::Translucent,
                },
                overrides,
            ),
            _ => Surface::UNKNOWN,
        };
        view.draws.push(draw);
        view.surfaces.push(surface);
        Ok(self)
    }

    /// Seals the builder into an immutable [`SceneSnapshot`].
    pub fn build(self) -> Result<SceneSnapshot, SnapshotError> {
        if self.left_eye.is_none() && self.right_eye.is_none() {
            return Err(SnapshotError::NoEyesProvided);
        }
        Ok(SceneSnapshot {
            scene_generation: self.scene_generation,
            shot: self.shot,
            tick: self.tick,
            left_eye: self.left_eye,
            right_eye: self.right_eye,
            bone_palettes: self.bone_palettes,
            environments: self.environments,
            required_meshes: self.required_meshes,
            required_materials: self.required_materials,
            is_menu: self.is_menu,
        })
    }
}

/// Presentation-private free camera for R4 inspection views.
///
/// Decoupled from gameplay aim, culling, and simulation camera state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InspectionCamera {
    pub position: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub fov_y_radians: f32,
    pub aspect: f32,
    pub near: f32,
    pub far: f32,
}

impl InspectionCamera {
    pub fn new(
        position: [f32; 3],
        yaw: f32,
        pitch: f32,
        fov_y_radians: f32,
        aspect: f32,
        near: f32,
        far: f32,
    ) -> Result<Self, SnapshotError> {
        let valid_scalars = position.iter().all(|v| v.is_finite())
            && yaw.is_finite()
            && pitch.is_finite()
            && fov_y_radians.is_finite()
            && aspect.is_finite()
            && near.is_finite()
            && far.is_finite();
        if !valid_scalars
            || near <= 0.0
            || far <= near
            || aspect <= 0.0
            || !(fov_y_radians > 0.0 && fov_y_radians < std::f32::consts::PI)
        {
            return Err(SnapshotError::InvalidCameraParameters);
        }
        Ok(Self {
            position,
            yaw,
            pitch,
            fov_y_radians,
            aspect,
            near,
            far,
        })
    }

    /// Computes a right-handed row-major 3x4 view matrix looking down camera `-Z`.
    pub fn view_matrix_3x4(&self) -> [f32; 12] {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let right = [cy, 0.0, sy];
        let forward = [sy * cp, sp, -cy * cp];
        let up = [-sy * sp, cp, cy * sp];
        let p = self.position;
        let tx = -(right[0] * p[0] + right[1] * p[1] + right[2] * p[2]);
        let ty = -(up[0] * p[0] + up[1] * p[1] + up[2] * p[2]);
        let tz = forward[0] * p[0] + forward[1] * p[1] + forward[2] * p[2];
        [
            right[0],
            right[1],
            right[2],
            tx,
            up[0],
            up[1],
            up[2],
            ty,
            -forward[0],
            -forward[1],
            -forward[2],
            tz,
        ]
    }

    /// Computes a right-handed row-major 4x4 perspective matrix with Vulkan `[0, 1]` depth range.
    pub fn projection_matrix_4x4(&self) -> [f32; 16] {
        let f = 1.0 / (0.5 * self.fov_y_radians).tan();
        let inv_range = 1.0 / (self.near - self.far);
        [
            f / self.aspect,
            0.0,
            0.0,
            0.0,
            0.0,
            f,
            0.0,
            0.0,
            0.0,
            0.0,
            self.far * inv_range,
            (self.far * self.near) * inv_range,
            0.0,
            0.0,
            -1.0,
            0.0,
        ]
    }

    pub fn as_camera_sample(&self, shot: Shot, tick: u64) -> CameraSample {
        CameraSample {
            shot,
            tick,
            view: self.view_matrix_3x4(),
            projection: self.projection_matrix_4x4(),
        }
    }
}

/// Applies a row-major 3x4 affine transform to a 3D point.
pub fn transform_point_3x4(m: &[f32; 12], p: [f32; 3]) -> [f32; 3] {
    [
        m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
        m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
        m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
    ]
}

/// Projects a world-space point through row-major 3x4 `view` and 4x4 `projection` matrices.
pub fn project_world_to_clip(
    view: &[f32; 12],
    projection: &[f32; 16],
    world_point: [f32; 3],
) -> [f32; 4] {
    let v = transform_point_3x4(view, world_point);
    [
        projection[0] * v[0] + projection[1] * v[1] + projection[2] * v[2] + projection[3],
        projection[4] * v[0] + projection[5] * v[1] + projection[6] * v[2] + projection[7],
        projection[8] * v[0] + projection[9] * v[1] + projection[10] * v[2] + projection[11],
        projection[12] * v[0] + projection[13] * v[1] + projection[14] * v[2] + projection[15],
    ]
}

/// Converts clip coordinates to upright 400x240 top-screen pixels using the
/// pivoted LCD axes verified in `kiu/scripts/check_camera_projection.py`.
///
/// Returns `None` if the point lies at or behind the camera (`w <= 0`) or is non-finite.
pub fn clip_to_top_screen_px(clip: [f32; 4]) -> Option<[f32; 2]> {
    let [x, y, _, w] = clip;
    if !clip.iter().all(|v| v.is_finite()) || w <= 0.0 {
        return None;
    }
    let sx = 200.0 - 200.0 * y / w;
    let sy = 120.0 - 120.0 * x / w;
    (sx.is_finite() && sy.is_finite()).then_some([sx, sy])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::{
            AlphaMode, CullMode, MeshGeometryDesc, SkinWeights, TextureFormat, TextureResource,
            Topology,
        },
        identity::{HistoryInvalidation, InstanceId, MeshPart},
        Battle,
    };

    #[test]
    fn effects_keep_their_place_among_the_draws() {
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let quad = crate::ground::GroundQuad {
            center: [0.0; 3],
            normal: [0.0, 1.0, 0.0],
            axis: [0.0, 0.0, 1.0],
            size: [1.0; 2],
            color: [1.0; 4],
        };
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        let material = MaterialKey(7);
        let early = builder.push_effect(Eye::Left, material, None, Effect::Ground(vec![quad]));
        assert_eq!(early.err(), Some(SnapshotError::NoEyesProvided));
        builder
            .set_eye_camera(Eye::Left, sample_camera(shot, 0))
            .unwrap();
        let key = MeshKey {
            asset: AssetKey(1),
            part: MeshPart(0),
        };
        let draw = SceneInstanceDraw {
            key: InstanceMeshKey {
                instance: InstanceId(1),
                mesh: key,
            },
            material: None,
            pass_kind: RenderPassKind::Opaque,
            pass_index: 0,
            transform: identity_3x4(0.0, 0.0, 0.0),
            motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
            world_bounds: None,
            skin_palette: None,
            previous_skin_palette: None,
            environment: None,
        };
        builder.push_draw(Eye::Left, draw, None).unwrap();
        builder
            .push_effect(Eye::Left, material, None, Effect::Ground(vec![quad]))
            .unwrap();
        builder.push_draw(Eye::Left, draw, None).unwrap();
        let broken = crate::ground::GroundQuad {
            size: [1.0, f32::NAN],
            ..quad
        };
        let result = builder.push_effect(Eye::Left, material, None, Effect::Ground(vec![broken]));
        assert_eq!(result.err(), Some(SnapshotError::NonFiniteTransform));
        let broken = crate::sprite::Strip {
            points: vec![],
            fade: [f32::NAN, 1.0],
        };
        let broken = Effect::Strips(vec![broken]);
        let result = builder.push_effect(Eye::Left, material, None, broken);
        assert_eq!(result.err(), Some(SnapshotError::NonFiniteTransform));
        let result = builder.push_effect(
            Eye::Left,
            material,
            Some(EnvironmentIndex(0)),
            Effect::Ground(vec![]),
        );
        assert_eq!(result.err(), Some(SnapshotError::InvalidEnvironment));

        // a pass over the picture that reads a texture
        let glow = TextureKey(5);
        let reads = |register| u32::from(register == 0x080);
        let made = crate::material::Material::decode(reads).unwrap();
        let pass = crate::filter::FilterPass {
            target: crate::filter::Image::Picture,
            sources: [Some(crate::filter::Image::Texture(glow)), None, None],
            corners: [[[0.0; 2]; 3]; 4],
            material: made.filter().unwrap(),
        };
        let filter = PictureFilter::new(vec![], vec![pass]).unwrap();
        builder.set_filter(Eye::Left, filter).unwrap();
        let mut flare = crate::flare::LensFlare {
            toward: [f32::NAN; 3],
            sprites: vec![],
            texture: TextureKey(6),
            material: made.filter().unwrap(),
        };
        let result = builder.set_flare(Eye::Left, flare.clone());
        assert_eq!(result.err(), Some(SnapshotError::NonFiniteTransform));
        flare.toward = [0.0, 0.0, -1.0];
        builder.set_flare(Eye::Left, flare).unwrap();
        let mut hud = OverlayBatch {
            after: None,
            content: Content::default(),
            texture: Some(TextureKey(7)),
            material: made.filter().unwrap(),
            screen: crate::overlay::SCREEN,
            clip: None,
            writes: [true; 4],
            quads: vec![crate::overlay::ScreenQuad {
                corners: [[f32::NAN; 2]; 4],
                uvs: [[0.0; 2]; 4],
                colors: [[1.0; 4]; 4],
            }],
        };
        let result = builder.push_overlay(Eye::Left, hud.clone());
        assert_eq!(result.err(), Some(SnapshotError::NonFiniteTransform));
        hud.quads.clear();
        builder.push_overlay(Eye::Left, hud).unwrap();

        let snapshot = builder.build().unwrap();
        let view = snapshot.eye_view(Eye::Left).unwrap();
        assert_eq!(view.effects.len(), 1);
        let missing = snapshot.missing_resources(&ResourceStore::new());
        assert_eq!(missing.textures, [glow, TextureKey(6), TextureKey(7)]);
        assert_eq!(view.effects[0].after, 1);
        assert_eq!(
            snapshot.missing_resources(&ResourceStore::new()).materials,
            [material]
        );
    }

    fn identity_3x4(tx: f32, ty: f32, tz: f32) -> [f32; 12] {
        [1.0, 0.0, 0.0, tx, 0.0, 1.0, 0.0, ty, 0.0, 0.0, 1.0, tz]
    }

    fn sample_camera(shot: Shot, tick: u64) -> CameraSample {
        CameraSample {
            shot,
            tick,
            view: identity_3x4(0.0, 0.0, -10.0),
            projection: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        }
    }

    fn sample_mesh(asset: u64, part: u32, space: CoordinateSpace) -> MeshGeometry {
        MeshGeometry::new(MeshGeometryDesc {
            key: MeshKey {
                asset: AssetKey(asset),
                part: MeshPart(part),
            },
            version: ResourceVersion(0),
            coordinate_space: space,
            topology: Topology::Triangles,
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2],
        })
        .unwrap()
    }

    #[test]
    fn resource_store_versions_replacements_and_defers_retirement_until_fence() {
        let mut store = ResourceStore::new();
        let gen1 = SceneGeneration(1);
        let key = MeshKey {
            asset: AssetKey(0x100),
            part: MeshPart(0),
        };

        let v1 = store.upsert_mesh(
            gen1,
            sample_mesh(0x100, 0, CoordinateSpace::Local),
            GpuFenceToken(1),
        );
        assert_eq!(store.mesh(key).unwrap().version(), v1);
        assert_eq!(store.pending_retirement_count(), 0);

        // Replacing bumps version and queues v1 for retirement after fence 5.
        let v2 = store.upsert_mesh(
            gen1,
            sample_mesh(0x100, 0, CoordinateSpace::Local),
            GpuFenceToken(5),
        );
        assert!(v2 > v1);
        assert_eq!(store.mesh(key).unwrap().version(), v2);
        assert_eq!(store.pending_retirement_count(), 1);

        // Fence 4 has not reached 5 yet -> nothing reclaimed.
        assert!(store.reclaim_completed(GpuFenceToken(4)).is_empty());
        assert_eq!(store.pending_retirement_count(), 1);

        // Fence 5 completes -> v1 reclaimed, v2 remains resident.
        let reclaimed = store.reclaim_completed(GpuFenceToken(5));
        assert_eq!(reclaimed, vec![RetiredResource::Mesh { key, version: v1 }]);
        assert_eq!(store.mesh(key).unwrap().version(), v2);
        assert_eq!(store.pending_retirement_count(), 0);
    }

    #[test]
    fn retiring_generation_drains_all_resources_across_reload() {
        let mut store = ResourceStore::new();
        let gen1 = SceneGeneration(1);
        let gen2 = SceneGeneration(2);

        let m1 = store.upsert_mesh(
            gen1,
            sample_mesh(0x10, 0, CoordinateSpace::World),
            GpuFenceToken(0),
        );
        let mat = MaterialResource::new(
            MaterialKey(1),
            ResourceVersion(0),
            [1.0, 1.0, 1.0, 1.0],
            Some(TextureKey(9)),
            AlphaMode::Opaque,
            CullMode::Back,
            true,
        )
        .unwrap();
        let mat_v = store.upsert_material(gen1, mat, GpuFenceToken(0));
        let tex = TextureResource::new(
            TextureKey(9),
            ResourceVersion(0),
            2,
            2,
            TextureFormat::Rgba8Srgb,
            vec![vec![255u8; 16]],
        )
        .unwrap();
        let tex_v = store.upsert_texture(gen1, tex, GpuFenceToken(0));

        // Load a second-generation mesh that must survive gen1 retirement.
        let _m2 = store.upsert_mesh(
            gen2,
            sample_mesh(0x20, 0, CoordinateSpace::Local),
            GpuFenceToken(0),
        );

        let retired_count = store.retire_generation(gen1, GpuFenceToken(10));
        assert_eq!(retired_count, 3);
        assert_eq!(store.mesh_count(), 1);
        assert_eq!(store.material_count(), 0);
        assert_eq!(store.texture_count(), 0);

        let reclaimed = store.reclaim_completed(GpuFenceToken(10));
        assert_eq!(reclaimed.len(), 3);
        assert!(reclaimed.contains(&RetiredResource::Mesh {
            key: MeshKey {
                asset: AssetKey(0x10),
                part: MeshPart(0),
            },
            version: m1,
        }));
        assert!(reclaimed.contains(&RetiredResource::Material {
            key: MaterialKey(1),
            version: mat_v,
        }));
        assert!(reclaimed.contains(&RetiredResource::Texture {
            key: TextureKey(9),
            version: tex_v,
        }));
    }

    #[test]
    fn snapshot_builder_validates_stereo_eyes_bounds_and_missing_resources() {
        let mut store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Air,
        };
        let mesh_key = MeshKey {
            asset: AssetKey(0x1716_8490),
            part: MeshPart(0),
        };
        store.upsert_mesh(
            gen,
            sample_mesh(0x1716_8490, 0, CoordinateSpace::Local),
            GpuFenceToken(0),
        );
        let mat = MaterialResource::new(
            MaterialKey(42),
            ResourceVersion(0),
            [1.0, 0.5, 0.25, 1.0],
            Some(TextureKey(77)),
            AlphaMode::Opaque,
            CullMode::Back,
            true,
        )
        .unwrap();
        store.upsert_material(gen, mat, GpuFenceToken(0));

        let mut builder = SceneSnapshotBuilder::new(gen, shot, 12);
        builder
            .set_eye_camera(Eye::Left, sample_camera(shot, 12))
            .unwrap()
            .set_eye_camera(Eye::Right, sample_camera(shot, 12))
            .unwrap();

        let draw = SceneInstanceDraw {
            key: InstanceMeshKey {
                instance: InstanceId(1),
                mesh: mesh_key,
            },
            material: Some(MaterialKey(42)),
            pass_kind: RenderPassKind::Opaque,
            pass_index: 0,
            transform: identity_3x4(10.0, 20.0, 30.0),
            motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
            world_bounds: None,
            skin_palette: None,
            previous_skin_palette: None,
            environment: None,
        };
        builder.push_draw(Eye::Left, draw, Some(&store)).unwrap();
        builder.push_draw(Eye::Right, draw, Some(&store)).unwrap();

        let snapshot = builder.build().unwrap();
        assert_eq!(snapshot.left_eye.as_ref().unwrap().draws.len(), 1);
        assert_eq!(snapshot.right_eye.as_ref().unwrap().draws.len(), 1);
        assert_eq!(
            snapshot.left_eye.as_ref().unwrap().draws[0].world_bounds,
            Some(Aabb {
                min: [10.0, 20.0, 30.0],
                max: [11.0, 21.0, 30.0],
            })
        );

        // Texture 77 was referenced by Material 42 but not uploaded yet.
        let missing = snapshot.missing_resources(&store);
        assert!(missing.meshes.is_empty());
        assert!(missing.materials.is_empty());
        assert_eq!(missing.textures, vec![TextureKey(77)]);

        // Uploading texture 77 satisfies all snapshot dependencies.
        let tex = TextureResource::new(
            TextureKey(77),
            ResourceVersion(0),
            1,
            1,
            TextureFormat::Rgba8Srgb,
            vec![vec![255, 255, 255, 255]],
        )
        .unwrap();
        store.upsert_texture(gen, tex, GpuFenceToken(0));
        assert!(snapshot.missing_resources(&store).is_empty());
    }

    #[test]
    fn snapshot_builder_rejects_mismatched_camera_or_non_finite_data() {
        let gen = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };

        assert_eq!(
            SceneSnapshotBuilder::new(gen, shot, 5).build(),
            Err(SnapshotError::NoEyesProvided)
        );

        let mut builder = SceneSnapshotBuilder::new(gen, shot, 5);
        assert_eq!(
            builder
                .set_eye_camera(Eye::Left, sample_camera(shot, 6))
                .err(),
            Some(SnapshotError::CameraTickMismatch {
                expected: 5,
                observed: 6,
            })
        );

        let mut bad_cam = sample_camera(shot, 5);
        bad_cam.projection[0] = f32::NAN;
        assert_eq!(
            builder.set_eye_camera(Eye::Left, bad_cam).err(),
            Some(SnapshotError::NonFiniteCamera)
        );

        builder
            .set_eye_camera(Eye::Left, sample_camera(shot, 5))
            .unwrap();
        assert_eq!(
            builder
                .set_eye_camera(Eye::Left, sample_camera(shot, 5))
                .err(),
            Some(SnapshotError::DuplicateEye(Eye::Left))
        );
    }

    #[test]
    fn bone_palettes_validate_bounds_and_finiteness() {
        let gen = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let mut builder = SceneSnapshotBuilder::new(gen, shot, 1);
        builder
            .set_eye_camera(Eye::Left, sample_camera(shot, 1))
            .unwrap();

        assert_eq!(
            builder.push_bone_palette(&[]),
            Err(SnapshotError::EmptyBonePalette)
        );
        let too_many = vec![identity_3x4(0.0, 0.0, 0.0); MAX_BONE_PALETTE_SIZE + 1];
        assert_eq!(
            builder.push_bone_palette(&too_many),
            Err(SnapshotError::BonePaletteTooLarge {
                count: MAX_BONE_PALETTE_SIZE + 1,
                limit: MAX_BONE_PALETTE_SIZE,
            })
        );
        let mut bad_bone = identity_3x4(0.0, 0.0, 0.0);
        bad_bone[3] = f32::INFINITY;
        assert_eq!(
            builder.push_bone_palette(&[bad_bone]),
            Err(SnapshotError::NonFiniteTransform)
        );

        let range = builder
            .push_bone_palette(&[identity_3x4(1.0, 0.0, 0.0), identity_3x4(2.0, 0.0, 0.0)])
            .unwrap();
        assert_eq!(
            range,
            BonePaletteRange {
                offset: 0,
                count: 2
            }
        );

        let base_draw = SceneInstanceDraw {
            key: InstanceMeshKey {
                instance: InstanceId(1),
                mesh: MeshKey {
                    asset: AssetKey(1),
                    part: MeshPart(0),
                },
            },
            material: None,
            pass_kind: RenderPassKind::Opaque,
            pass_index: 0,
            transform: identity_3x4(0.0, 0.0, 0.0),
            motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
            world_bounds: None,
            skin_palette: Some(BonePaletteRange {
                offset: 1,
                count: 2,
            }),
            previous_skin_palette: None,
            environment: None,
        };
        assert_eq!(
            builder.push_draw(Eye::Left, base_draw, None).err(),
            Some(SnapshotError::InvalidBonePaletteRange)
        );

        let mut valid_draw = base_draw;
        valid_draw.skin_palette = Some(range);
        builder.push_draw(Eye::Left, valid_draw, None).unwrap();
        let snap = builder.build().unwrap();
        assert_eq!(snap.bone_palette(range).unwrap().len(), 2);
        assert_eq!(snap.bone_palette(range).unwrap()[1][3], 2.0);
    }

    #[test]
    fn a_skinned_mesh_is_bounded_by_its_bones() {
        let gen = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Land,
        };
        let key = MeshKey {
            asset: AssetKey(1),
            part: MeshPart(0),
        };
        let skin = |joint| SkinWeights {
            joints: [joint, 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        };
        let mesh = MeshGeometry::new(MeshGeometryDesc {
            key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::Local,
            topology: Topology::Triangles,
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: None,
            uv0: None,
            colors: None,
            skin_weights: Some(vec![skin(0), skin(1), skin(0)]),
            indices: vec![0, 1, 2],
        })
        .unwrap();
        let mut store = ResourceStore::new();
        store.upsert_mesh(gen, mesh, GpuFenceToken(0));

        let mut builder = SceneSnapshotBuilder::new(gen, shot, 1);
        builder
            .set_eye_camera(Eye::Left, sample_camera(shot, 1))
            .unwrap();
        // another draw's bones come first
        builder
            .push_bone_palette(&[identity_3x4(900.0, 0.0, 0.0)])
            .unwrap();
        let palette = builder
            .push_bone_palette(&[identity_3x4(5.0, 0.0, 0.0), identity_3x4(0.0, 7.0, 0.0)])
            .unwrap();
        let mut draw = SceneInstanceDraw {
            key: InstanceMeshKey {
                instance: InstanceId(1),
                mesh: key,
            },
            material: None,
            pass_kind: RenderPassKind::Opaque,
            pass_index: 0,
            transform: identity_3x4(-100.0, 0.0, 0.0),
            motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
            world_bounds: None,
            skin_palette: Some(palette),
            previous_skin_palette: None,
            environment: None,
        };
        builder.push_draw(Eye::Left, draw, Some(&store)).unwrap();
        draw.skin_palette = None;
        builder.push_draw(Eye::Left, draw, Some(&store)).unwrap();
        let snapshot = builder.build().unwrap();
        let bounds = snapshot.left_eye.unwrap().draws;
        assert_eq!(
            bounds[0].world_bounds,
            Some(Aabb {
                min: [0.0, 0.0, 0.0],
                max: [6.0, 8.0, 0.0],
            })
        );
        assert_eq!(bounds[1].world_bounds, None);
    }

    #[test]
    fn inspection_camera_projects_center_and_rejects_behind_camera() {
        let cam = InspectionCamera::new(
            [0.0, 2.0, 10.0],
            0.0,
            0.0,
            std::f32::consts::FRAC_PI_3,
            400.0 / 240.0,
            0.1,
            100.0,
        )
        .unwrap();
        let shot = Shot {
            generation: 1,
            battle: Battle::Air,
        };
        let sample = cam.as_camera_sample(shot, 0);
        let ahead = project_world_to_clip(&sample.view, &sample.projection, [0.0, 2.0, 0.0]);
        let px = clip_to_top_screen_px(ahead).unwrap();
        assert!((px[0] - 200.0).abs() < 1e-4);
        assert!((px[1] - 120.0).abs() < 1e-4);

        let behind = project_world_to_clip(&sample.view, &sample.projection, [0.0, 2.0, 20.0]);
        assert_eq!(clip_to_top_screen_px(behind), None);

        assert_eq!(
            InspectionCamera::new([0.0, 0.0, 0.0], 0.0, 0.0, 1.0, 1.0, 10.0, 5.0),
            Err(SnapshotError::InvalidCameraParameters)
        );
    }

    #[test]
    fn snapshot_versions_track_replaced_resources() {
        let mut store = ResourceStore::new();
        let gen = SceneGeneration(1);
        let shot = Shot {
            generation: 1,
            battle: Battle::Air,
        };
        let mesh_key = MeshKey {
            asset: AssetKey(0x50),
            part: MeshPart(0),
        };
        let mat_key = MaterialKey(7);

        let m_v1 = store.upsert_mesh(
            gen,
            sample_mesh(0x50, 0, CoordinateSpace::Local),
            GpuFenceToken(0),
        );
        let mat_v1 = store.upsert_material(
            gen,
            MaterialResource::new(
                mat_key,
                ResourceVersion(0),
                [1.0, 1.0, 1.0, 1.0],
                None,
                AlphaMode::Opaque,
                CullMode::Back,
                true,
            )
            .unwrap(),
            GpuFenceToken(0),
        );

        let mut builder = SceneSnapshotBuilder::new(gen, shot, 0);
        builder
            .set_eye_camera(Eye::Left, sample_camera(shot, 0))
            .unwrap();
        builder
            .push_draw(
                Eye::Left,
                SceneInstanceDraw {
                    key: InstanceMeshKey {
                        instance: InstanceId(1),
                        mesh: mesh_key,
                    },
                    material: Some(mat_key),
                    pass_kind: RenderPassKind::Opaque,
                    pass_index: 0,
                    transform: identity_3x4(0.0, 0.0, 0.0),
                    motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                    world_bounds: None,
                    skin_palette: None,
                    previous_skin_palette: None,
                    environment: None,
                },
                Some(&store),
            )
            .unwrap();
        let snap = builder.build().unwrap();

        let v_before = store.snapshot_versions(&snap);
        assert_eq!(v_before.meshes.get(&mesh_key), Some(&m_v1));
        assert_eq!(v_before.materials.get(&mat_key), Some(&mat_v1));

        let m_v2 = store.upsert_mesh(
            gen,
            sample_mesh(0x50, 0, CoordinateSpace::Local),
            GpuFenceToken(1),
        );
        let v_after = store.snapshot_versions(&snap);
        assert_eq!(v_after.meshes.get(&mesh_key), Some(&m_v2));
        assert!(m_v2 > m_v1);
        assert_eq!(v_after.materials.get(&mat_key), Some(&mat_v1));
    }

    #[test]
    fn a_draws_environment_is_checked() {
        let shot = Shot {
            generation: 1,
            battle: Battle::Air,
        };
        let mut builder = SceneSnapshotBuilder::new(SceneGeneration(1), shot, 0);
        let bad = DrawEnvironment {
            projector: Some([f32::NAN; 12]),
            ..DrawEnvironment::default()
        };
        let refused = builder.push_environment(bad);
        assert_eq!(refused, Err(SnapshotError::NonFiniteEnvironment));
        let first = builder.push_environment(DrawEnvironment::default());
        assert_eq!(first, Ok(EnvironmentIndex(0)));
        let mut draw = SceneInstanceDraw {
            key: InstanceMeshKey {
                instance: InstanceId(1),
                mesh: MeshKey {
                    asset: AssetKey(1),
                    part: MeshPart(0),
                },
            },
            material: None,
            pass_kind: RenderPassKind::Opaque,
            pass_index: 0,
            transform: identity_3x4(0.0, 0.0, 0.0),
            motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
            world_bounds: None,
            skin_palette: None,
            previous_skin_palette: None,
            environment: Some(EnvironmentIndex(1)),
        };
        let refused = builder.push_draw(Eye::Left, draw, None);
        assert_eq!(refused.err(), Some(SnapshotError::InvalidEnvironment));
        draw.environment = Some(EnvironmentIndex(0));
        // it gets as far as the missing camera
        let refused = builder.push_draw(Eye::Left, draw, None);
        assert_eq!(refused.err(), Some(SnapshotError::NoEyesProvided));
    }
}
