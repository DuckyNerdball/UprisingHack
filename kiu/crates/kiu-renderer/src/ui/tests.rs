use super::*;
use kiu_engine::geometry::{
    AlphaMode, CoordinateSpace, CullMode, MaterialKey, MeshGeometry, MeshGeometryDesc,
    ResourceVersion, TextureFormat, TextureResource, Topology,
};
use kiu_engine::identity::{
    AssetKey, Eye, HistoryInvalidation, InstanceId, InstanceMeshKey, MeshKey, MeshPart,
    MotionHistory, SceneGeneration,
};
use kiu_engine::material::Material;
use kiu_engine::overlay::BOTTOM;
use kiu_engine::scene::{
    GpuFenceToken, RenderPassKind, SceneInstanceDraw, SceneSnapshot, SceneSnapshotBuilder,
};
use kiu_engine::{Battle, CameraSample, Shot};

use crate::{ProjectionMode, RenderedFrame, UnlitRenderer};

fn quad(width: f32, texels: f32) -> ScreenQuad {
    let corners = |side: f32| [[0.0, 0.0], [side, 0.0], [0.0, side], [side, side]];
    ScreenQuad {
        corners: corners(width),
        uvs: corners(texels / 256.0),
        colors: [[1.0; 4]; 4],
    }
}

#[test]
fn a_picture_is_as_large_as_its_quad_makes_it() {
    let found = |width, texels, times: u32| {
        magnification(
            &quad(width, texels),
            SCREEN,
            [400 * times, 240 * times],
            [256, 256],
        )
    };
    assert_eq!(found(64.0, 64.0, 1), 1.0);
    assert_eq!(found(64.0, 64.0, 4), 4.0);
    assert_eq!(found(32.0, 64.0, 4), 2.0);
    // on its side
    let mut turned = quad(64.0, 64.0);
    turned.uvs.swap(1, 2);
    assert_eq!(magnification(&turned, SCREEN, [1600, 960], [256, 256]), 4.0);
    // one texel all over
    assert_eq!(found(64.0, 0.0, 4), 0.0);
}

#[test]
fn finer_sheets_are_read_smoothly_between_their_sizes() {
    let game = TextureFilter {
        linear_magnify: false,
        linear_minify: false,
        ..FLAT
    };
    // as the game has it without them
    for kind in [UiKind::Glyphs, UiKind::Sprite] {
        assert_eq!(sharp(game, kind, 1), game);
    }
    let letters = sharp(game, UiKind::Glyphs, 3);
    assert_eq!(
        (
            letters.linear_magnify,
            letters.linear_mipmaps,
            letters.levels,
            letters.bias
        ),
        (true, true, [0, 2], -128)
    );
    // blocks on purpose stay blocks
    assert_eq!(sharp(game, UiKind::Sprite, 3), game);
    assert_eq!(sharp(FLAT, UiKind::Picture, 3).levels, [0, 2]);
    // sizes of the game's own are its to choose from
    let own = TextureFilter {
        levels: [0, 2],
        ..FLAT
    };
    assert_eq!(sharp(own, UiKind::Sprite, 3), own);
}

const GENERATION: SceneGeneration = SceneGeneration(1);
const SHOT: Shot = Shot {
    generation: 1,
    battle: Battle::Land,
};
const LINEAR: u32 = 6;
const NEAREST: u32 = 0;
/// the atlas of the game's words, a sheet of letters, and one of pictures
const ATLAS: TextureKey = TextureKey(1);
const SHEET: TextureKey = TextureKey(2);
const ART: TextureKey = TextureKey(3);

/// Every texel by its place, and every smaller size.
fn texture(
    key: TextureKey,
    side: u32,
    levels: u32,
    texel: impl Fn(u32, u32, u32) -> [u8; 4],
) -> TextureResource {
    let texel = &texel;
    let level = |level: u32| {
        let side = side >> level;
        (0..side)
            .flat_map(move |y| (0..side).flat_map(move |x| texel(level, x, y)))
            .collect()
    };
    let (version, format) = (ResourceVersion(0), TextureFormat::Rgba8Unorm);
    TextureResource::new(
        key,
        version,
        side,
        side,
        format,
        (0..levels).map(level).collect(),
    )
    .unwrap()
}

/// The texture as it is, or the corners' color without one, over what is there.
fn material(has_texture: bool, filter: u32, blending: u32) -> MaterialResource {
    let made = Material::decode(|register| match register {
        0x080 => has_texture.into(),
        0x082 => 64 << 16 | 64,
        0x083 => filter,
        // the first stage's source is the texture or the corners
        0x0C0 if has_texture => 0x0003_0003,
        0x0C8 | 0x0D0 | 0x0D8 | 0x0F0 | 0x0F8 => 0x000F_000F,
        0x100 => 0x100,
        0x101 => blending,
        0x107 => 0xF00,
        _ => 0,
    });
    made.unwrap().filter().unwrap()
}

