//! the Setup Screen's choices: the languages to play with and the graphics to
//! download. They come after the dump and before the recompile, so everything
//! that takes time runs at once, and alone, once, for a player who was set up
//! before there was a choice (docs/adr/0026)

use std::path::{Path, PathBuf};

use egui::{Color32, RichText, Vec2};
use zakuro_core::aim_mouse::{EUR_PROGRAM_ID, JPN_PROGRAM_ID, PROGRAM_ID};

use super::look::{self, Hint, SKY, SOFT};
use super::native;
use super::{Action, GraphicsPack};
use crate::graphics_pack::{Graphics, Stage};
use crate::language_pack;
use crate::settings::{Language, Settings};
use crate::voice_pack::VoiceSelection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    /// whether to choose at all, for a player with a game that runs already
    Offer,
    Languages,
    Graphics,
}

/// what's picked so far, put to use all at once at the end
#[derive(Debug, Clone, PartialEq)]
pub struct Choices {
    pub page: Page,
    /// the game's own program id
    pub program_id: u64,
    /// the languages to copy from another dump
    pub wanted: Vec<Language>,
    /// those copied before
    pub installed: Vec<Language>,
    /// the dumps given for them, by program id
    pub dumps: Vec<(u64, PathBuf)>,
    pub language: Language,
    pub voices: VoiceSelection,
    pub graphics: Graphics,
    /// why the last dump given can't be used
    pub problem: Option<String>,
    /// it was offered, so it can be left from every page
    offered: bool,
}

/// the dump a language comes in
fn source(language: Language) -> u64 {
    if language == Language::Japanese { JPN_PROGRAM_ID } else { EUR_PROGRAM_ID }
}

fn dump_name(program_id: u64) -> &'static str {
    if program_id == JPN_PROGRAM_ID { "Japanese dump" } else { "European dump" }
}

const WIDE: Vec2 = Vec2::new(150.0, 32.0);
const SMALL: Vec2 = Vec2::new(96.0, 26.0);

impl Choices {
    /// the choices for a game, as the settings have them. `offer` asks first
    pub fn new(program_id: u64, settings: &Settings, installed: Vec<Language>, display_lines: u32, offer: bool) -> Choices {
        Choices {
            page: if offer { Page::Offer } else { Page::Languages },
            program_id,
            wanted: Vec::new(),
            language: settings.language.for_title(Some(program_id), &installed),
            installed,
            dumps: Vec::new(),
            voices: settings.voice_pack.clone(),
            graphics: if settings.graphics == Graphics::Original { Graphics::for_display(display_lines) } else { settings.graphics },
            problem: None,
            offered: offer,
        }
    }

    /// the languages another dump could add, those it has among them
    fn others(&self) -> Vec<Language> {
        language_pack::missing(Some(self.program_id), &[]).into_iter().map(|(language, _)| language).collect()
    }

    /// every language the game will have
    pub fn languages(&self) -> Vec<Language> {
        let own = Language::of_title(Some(self.program_id)).iter().copied();
        let mut all: Vec<Language> = own.collect();
        for language in self.installed.iter().chain(&self.wanted) {
            if !all.contains(language) && self.others().contains(language) {
                all.push(*language);
            }
        }
        all
    }

    /// is there nothing to choose between
    fn one_language(&self) -> bool {
        self.languages().len() < 2 && self.others().is_empty()
    }

    fn want(&mut self, language: Language, on: bool) {
        self.wanted.retain(|&wanted| wanted != language);
        if on {
            self.wanted.push(language);
            // who adds a language most likely wants to play in it
            self.language = language;
        } else {
            self.language = self.language.for_title(Some(self.program_id), &self.languages());
            if !self.japanese_voices() && self.voices == VoiceSelection::Japanese {
                self.voices = VoiceSelection::Original;
            }
        }
    }

    /// the Japanese voices come with the language, for the USA game
    fn japanese_voices(&self) -> bool {
        self.program_id == PROGRAM_ID && self.languages().contains(&Language::Japanese)
    }

    /// takes the dump at path for the languages it has
    pub fn give(&mut self, path: PathBuf, read: Result<u64, String>) {
        let program_id = match read {
            Ok(program_id) => program_id,
            Err(problem) => {
                self.problem = Some(problem);
                return;
            }
        };
        let offers = language_pack::offered(program_id);
        if offers.is_empty() {
            self.problem = Some("That's the USA game, which has no languages to add. German and Italian are in the European one, and Japanese is in the Japanese one.".to_owned());
            return;
        }
        self.problem = None;
        self.dumps.retain(|(id, _)| *id != program_id);
        self.dumps.push((program_id, path));
        // one dropped here before anything was ticked says what it's for when it has one language
        if let [only] = offers[..] {
            if !self.languages().contains(&only) {
                self.want(only, true);
            }
        }
    }

