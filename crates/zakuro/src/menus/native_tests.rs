//! The Frontend Menu in the game's look, from a dump on this computer: KIU_MENU_DUMP names it, KIU_MENU_PACK a
//! texture pack's folder to put over it, and KIU_MENU_OUT a folder to keep pictures of what is checked in. Without a
//! dump there is nothing to check.

use std::path::{Path, PathBuf};

use egui::{pos2, vec2, Event, Key, Pos2, Rect, Vec2};

use super::*;
use crate::soft_raster::SoftRaster;

struct Screen {
    ctx: egui::Context,
    raster: SoftRaster,
    size: Vec2,
    /// pixels a point
    fine: f32,
    time: f64,
}

/// a frame's words, where they are, and its picture
struct Shown {
    words: Vec<(String, Rect)>,
    primitives: Vec<egui::ClippedPrimitive>,
    sound: Option<sounds::Sound>,
}

impl Shown {
    fn says(&self, text: &str) -> bool {
        self.words.iter().any(|(word, _)| word.contains(text))
    }
}

impl Screen {
    fn new(size: [f32; 2], fine: f32) -> Screen {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::gui::fonts(Vec::new()));
        Screen { ctx, raster: SoftRaster::default(), size: size.into(), fine, time: 0.0 }
    }

    fn frame(&mut self, events: Vec<Event>, draw: impl FnMut(&mut egui::Ui)) -> Shown {
        self.time += 0.1;
        let mut input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)), time: Some(self.time), events, ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.fine);
        let mut output = self.ctx.run_ui(input, draw);
        let sound = sounds::heard(&self.ctx, &output.platform_output.events);
        let shapes = std::mem::take(&mut output.shapes);
        self.raster.set_textures(&output.textures_delta);
        output.drop_without_applying_deltas();
        let words = shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.galley.rect.translate(text.pos.to_vec2()))),
            _ => None,
        });
        Shown { words: words.collect(), primitives: self.ctx.tessellate(shapes, self.fine), sound }
    }

    fn keep(&mut self, shown: &Shown, name: &str) {
        let Some(out) = std::env::var_os("KIU_MENU_OUT") else { return };
        let size = [(self.size.x * self.fine) as usize, (self.size.y * self.fine) as usize];
        let mut pixels = vec![0; size[0] * size[1]];
        self.raster.draw(&shown.primitives, self.fine, size, [92, 70, 60], &mut pixels);
        let picture = image::RgbImage::from_fn(size[0] as u32, size[1] as u32, |x, y| {
            let [_, r, g, b] = pixels[y as usize * size[0] + x as usize].to_be_bytes();
            image::Rgb([r, g, b])
        });
        picture.save(Path::new(&out).join(format!("{name}.png"))).unwrap();
    }
}

fn click(pos: Pos2) -> Vec<Event> {
    let press = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    vec![Event::PointerMoved(pos), press(true), press(false)]
}

/// the dump to check with, and the menu with its art
fn menu(ctx: &egui::Context) -> Option<(Menus, PathBuf)> {
    let dump = PathBuf::from(std::env::var_os("KIU_MENU_DUMP")?);
    let packs: Vec<PathBuf> = std::env::var_os("KIU_MENU_PACK").map(PathBuf::from).into_iter().collect();
    let began = std::time::Instant::now();
    let art = art::Loader::read_now(ctx, &dump, &packs).expect("the dump has the menu's art");
    println!("read in {:?}", began.elapsed());
    let mut art = art;
    assert!(art.get(ctx).unwrap().sounds.is_some(), "the dump has the menu's sounds");
    Some((Menus { art, graphics: GraphicsView { upscaling: true, ray_tracing: true, ..GraphicsView::default() }, slot: 3, ..Menus::default() }, dump))
}

const SIZES: [([f32; 2], f32, &str); 5] =
    [([1280.0, 720.0], 1.5, "720"), ([800.0, 360.0], 1.0, "short"), ([640.0, 480.0], 1.0, "small"), ([1720.0, 720.0], 1.0, "wide"), ([1280.0, 800.0], 1.0, "deck")];

fn over_game(menus: &mut Menus, ui: &mut egui::Ui, settings: &mut Settings) -> Vec<Action> {
    let editor = EditorView::default();
    menus.game(ui, "Kid Icarus: Uprising", Some(1), None, false, &[], 0, Some("Chapter 9, saved December 30, 21:14"), &editor, None, false, false, settings, false, Some(60.0))
}