const OVER: u32 = 0x7676 << 16;
const REPLACE: u32 = 0x0101 << 16;

fn rectangle([left, top, right, bottom]: [f32; 4], [u, v, end_u, end_v]: [f32; 4]) -> ScreenQuad {
    ScreenQuad {
        corners: [[left, top], [right, top], [left, bottom], [right, bottom]],
        uvs: [[u, v], [end_u, v], [u, end_v], [end_u, end_v]]
            .map(|uv| uv.map(|texel| texel / 64.0)),
        colors: [[1.0; 4]; 4],
    }
}

fn batch(
    texture: Option<TextureKey>,
    content: Content,
    material: MaterialResource,
    quad: ScreenQuad,
) -> OverlayBatch {
    OverlayBatch {
        texture,
        content,
        material,
        screen: SCREEN,
        clip: None,
        writes: [true; 4],
        quads: vec![quad],
        after: None,
    }
}

struct Page {
    renderer: UnlitRenderer,
    store: ResourceStore,
}

impl Page {
    fn new(textures: Vec<TextureResource>) -> Option<Page> {
        let renderer = crate::tests::open_test_renderer(400, 240)?;
        let mut store = ResourceStore::new();
        for texture in textures {
            store.upsert_texture(GENERATION, texture, GpuFenceToken(0));
        }
        Some(Page { renderer, store })
    }

    fn snapshot(fill: impl FnOnce(&mut SceneSnapshotBuilder)) -> SceneSnapshot {
        let mut builder = SceneSnapshotBuilder::new(GENERATION, SHOT, 0);
        let identity: [f32; 16] = std::array::from_fn(|i| f32::from(u8::from(i % 5 == 0)));
        let camera = CameraSample {
            shot: SHOT,
            tick: 0,
            view: std::array::from_fn(|i| identity[i]),
            projection: identity,
        };
        builder.set_eye_camera(Eye::Left, camera).unwrap();
        fill(&mut builder);
        builder.build().unwrap()
    }

    /// Batches in a picture so many times the console's.
    fn draw(&mut self, times: u32, batches: &[OverlayBatch]) -> RenderedFrame {
        let snapshot = Page::snapshot(|builder| {
            for batch in batches {
                builder.push_overlay(Eye::Left, batch.clone()).unwrap();
            }
        });
        self.show(times, &snapshot)
    }

    fn show(&mut self, times: u32, snapshot: &SceneSnapshot) -> RenderedFrame {
        self.renderer.resize(400 * times, 240 * times).unwrap();
        let (black, mode) = ([0.0, 0.0, 0.0, 1.0], ProjectionMode::VulkanStandard);
        self.renderer
            .render_eye_with_mode(&mut self.store, snapshot, Eye::Left, black, mode, None)
            .unwrap()
    }
}

fn pixel(frame: &RenderedFrame, x: u32, y: u32) -> [u8; 3] {
    let at = ((y * frame.width + x) * 4) as usize;
    std::array::from_fn(|i| frame.rgba8[at + i])
}

/// Letters of one box, whose sheet has them four times as fine, in an atlas that shows gray where nothing was drawn.
fn words(id: u64, letter: [f32; 4]) -> Arc<Composition> {
    let clear = OverlayBatch {
        screen: [64.0; 2],
        writes: [true, false, false, false],
        quads: vec![ScreenQuad {
            colors: [[0.0; 4]; 4],
            ..rectangle([0.0, 0.0, 16.0, 16.0], [0.0; 4])
        }],
        ..batch(
            None,
            Content::Image,
            material(false, 0, REPLACE),
            quad(1.0, 1.0),
        )
    };
    let letters = OverlayBatch {
        texture: Some(SHEET),
        content: Content::Glyphs,
        material: material(true, LINEAR, OVER),
        quads: vec![rectangle(letter, [8.0, 8.0, 24.0, 24.0])],
        ..clear.clone()
    };
    Arc::new(Composition {
        id,
        size: [64, 64],
        base: ATLAS,
        steps: vec![clear, letters],
    })
}

fn atlas() -> TextureResource {
    // what the game made of the letter at its own size
    texture(ATLAS, 64, 1, |_, x, y| {
        let is_letter = (4..12).contains(&x) && (4..12).contains(&y);
        [if is_letter { 160 } else { 0 }, 128, 128, 255]
    })
}