    fn dump(&self, program_id: u64) -> Option<&Path> {
        self.dumps.iter().find(|(id, _)| *id == program_id).map(|(_, path)| path.as_path())
    }

    /// the dumps the languages wanted are in
    fn needed(&self) -> Vec<u64> {
        let mut needed: Vec<u64> = Vec::new();
        for &language in &self.wanted {
            if !needed.contains(&source(language)) {
                needed.push(source(language));
            }
        }
        needed
    }

    fn complete(&self) -> bool {
        self.needed().iter().all(|&program_id| self.dump(program_id).is_some())
    }

    /// what there is to copy: each dump, and the languages wanted from it
    pub fn imports(&self) -> Vec<(PathBuf, Vec<Language>)> {
        let wanted = |program_id| self.wanted.iter().copied().filter(|&language| source(language) == program_id).collect();
        self.needed().into_iter().filter_map(|program_id| Some((self.dump(program_id)?.to_owned(), wanted(program_id)))).collect()
    }

    /// the pages there are, given whether there's a pack to download
    fn pages(&self, pack: bool) -> Vec<Page> {
        let mut pages = Vec::new();
        if !self.one_language() {
            pages.push(Page::Languages);
        }
        if pack {
            pages.push(Page::Graphics);
        }
        pages
    }

    /// is there nothing to ask
    pub fn empty(&self, pack: bool) -> bool {
        self.pages(pack).is_empty()
    }

    /// the card's content
    pub fn show(&mut self, ui: &mut egui::Ui, pack: &GraphicsPack, actions: &mut Vec<Action>) {
        let pages = self.pages(pack.offered);
        if self.page != Page::Offer && !pages.contains(&self.page) {
            self.page = pages.first().copied().unwrap_or(Page::Languages);
        }
        let at = pages.iter().position(|&page| page == self.page);
        let step = at.filter(|_| pages.len() > 1).map(|at| format!("Step {} of {}", at + 1, pages.len()));
        match self.page {
            Page::Offer => return self.offer(ui, &pages, actions),
            Page::Languages => self.languages_page(ui, step, actions),
            Page::Graphics => self.graphics_page(ui, step, pack, actions),
        }
        let before = at.and_then(|at| at.checked_sub(1)).map(|at| pages[at]);
        let after = at.and_then(|at| pages.get(at + 1)).copied();
        let back = match before {
            Some(_) => "Back",
            None if self.offered => "Not now",
            None => "Another dump…",
        };
        let missing = self.missing();
        match turn(ui, back, if after.is_some() { "Continue" } else { "Start" }, missing) {
            Turn::Back => match before {
                Some(page) => self.page = page,
                None if self.offered => actions.push(Action::SkipChoices),
                None => actions.push(Action::ChooseDump),
            },
            Turn::On => match after {
                Some(page) => self.page = page,
                None => actions.push(Action::FinishChoices),
            },
            Turn::No => {}
        }
    }

