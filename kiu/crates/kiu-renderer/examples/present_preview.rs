//! Synthetic host-side presentation routing, dual-screen layout, and recovery demo.
//!
//! Usage:
//! `cargo run --locked --profile iter -p kiu-renderer --example present_preview`
//! Set `KIU_RENDERER_REQUIRE_GPU=1` to require a usable Vulkan device.

use kiu_engine::{
    geometry::{
        AlphaMode, CoordinateSpace, CullMode, MaterialKey, MaterialResource, MeshGeometry,
        MeshGeometryDesc, ResourceVersion, TextureFormat, TextureKey, TextureResource, Topology,
    },
    identity::{
        AssetKey, Eye, HistoryInvalidation, InstanceId, InstanceMeshKey, MeshKey, MeshPart,
        MotionHistory, SceneGeneration,
    },
    scene::{
        GpuFenceToken, InspectionCamera, RenderPassKind, ResourceStore, SceneInstanceDraw,
        SceneSnapshot, SceneSnapshotBuilder,
    },
    Battle, Shot,
};
use kiu_renderer::{
    present::{
        FallbackPolicy, PresentationLayout, PresentationRouter, ScreenTransformPlacement,
        SecondaryPreviewInput, SurfaceFrame, SurfaceOrigin,
    },
    ProjectionMode, UnlitRenderer,
};

fn build_synthetic_scene(
    store: &mut ResourceStore,
    gen: SceneGeneration,
    tick: u64,
    aspect: f32,
) -> SceneSnapshot {
    let mesh_key = MeshKey {
        asset: AssetKey(700),
        part: MeshPart(0),
    };
    let tex_key = TextureKey(700);
    let mat_key = MaterialKey(700);

    if store.mesh(mesh_key).is_none() {
        let quad = MeshGeometry::new(MeshGeometryDesc {
            key: mesh_key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::World,
            topology: Topology::Triangles,
            positions: vec![
                [-8.0, -6.0, -3.0],
                [8.0, -6.0, -3.0],
                [8.0, 6.0, -3.0],
                [-8.0, 6.0, -3.0],
            ],
            normals: None,
            uv0: Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]),
            colors: None,
            skin_weights: None,
            indices: vec![0, 1, 2, 0, 2, 3],
        })
        .expect("valid synthetic quad");
        store.upsert_mesh(gen, quad, GpuFenceToken(0));
    }
    if store.texture(tex_key).is_none() {
        let tex = TextureResource::new(
            tex_key,
            ResourceVersion(0),
            2,
            2,
            TextureFormat::Rgba8Unorm,
            vec![vec![255; 16]],
        )
        .expect("valid synthetic texture");
        store.upsert_texture(gen, tex, GpuFenceToken(0));
    }
    let mat = MaterialResource::new(
        mat_key,
        ResourceVersion(0),
        [0.1, 0.85, 0.4, 1.0],
        Some(tex_key),
        AlphaMode::Opaque,
        CullMode::None,
        true,
    )
    .expect("valid synthetic material");
    store.upsert_material(gen, mat, GpuFenceToken(0));

    let shot = Shot {
        generation: gen.0,
        battle: Battle::Air,
    };
    let cam = InspectionCamera::new(
        [0.0, 0.0, 5.0],
        0.0,
        0.0,
        std::f32::consts::FRAC_PI_3,
        aspect,
        0.1,
        100.0,
    )
    .expect("valid camera")
    .as_camera_sample(shot, tick);
    let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
    builder.set_eye_camera(Eye::Left, cam).unwrap();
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
                transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: None,
                previous_skin_palette: None,
                environment: None,
            },
            Some(store),
        )
        .unwrap();
    builder.build().unwrap()
}