fn sheet() -> TextureResource {
    // solid where the letter is
    let sheet = texture(SHEET, 256, 3, |level, x, y| {
        let inside = |at: u32| (32 >> level..96 >> level).contains(&at);
        [255, 255, 255, if inside(x) && inside(y) { 255 } else { 0 }]
    });
    sheet.standing_in()
}

fn shown(composition: &Arc<Composition>, times: f32) -> OverlayBatch {
    let place = [100.0, 100.0, 100.0 + 16.0 * times, 100.0 + 16.0 * times];
    let quad = rectangle(place, [0.0, 0.0, 16.0, 16.0]);
    batch(
        Some(ATLAS),
        Content::Composed(composition.clone()),
        material(true, LINEAR, REPLACE),
        quad,
    )
}

#[test]
fn words_are_put_together_again_for_the_picture() {
    let Some(mut page) = Page::new(vec![atlas(), sheet()]) else {
        return;
    };
    // the letter begins between two of the game's pixels
    let made = words(1, [4.25, 4.0, 12.25, 12.0]);
    for times in [2, 4, 8] {
        let frame = page.draw(times, &[shown(&made, 1.0)]);
        let y = 108 * times;
        // only red was drawn again, and the rest is as memory has it
        let start = 104 * times + times / 4;
        assert_eq!(pixel(&frame, start - 2, y), [0, 128, 128], "at {times}");
        assert_eq!(pixel(&frame, start + 2, y), [255, 128, 128], "at {times}");
        let end = 112 * times + times / 4;
        assert_eq!(pixel(&frame, end - 2, y), [255, 128, 128], "at {times}");
        assert_eq!(pixel(&frame, end + 2, y), [0, 128, 128], "at {times}");
    }
    // other words in the same place, and the first ones again
    let moved = words(2, [0.0, 4.0, 8.0, 12.0]);
    for (made, wanted) in [(&moved, [255, 0]), (&made, [0, 255]), (&moved, [255, 0])] {
        let frame = page.draw(4, &[shown(made, 1.0)]);
        assert_eq!([402, 442].map(|x| pixel(&frame, x, 432)[0]), wanted);
    }
}

#[test]
fn the_games_own_size_shows_the_games_own_words() {
    let Some(mut page) = Page::new(vec![atlas(), sheet()]) else {
        return;
    };
    let made = words(1, [4.0, 4.0, 12.0, 12.0]);
    let game = OverlayBatch {
        content: Content::Image,
        ..shown(&made, 1.0)
    };
    let [first, second] = [page.draw(1, &[shown(&made, 1.0)]), page.draw(1, &[game])];
    assert_eq!(pixel(&first, 108, 108), [160, 128, 128]);
    assert_eq!(first.rgba8, second.rgba8);
}

#[test]
fn words_that_lost_their_sheet_are_the_games() {
    let Some(mut page) = Page::new(vec![atlas()]) else {
        return;
    };
    let frame = page.draw(4, &[shown(&words(1, [4.0, 4.0, 12.0, 12.0]), 1.0)]);
    assert_eq!(pixel(&frame, 432, 432), [160, 128, 128]);
}

#[test]
fn a_picture_of_words_is_no_larger_than_shown() {
    let made = words(1, [4.0, 4.0, 12.0, 12.0]);
    let times = |shown: OverlayBatch, scale: u32| {
        let target = [400 * scale, 240 * scale];
        let wanted = Wanted::of([&shown].into_iter(), target, |_| true);
        wanted.images.first().map(|(key, _)| key.times)
    };
    assert_eq!(
        [1, 2, 4, 6, 8].map(|scale| times(shown(&made, 1.0), scale)),
        [None, Some(2), Some(4), Some(6), Some(8)]
    );
    assert_eq!(times(shown(&made, 0.6), 4), Some(3));
    assert_eq!(times(shown(&made, 2.0), 8), Some(MOST_TIMES));
    let below = OverlayBatch {
        screen: BOTTOM,
        ..shown(&made, 1.0)
    };
    let wanted = Wanted::of(
        [&below, &shown(&made, 1.0)].into_iter(),
        [1280, 960],
        |_| true,
    );
    assert_eq!(wanted.images.len(), 1);
}

/// A white square on clear red, beside a green picture on the same sheet.
fn art() -> TextureResource {
    texture(ART, 64, 1, |_, x, y| match (x, y) {
        (16.., _) => [0, 255, 0, 255],
        (4..12, 4..12) => [255; 4],
        _ => [255, 0, 0, 0],
    })
}