#[test]
fn every_page_draws_in_the_games_look() {
    for (size, fine, name) in SIZES {
        let mut screen = Screen::new(size, fine);
        let Some((mut menus, dump)) = menu(&screen.ctx) else { return };
        let mut settings = Settings { dump: Some(dump), native_preview: true, ..Settings::default() };
        let before = settings.clone();
        let game = zakuro_core::aim_mouse::GamePreferences {
            guide_arrow: true,
            aim_assist: false,
            shot_homing: true,
            autofire: false,
            subtitles: zakuro_core::aim_mouse::SubtitlePlace::Upper,
            dialogue: Some(true),
            music: 0.8,
            voice: 0.97,
            sfx: 0.97,
        };
        menus.game_preferences = Some(game);
        for paused in [false, true] {
            // as the game's own Options and the battle's Pause open it
            (menus.from_main_menu, menus.from_pause) = (!paused, paused);
            menus.settings_open = !paused;
            menus.menu_open = paused;
            let tabs: &[(SettingsTab, &str)] = if paused { &SettingsTab::PAUSED } else { &SettingsTab::ALL };
            for &(tab, title) in tabs {
                menus.settings_tab = tab;
                let mut shown = None;
                for _ in 0..3 {
                    menus.pause_shown = paused;
                    shown = Some(screen.frame(Vec::new(), |ui| {
                        let actions = if paused { over_game(&mut menus, ui, &mut settings) } else { menus.settings(ui.ctx(), &mut settings, false, Some(60.0)) };
                        assert!(actions.is_empty(), "{title} did {actions:?}");
                    }));
                }
                let shown = shown.unwrap();
                let area = screen.ctx.memory(|memory| memory.area_rect(egui::Id::new("settings"))).unwrap();
                assert!(Rect::from_min_size(Pos2::ZERO, size.into()).contains_rect(area), "{title} at {area:?}");
                assert!(native::active(&screen.ctx).is_none(), "the look ends with its window");
                screen.keep(&shown, &format!("{name}-{}-{}", if paused { "pause" } else { "settings" }, title.to_lowercase().replace(' ', "-")));
            }
        }
        assert!(settings == before, "drawing a page changes nothing");
        assert!(menus.game_preferences == Some(game), "nor the game's own settings");
    }
}

#[test]
fn the_setup_screen_draws_each_step_in_the_games_look() {
    let id = 0x0004_0000_0003_0100;
    for (size, fine, name) in SIZES {
        let mut screen = Screen::new(size, fine);
        let Some((mut menus, dump)) = menu(&screen.ctx) else { return };
        let steps = [
            ("ready", Built::Current, vec![]),
            ("new", Built::No, vec![]),
            ("going", Built::No, vec![Job::at_stage(id, Stage::Compiling { done: 3, total: 9 })]),
            ("failed", Built::No, vec![Job::at_stage(id, Stage::Failed("the compiler stopped".to_owned()))]),
        ];
        for (step, built, jobs) in steps {
            menus.setup.program_id = Some(id);
            menus.setup.built = built;
            let mut settings = Settings { dump: Some(dump.clone()), ..Settings::default() };
            let mut shown = None;
            for _ in 0..3 {
                shown = Some(screen.frame(Vec::new(), |ui| assert!(menus.setup(ui, &mut settings, &jobs, &[], false).is_empty())));
            }
            let shown = shown.unwrap();
            // a short window scrolls to it
            assert!(name == "short" || shown.says("Choose another dump") == jobs.iter().all(|job| job.stage().finished()));
            screen.keep(&shown, &format!("{name}-setup-{step}"));
        }
    }
}

