//! the Setup Screen: the card UprisingHack opens on when it can't boot the game yet. it takes the player's dump,
//! recompiles it and starts the game, and is where Back to setup goes from the menu over the game

use std::path::Path;

use egui::{Color32, RichText, Vec2};

use super::look::{self, Hint, NIGHT, PROBLEM, SKY, SOFT};
use super::native;
use super::{cover, Action, Menus};
use crate::recompile::{Job, Stage, Wanted};
use crate::settings::Settings;

/// how far the remembered dump's recompiled code is
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Built {
    #[default]
    No,
    /// by an older UprisingHack, recompiling again makes it run better
    Outdated,
    Current,
}

/// what the Setup Screen knows between frames
#[derive(Default)]
pub struct Setup {
    /// why the dump given can't be booted, until another is
    pub problem: Option<String>,
    /// a file is held over the window
    pub dropping: bool,
    /// the remembered dump's program id, once it's been read
    pub program_id: Option<u64>,
    pub built: Built,
    /// what the player is choosing before the game starts
    pub choices: Option<super::Choices>,
    /// the languages the choices still have to copy
    pub copying: Vec<crate::settings::Language>,
    /// the dump RecompLauncher started UprisingHack with, while the choices are offered over it
    pub launched: Option<std::path::PathBuf>,
    /// UprisingHack's icon, once it's on the GPU
    logo: Option<egui::TextureHandle>,
}

/// what the card says, from the dump, its recompile and its code
enum Step<'a> {
    /// no dump yet
    Choose,
    Recompiling(&'a Job),
    /// in line to recompile, and what it waits on
    Waiting(Wait),
    Failed(String),
    Ready(Built),
}

/// what a recompile in line waits on, so the card says the right thing
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wait {
    /// another game's recompile, or nothing yet
    Turn,
    /// UprisingHack looking for a C compiler it can use, which takes a while
    Checking,
    /// the player saying yes to downloading a compiler
    Offer,
}

/// what the card says for the dump at `dump`, its recompile `job` and how built it is
fn step<'a>(dump: Option<&Path>, job: Option<&'a Job>, waiting: Option<Wait>, built: Built) -> Step<'a> {
    if dump.is_none() {
        return Step::Choose;
    }
    match (job.map(|job| (job, job.stage())), waiting) {
        (Some((job, stage)), _) if !stage.finished() => Step::Recompiling(job),
        (_, Some(wait)) => Step::Waiting(wait),
        (Some((_, Stage::Failed(error))), None) if error != "cancelled" && built != Built::Current => Step::Failed(error),
        _ => Step::Ready(built),
    }
}

