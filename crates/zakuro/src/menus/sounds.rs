//! The sounds of the menus' buttons: the game's own, which its Options and
//! Pause play for the same presses, read from the player's dump. Anchors in
//! `kiu/analysis/FINDINGS.md`.

use std::sync::Arc;

use egui::output::OutputEvent;
use egui::{Response, WidgetType};
use zakuro_core::services::dsp_voices::decode_adpcm;
use zakuro_fs::{menu, Title};

/// what a press does, the strongest last: of a frame's only that one is heard
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sound {
    /// something else is pointed at
    #[default]
    Cursor,
    Confirm,
    /// a setting has another value
    Change,
    Back,
}

impl Sound {
    /// its number in the game's sound archive
    fn number(self) -> u32 {
        match self {
            Sound::Back => 0,
            Sound::Confirm => 1,
            Sound::Cursor => 7,
            Sound::Change => 10,
        }
    }
}

/// one sound, mono
#[derive(Clone)]
pub struct Clip {
    pub samples: Arc<[f32]>,
    /// samples a second
    pub rate: f64,
}

pub struct Sounds([Clip; 4]);

impl Sounds {
    /// from the dump's `region` folder; none when they are not there as the game has them
    pub(super) fn read(title: &Title, region: &str) -> Option<Sounds> {
        let file = title.romfs.as_ref()?.lookup(&format!("{region}/0.arc")).ok()?;
        let files = menu::darc_read(&title.read_romfs(&file, 0, file.data_size as usize)?).ok()?;
        let (_, archive) = files.iter().find(|(name, _)| name.ends_with("02.snd"))?;
        Self::of(archive)
    }

    fn of(archive: &[u8]) -> Option<Sounds> {
        let clip = |sound: Sound| clip(archive, sound.number());
        Some(Sounds([clip(Sound::Cursor)?, clip(Sound::Confirm)?, clip(Sound::Change)?, clip(Sound::Back)?]))
    }

    pub fn clip(&self, sound: Sound) -> &Clip {
        &self.0[sound as usize]
    }
}

fn word(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
}