/// each way to use a control is heard as the game's own menus have it, and only when something happens
#[test]
fn controls_are_heard() {
    use sounds::Sound;
    let mut screen = Screen::new([1280.0, 720.0], 1.0);
    let Some((mut menus, dump)) = menu(&screen.ctx) else { return };
    let mut settings = Settings { dump: Some(dump), ..Settings::default() };
    menus.settings_open = true;
    menus.settings_tab = SettingsTab::SoundInterface;
    let mut run = |screen: &mut Screen, events: Vec<Event>| screen.frame(events, |ui| drop(menus.settings(ui.ctx(), &mut settings, false, None))).sound;
    for _ in 0..3 {
        assert_eq!(run(&mut screen, Vec::new()), None, "opening it");
    }
    let row = |screen: &Screen, label: &str| {
        let rows: Vec<(String, Rect)> = screen.ctx.data(|data| data.get_temp(egui::Id::new("native rows"))).unwrap_or_default();
        rows.into_iter().find(|(name, _)| name == label).unwrap().1
    };
    let (mute, volume) = (row(&screen, "Mute").center(), row(&screen, "Volume"));
    // the mouse comes to a row: heard once, in the frame it gets there or the next
    let came = |screen: &mut Screen, run: &mut dyn FnMut(&mut Screen, Vec<Event>) -> Option<Sound>, to: Pos2| {
        [vec![Event::PointerMoved(to - vec2(3.0, 0.0))], vec![Event::PointerMoved(to)], vec![], vec![]].map(|events| run(screen, events)).into_iter().flatten().collect::<Vec<_>>()
    };
    assert_eq!(came(&mut screen, &mut run, mute), [Sound::Cursor]);
    assert_eq!(run(&mut screen, click(mute)), Some(Sound::Change));
    assert_eq!([(); 3].map(|()| run(&mut screen, Vec::new())), [None; 3]);
    assert_eq!(came(&mut screen, &mut run, volume.left_center() + vec2(60.0, 0.0)), [Sound::Cursor]);
    assert_eq!(run(&mut screen, click(pos2(volume.right() - 166.0, volume.center().y))), Some(Sound::Change));
    // the keyboard goes on from where the mouse was
    let keyed = |screen: &mut Screen, run: &mut dyn FnMut(&mut Screen, Vec<Event>) -> Option<Sound>, key: Key| {
        [crate::gui::tap(key).to_vec(), vec![], vec![]].map(|events| run(screen, events)).into_iter().flatten().collect::<Vec<_>>()
    };
    assert_eq!(keyed(&mut screen, &mut run, Key::Tab), [Sound::Cursor]);
    assert_eq!(keyed(&mut screen, &mut run, Key::ArrowDown), [Sound::Cursor]);
    assert_eq!(keyed(&mut screen, &mut run, Key::Enter), [Sound::Change]);
    assert_eq!(keyed(&mut screen, &mut run, Key::ArrowLeft), [Sound::Cursor], "to the tabs");
    assert_eq!(keyed(&mut screen, &mut run, Key::ArrowUp), [Sound::Cursor]);
    assert_eq!(keyed(&mut screen, &mut run, Key::Enter), [Sound::Confirm], "another tab");
    // and the Back arrow closes it
    assert_eq!(run(&mut screen, click(pos2(60.0, 694.0))), Some(Sound::Back));
    assert!(!menus.settings_open);
}