/// what the card says for a step, and what can be pressed there
#[derive(Default)]
struct Card<'a> {
    heading: &'static str,
    text: &'a str,
    note: &'static str,
    failed: bool,
    /// something goes on w/o a bar to show how far it is
    busy: bool,
    going: Option<&'a Job>,
    /// what to press to go on
    primary: Option<(&'static str, Action)>,
    others: Vec<(&'static str, Action)>,
}

/// what goes on beside the recompile, from the choices
#[derive(Clone, Copy, Default)]
struct Beside {
    /// languages being copied or graphics downloaded
    going: bool,
    /// the game starts once that is done
    starts_after: bool,
}

impl<'a> Card<'a> {
    fn new(step: &'a Step, wanted: Option<&Wanted>, beside: Beside) -> Card<'a> {
        let play = || wanted.map(|wanted| Action::Play(wanted.path.clone()));
        let recompile = || wanted.map(|wanted| Action::Recompile(vec![wanted.clone()]));
        let named = |name: &'static str, action: Option<Action>| action.map(|action| (name, action));
        match step {
            Step::Choose => Card {
                text: "UprisingHack needs your own decrypted dump of Kid Icarus: Uprising (USA, Europe or Japan), or the homuhomu Undub: a .3ds, .cci, .cxi or .cia file, or one compressed by Azahar (.zcci, .zcxi, .zcia).",
                note: "Drop it on this window or choose it below. UprisingHack remembers where it is, so leave it there. Its update can sit next to it.",
                primary: Some(("Choose your dump…", Action::ChooseDump)),
                ..Card::default()
            },
            Step::Recompiling(job) => Card {
                heading: "Recompiling the game",
                text: match beside.going {
                    true => "This takes a few minutes, and the game starts when it's all done.",
                    false => "UprisingHack turns the game's code into native code once, and again after each update. It takes a few minutes, and the game starts when it's done.",
                },
                going: Some(job),
                others: named("Play now, slower until it's done", play()).into_iter().chain(wanted.map(|wanted| ("Cancel", Action::CancelRecompile(wanted.program_id)))).collect(),
                ..Card::default()
            },
            Step::Waiting(Wait::Checking) => Card {
                heading: "Looking for a C compiler",
                text: "UprisingHack tries the C compilers on this computer, and one it downloaded before. This can take a minute, and the recompile starts after.",
                busy: true,
                ..Card::default()
            },
            Step::Waiting(Wait::Offer) => Card { heading: "Waiting to recompile", text: "Choose a C compiler in the Recompile window and the recompile starts.", ..Card::default() },
            Step::Waiting(Wait::Turn) => Card { heading: "Waiting to recompile", text: "The recompile starts once the one before it is done.", ..Card::default() },
            Step::Failed(error) => Card {
                heading: "Recompiling failed",
                text: error,
                failed: true,
                primary: named("Try again", recompile()),
                others: named("Play without recompiling (slower)", play()).into_iter().collect(),
                ..Card::default()
            },
            Step::Ready(_) if wanted.is_none() => Card::default(),
            Step::Ready(Built::Current) if beside.starts_after => Card {
                text: "The game starts when the rest is done. Play now and it's used from the next start.",
                primary: named("Play now", play()),
                others: named("Recompile again", recompile()).into_iter().collect(),
                ..Card::default()
            },
            Step::Ready(Built::Current) => Card {
                text: "Recompiled and ready to play.",
                primary: named("Play", play()),
                others: named("Recompile again", recompile()).into_iter().collect(),
                ..Card::default()
            },
            Step::Ready(Built::Outdated) => Card {
                text: "Recompiled by an older UprisingHack. Recompiling it again, a few minutes, makes it run better.",
                primary: named("Recompile", recompile()),
                others: named("Play anyway", play()).into_iter().collect(),
                ..Card::default()
            },
            Step::Ready(Built::No) => Card {
                text: "Not recompiled yet. Recompiling takes a few minutes, and the game runs much slower without it.",
                primary: named("Recompile", recompile()),
                others: named("Play without recompiling (slower)", play()).into_iter().collect(),
                ..Card::default()
            },
        }
    }
}

/// a stage of the recompile as the bar says it
fn stage_text(job: &Job) -> String {
    let text = match job.stage() {
        Stage::Downloading(arrived) => format!("Downloading the C compiler, {:.0}%", arrived * 100.0),
        Stage::Generating => "Finding the game's code".to_owned(),
        Stage::Compiling { done, total } => format!("Compiling {done} of {total}"),
        Stage::Installing => "Installing".to_owned(),
        Stage::Done => "Done".to_owned(),
        Stage::Failed(error) => format!("Failed, {error}"),
    };
    let elapsed = job.elapsed().as_secs();
    format!("{text} · {}:{:02}", elapsed / 60, elapsed % 60)
}

const WIDTH: f32 = 520.0;
const BUTTON: Vec2 = Vec2::new(360.0, 34.0);
const SMALL: Vec2 = Vec2::new(112.0, 30.0);

impl Menus {
    /// the Setup Screen, over the picture the settings name or the night
    /// checking says UprisingHack is looking for a C compiler for the recompile next in line
    pub fn setup(&mut self, ui: &mut egui::Ui, settings: &mut Settings, jobs: &[Job], waiting: &[Wanted], checking: bool) -> Vec<Action> {
        let mut actions = Vec::new();
        let ctx = ui.ctx().clone();
        let background = match self.background.get(&ctx, settings.background.as_deref()) {
            Ok(texture) => texture.map(|texture| (texture.id(), texture.size())),
            Err(error) => {
                self.message = Some(error);
                None
            }
        };
        egui::CentralPanel::default().frame(egui::Frame::new().fill(NIGHT)).show(ui, |ui| {
            if let Some((texture, size)) = background {
                let area = ui.clip_rect();
                let alpha = (settings.background_opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
                ui.painter().image(texture, area, cover(area.size(), size), Color32::from_white_alpha(alpha));
            }
        });

        let dump = self.setup.launched.clone().or_else(|| settings.dump.clone());
        let program_id = self.setup.program_id;
        let job = program_id.and_then(|id| jobs.iter().find(|job| job.program_id == id));
        let in_line = program_id.is_some_and(|id| waiting.iter().any(|wanted| wanted.program_id == id));
        let wait = if self.compiler_offer.is_some() {
            Some(Wait::Offer)
        } else if in_line && checking {
            Some(Wait::Checking)
        } else {
            in_line.then_some(Wait::Turn)
        };
        let step = step(dump.as_deref(), job, wait, self.setup.built);
        let wanted = dump.as_deref().zip(program_id).map(|(path, program_id)| Wanted { program_id, path: path.to_owned() });

        let beside = Beside {
            going: !self.setup.copying.is_empty() || self.graphics_pack.download.as_ref().is_some_and(|(_, stage)| *stage != crate::graphics_pack::Stage::Done),
            starts_after: self.graphics_pack.starts_after,
        };
        let card = Card::new(&step, wanted.as_ref(), beside);
        if let Some(art) = self.art.get(&ctx) {
            // the Settings fill the window over it
            if !self.settings_open {
                let logo = self.logo(&ctx);
                self.native_setup(&ctx, &art, logo, settings, dump.as_deref(), card, beside, wanted.as_ref(), &mut actions);
            }
            return actions;
        }
        if self.art.soon() {
            return actions;
        }

        let screen = ctx.content_rect();
        let width = (screen.width() - 32.0).clamp(280.0, WIDTH);
        egui::Window::new("Setup")
            .id(egui::Id::new("setup screen"))
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(look::card(20))
            .min_width(width)
            .max_width(width)
            .show(&ctx, |ui| {
                look::visuals(ui.visuals_mut());
                let logo = self.logo(&ctx);
                ui.scope(|ui| {
                    ui.vertical_centered(|ui| {
                        // the choices need its room, and so does what they set going
                        if self.setup.choices.is_none() && !beside.going {
                            ui.add(egui::Image::new((logo, Vec2::splat(48.0))).corner_radius(12));
                            ui.add_space(6.0);
                        }
                        look::title(ui, "Kid Icarus: Uprising");
                        ui.add_space(4.0);
                        ui.label(RichText::new("UprisingHack setup").size(14.0).color(SOFT));
                    });
                    ui.add_space(10.0);

                    if let Some(problem) = &self.setup.problem {
                        look::panel(ui, PROBLEM, |ui| {
                            ui.label(RichText::new("That file can't be booted").strong().size(14.0).color(PROBLEM));
                            ui.add_space(4.0);
                            ui.label(problem);
                        });
                        ui.add_space(12.0);
                    }
                    if self.setup.dropping {
                        look::panel(ui, SKY, |ui| {
                            ui.vertical_centered(|ui| ui.label(RichText::new("Drop your dump to use it").strong()));
                        });
                        ui.add_space(12.0);
                    }

                    if let Some(choices) = &mut self.setup.choices {
                        choices.show(ui, &self.graphics_pack, &mut actions);
                        ui.add_space(4.0);
                        return;
                    }

                    let Card { heading, text, note, failed, busy, going, primary, others } = card;
                    let say = |ui: &mut egui::Ui, colour: Color32| {
                        if !heading.is_empty() {
                            ui.horizontal(|ui| {
                                if busy {
                                    ui.spinner();
                                }
                                ui.label(RichText::new(heading).strong().size(14.0).color(colour));
                            });
                            ui.add_space(4.0);
                        }
                        if !text.is_empty() {
                            ui.label(text);
                        }
                    };
                    if failed {
                        look::panel(ui, PROBLEM, |ui| say(ui, PROBLEM));
                    } else {
                        say(ui, look::TEXT);
                    }
                    if !note.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(note).color(SOFT));
                    }
                    if let Some(job) = going {
                        ui.add_space(12.0);
                        look::progress(ui, job.stage().fraction(), &stage_text(job));
                    }
                    let presses = primary.into_iter().map(|press| (true, press)).chain(others.into_iter().map(|press| (false, press)));
                    for (at, (first, (label, action))) in presses.enumerate() {
                        ui.add_space(if at == 0 { 10.0 } else { 8.0 });
                        let size = if label == "Cancel" { SMALL } else { BUTTON };
                        if centred(ui, |ui| look::button(ui, label, size, first)).clicked() {
                            actions.push(action);
                        }
                    }

                    super::choices::tasks(ui, &self.graphics_pack, &self.setup.copying, &mut actions);

                    if let Some(dump) = dump.as_deref() {
                        ui.add_space(10.0);
                        look::panel(ui, Color32::TRANSPARENT, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Dump").strong());
                                    let shown = dump.display().to_string();
                                    ui.add(egui::Label::new(RichText::new(&shown).size(11.5).color(SOFT)).truncate()).on_hover_text(shown);
                                });
                                if !matches!(step, Step::Recompiling(_)) {
                                    ui.horizontal(|ui| {
                                        if ui.link("Choose another dump…").clicked() {
                                            actions.push(Action::ChooseDump);
                                        }
                                        ui.label(RichText::new("·").color(SOFT));
                                        if ui
                                            .link("Export for Android…")
                                            .on_hover_text("Compile an Android ARM64 .so from your dump to import into the Android app.")
                                            .clicked()
                                        {
                                            actions.push(Action::ExportAndroid);
                                        }
                                        if let Some(wanted) = &wanted {
                                            ui.label(RichText::new("·").color(SOFT));
                                            if ui
                                                .link("Manage saves…")
                                                .on_hover_text("Preview, import, export, or restore saves for this game.")
                                                .clicked()
                                            {
                                                actions.push(Action::ManageSaves(wanted.program_id));
                                            }
                                        }
                                    });
                                    // the links fill their line
                                    if ui
                                        .checkbox(&mut settings.recompile_on_startup, "Ask to recompile at launch")
                                        .on_hover_text("When off, launch uses a compatible build or opens the Setup Screen without prompting to recompile.")
                                        .changed()
                                    {
                                        actions.push(Action::Settings);
                                    }
                                }
                            });
                    }

                    ui.add_space(9.0);
                    let (rule, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
                    ui.painter().hline(rule.x_range(), rule.center().y, egui::Stroke::new(1.0, Color32::from_white_alpha(40)));
                    ui.add_space(9.0);
                    let count = if wanted.is_some() { 3.0 } else { 2.0 };
                    let gap = 10.0;
                    let lead = ((ui.available_width() - (SMALL.x * count + gap * (count - 1.0))) / 2.0).max(0.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        ui.add_space(lead);
                        if let Some(wanted) = &wanted {
                            if look::button(ui, "Mods", SMALL, false).on_hover_text("Switch the game's Mods on or off, and set which wins where two change the same thing.").clicked() {
                                actions.push(Action::Mods(wanted.clone()));
                            }
                        }
                        if look::button(ui, "Settings", SMALL, false).clicked() {
                            self.open_general_settings();
                        }
                        if look::button(ui, "Quit", SMALL, false).clicked() {
                            actions.push(Action::Quit);
                        }
                    });
                    ui.add_space(4.0);
                });
            });
        actions
    }
}