fn half(data: &[u8], at: usize) -> Option<i16> {
    Some(i16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

/// where a file's `nth` block starts, past its name and size
fn block(data: &[u8], nth: usize) -> Option<usize> {
    word(data, 0x18 + nth * 12)?.checked_add(8)
}

/// what entry `at` of a table of references points to, from the table's start
fn entry(data: &[u8], table: usize, at: usize) -> Option<usize> {
    (at < word(data, table)?).then(|| table.checked_add(word(data, table.checked_add(8 + at * 8)?)?))?
}

/// a sound archive's blocks; the one before them has the sounds' names, which the game's leaves out
const INFO: usize = 1;
const FILE: usize = 2;
/// the tables in its INFO block, by where their references are
const SOUNDS: usize = 0;
const WAVE_ARCHIVES: usize = 3;
const FILES: usize = 6;

fn table(archive: &[u8], which: usize) -> Option<usize> {
    let info = block(archive, INFO)?;
    info.checked_add(word(archive, info + which * 8 + 4)?)
}

/// a file held in the archive
fn held(archive: &[u8], number: usize) -> Option<&[u8]> {
    let file = entry(archive, table(archive, FILES)?, number)?;
    let place = file.checked_add(word(archive, file + 4)?)?;
    let start = block(archive, FILE)?.checked_add(word(archive, place + 4)?)?;
    archive.get(start..start.checked_add(word(archive, place + 8)?)?)
}

/// a wave sound as the game plays it: one recording from its start to its end, at the archive's volume
fn clip(archive: &[u8], number: u32) -> Option<Clip> {
    let sound = entry(archive, table(archive, SOUNDS)?, number as usize)?;
    let volume = f32::from(*archive.get(sound + 8)?) / 127.0;
    const WAVE_SOUND: usize = 0x2202;
    if word(archive, sound + 12)? & 0xFFFF != WAVE_SOUND {
        return None;
    }
    let which = word(archive, sound.checked_add(word(archive, sound + 16)?)?)?;
    // the set of wave sounds: a table of the waves, then one of the sounds
    let set = held(archive, word(archive, sound)?)?;
    let info = block(set, 0)?;
    let (waves, sounds) = (info.checked_add(word(set, info + 4)?)?, info.checked_add(word(set, info + 12)?)?);
    let played = entry(set, sounds, which)?;
    let note = entry(set, played.checked_add(word(set, played + 20)?)?, 0)?;
    let wave = word(set, note)?;
    if wave >= word(set, waves)? {
        return None;
    }
    let wave = waves + 4 + wave * 8;
    // the wave's archive, and the wave in it
    let from = entry(archive, table(archive, WAVE_ARCHIVES)?, word(set, wave)? & 0xFF_FFFF)?;
    let from = held(archive, word(archive, from)?)?;
    let (info, files, at) = (block(from, 0)?, block(from, 1)?, word(set, wave + 4)?);
    if at >= word(from, info)? {
        return None;
    }
    let start = files.checked_add(word(from, info + 4 + at * 12 + 4)?)?;
    let wave = from.get(start..start.checked_add(word(from, info + 4 + at * 12 + 8)?)?)?;
    // mono reaches both sides at 3 dB less
    decode(wave, volume * std::f32::consts::FRAC_1_SQRT_2)
}

/// a mono wave file of DSP ADPCM
fn decode(wave: &[u8], volume: f32) -> Option<Clip> {
    const ADPCM: u8 = 2;
    let (info, data) = (block(wave, 0)?, block(wave, 1)?);
    if wave.get(..4)? != b"CWAV" || *wave.get(info)? != ADPCM {
        return None;
    }
    let (rate, count) = (word(wave, info + 4)?, word(wave, info + 12)?);
    let channels = info + 20;
    if word(wave, channels)? != 1 || rate == 0 {
        return None;
    }
    let channel = entry(wave, channels, 0)?;
    let start = data.checked_add(word(wave, channel + 4)?)?;
    let adpcm = channel.checked_add(word(wave, channel + 12)?)?;
    let mut coefficients = [0; 16];
    for (at, coefficient) in coefficients.iter_mut().enumerate() {
        *coefficient = half(wave, adpcm + at * 2)?;
    }
    let mut history = [half(wave, adpcm + 34)?, half(wave, adpcm + 36)?];
    // 14 samples in 8 bytes
    let bytes = wave.get(start..)?;
    if count > bytes.len().div_ceil(8) * 14 {
        return None;
    }
    let mut samples = Vec::new();
    decode_adpcm(bytes, count, &coefficients, &mut history, &mut samples);
    (samples.len() == count).then(|| Clip { samples: samples.iter().map(|&sample| f32::from(sample) / 32768.0 * volume).collect(), rate: rate as f64 })
}

fn waiting() -> egui::Id {
    egui::Id::new("menu sound")
}

/// has `sound` heard with this frame
pub fn play(ctx: &egui::Context, sound: Sound) {
    ctx.data_mut(|data| {
        let waits = data.get_temp::<Sound>(waiting());
        data.insert_temp(waiting(), waits.map_or(sound, |other| other.max(sound)));
    });
}

/// the cursor's sound when `control` is what the mouse or the keyboard came to
pub fn pointed(control: &Response) {
    let ctx = &control.ctx;
    let new = |by: &str| {
        ctx.data_mut(|data| {
            let key = egui::Id::new("menu sound pointed").with(by);
            let before = data.get_temp::<egui::Id>(key);
            data.insert_temp(key, control.id);
            before != Some(control.id)
        })
    };
    // a page that scrolls or opens under a mouse at rest is not the mouse coming to it
    if control.hovered() && new("mouse") && ctx.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::PointerMoved(_)))) {
        play(ctx, Sound::Cursor);
    }
    // a click takes the focus to what the mouse was already on
    if control.has_focus() && new("focus") && !control.hovered() {
        play(ctx, Sound::Cursor);
    }
}

/// how close together two changes are heard, in seconds: a slider changes with every frame it is dragged
const CHANGES_APART: f64 = 0.07;

/// what is heard of a frame, by what the controls themselves asked for and what egui says was used in any window
pub fn heard(ctx: &egui::Context, events: &[OutputEvent]) -> Option<Sound> {
    let asked = ctx.data_mut(|data| data.remove_temp::<Sound>(waiting()));
    let sound = asked.into_iter().chain(events.iter().filter_map(used)).max()?;
    if sound == Sound::Change {
        let (key, now) = (egui::Id::new("menu sound change"), ctx.input(|input| input.time));
        if ctx.data(|data| data.get_temp::<f64>(key)).is_some_and(|last| now - last < CHANGES_APART) {
            return None;
        }
        ctx.data_mut(|data| data.insert_temp(key, now));
    }
    Some(sound)
}