#[test]
fn art_has_clean_edges_and_nothing_of_its_neighbors() {
    let Some(mut page) = Page::new(vec![art()]) else {
        return;
    };
    let quad = rectangle([100.0, 100.0, 116.0, 116.0], [0.0, 0.0, 16.0, 16.0]);
    let smooth = batch(
        Some(ART),
        Content::Image,
        material(true, LINEAR, OVER),
        quad,
    );
    assert_eq!(smooth.kind().value, UiKind::Sprite);
    let blocks = OverlayBatch {
        material: material(true, NEAREST, OVER),
        ..smooth.clone()
    };
    for times in [2, 4, 8] {
        let frame = page.draw(times, std::slice::from_ref(&smooth));
        let row: Vec<_> = (99 * times..117 * times)
            .map(|x| pixel(&frame, x, 108 * times))
            .collect();
        // white fades to black, by way of grays
        assert!(
            row.iter()
                .all(|[r, g, b]| r.abs_diff(*g) <= 2 && g.abs_diff(*b) <= 2),
            "{row:?}"
        );
        assert!(row.iter().any(|&[r, ..]| r == 255) && row.last() == Some(&[0; 3]));
        // the game's choice of blocks stays
        let frame = page.draw(times, std::slice::from_ref(&blocks));
        let is_whole = |x| [[0; 3], [255; 3]].contains(&pixel(&frame, x, 108 * times));
        assert!((99 * times..116 * times).all(is_whole));
    }
}

#[test]
fn a_curve_is_only_for_the_games_own_pictures_drawn_larger() {
    let mut store = ResourceStore::new();
    for texture in [art(), sheet(), atlas()] {
        store.upsert_texture(GENERATION, texture, GpuFenceToken(0));
    }
    let of = |texture, content, filter, blending, times: u32| {
        let quad = rectangle([0.0, 0.0, 16.0, 16.0], [0.0, 0.0, 16.0, 16.0]);
        let shown = batch(
            Some(texture),
            content,
            material(true, filter, blending),
            quad,
        );
        let reading = Reading::of(
            &shown,
            [400 * times, 240 * times],
            &Wanted::default(),
            &store,
        );
        // the world's settings are never asked for
        assert!(!reading.sampler.2);
        reading.smoothing
    };
    assert_eq!(
        of(ART, Content::Image, LINEAR, OVER, 4),
        Smoothing::CurveOfCovered
    );
    assert_eq!(
        of(ART, Content::Image, LINEAR, REPLACE, 4),
        Smoothing::Curve
    );
    assert_eq!(of(ART, Content::Image, LINEAR, OVER, 1), Smoothing::Sampler);
    assert_eq!(
        of(ART, Content::Image, NEAREST, OVER, 4),
        Smoothing::Sampler
    );
    // one that stands in for the game's has sizes of its own
    assert_eq!(
        of(SHEET, Content::Image, LINEAR, OVER, 4),
        Smoothing::Sampler
    );
}

#[test]
fn letters_that_are_drawn_larger_get_their_outline() {
    let mut store = ResourceStore::new();
    store.upsert_texture(GENERATION, sheet(), GpuFenceToken(0));
    let quad = rectangle([0.0, 0.0, 16.0, 16.0], [0.0, 0.0, 16.0, 16.0]);
    let shown = |content| batch(Some(SHEET), content, material(true, LINEAR, OVER), quad);
    let of = |content, times: u32| {
        let target = [400 * times, 240 * times];
        Reading::of(&shown(content), target, &Wanted::default(), &store).smoothing
    };
    assert_eq!(of(Content::Glyphs, 1), Smoothing::Sampler);
    assert_eq!(of(Content::Glyphs, 2), Smoothing::Outline);
    // an image the game drew is of words only if it is read as a mask
    assert_eq!(of(Content::Drawn, 2), of(Content::Image, 2));
}

/// Letters by how much of each texel they cover: a wide stroke from 12.5 to 19.5, and one that covers no texel whole.
fn strokes() -> TextureResource {
    texture(ART, 64, 1, |_, x, _| match x {
        12 | 19 | 26 => [255, 255, 255, 128],
        13..=18 => [255; 4],
        _ => [255, 255, 255, 0],
    })
}