fn build_missing_snapshot(gen: SceneGeneration, tick: u64) -> SceneSnapshot {
    let shot = Shot {
        generation: gen.0,
        battle: Battle::Air,
    };
    let cam = InspectionCamera::new(
        [0.0, 0.0, 5.0],
        0.0,
        0.0,
        std::f32::consts::FRAC_PI_3,
        400.0 / 240.0,
        0.1,
        100.0,
    )
    .unwrap()
    .as_camera_sample(shot, tick);
    let mut builder = SceneSnapshotBuilder::new(gen, shot, tick);
    builder.set_eye_camera(Eye::Left, cam).unwrap();
    builder
        .push_draw(
            Eye::Left,
            SceneInstanceDraw {
                key: InstanceMeshKey {
                    instance: InstanceId(99),
                    mesh: MeshKey {
                        asset: AssetKey(0xDEAD),
                        part: MeshPart(0),
                    },
                },
                material: None,
                pass_kind: RenderPassKind::Opaque,
                pass_index: 0,
                transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                world_bounds: None,
                skin_palette: None,
                previous_skin_palette: None,
                environment: None,
            },
            None,
        )
        .unwrap();
    builder.build().unwrap()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let require_gpu = std::env::var("KIU_RENDERER_REQUIRE_GPU")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "strict"));

    let init = UnlitRenderer::new(400, 240);
    match &init {
        Ok(r) => println!("renderer: {}", r.device_name()),
        Err(err) if require_gpu => return Err(format!("strict GPU mode failed: {err}").into()),
        Err(err) => println!("renderer: unavailable ({err}) — exercising fallback path"),
    }

    let mut store = ResourceStore::new();
    let gen = SceneGeneration(1);
    let snap = build_synthetic_scene(&mut store, gen, 0, 400.0 / 240.0);
    let missing = build_missing_snapshot(gen, 1);

    let existing_top = SurfaceFrame::synthetic(
        400,
        240,
        [40, 60, 120, 255],
        SurfaceOrigin::ExistingPrimary,
        0x1001,
    );
    let existing_bot = SurfaceFrame::synthetic(
        320,
        240,
        [120, 60, 40, 255],
        SurfaceOrigin::ExistingSecondary,
        0x2002,
    );

    let mut router = PresentationRouter::new(init, (800, 480), (400, 240));
    router.set_single_screen_transforms(vec![ScreenTransformPlacement {
        from: [0.0, 0.0, 160.0, 120.0],
        to: [200.0, 120.0, 160.0, 120.0],
    }]);

    let mut step = |label: &str,
                    router: &mut PresentationRouter<UnlitRenderer>,
                    s: &SceneSnapshot,
                    probe: (f32, f32)| {
        let out = router.present_frame(
            &mut store,
            s,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
        let hit = out.placements.hit_test_touch(probe.0, probe.1);
        println!(
            "[{label}] route={:?} reason={:?} layout={:?} dual={} primary={}x{}#{:016x} \
             secondary={} touch={:?} live={:?}",
            out.primary_route,
            out.fallback_reason,
            out.placements.layout,
            out.placements.dual_screen_mode,
            out.primary.width,
            out.primary.height,
            out.primary.checksum,
            out.secondary
                .as_ref()
                .map_or_else(|| "none".to_owned(), |f| format!("marker=0x{:x}", f.marker)),
            hit.map(|h| (h.surface, h.touch_xy)),
            out.live_resources,
        );
    };

    step("startup-existing", &mut router, &snap, (560.0, 360.0));
    router.set_preview_enabled(true);
    step("preview-top-only", &mut router, &snap, (560.0, 360.0));

    router.set_dual_screen_mode(true);
    router.set_window_size(800, 960);
    step("dual-stacked", &mut router, &snap, (400.0, 720.0));

    router.set_layout(PresentationLayout::SideBySide);
    router.set_window_size(1440, 480);
    router.set_primary_render_size(800, 480);
    step(
        "dual-side-by-side-resized",
        &mut router,
        &snap,
        (1120.0, 240.0),
    );

    step(
        "missing-resource-fallback",
        &mut router,
        &missing,
        (1120.0, 240.0),
    );
    step("recovered-native", &mut router, &snap, (1120.0, 240.0));

    router.set_fallback_policy(FallbackPolicy::HoldLastComplete);
    router.force_next_error(Some("forced transient fault"));
    step(
        "forced-error-hold-last",
        &mut router,
        &snap,
        (1120.0, 240.0),
    );

    router.set_dual_screen_mode(false);
    router.set_window_size(800, 480);
    router.set_primary_render_size(400, 240);
    step("single-screen-restored", &mut router, &snap, (560.0, 360.0));

    // Dual-surface independent routing, Corner/Hidden layouts, resize during drag, focus loss, and reload.
    let sec_init = UnlitRenderer::new(320, 240);
    let mut sec_store = ResourceStore::new();
    let sec_snap = build_synthetic_scene(&mut sec_store, gen, 0, 320.0 / 240.0);
    let sec_missing = build_missing_snapshot(gen, 1);
    router.set_secondary_renderer(sec_init, (320, 240));
    router.set_dual_screen_mode(true);
    router.set_layout(PresentationLayout::Corner);
    router.set_window_size(1200, 720);
    router.set_secondary_preview_enabled(true);
    router.set_fallback_policy(FallbackPolicy::PresentExisting);

    let dual_ok = router.present_dual_frame(
        &mut store,
        &snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        &existing_top,
        Some(SecondaryPreviewInput {
            store: &mut sec_store,
            snapshot: &sec_snap,
            eye: Eye::Left,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            mode: ProjectionMode::VulkanStandard,
        }),
        &existing_bot,
    );
    let drag_start = router.pointer_down(1040.0, 600.0);
    router.set_window_size(900, 540);
    let drag_after_resize = router.active_touch();
    router.set_layout(PresentationLayout::Hidden);
    let drag_after_hidden = router.active_touch();
    router.set_layout(PresentationLayout::Corner);
    router.set_window_size(1200, 720);
    let _ = router.pointer_down(1040.0, 600.0);
    router.set_focused(false);
    let drag_after_blur = router.active_touch();
    router.set_focused(true);

    let sec_fail = router.present_dual_frame(
        &mut store,
        &snap,
        Eye::Left,
        [0.0, 0.0, 0.0, 1.0],
        ProjectionMode::VulkanStandard,
        &existing_top,
        Some(SecondaryPreviewInput {
            store: &mut sec_store,
            snapshot: &sec_missing,
            eye: Eye::Left,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            mode: ProjectionMode::VulkanStandard,
        }),
        &existing_bot,
    );
    println!(
        "[dual-corner] pri={:?} sec={:?} drag_start={:?} after_resize={:?} after_hidden={:?} after_blur={:?}",
        dual_ok.primary_route,
        dual_ok.secondary_route,
        drag_start.map(|h| h.touch_xy),
        drag_after_resize.map(|h| h.touch_xy),
        drag_after_hidden,
        drag_after_blur,
    );
    println!(
        "[dual-secondary-fail] pri={:?} sec={:?} sec_reason={:?}",
        sec_fail.primary_route, sec_fail.secondary_route, sec_fail.secondary_fallback_reason
    );

    for i in 0..4 {
        router.set_preview_enabled(i % 2 == 0);
        let _ = router.present_frame(
            &mut store,
            &snap,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            ProjectionMode::VulkanStandard,
            &existing_top,
            &existing_bot,
        );
    }
    store.retire_generation(gen, router.last_fence());
    sec_store.retire_generation(gen, router.secondary_last_fence());
    let reclaimed = router.reclaim_retired(&mut store);
    let sec_reclaimed = router.reclaim_secondary_retired(&mut sec_store);
    println!(
        "[teardown] reclaimed={reclaimed} sec_reclaimed={sec_reclaimed} live={:?} sec_live={:?} pending={}/{}",
        router.live_resource_counts(),
        router.secondary_live_resource_counts(),
        store.pending_retirement_count(),
        sec_store.pending_retirement_count()
    );
    Ok(())
}