/// a click on a row changes its setting, its arrows step a choice, a wedge is dragged and the arrow keys move it
#[test]
fn rows_take_clicks_drags_and_keys() {
    let mut screen = Screen::new([1280.0, 720.0], 1.0);
    let Some((mut menus, dump)) = menu(&screen.ctx) else { return };
    let mut settings = Settings { dump: Some(dump), ..Settings::default() };
    menus.settings_open = true;
    menus.settings_tab = SettingsTab::SoundInterface;
    let run = |screen: &mut Screen, menus: &mut Menus, settings: &mut Settings, events: Vec<Event>| screen.frame(events, |ui| drop(menus.settings(ui.ctx(), settings, false, None)));
    for _ in 0..3 {
        run(&mut screen, &mut menus, &mut settings, Vec::new());
    }
    let rows = |screen: &Screen| -> Vec<(String, Rect)> {
        screen.ctx.data(|data| data.get_temp(egui::Id::new("native rows"))).unwrap_or_default()
    };
    let row = |screen: &Screen, label: &str| rows(screen).into_iter().find(|(name, _)| name == label).unwrap_or_else(|| panic!("no {label} in {:?}", rows(screen))).1;
    // a toggle
    let (muted, at) = (settings.mute, row(&screen, "Mute"));
    run(&mut screen, &mut menus, &mut settings, click(at.center()));
    assert_ne!(settings.mute, muted);
    // the wedge, pressed halfway
    let at = row(&screen, "Volume");
    let (from, to) = (at.right() - 234.0, at.right() - 98.0);
    run(&mut screen, &mut menus, &mut settings, click(pos2((from + to) / 2.0, at.center().y)));
    assert!((settings.volume - 0.5).abs() < 0.02, "{}", settings.volume);
    // a press on its label leaves it
    run(&mut screen, &mut menus, &mut settings, click(at.left_center() + vec2(60.0, 0.0)));
    assert!((settings.volume - 0.5).abs() < 0.02, "{}", settings.volume);
    // its focus takes left and right
    run(&mut screen, &mut menus, &mut settings, Vec::new());
    let id = screen.ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("native row").with("Volume"))).unwrap();
    screen.ctx.memory_mut(|memory| memory.request_focus(id));
    run(&mut screen, &mut menus, &mut settings, Vec::new());
    let had = settings.volume;
    run(&mut screen, &mut menus, &mut settings, crate::gui::tap(Key::ArrowRight).to_vec());
    assert!(settings.volume > had, "{} after {had}", settings.volume);
    // a choice's arrows, and its list
    menus.settings_tab = SettingsTab::Graphics;
    for _ in 0..3 {
        run(&mut screen, &mut menus, &mut settings, Vec::new());
    }
    let (at, api) = (row(&screen, "Graphics API"), settings.renderer);
    let middle = at.right() - 134.0;
    run(&mut screen, &mut menus, &mut settings, click(pos2(middle + 94.0, at.center().y)));
    assert!(settings.renderer != api);
    run(&mut screen, &mut menus, &mut settings, click(pos2(middle - 94.0, at.center().y)));
    assert!(settings.renderer == api);
    run(&mut screen, &mut menus, &mut settings, click(at.center()));
    for _ in 0..2 {
        run(&mut screen, &mut menus, &mut settings, Vec::new());
    }
    assert!(egui::Popup::is_any_open(&screen.ctx));
    let shown = run(&mut screen, &mut menus, &mut settings, vec![Event::PointerMoved(pos2(middle, at.bottom() + 24.0))]);
    screen.keep(&shown, "list");
    run(&mut screen, &mut menus, &mut settings, crate::gui::tap(Key::Escape).to_vec());
    // One step down from the default Medium selects the handheld preset.
    settings.native_preview = true;
    run(&mut screen, &mut menus, &mut settings, Vec::new());
    let at = row(&screen, "Graphics quality");
    screen.frame(click(pos2(at.right() - 228.0, at.center().y)), |ui| {
        for action in menus.settings(ui.ctx(), &mut settings, false, None) {
            if let Action::NativeQuality(preset) = action {
                preset.apply(&mut settings);
            }
        }
    });
    let shown = run(&mut screen, &mut menus, &mut settings, Vec::new());
    assert!(shown.says("Steam Deck"));
    assert_eq!((settings.native_antialiasing, settings.native_shadows, settings.native_ao), (2, 1024, 0.0));
    screen.keep(&shown, "steam-deck");
    // the Back arrow closes it
    run(&mut screen, &mut menus, &mut settings, click(pos2(40.0, 694.0)));
    assert!(!menus.settings_open);
}