#[test]
fn an_outline_is_as_sharp_as_the_picture_is_large() {
    let Some(mut page) = Page::new(vec![strokes()]) else {
        return;
    };
    let quad = rectangle([100.0, 100.0, 132.0, 116.0], [0.0, 0.0, 32.0, 16.0]);
    let letters = batch(
        Some(ART),
        Content::Glyphs,
        material(true, LINEAR, OVER),
        quad,
    );
    for times in [2, 4, 8] {
        let frame = page.draw(times, std::slice::from_ref(&letters));
        let row: Vec<_> = (100 * times..132 * times)
            .map(|x| pixel(&frame, x, 108 * times)[0])
            .collect();
        let soft = |from: u32, to: u32| {
            let part = &row[(from * times) as usize..(to * times) as usize];
            part.iter().filter(|r| (8..247).contains(*r)).count()
        };
        // a pixel or two an edge at any size, where a line between texels takes two texels
        assert!(soft(0, 22) <= 4, "{times}: {row:?}");
        // the edges are where the letter covers half. The stroke is in the middle, which the inset of what is read leaves
        // where it is, and makes a thirtieth wider
        let inside = row[..22 * times as usize].iter().filter(|&&r| r > 127);
        let width = inside.count() as u32;
        assert!(
            width.abs_diff(7 * times * 32 / 31) <= 1,
            "{width} at {times}"
        );
        let first = row.iter().position(|&r| r > 127).unwrap() as u32;
        assert!(first.abs_diff(25 * times / 2) <= 1, "{first} at {times}");
        // the thin one is no darker for being thin, and has nothing around it
        let thin = &row[24 * times as usize..29 * times as usize];
        assert!((90..=200).contains(thin.iter().max().unwrap()), "{thin:?}");
        assert_eq!((thin[0], thin.last()), (0, Some(&0)));
    }
}

/// A square that covers the picture and shows a texture with smaller sizes 8 times over.
fn board(store: &mut ResourceStore) -> SceneInstanceDraw {
    let key = MeshKey {
        asset: AssetKey(1),
        part: MeshPart(0),
    };
    let desc = MeshGeometryDesc {
        key,
        version: ResourceVersion(0),
        coordinate_space: CoordinateSpace::Local,
        topology: Topology::Triangles,
        positions: vec![
            [-1.0, -1.0, 0.5],
            [1.0, -1.0, 0.5],
            [-1.0, 1.0, 0.5],
            [1.0, 1.0, 0.5],
        ],
        colors: Some(vec![[1.0; 4]; 4]),
        normals: None,
        uv0: Some(vec![[0.0, 0.0], [8.0, 0.0], [0.0, 64.0], [8.0, 64.0]]),
        skin_weights: None,
        indices: vec![0, 1, 2, 1, 3, 2],
    };
    let mesh = MeshGeometry::new(desc).unwrap();
    let paint = MaterialKey(1);
    let mut made = MaterialResource::new(
        paint,
        ResourceVersion(0),
        [1.0; 4],
        Some(SHEET),
        AlphaMode::Opaque,
        CullMode::None,
        true,
    )
    .unwrap();
    // the usual unit, which may use every size
    let unit = material(true, LINEAR, REPLACE);
    (made.tev, made.texture_units) = (unit.tev, unit.texture_units);
    let first = made.texture_units[0].as_mut().unwrap();
    (
        first.texture,
        first.filter.levels,
        first.filter.linear_mipmaps,
    ) = (Some(SHEET), [0, 2], true);
    (made.depth_test, first.wrap) = (None, [WrapMode::Repeat; 2]);
    store.upsert_mesh(GENERATION, mesh, GpuFenceToken(0));
    store.upsert_material(GENERATION, made, GpuFenceToken(0));
    SceneInstanceDraw {
        key: InstanceMeshKey {
            instance: InstanceId(1),
            mesh: key,
        },
        material: Some(paint),
        transform: std::array::from_fn(|i| f32::from(u8::from(i % 5 == 0))),
        world_bounds: None,
        environment: None,
        pass_index: 0,
        previous_skin_palette: None,
        pass_kind: RenderPassKind::Opaque,
        skin_palette: None,
        motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
    }
}