    /// what the page needs before the next, if anything
    pub fn missing(&self) -> &'static str {
        if self.page == Page::Languages && !self.complete() { "Choose the dump that each language you added comes from." } else { "" }
    }

    fn offer(&mut self, ui: &mut egui::Ui, pages: &[Page], actions: &mut Vec<Action>) {
        name(ui, "New: HD graphics", None);
        look::say(ui, RichText::new(match pages.contains(&Page::Languages) {
            true => "UprisingHack can download sharper menus and battle pictures, made for 1080p or 4K, and add languages from another region's dump.",
            false => "UprisingHack can download sharper menus and battle pictures, made for 1080p or 4K.",
        }));
        ui.add_space(4.0);
        look::say(ui, RichText::new("You won't be asked again. Both are in Settings, under Graphics and Game.").color(look::soft(ui)));
        match turn(ui, "Not now", "Choose", "") {
            Turn::Back => actions.push(Action::SkipChoices),
            Turn::On => self.page = pages.first().copied().unwrap_or(Page::Graphics),
            Turn::No => {}
        }
    }

    fn languages_page(&mut self, ui: &mut egui::Ui, step: Option<String>, actions: &mut Vec<Action>) {
        name(ui, "Languages", step);
        let names: Vec<&str> = Language::of_title(Some(self.program_id)).iter().map(|language| language.name()).collect();
        let own = match names.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            _ => names.join(""),
        };
        let others = self.others();
        look::say(ui, RichText::new(match others.is_empty() {
            true => format!("Your game has {own}."),
            false => format!("Your game has {own}. More can be copied from your own dump of another region's game."),
        }));
        let native = native::look(ui);
        if native.is_none() {
            ui.add_space(6.0);
        }
        for language in others {
            let there = self.installed.contains(&language);
            let mut on = there || self.wanted.contains(&language);
            let label = match (language, there) {
                (_, true) => format!("{}, added already", language.name()),
                (Language::Japanese, _) if self.program_id == PROGRAM_ID => "Japanese, with its voices (Japanese dump)".to_owned(),
                _ => format!("{} ({})", language.name(), dump_name(source(language))),
            };
            // a row says its language alone, and the rest along the foot of the screen
            let named = if native.is_some() { language.name() } else { &label };
            let response = ui.add_enabled_ui(!there, |ui| look::toggle(ui, &mut on, named)).inner;
            if native.is_some() {
                native::hint(&response, &label);
            }
            if response.changed() {
                self.want(language, on);
            }
        }
        for program_id in self.needed() {
            let given = self.dump(program_id).and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned());
            if let Some(native) = &native {
                let response = native.file(ui, dump_name(program_id), given.as_deref().unwrap_or("Choose…"));
                let hint = given.unwrap_or_else(|| format!("Choose your {} of the game, or drop it on this window.", dump_name(program_id)));
                if response.hint(&hint).clicked() {
                    actions.push(Action::ChooseLanguageDump(program_id));
                }
                continue;
            }
            ui.add_space(4.0);
            look::panel(ui, if self.dump(program_id).is_some() { Color32::TRANSPARENT } else { SKY }, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(dump_name(program_id)).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if look::button(ui, "Choose…", SMALL, false).clicked() {
                            actions.push(Action::ChooseLanguageDump(program_id));
                        }
                        let shown = given.unwrap_or_else(|| "needed".to_owned());
                        ui.add(egui::Label::new(RichText::new(&shown).size(11.5).color(SOFT)).truncate()).on_hover_text(shown);
                    });
                });
            });
        }
        if let Some(problem) = &self.problem {
            ui.add_space(4.0);
            look::say(ui, RichText::new(problem).color(look::problem(ui)));
        }
        if native.is_none() {
            ui.add_space(8.0);
        }
        let has = self.languages();
        look::beside(ui, |ui| {
            look::choice(ui, &mut self.language, "Subtitles and menus", has, |language| language.name());
            if self.japanese_voices() {
                let own = VoiceSelection::own_name(Some(self.program_id));
                let named = |voices: &VoiceSelection| if voices.is_original() { own } else { voices.label() }.to_owned();
                look::choice(ui, &mut self.voices, "Voices", [VoiceSelection::Original, VoiceSelection::Japanese], named);
            }
        });
    }

    /// the graphics picked, when the host has them as far as is known
    pub fn graphics_to_get(&self, pack: &GraphicsPack) -> Option<Graphics> {
        let has = match &pack.catalogue {
            Some(Ok(list)) => self.graphics == Graphics::Original || list.bytes(self.graphics, &[]).is_some(),
            Some(Err(_)) => false,
            None => true,
        };
        has.then_some(self.graphics)
    }

    fn graphics_page(&mut self, ui: &mut egui::Ui, step: Option<String>, pack: &GraphicsPack, actions: &mut Vec<Action>) {
        name(ui, "Graphics", step);
        look::say(ui, RichText::new("Redrawn menus and battle pictures, and the resolution to match. You can change both later in Settings."));
        let native = native::look(ui);
        if native.is_none() {
            ui.add_space(8.0);
        }
        let languages = self.languages();
        let picked = self.graphics_to_get(pack).unwrap_or_default();
        let bytes = |size| pack.catalogue.as_ref().and_then(|list| list.as_ref().ok()).and_then(|list| list.bytes(size, &languages));
        for size in Graphics::ALL {
            let about = match size {
                Graphics::Original => "The game's own pictures. Nothing to download.".to_owned(),
                Graphics::Hd => "For screens up to 1440p.".to_owned(),
                Graphics::Uhd => "For 4K screens. Needs a strong graphics card.".to_owned(),
            };
            let amount = match (size, bytes(size)) {
                (Graphics::Original, _) => String::new(),
                (_, Some(bytes)) => megabytes(bytes),
                _ if pack.asking => "…".to_owned(),
                _ => "not available".to_owned(),
            };
            let can = size == Graphics::Original || bytes(size).is_some() || pack.asking;
            let response = match &native {
                Some(native) => native.option(ui, size.name(), &about, &amount, picked == size, can),
                None => option(ui, size.name(), &about, &amount, picked == size, can),
            };
            if response.clicked() && can {
                self.graphics = size;
            }
            if native.is_none() {
                ui.add_space(6.0);
            }
        }
        if let Some(Err(error)) = &pack.catalogue {
            if failed(ui, error) {
                actions.push(Action::AskGraphics);
            }
        }
    }
}