/// the whole menu from a controller: Tab goes in, the arrow keys move and Enter presses
#[test]
fn keys_reach_every_part_of_the_pause_menu() {
    let mut screen = Screen::new([1280.0, 720.0], 1.0);
    let Some((mut menus, _)) = menu(&screen.ctx) else { return };
    let mut settings = Settings::default();
    menus.menu_open = true;
    for _ in 0..3 {
        screen.frame(Vec::new(), |ui| drop(over_game(&mut menus, ui, &mut settings)));
    }
    let mut pressed = Vec::new();
    for key in [Key::Tab, Key::Enter] {
        screen.frame(crate::gui::tap(key).to_vec(), |ui| pressed.extend(over_game(&mut menus, ui, &mut settings)));
        let shown = screen.frame(Vec::new(), |ui| pressed.extend(over_game(&mut menus, ui, &mut settings)));
        screen.keep(&shown, "pause-focus");
    }
    assert_eq!(pressed, [Action::Resume]);
    let focus = |screen: &Screen| {
        let id = screen.ctx.memory(|memory| memory.focused()).expect("something has focus");
        screen.ctx.read_response(id).expect("it is drawn").rect
    };
    let mut go = |screen: &mut Screen, menus: &mut Menus, key: Key| {
        screen.frame(crate::gui::tap(key).to_vec(), |ui| drop(over_game(menus, ui, &mut settings)));
        for _ in 0..2 {
            screen.frame(Vec::new(), |ui| drop(over_game(menus, ui, &mut settings)));
        }
        focus(screen)
    };
    // down from Resume goes to the tab shown, each tab in turn, and back up to Resume
    let resume = focus(&screen);
    let first = go(&mut screen, &mut menus, Key::ArrowDown);
    assert!(first.top() > resume.bottom() && first.right() < 490.0, "{first:?}");
    let mut last = first;
    for _ in 1..SettingsTab::PAUSED.len() {
        let next = go(&mut screen, &mut menus, Key::ArrowDown);
        assert!((next.top() - last.bottom()).abs() < 10.0, "{next:?} after {last:?}");
        last = next;
    }
    for _ in 1..SettingsTab::PAUSED.len() {
        go(&mut screen, &mut menus, Key::ArrowUp);
    }
    assert_eq!(go(&mut screen, &mut menus, Key::ArrowUp), resume);
    // and right of them is the page
    go(&mut screen, &mut menus, Key::ArrowDown);
    let row = go(&mut screen, &mut menus, Key::ArrowRight);
    assert!(row.left() > 490.0, "{row:?}");
    // and back
    assert_eq!(go(&mut screen, &mut menus, Key::ArrowLeft), first);

    // no Back arrow in the lower left, and a long hint has its room
    pressed.clear();
    menus.settings_tab = SettingsTab::Graphics;
    settings.native_preview = true;
    menus.advanced_graphics = true;
    screen.frame(click(pos2(58.0, 664.0)), |ui| pressed.extend(over_game(&mut menus, ui, &mut settings)));
    for _ in 0..2 {
        screen.frame(Vec::new(), |ui| drop(over_game(&mut menus, ui, &mut settings)));
    }
    assert!(pressed.is_empty(), "{pressed:?}");
    let at = screen.ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("native row").with("Native only"))).and_then(|id| screen.ctx.read_response(id)).expect("its row is drawn").rect;
    let mut shown = screen.frame(vec![Event::PointerMoved(at.center())], |ui| drop(over_game(&mut menus, ui, &mut settings)));
    for _ in 0..2 {
        shown = screen.frame(Vec::new(), |ui| drop(over_game(&mut menus, ui, &mut settings)));
    }
    screen.keep(&shown, "pause-hint");
    let (_, hint) = shown.words.iter().find(|(word, _)| word.starts_with("The emulator stops drawing")).expect("the hint shows");
    assert!(hint.left() < 100.0 && hint.left() >= 24.0 && hint.right() <= 1256.0, "{hint:?}");
}

/// down a page longer than the screen, a row at a time, which scrolls to each
#[test]
fn a_controller_reaches_the_foot_of_a_long_page() {
    let mut screen = Screen::new([1280.0, 720.0], 1.0);
    let Some((mut menus, _)) = menu(&screen.ctx) else { return };
    let mut settings = Settings { native_preview: true, ..Settings::default() };
    menus.settings_open = true;
    menus.settings_tab = SettingsTab::Graphics;
    menus.advanced_graphics = true;
    let mut go = |screen: &mut Screen, key: Option<Key>| {
        let keys = key.map(|key| crate::gui::tap(key).to_vec()).unwrap_or_default();
        screen.frame(keys, |ui| drop(menus.settings(ui.ctx(), &mut settings, false, None)));
        // the page moves over a few frames
        for _ in 0..4 {
            screen.frame(Vec::new(), |ui| drop(menus.settings(ui.ctx(), &mut settings, false, None)));
        }
    };
    go(&mut screen, None);
    let id = screen.ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("native row").with("Graphics API"))).unwrap();
    screen.ctx.memory_mut(|memory| memory.request_focus(id));
    let mut passed = Vec::new();
    for _ in 0..40 {
        go(&mut screen, Some(Key::ArrowDown));
        let id = screen.ctx.memory(|memory| memory.focused()).unwrap();
        if passed.last() != Some(&id) {
            passed.push(id);
        }
        let rect = screen.ctx.read_response(id).unwrap().rect;
        assert!(rect.top() > 0.0 && rect.bottom() < 720.0, "{rect:?} is off the screen");
    }
    for label in ["Texture packs", "Graphics quality", "Advanced graphics", "Native only", "Filtering", "LOD bias", "Shadows", "RT Reflections", "Motion blur", "Film grain"] {
        let id = screen.ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("native row").with(label))).unwrap();
        assert!(passed.contains(&id), "{label} is passed over");
    }
    let shown = screen.frame(Vec::new(), |ui| drop(menus.settings(ui.ctx(), &mut settings, false, None)));
    screen.keep(&shown, "foot-of-graphics");
}