#[test]
fn settings_for_the_world_leave_pages_and_overlays_alone() {
    let Some(mut page) = Page::new(vec![atlas(), sheet(), art()]) else {
        return;
    };
    let draw = board(&mut page.store);
    let quad = rectangle([40.0, 40.0, 56.0, 56.0], [0.0, 0.0, 16.0, 16.0]);
    let over = [
        batch(
            Some(ART),
            Content::Image,
            material(true, LINEAR, OVER),
            quad,
        ),
        batch(
            Some(SHEET),
            Content::Glyphs,
            material(true, LINEAR, OVER),
            rectangle([200.0, 40.0, 216.0, 56.0], [8.0, 8.0, 24.0, 24.0]),
        ),
        shown(&words(1, [4.25, 4.0, 12.25, 12.0]), 1.0),
    ];
    let [menu, battle] = [true, false].map(|is_menu| {
        Page::snapshot(|builder| {
            builder.set_menu(is_menu);
            builder
                .push_draw(Eye::Left, draw, Some(&page.store))
                .unwrap();
            for batch in &over {
                builder.push_overlay(Eye::Left, batch.clone()).unwrap();
            }
        })
    });
    let inside = |frame: &RenderedFrame| -> Vec<_> {
        let places = [[160, 160], [800, 160], [400, 400]];
        places
            .iter()
            .flat_map(|&[left, top]| {
                (0..64).flat_map(move |y| (0..64).map(move |x| [left + x, top + y]))
            })
            .map(|[x, y]| pixel(frame, x, y))
            .collect()
    };
    let before = [page.show(4, &menu), page.show(4, &battle)];
    page.renderer.set_max_anisotropy(16.0).unwrap();
    page.renderer.set_mip_lod_bias(-3.0).unwrap();
    let after = [page.show(4, &menu), page.show(4, &battle)];
    assert_eq!(before[0].rgba8, after[0].rgba8);
    // they do change the world, or this shows nothing
    assert_ne!(before[1].rgba8, after[1].rgba8);
    // several samples and passes over the finished world
    page.renderer.set_anti_aliasing(4).unwrap();
    page.renderer.set_ambient_occlusion(1.0);
    page.renderer.set_chromatic_aberration(true);
    page.renderer.set_film_grain(true);
    let last = page.show(4, &menu);
    assert_eq!(inside(&before[0]), inside(&last));
    // solid parts of what is over the world
    let last = page.show(4, &battle);
    for [x, y] in [[192, 192], [832, 192], [432, 432]] {
        assert_eq!(pixel(&last, x, y), pixel(&before[1], x, y));
    }
}