/// a page's name and how far along it is
fn name(ui: &mut egui::Ui, text: &str, step: Option<String>) {
    if let Some(native) = native::look(ui) {
        native.name(ui, &native::titled(text));
        if let Some(step) = step {
            look::say(ui, RichText::new(step).color(look::soft(ui)));
        }
        return;
    }
    if let Some(step) = step {
        ui.label(RichText::new(step).size(12.0).color(SKY));
        ui.add_space(2.0);
    }
    ui.label(RichText::new(text).strong().size(14.0));
    ui.add_space(4.0);
}

/// what was pressed under a page
enum Turn {
    No,
    Back,
    On,
}

/// the buttons under a page. What is `missing`, if anything, keeps the one to go on from being pressed.
fn turn(ui: &mut egui::Ui, back: &str, on: &str, missing: &str) -> Turn {
    let can = missing.is_empty();
    let [back, on] = match native::look(ui) {
        Some(native) => native.turn(ui, back, on, can),
        None => {
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                let back = look::button(ui, back, WIDE, false);
                let on = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(can, |ui| look::button(ui, on, WIDE, can)).inner.on_disabled_hover_text(missing)
                });
                [back, on.inner]
            })
            .inner
        }
    };
    match (back.clicked(), can && on.clicked()) {
        (true, _) => Turn::Back,
        (_, true) => Turn::On,
        _ => Turn::No,
    }
}

/// says what went wrong; true when Try again is pressed
fn failed(ui: &mut egui::Ui, text: &str) -> bool {
    let colour = look::problem(ui);
    if let Some(native) = native::look(ui) {
        look::say(ui, RichText::new(text).color(colour));
        let mut pressed = false;
        native.centred(ui, "try again", |ui| pressed = ui.link("Try again").clicked());
        return pressed;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(text).color(colour));
        ui.link("Try again").clicked()
    })
    .inner
}

pub(super) fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

/// a row to pick one of: its name, what it's for and how much it is
fn option(ui: &mut egui::Ui, name: &str, about: &str, amount: &str, picked: bool, can: bool) -> egui::Response {
    let sense = if can { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), sense);
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, can, picked, name));
    let lit = can && (response.hovered() || response.has_focus());
    let painter = ui.painter();
    let edge = match (picked, lit) {
        (true, _) => egui::Stroke::new(2.0, SKY),
        (false, true) => egui::Stroke::new(1.5, SOFT),
        (false, false) => egui::Stroke::new(1.0, Color32::from_white_alpha(50)),
    };
    let fill = if picked { Color32::from_white_alpha(20) } else { Color32::TRANSPARENT };
    painter.rect(rect, 6, fill, edge, egui::StrokeKind::Inside);
    let ink = if can { look::TEXT } else { SOFT };
    let text = |at: egui::Pos2, align, text: &str, size: f32, color| {
        painter.text(at, align, text, egui::FontId::proportional(size), color);
    };
    text(rect.left_top() + Vec2::new(14.0, 6.0), egui::Align2::LEFT_TOP, name, 14.5, ink);
    text(rect.left_bottom() + Vec2::new(14.0, -6.0), egui::Align2::LEFT_BOTTOM, about, 12.0, SOFT);
    text(rect.right_center() - Vec2::new(14.0, 0.0), egui::Align2::RIGHT_CENTER, amount, 13.0, SOFT);
    if can { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
}

/// what the choices set going, under the recompile's own words
pub(super) fn tasks(ui: &mut egui::Ui, pack: &GraphicsPack, languages: &[Language], actions: &mut Vec<Action>) {
    if !languages.is_empty() {
        ui.add_space(6.0);
        let names: Vec<&str> = languages.iter().map(|language| language.name()).collect();
        let copying = |ui: &mut egui::Ui| {
            ui.spinner();
            ui.label(format!("Copying {}", names.join(" and ")));
        };
        match native::look(ui) {
            Some(native) => native.centred(ui, "copying", copying),
            None => drop(ui.horizontal(copying)),
        }
    }
    let Some((size, stage)) = &pack.download else { return };
    if *stage == Stage::Done {
        return;
    }
    ui.add_space(6.0);
    progress(ui, *size, stage, actions);
}