impl Menus {
    fn logo(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let logo = self.setup.logo.get_or_insert_with(|| {
            let image = image::load_from_memory(look::LOGO).map(|image| image.to_rgba8()).unwrap_or_default();
            let pixels = egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.as_raw());
            ctx.load_texture("uprisinghack logo", pixels, egui::TextureOptions::LINEAR)
        });
        logo.id()
    }

    /// the Setup Screen in the game's own look
    #[allow(clippy::too_many_arguments)]
    fn native_setup(&mut self, ctx: &egui::Context, art: &std::sync::Arc<super::art::Art>, logo: egui::TextureId, settings: &mut Settings, dump: Option<&Path>, card: Card, beside: Beside, wanted: Option<&Wanted>, actions: &mut Vec<Action>) {
        let Card { heading, text, note, failed, busy, going, primary, others } = card;
        // one line goes along the foot of the screen, as the game's own help does
        let foot = match &self.setup.choices {
            Some(choices) => choices.missing(),
            // what the player waits for stays on the card, where no hint takes its place
            None if heading.is_empty() && note.is_empty() && !beside.starts_after => text,
            None => "",
        };
        let mut open_settings = false;
        let quit = native::setup(ctx, art, foot, |ui, native| {
            let scale = native.scale;
            let line = |ui: &mut egui::Ui, text: RichText| drop(ui.vertical_centered(|ui| ui.add(egui::Label::new(text).wrap())));
            let problem = look::problem(ui);
            // a page of choices has a name of its own
            if self.setup.choices.is_none() {
                if !beside.going {
                    ui.vertical_centered(|ui| ui.add(egui::Image::new((logo, Vec2::splat(70.0 * scale))).corner_radius(18.0 * scale)));
                }
                native.name(ui, "Kid Icarus: Uprising");
            }
            if self.setup.dropping {
                line(ui, RichText::new("Drop your dump to use it").size(18.0 * scale).color(native::INK));
            }
            if let Some(said) = &self.setup.problem {
                line(ui, RichText::new("That file can't be booted").size(18.0 * scale).color(problem));
                line(ui, RichText::new(said));
            }
            if let Some(choices) = &mut self.setup.choices {
                choices.show(ui, &self.graphics_pack, actions);
                return;
            }
            if !heading.is_empty() {
                let colour = if failed { problem } else { native::INK };
                line(ui, RichText::new(heading).size(18.0 * scale).color(colour));
            }
            if foot.is_empty() && !text.is_empty() {
                line(ui, RichText::new(text));
            }
            if !note.is_empty() {
                line(ui, RichText::new(note).color(ui.visuals().weak_text_color()));
            }
            if busy {
                ui.vertical_centered(|ui| ui.add(egui::Spinner::new().size(24.0 * scale)));
            }
            if let Some(job) = going {
                native.progress(ui, job.stage().fraction());
                line(ui, RichText::new(stage_text(job)));
            }
            super::choices::tasks(ui, &self.graphics_pack, &self.setup.copying, actions);
            if let Some((label, action)) = primary {
                ui.add_space(4.0 * scale);
                if ui.vertical_centered(|ui| native.main(ui, label)).inner.clicked() {
                    actions.push(action);
                }
            }
            let mut rows: Vec<(&str, Option<Action>, &str)> = others.into_iter().map(|(label, action)| (label, Some(action), "")).collect();
            if let Some(wanted) = wanted {
                rows.push(("Mods", Some(Action::Mods(wanted.clone())), "Switch the game's Mods on or off, and set which wins where two change the same thing."));
                rows.push(("Manage saves", Some(Action::ManageSaves(wanted.program_id)), "Preview, import, export, or restore saves for this game."));
            }
            rows.push(("Settings", None, "The settings of UprisingHack and the game's controls."));
            // a long label has a line to itself, the others go in pairs
            let mut next = rows.into_iter().peekable();
            while let Some(row) = next.next() {
                let pair = if row.0.len() < 20 { next.next_if(|other| other.0.len() < 20) } else { None };
                let mut press = |ui: &mut egui::Ui, (label, action, help): (&str, Option<Action>, &str)| {
                    let response = native.action(ui, label);
                    let response = if help.is_empty() { response } else { response.hint(help) };
                    if response.clicked() {
                        match action {
                            Some(action) => actions.push(action),
                            None => open_settings = true,
                        }
                    }
                };
                match pair {
                    Some(other) => ui.columns(2, |columns| {
                        press(&mut columns[0], row);
                        press(&mut columns[1], other);
                    }),
                    None => press(ui, row),
                }
            }
            if let Some(dump) = dump {
                let shown = dump.display().to_string();
                ui.add_space(2.0 * scale);
                ui.vertical_centered(|ui| ui.add(egui::Label::new(format!("Dump  {shown}")).truncate())).inner.hint(&shown);
                if going.is_none() && !beside.starts_after {
                    native.centred(ui, "links", |ui| {
                        if ui.link("Choose another dump…").clicked() {
                            actions.push(Action::ChooseDump);
                        }
                        ui.add_space(12.0 * scale);
                        if ui.link("Export for Android…").hint("Compile an Android ARM64 .so from your dump to import into the Android app.").clicked() {
                            actions.push(Action::ExportAndroid);
                        }
                    });
                    if look::toggle(ui, &mut settings.recompile_on_startup, "Ask to recompile at launch").hint("When off, launch uses a compatible build or opens the Setup Screen without prompting to recompile.").changed() {
                        actions.push(Action::Settings);
                    }
                }
            }
        });
        if open_settings {
            self.open_general_settings();
        }
        if quit {
            actions.push(Action::Quit);
        }
    }
}