#[test]
fn idols_menu_runs_world_effects_on_the_idol_without_touching_backdrop_or_ui() {
    use kiu_engine::lighting::{DrawCamera, DrawEnvironment, Light, LightSource};
    use kiu_engine::surface::{Override, Overrides, StableId, Told};

    let mut renderer = match UnlitRenderer::new(200, 120) {
        Ok(renderer) => renderer,
        Err(error) if error.is_device_unavailable() => return,
        Err(error) => panic!("{error}"),
    };
    let mut store = ResourceStore::new();

    let quad_mesh = |store: &mut ResourceStore,
                     id: u64,
                     positions: Vec<[f32; 3]>,
                     normal: [f32; 3]|
     -> MeshKey {
        let key = MeshKey {
            asset: AssetKey(id),
            part: MeshPart(0),
        };
        let mesh = MeshGeometry::new(MeshGeometryDesc {
            key,
            version: ResourceVersion(0),
            coordinate_space: CoordinateSpace::Local,
            topology: Topology::Triangles,
            positions,
            normals: Some(vec![normal; 4]),
            uv0: None,
            colors: Some(vec![[1.0; 4]; 4]),
            skin_weights: None,
            indices: vec![0, 1, 2, 1, 3, 2],
        })
        .unwrap();
        store.upsert_mesh(GENERATION, mesh, GpuFenceToken(0));
        key
    };
    let solid_mat = |store: &mut ResourceStore,
                     id: u64,
                     color: [f32; 4],
                     mode: AlphaMode,
                     depth_write: bool|
     -> MaterialKey {
        let key = MaterialKey(id);
        let mut mat = MaterialResource::new(
            key,
            ResourceVersion(0),
            color,
            None,
            mode,
            CullMode::None,
            depth_write,
        )
        .unwrap();
        if mode == AlphaMode::Blend {
            mat.depth_test = None;
        }
        store.upsert_material(GENERATION, mat, GpuFenceToken(0));
        key
    };

    // Unlit studio backdrop (Role::Menu) behind the Idol.
    let backdrop_mesh = quad_mesh(
        &mut store,
        10,
        vec![
            [-1.0, -1.0, 0.9],
            [1.0, -1.0, 0.9],
            [-1.0, 1.0, 0.9],
            [1.0, 1.0, 0.9],
        ],
        [0.0, 0.0, 1.0],
    );
    let backdrop_mat = solid_mat(&mut store, 10, [0.15, 0.15, 0.25, 1.0], AlphaMode::Opaque, true);

    // 3D Idol: a receiver plate + a smaller caster plate in front of it toward the light.
    let receiver_mesh = quad_mesh(
        &mut store,
        11,
        vec![
            [-6.0, -6.0, -20.0],
            [6.0, -6.0, -20.0],
            [-6.0, 6.0, -20.0],
            [6.0, 6.0, -20.0],
        ],
        [0.0, 0.0, 1.0],
    );
    let receiver_mat = solid_mat(&mut store, 11, [0.75, 0.75, 0.75, 1.0], AlphaMode::Opaque, true);

    let caster_mesh = quad_mesh(
        &mut store,
        12,
        vec![
            [-1.5, 0.5, -16.0],
            [1.5, 0.5, -16.0],
            [-1.5, 3.5, -16.0],
            [1.5, 3.5, -16.0],
        ],
        [0.0, 0.0, 1.0],
    );
    let caster_mat = solid_mat(&mut store, 12, [0.95, 0.2, 0.2, 1.0], AlphaMode::Opaque, true);

    // Trailing 2D menu UI panel (Role::Menu) on the bottom-right corner.
    let ui_mesh = quad_mesh(
        &mut store,
        13,
        vec![
            [0.45, 0.45, 0.1],
            [0.95, 0.45, 0.1],
            [0.45, 0.95, 0.1],
            [0.95, 0.95, 0.1],
        ],
        [0.0, 0.0, 1.0],
    );
    let ui_mat = solid_mat(&mut store, 13, [1.0, 1.0, 1.0, 1.0], AlphaMode::Blend, false);

    let identity3x4 = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let ortho: [f32; 16] = std::array::from_fn(|i| f32::from(u8::from(i % 5 == 0)));
    // Perspective projection (Vulkan NDC z in [0, 1], +Y down) for the Idol layer,
    // distinct from the snapshot's first-draw camera (`ortho`).
    let (near, far, fy) = (1.0f32, 200.0f32, 1.732_050_8f32);
    let fx = fy / (200.0 / 120.0);
    let idol_proj = [
        fx,
        0.0,
        0.0,
        0.0,
        0.0,
        -fy,
        0.0,
        0.0,
        0.0,
        0.0,
        far / (near - far),
        (near * far) / (near - far),
        0.0,
        0.0,
        -1.0,
        0.0,
    ];
    let idol_cam = DrawCamera {
        view: identity3x4,
        projection: idol_proj,
        clip: None,
    };
    let idol_light = Light {
        sources: vec![LightSource {
            direction: [0.0, 0.45, 0.893],
            place: None,
            spot: [0.0, 0.0, -1.0],
            attenuation: None,
            diffuse: [0.9, 0.9, 0.9],
            ambient: [0.2, 0.2, 0.2],
            specular: [[0.0; 3]; 2],
            geometric: [false; 2],
            two_sided: false,
        }],
        global_ambient: [0.1; 3],
        lookups: [None, None, None, None, None, None],
        fresnel: [false; 2],
        clamp_highlights: false,
        normal_map: None,
    };

    let mut overrides = Overrides::default();
    overrides.set_material(
        StableId::material("DolTest00", "Receiver"),
        Override {
            reflectivity: Some(0.85),
            ..Override::default()
        },
    );

    let mut builder = SceneSnapshotBuilder::new(GENERATION, SHOT, 1);
    builder.set_menu(true);
    builder
        .set_eye_camera(
            Eye::Left,
            CameraSample {
                shot: SHOT,
                tick: 1,
                view: identity3x4,
                projection: ortho,
            },
        )
        .unwrap();
    let idol_env = builder
        .push_environment(DrawEnvironment {
            camera: Some(idol_cam),
            light: Some(idol_light),
            ..DrawEnvironment::default()
        })
        .unwrap();
    let make_draw = |id: u64,
                     mesh: MeshKey,
                     mat: MaterialKey,
                     pass_kind: RenderPassKind,
                     env: Option<kiu_engine::scene::EnvironmentIndex>| {
        SceneInstanceDraw {
            key: InstanceMeshKey {
                instance: InstanceId(id),
                mesh,
            },
            material: Some(mat),
            transform: identity3x4,
            world_bounds: None,
            environment: env,
            pass_index: 0,
            previous_skin_palette: None,
            pass_kind,
            skin_palette: None,
            motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
        }
    };
    let told = |model: &str, material: &str| Told {
        model: Some(model.into()),
        material: Some(material.into()),
        ..Told::default()
    };
    builder
        .push_told_draw(
            Eye::Left,
            make_draw(1, backdrop_mesh, backdrop_mat, RenderPassKind::Opaque, None),
            Some(&store),
            Some(&told("MenColViewerUp0000", "Dynamic_00")),
            &overrides,
        )
        .unwrap();
    builder
        .push_told_draw(
            Eye::Left,
            make_draw(
                2,
                receiver_mesh,
                receiver_mat,
                RenderPassKind::Opaque,
                Some(idol_env),
            ),
            Some(&store),
            Some(&told("DolTest00", "Receiver")),
            &overrides,
        )
        .unwrap();
    builder
        .push_told_draw(
            Eye::Left,
            make_draw(
                3,
                caster_mesh,
                caster_mat,
                RenderPassKind::Opaque,
                Some(idol_env),
            ),
            Some(&store),
            Some(&told("DolTest00", "Caster")),
            &overrides,
        )
        .unwrap();
    builder
        .push_told_draw(
            Eye::Left,
            make_draw(4, ui_mesh, ui_mat, RenderPassKind::Translucent, None),
            Some(&store),
            Some(&told("MenColViewerBt0000", "base_Mat1")),
            &overrides,
        )
        .unwrap();
    let snapshot = builder.build().unwrap();

    let mut render = |r: &mut UnlitRenderer| {
        r.render_eye(
            &mut store,
            &snapshot,
            Eye::Left,
            [0.0, 0.0, 0.0, 1.0],
            None,
        )
        .unwrap()
    };
    let baseline = render(&mut renderer);
    let bg_px = [10, 10];
    let ui_px = [170, 100];
    assert_eq!(pixel(&baseline, ui_px[0], ui_px[1]), [255, 255, 255]);

    // 1. Shadow map + AO shade the Idol using its own perspective camera while leaving
    // the backdrop and UI panel untouched.
    renderer.set_shadow_resolution(1024);
    renderer.set_ambient_occlusion(1.0);
    let smap_ao = render(&mut renderer);
    let idol_darkened = (65..135)
        .flat_map(|x| (45..95).map(move |y| (x, y)))
        .filter(|&(x, y)| pixel(&smap_ao, x, y)[0] + 8 < pixel(&baseline, x, y)[0])
        .count();
    assert!(
        idol_darkened > 20,
        "expected shadow map + AO to darken Idol receiver pixels, got {idol_darkened}"
    );
    assert_eq!(pixel(&smap_ao, bg_px[0], bg_px[1]), pixel(&baseline, bg_px[0], bg_px[1]));
    assert_eq!(pixel(&smap_ao, ui_px[0], ui_px[1]), [255, 255, 255]);
    renderer.set_shadow_resolution(0);
    renderer.set_ambient_occlusion(0.0);

    // 2. Ray-traced shadows and reflections run on the Idol when supported.
    if renderer.supports_ray_tracing() {
        renderer.set_ray_traced_shadows(true);
        let rt_sh = render(&mut renderer);
        let rt_darkened = (65..135)
            .flat_map(|x| (45..95).map(move |y| (x, y)))
            .filter(|&(x, y)| pixel(&rt_sh, x, y)[0] + 8 < pixel(&baseline, x, y)[0])
            .count();
        assert!(
            rt_darkened > 20,
            "expected RT shadows to darken Idol receiver pixels, got {rt_darkened}"
        );
        assert_eq!(pixel(&rt_sh, bg_px[0], bg_px[1]), pixel(&baseline, bg_px[0], bg_px[1]));
        assert_eq!(pixel(&rt_sh, ui_px[0], ui_px[1]), [255, 255, 255]);
        renderer.set_ray_traced_shadows(false);

        renderer.set_ray_traced_reflections(1.0);
        let rt_rf = render(&mut renderer);
        let rt_reflected = (60..140)
            .flat_map(|x| (30..100).map(move |y| (x, y)))
            .filter(|&(x, y)| pixel(&rt_rf, x, y) != pixel(&baseline, x, y))
            .count();
        assert!(
            rt_reflected > 0,
            "expected RT reflections to modify reflective Idol pixels"
        );
        assert_eq!(pixel(&rt_rf, bg_px[0], bg_px[1]), pixel(&baseline, bg_px[0], bg_px[1]));
        assert_eq!(pixel(&rt_rf, ui_px[0], ui_px[1]), [255, 255, 255]);
        renderer.set_ray_traced_reflections(0.0);
    }

    // 3. Post-processing (CA + film grain) affects the 3D scene while leaving the trailing
    // Role::Menu UI panel byte-for-byte untouched (at both 1x and MSAA).
    renderer.set_chromatic_aberration(true);
    renderer.set_film_grain(true);
    for samples in [1, 4] {
        renderer.set_anti_aliasing(samples).unwrap();
        let post = render(&mut renderer);
        let bg_changed = (5..40)
            .flat_map(|x| (5..40).map(move |y| (x, y)))
            .any(|(x, y)| pixel(&post, x, y) != pixel(&baseline, x, y));
        assert!(bg_changed, "expected post-processing to affect 3D scene at {samples}x");
        assert_eq!(
            pixel(&post, ui_px[0], ui_px[1]),
            [255, 255, 255],
            "expected menu UI panel to stay sharp after post-processing at {samples}x"
        );
    }
}