fn used(event: &OutputEvent) -> Option<Sound> {
    match event {
        OutputEvent::Clicked(info) | OutputEvent::DoubleClicked(info) | OutputEvent::TripleClicked(info) => match info.typ {
            WidgetType::Checkbox => Some(Sound::Change),
            WidgetType::Button if info.label.as_deref().is_some_and(leaves) => Some(Sound::Back),
            WidgetType::Button | WidgetType::RadioButton | WidgetType::SelectableLabel | WidgetType::ComboBox | WidgetType::CollapsingHeader | WidgetType::Link => Some(Sound::Confirm),
            _ => None,
        },
        OutputEvent::ValueChanged(info) => matches!(info.typ, WidgetType::Slider | WidgetType::DragValue).then_some(Sound::Change),
        _ => None,
    }
}

/// whether a button of this name goes back
fn leaves(label: &str) -> bool {
    matches!(label, "Back" | "Done" | "Close" | "Cancel" | "Not now")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(typ: WidgetType, label: &str) -> OutputEvent {
        OutputEvent::Clicked(egui::WidgetInfo::labeled(typ, true, label))
    }

    #[test]
    fn a_press_is_heard_once_as_what_it_did() {
        let ctx = egui::Context::default();
        assert_eq!(heard(&ctx, &[]), None);
        for (typ, label, sound) in [
            (WidgetType::Button, "Mods", Some(Sound::Confirm)),
            (WidgetType::Button, "Done", Some(Sound::Back)),
            (WidgetType::SelectableLabel, "Game", Some(Sound::Confirm)),
            (WidgetType::Checkbox, "Mute", Some(Sound::Change)),
            (WidgetType::TextEdit, "", None),
        ] {
            ctx.data_mut(|data| data.remove_temp::<f64>(egui::Id::new("menu sound change")));
            assert_eq!(heard(&ctx, &[event(typ, label)]), sound, "{label}");
        }
        // what was pressed covers the cursor coming to it, and a step of a choice is no opened list
        play(&ctx, Sound::Cursor);
        assert_eq!(heard(&ctx, &[event(WidgetType::Button, "Mods")]), Some(Sound::Confirm));
        ctx.data_mut(|data| data.remove_temp::<f64>(egui::Id::new("menu sound change")));
        play(&ctx, Sound::Change);
        assert_eq!(heard(&ctx, &[event(WidgetType::ComboBox, "Subtitles")]), Some(Sound::Change));
        // a drag's next change comes too soon
        play(&ctx, Sound::Change);
        assert_eq!(heard(&ctx, &[]), None);
        assert_eq!(heard(&ctx, &[]), None, "nothing waits for later");
    }

    /// each of the dumps named in KIU_MENU_DUMPS, apart from each other by `:`, has all four
    #[test]
    fn the_sounds_are_in_each_dump() {
        for dump in std::env::var("KIU_MENU_DUMPS").unwrap_or_default().split(':').filter(|dump| !dump.is_empty()) {
            let title = Title::load(dump).unwrap();
            let region = ["us", "eu", "jp"].into_iter().find(|region| title.romfs.as_ref().unwrap().lookup(&format!("{region}/0.arc")).is_ok()).unwrap();
            let sounds = Sounds::read(&title, region).unwrap();
            for (sound, seconds, peak) in [(Sound::Cursor, 0.061, 0.527), (Sound::Confirm, 0.430, 0.423), (Sound::Change, 0.039, 0.156), (Sound::Back, 0.143, 0.220)] {
                let clip = sounds.clip(sound);
                let loudest = clip.samples.iter().fold(0.0f32, |most, sample| most.max(sample.abs()));
                println!("{region} {sound:?} {:.3} s, {loudest:.3}", clip.samples.len() as f64 / clip.rate);
                assert!((clip.samples.len() as f64 / clip.rate - seconds).abs() < 0.002 && loudest <= peak + 0.002, "{region} {sound:?}");
            }
        }
    }

    #[test]
    fn an_archive_cut_short_or_damaged_has_no_sounds() {
        assert!(Sounds::of(&[]).is_none());
        for fill in [0u8, 0x10, 0xFF] {
            assert!(Sounds::of(&[fill; 0x400]).is_none());
        }
    }
}