/// a button in the middle of the card
fn centred(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    ui.vertical_centered(add).inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_asks_for_a_dump_first() {
        assert!(matches!(step(None, None, None, Built::No), Step::Choose));
        assert!(matches!(step(None, None, Some(Wait::Checking), Built::Current), Step::Choose));
    }

    #[test]
    fn a_dump_w_no_recompile_going_is_ready_as_built() {
        let dump = Some(Path::new("kiu.cia"));
        assert!(matches!(step(dump, None, None, Built::No), Step::Ready(Built::No)));
        assert!(matches!(step(dump, None, None, Built::Outdated), Step::Ready(Built::Outdated)));
        assert!(matches!(step(dump, None, None, Built::Current), Step::Ready(Built::Current)));
        assert!(matches!(step(dump, None, Some(Wait::Checking), Built::No), Step::Waiting(Wait::Checking)));
        assert!(matches!(step(dump, None, Some(Wait::Offer), Built::No), Step::Waiting(Wait::Offer)));
    }

    #[test]
    fn a_failed_recompile_says_so_until_one_goes_through() {
        let dump = Some(Path::new("kiu.cia"));
        let failed = Job::at_stage(0x0004_0000_0003_0100, Stage::Failed("the compiler stopped".to_owned()));
        assert!(matches!(step(dump, Some(&failed), None, Built::No), Step::Failed(error) if error == "the compiler stopped"));
        // an older build still there plays, so the card says so instead
        assert!(matches!(step(dump, Some(&failed), None, Built::Current), Step::Ready(Built::Current)));
        let cancelled = Job::at_stage(0x0004_0000_0003_0100, Stage::Failed("cancelled".to_owned()));
        assert!(matches!(step(dump, Some(&cancelled), None, Built::No), Step::Ready(Built::No)));
    }

    /// each step of the card draws, whole and w/o scrolling, inside a 640 by 480 window
    #[test]
    fn every_step_draws_inside_a_small_window() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(640.0, 480.0));
        let id = 0x0004_0000_0003_0100;
        let jobs = [
            vec![],
            vec![Job::at_stage(id, Stage::Downloading(0.4))],
            vec![Job::at_stage(id, Stage::Compiling { done: 3, total: 9 })],
            vec![Job::at_stage(id, Stage::Failed("the compiler stopped".to_owned()))],
        ];
        for (dump, built, problem) in [
            (None, Built::No, None),
            (None, Built::No, Some("That's an update or DLC.")),
            (Some("kiu.cia"), Built::No, None),
            (Some("kiu.cia"), Built::Outdated, None),
            (Some("kiu.cia"), Built::Current, None),
        ] {
            for jobs in &jobs {
                let setup = Setup { problem: problem.map(str::to_owned), dropping: false, program_id: dump.map(|_| id), built, ..Setup::default() };
                let mut menus = Menus { setup, ..Menus::default() };
                let mut settings = Settings { dump: dump.map(std::path::PathBuf::from), ..Settings::default() };
                for _ in 0..3 {
                    let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                    ctx.run_ui(input, |ui| drop(menus.setup(ui, &mut settings, jobs, &[], false))).drop_without_applying_deltas();
                }
                let card = ctx.memory(|memory| memory.area_rect(egui::Id::new("setup screen"))).unwrap();
                assert!(screen.contains_rect(card), "{card:?} in {screen:?}");
            }
        }
    }

    /// so does each page of the choices, and what they set going
    #[test]
    fn the_choices_draw_inside_a_small_window() {
        use super::super::{Choices, ChoicesPage, GraphicsPack};
        use crate::graphics_pack::{Graphics, Stage as Download};
        use crate::settings::Language;
        use zakuro_core::aim_mouse::{EUR_PROGRAM_ID, PROGRAM_ID};
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(640.0, 480.0));
        let pack = |catalogue: bool, download| GraphicsPack {
            offered: true,
            asking: !catalogue,
            catalogue: catalogue.then(|| Err("The graphics can't be reached. Check the connection.".to_owned())),
            download,
            ..GraphicsPack::default()
        };
        let mut settings = Settings { dump: Some("kiu.cia".into()), ..Settings::default() };
        let mut draw = |setup: Setup, pack: GraphicsPack, jobs: &[Job], what: &str| {
            let mut menus = Menus { setup, graphics_pack: pack, ..Menus::default() };
            for _ in 0..3 {
                let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                ctx.run_ui(input, |ui| drop(menus.setup(ui, &mut settings, jobs, &[], false))).drop_without_applying_deltas();
            }
            let card = ctx.memory(|memory| memory.area_rect(egui::Id::new("setup screen"))).unwrap();
            assert!(screen.contains_rect(card), "{what}: {card:?} in {screen:?}");
        };
        for page in [ChoicesPage::Offer, ChoicesPage::Languages, ChoicesPage::Graphics] {
            for catalogue in [false, true] {
                let mut choices = Choices::new(PROGRAM_ID, &Settings::default(), Vec::new(), 1080, page == ChoicesPage::Offer);
                choices.page = page;
                // the most there can be: both dumps needed, and one of them turned down
                choices.wanted = vec![Language::German, Language::Italian, Language::Japanese];
                choices.problem = Some("It's encrypted, UprisingHack needs a decrypted dump.".to_owned());
                draw(Setup { choices: Some(choices), program_id: Some(PROGRAM_ID), ..Setup::default() }, pack(catalogue, None), &[], &format!("{page:?}"));
            }
        }
        let european = Choices::new(EUR_PROGRAM_ID, &Settings::default(), Vec::new(), 1080, false);
        draw(Setup { choices: Some(european), program_id: Some(EUR_PROGRAM_ID), ..Setup::default() }, pack(true, None), &[], "the European game");
        let jobs = [Job::at_stage(PROGRAM_ID, Stage::Compiling { done: 3, total: 9 })];
        for download in [Download::Downloading(0.4), Download::Installing, Download::Done, Download::Failed("The graphics can't be reached. Check the connection.".to_owned())] {
            for (jobs, built) in [(&jobs[..], Built::No), (&[], Built::Current)] {
                let setup = Setup { copying: vec![Language::German, Language::Japanese], program_id: Some(PROGRAM_ID), built, ..Setup::default() };
                draw(setup, pack(true, Some((Graphics::Uhd, download.clone()))), jobs, &format!("{download:?}"));
            }
        }
    }

    #[test]
    fn a_recompile_going_shows_its_bar() {
        let dump = Some(Path::new("kiu.cia"));
        let going = Job::at_stage(0x0004_0000_0003_0100, Stage::Compiling { done: 3, total: 9 });
        assert!(matches!(step(dump, Some(&going), None, Built::Outdated), Step::Recompiling(_)));
    }
}