/// the mouse resting on one tab and a controller's focus on another light only the one that moved last
#[test]
fn one_control_has_the_cursor() {
    let mut screen = Screen::new([1280.0, 720.0], 1.0);
    let Some((mut menus, _)) = menu(&screen.ctx) else { return };
    let mut settings = Settings::default();
    for paused in [false, true] {
        (menus.settings_open, menus.menu_open, menus.from_pause) = (!paused, paused, paused);
        let mut run = |screen: &mut Screen, menus: &mut Menus, events: Vec<Event>| {
            screen.frame(events, |ui| {
                over_game(menus, ui, &mut settings);
                menus.settings(ui.ctx(), &mut settings, false, None);
            })
        };
        for _ in 0..3 {
            run(&mut screen, &mut menus, Vec::new());
        }
        let control = |screen: &Screen, label: &str| {
            let id = screen.ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("native row").with(label))).unwrap();
            screen.ctx.read_response(id).unwrap()
        };
        const ALL: [&str; 7] = ["Game", "Graphics", "Display", "Keyboard and mouse", "Controller", "Automatically recompile on startup", "Sound and interface"];
        let on = |screen: &Screen| ALL.into_iter().filter(|label| cursor::on(&control(screen, label))).collect::<Vec<_>>();
        let name = if paused { "cursor-paused" } else { "cursor" };
        // the mouse comes to Display, and the keys go on from there
        let display = control(&screen, "Display").rect.center();
        run(&mut screen, &mut menus, vec![Event::PointerMoved(display)]);
        run(&mut screen, &mut menus, vec![Event::PointerMoved(display + vec2(1.0, 0.0))]);
        run(&mut screen, &mut menus, Vec::new());
        assert_eq!(on(&screen), ["Display"]);
        run(&mut screen, &mut menus, crate::gui::tap(Key::ArrowUp).to_vec());
        for _ in 0..2 {
            run(&mut screen, &mut menus, Vec::new());
        }
        assert_eq!(on(&screen), ["Graphics"], "the mouse still rests on Display");
        let shown = run(&mut screen, &mut menus, vec![Event::PointerMoved(display + vec2(1.0, 0.0))]);
        assert_eq!(on(&screen), ["Graphics"], "said again to be where it was");
        screen.keep(&shown, name);
        // the mouse takes it back, to a row of the page
        let row = control(&screen, "Automatically recompile on startup").rect.center();
        run(&mut screen, &mut menus, vec![Event::PointerMoved(row)]);
        run(&mut screen, &mut menus, vec![Event::PointerMoved(row + vec2(1.0, 0.0))]);
        run(&mut screen, &mut menus, Vec::new());
        assert_eq!(on(&screen), ["Automatically recompile on startup"]);
        // and a controller in use again has it where the mouse left it
        cursor::to_keys(&screen.ctx);
        run(&mut screen, &mut menus, Vec::new());
        assert_eq!(on(&screen), ["Automatically recompile on startup"]);
    }
}