/// a download as it goes, and what to do about one that failed
pub(super) fn progress(ui: &mut egui::Ui, size: Graphics, stage: &Stage, actions: &mut Vec<Action>) {
    match stage {
        Stage::Downloading(done) => look::progress(ui, *done, &format!("Downloading the {} graphics, {:.0}%", size.name(), done * 100.0)),
        Stage::Installing => look::progress(ui, 1.0, &format!("Unpacking the {} graphics", size.name())),
        Stage::Done => {
            ui.label(RichText::new(format!("The {} graphics are used from the game's next start.", size.name())).color(look::soft(ui)));
        }
        Stage::Failed(error) => {
            if failed(ui, &format!("The {} graphics didn't download. {error}", size.name())) {
                actions.push(Action::GetGraphics);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usa() -> Choices {
        Choices::new(PROGRAM_ID, &Settings::default(), Vec::new(), 1080, false)
    }

    #[test]
    fn a_language_needs_its_dump() {
        let mut choices = usa();
        assert!(choices.complete() && choices.imports().is_empty());
        assert_eq!(choices.languages(), [Language::English, Language::French, Language::Spanish]);
        choices.want(Language::German, true);
        assert_eq!(choices.language, Language::German);
        assert!(!choices.complete());
        // the wrong one says so, and changes nothing
        choices.give("usa.cci".into(), Ok(PROGRAM_ID));
        assert!(choices.problem.take().unwrap().contains("USA"));
        choices.give("damaged.cci".into(), Err("It can't be read.".to_owned()));
        assert!(choices.problem.is_some() && !choices.complete());
        choices.give("eur.cci".into(), Ok(EUR_PROGRAM_ID));
        assert!(choices.problem.is_none() && choices.complete());
        // the same dump has Italian, copied only when it's ticked
        assert_eq!(choices.imports(), [(PathBuf::from("eur.cci"), vec![Language::German])]);
        choices.want(Language::Italian, true);
        assert_eq!(choices.imports(), [(PathBuf::from("eur.cci"), vec![Language::German, Language::Italian])]);
        choices.want(Language::German, false);
        choices.want(Language::Italian, false);
        assert_eq!((choices.language, choices.imports()), (Language::English, vec![]));
    }

    #[test]
    fn japanese_voices_go_with_the_language() {
        let mut choices = usa();
        assert!(!choices.japanese_voices());
        // its dump has nothing else, so giving it is enough
        choices.give("jpn.cci".into(), Ok(JPN_PROGRAM_ID));
        assert!(choices.japanese_voices() && choices.wanted == [Language::Japanese]);
        choices.voices = VoiceSelection::Japanese;
        choices.want(Language::Japanese, false);
        assert_eq!((choices.language, choices.voices), (Language::English, VoiceSelection::Original));
    }

    #[test]
    fn graphics_that_cant_be_had_arent_picked() {
        let with = |catalogue| GraphicsPack { offered: true, catalogue, ..GraphicsPack::default() };
        assert_eq!(usa().graphics_to_get(&with(None)), Some(Graphics::Hd), "the host hasn't answered yet");
        assert_eq!(usa().graphics_to_get(&with(Some(Err("The graphics can't be reached.".to_owned())))), None);
    }

    #[test]
    fn only_what_there_is_to_choose_is_asked() {
        assert_eq!(usa().pages(true), [Page::Languages, Page::Graphics]);
        assert_eq!(usa().pages(false), [Page::Languages]);
        let game = |program_id| Choices::new(program_id, &Settings::default(), vec![Language::Japanese], 2160, false);
        assert_eq!(game(EUR_PROGRAM_ID).pages(false), [Page::Languages]);
        assert_eq!(game(EUR_PROGRAM_ID).languages().len(), 5, "what the USA game was given isn't the European one's");
        assert!(game(JPN_PROGRAM_ID).empty(false));
        assert_eq!(game(JPN_PROGRAM_ID).pages(true), [Page::Graphics]);
        assert_eq!((usa().graphics, game(JPN_PROGRAM_ID).graphics), (Graphics::Hd, Graphics::Uhd));
    }
}