/// the right stick moves the page without the mouse, as far as it leans, or the list open over it instead
#[test]
fn the_right_stick_scrolls_the_page_or_the_open_list() {
    let mut screen = Screen::new([1280.0, 720.0], 1.0);
    let Some((mut menus, _)) = menu(&screen.ctx) else { return };
    let mut settings = Settings { native_preview: true, ..Settings::default() };
    menus.advanced_graphics = true;
    let top = |screen: &Screen, label: &str| {
        // wherever it is, in sight or not
        let id = screen.ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("native row").with(label))).unwrap();
        screen.ctx.read_response(id).unwrap().rect.top()
    };
    for paused in [false, true] {
        (menus.settings_open, menus.menu_open) = (!paused, paused);
        let mut run = |screen: &mut Screen, menus: &mut Menus, up: f32, events: Vec<Event>| {
            scroll::lean(&screen.ctx, [0.0, up]);
            screen.frame(events, |ui| {
                over_game(menus, ui, &mut settings);
                menus.settings(ui.ctx(), &mut settings, false, None);
            })
        };
        run(&mut screen, &mut menus, 0.0, Vec::new());
        menus.settings_tab = SettingsTab::Graphics;
        for _ in 0..3 {
            run(&mut screen, &mut menus, 0.0, Vec::new());
        }
        let start = top(&screen, "Graphics API");
        run(&mut screen, &mut menus, 0.1, Vec::new());
        run(&mut screen, &mut menus, -0.1, Vec::new());
        for _ in 0..2 {
            run(&mut screen, &mut menus, 0.0, Vec::new());
        }
        assert_eq!(top(&screen, "Graphics API"), start, "a stick at rest");
        let lean = |screen: &mut Screen, menus: &mut Menus, run: &mut dyn FnMut(&mut Screen, &mut Menus, f32, Vec<Event>) -> Shown, up: f32, frames: usize| {
            let before = top(screen, "Graphics API");
            // and a few more, as the page moves and is then read a frame late
            for up in std::iter::repeat_n(up, frames).chain([0.0; 4]) {
                run(screen, menus, up, Vec::new());
            }
            top(screen, "Graphics API") - before
        };
        let half = lean(&mut screen, &mut menus, &mut run, -0.6, 1);
        let full = lean(&mut screen, &mut menus, &mut run, -1.0, 1);
        assert!(half < 0.0 && full < half * 2.0, "{half} and {full}");
        let held = lean(&mut screen, &mut menus, &mut run, -1.0, 4);
        assert!((held - full * 4.0).abs() <= 4.0, "{held} in four frames of {full}");
        for _ in 0..60 {
            run(&mut screen, &mut menus, -1.0, Vec::new());
        }
        let foot = run(&mut screen, &mut menus, 0.0, Vec::new());
        screen.keep(&foot, if paused { "stick-foot-paused" } else { "stick-foot" });
        let last = top(&screen, "Film grain");
        assert!((0.0..680.0).contains(&last), "the foot of the page, at {last}");
        for _ in 0..60 {
            run(&mut screen, &mut menus, 1.0, Vec::new());
        }
        run(&mut screen, &mut menus, 0.0, Vec::new());
        assert_eq!(top(&screen, "Graphics API"), start, "and back to its head");

        // an open list keeps the page where it is
        let rows: Vec<(String, Rect)> = screen.ctx.data(|data| data.get_temp(egui::Id::new("native rows"))).unwrap();
        let list = rows.into_iter().find(|(name, _)| name == "Graphics API").unwrap().1;
        run(&mut screen, &mut menus, 0.0, click(list.center()));
        run(&mut screen, &mut menus, 0.0, Vec::new());
        assert!(egui::Popup::is_any_open(&screen.ctx));
        for _ in 0..3 {
            run(&mut screen, &mut menus, -1.0, Vec::new());
        }
        assert_eq!(top(&screen, "Graphics API"), start, "the page under an open list");
        run(&mut screen, &mut menus, 0.0, crate::gui::tap(Key::Escape).to_vec());
    }
}

/// a host's list with both sizes and the Japanese lettering
fn catalogue() -> crate::graphics_pack::Catalogue {
    let file = |size: &str, part: &str, bytes: u64| format!("[[file]]\nsize = \"{size}\"\npart = \"{part}\"\nname = \"{size}-{part}.zip\"\nbytes = {bytes}\nsha256 = \"{}\"\n", "0".repeat(64));
    let files: String = [("1080p", "base", 45_000_000), ("1080p", "ja", 22_000_000), ("4k", "base", 122_000_000), ("4k", "ja", 60_000_000)].map(|(size, part, bytes)| file(size, part, bytes)).concat();
    toml::from_str(&format!("format = 1\nversion = 1\n{files}")).unwrap()
}

/// the pages of the choices, and what they set going
#[test]
fn the_choices_draw_in_the_games_look() {
    use crate::graphics_pack::{Graphics, Stage as Download};
    use crate::settings::Language;
    use zakuro_core::aim_mouse::{JPN_PROGRAM_ID, PROGRAM_ID};
    for (size, fine, name) in SIZES {
        let mut screen = Screen::new(size, fine);
        let Some((mut menus, dump)) = menu(&screen.ctx) else { return };
        let mut settings = Settings { dump: Some(dump), ..Settings::default() };
        menus.setup.program_id = Some(PROGRAM_ID);
        let mut draw = |menus: &mut Menus, jobs: &[Job], what: &str| {
            let mut shown = None;
            for _ in 0..4 {
                shown = Some(screen.frame(Vec::new(), |ui| assert!(menus.setup(ui, &mut settings, jobs, &[], false).is_empty())));
            }
            let shown = shown.unwrap();
            screen.keep(&shown, &format!("{name}-choices-{what}"));
            shown
        };
        let choices = |page, wanted: &[Language]| {
            let mut choices = Choices::new(PROGRAM_ID, &Settings::default(), Vec::new(), 1080, page == ChoicesPage::Offer);
            choices.page = page;
            choices.wanted = wanted.to_vec();
            Some(choices)
        };
        menus.graphics_pack = GraphicsPack { offered: true, catalogue: Some(Ok(catalogue())), ..GraphicsPack::default() };
        for (what, page, wanted, given) in [
            ("offer", ChoicesPage::Offer, &[][..], false),
            ("languages", ChoicesPage::Languages, &[], false),
            ("japanese", ChoicesPage::Languages, &[Language::Japanese], true),
            ("every-language", ChoicesPage::Languages, &[Language::German, Language::Italian, Language::Japanese], false),
            ("graphics", ChoicesPage::Graphics, &[Language::Japanese], true),
        ] {
            menus.setup.choices = choices(page, wanted);
            if given {
                menus.setup.choices.as_mut().unwrap().give("新・光神話 パルテナの鏡 (Japan) decrypted.cia".into(), Ok(JPN_PROGRAM_ID));
            }
            let shown = draw(&mut menus, &[], what);
            assert!(name == "short" || what != "graphics" || shown.says("67 MB") && shown.says("182 MB"));
        }
        menus.graphics_pack.catalogue = Some(Err("The graphics can't be reached. Check the connection.".to_owned()));
        draw(&mut menus, &[], "unreachable");
        menus.setup.choices = None;
        menus.setup.copying = vec![Language::Japanese];
        let job = [Job::at_stage(PROGRAM_ID, Stage::Compiling { done: 3, total: 9 })];
        menus.graphics_pack.download = Some((Graphics::Hd, Download::Downloading(0.4)));
        draw(&mut menus, &job, "going");
        menus.setup.copying.clear();
        menus.setup.built = Built::Current;
        menus.graphics_pack.starts_after = true;
        draw(&mut menus, &[], "waiting");
        menus.graphics_pack.starts_after = false;
        menus.graphics_pack.download = Some((Graphics::Hd, Download::Failed("The download stopped. Check the connection.".to_owned())));
        let shown = draw(&mut menus, &[], "failed");
        assert!(name == "short" || shown.says("Try again"));
    }
}

/// the whole of it with a mouse: a language, its dump, a size and Start
#[test]
fn the_choices_take_clicks() {
    use crate::graphics_pack::Graphics;
    use crate::settings::Language;
    use zakuro_core::aim_mouse::{JPN_PROGRAM_ID, PROGRAM_ID};
    let mut screen = Screen::new([1280.0, 720.0], 1.0);
    let Some((mut menus, dump)) = menu(&screen.ctx) else { return };
    let mut settings = Settings { dump: Some(dump), ..Settings::default() };
    menus.setup.program_id = Some(PROGRAM_ID);
    menus.setup.choices = Some(Choices::new(PROGRAM_ID, &settings, Vec::new(), 1080, false));
    menus.graphics_pack = GraphicsPack { offered: true, catalogue: Some(Ok(catalogue())), ..GraphicsPack::default() };
    let mut press = |menus: &mut Menus, label: &str| {
        for _ in 0..4 {
            screen.frame(Vec::new(), |ui| drop(menus.setup(ui, &mut settings, &[], &[], false)));
        }
        let id = screen.ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("native row").with(label))).unwrap_or_else(|| panic!("no {label}"));
        let at = screen.ctx.read_response(id).unwrap_or_else(|| panic!("{label} is not drawn")).rect.center();
        let mut actions = Vec::new();
        screen.frame(click(at), |ui| actions.extend(menus.setup(ui, &mut settings, &[], &[], false)));
        actions
    };
    assert!(press(&mut menus, "Japanese").is_empty());
    assert_eq!(menus.setup.choices.as_ref().unwrap().language, Language::Japanese);
    // not before its dump is there
    assert!(press(&mut menus, "Continue").is_empty());
    assert_eq!(menus.setup.choices.as_ref().unwrap().page, ChoicesPage::Languages);
    assert_eq!(press(&mut menus, "Japanese dump"), [Action::ChooseLanguageDump(JPN_PROGRAM_ID)]);
    menus.setup.choices.as_mut().unwrap().give("jpn.cia".into(), Ok(JPN_PROGRAM_ID));
    assert!(press(&mut menus, "Continue").is_empty());
    assert_eq!(menus.setup.choices.as_ref().unwrap().page, ChoicesPage::Graphics);
    press(&mut menus, "4K");
    assert_eq!(menus.setup.choices.as_ref().unwrap().graphics, Graphics::Uhd);
    press(&mut menus, "Back");
    assert_eq!(menus.setup.choices.as_ref().unwrap().page, ChoicesPage::Languages);
    press(&mut menus, "Continue");
    assert_eq!(press(&mut menus, "Start"), [Action::FinishChoices]);
}
