//! The Game Preferences, the settings the game keeps in its own save book,
//! and the doorways to its own settings pages, which open the port's Settings
//! in their place ([ADR 0027](../../../../docs/adr/0027-one-settings-menu.md)).
//!
//! The frontend reads the preferences while its menu is open and hands back
//! what changed. Most take effect from the save alone; subtitles, dialogue and
//! the volumes are also told to the sound the way the game's own pages tell
//! it, by calls made from the main loop. Anchors in `kiu/analysis/FINDINGS.md`.

use super::{port_arena::APPLETS_ALLOWED, read_fixed, read_word, region, SAVE, SAVE_SUBTITLES, SUBTITLES_LOWER, SUBTITLES_UPPER};
use crate::System;

/// the Main Menu's A or touch on Options, its object in r4, and where it goes on once a page was asked for
const MAIN_MENU_OPTIONS: u32 = 0x0036_F99C;
const MAIN_MENU_DONE: u32 = 0x0036_FAD8;
/// the same for Controls on the Options Screen
const OPTIONS_CONTROLS: u32 = 0x002F_BA04;
const OPTIONS_DONE: u32 = 0x002F_BACC;
/// the battle's Pause going to Options, and its way out with nothing done
const PAUSE_OPTIONS: u32 = 0x00A0_35E8;
const PAUSE_DONE: u32 = 0x00A0_364C;
/// the Main Menu's A, with the menu's object, for the game's own Options
const MAIN_MENU_PRESS: u32 = 0x0036_F59C;
/// the hash of a menu's outlined part, and the two parts'
const OUTLINED: u32 = 0x44;
const OPTIONS_PART: u32 = 0xD929_D345;
const CONTROLS_PART: u32 = 0x6C7D_CDF1;

pub(super) const PLACES: [u32; 3] = [MAIN_MENU_OPTIONS, OPTIONS_CONTROLS, PAUSE_OPTIONS];
pub(super) const TARGETS: [u32; 3] = [MAIN_MENU_DONE, OPTIONS_DONE, PAUSE_DONE];

/// in the save: Dialogue and the four assists, a bit each, set for on
const ASSISTS: u32 = 0x163EB;
const DIALOGUE: u8 = 0x02;
const AUTOFIRE: u8 = 0x04;
const GUIDE_ARROW: u8 = 0x10;
const AIM_ASSIST: u8 = 0x20;
const SHOT_HOMING: u8 = 0x40;
/// whether the game offers Dialogue at all, which it does once it is unlocked
const UNLOCKS: u32 = 0x6691;
const DIALOGUE_UNLOCKED: u8 = 0x02;
/// Music, Voice and SFX, floats of 0 to 1
const VOLUMES: u32 = 0x640C;

/// the save manager: what it was asked for, what of, and which book, then the
/// book in use and its flags, one of them that a book was read
const SAVE_MANAGER: u32 = 0x00D6_3648;
const ASKED: u32 = 0x7D;
const BOOK: u32 = 0x80;
const MANAGER_FLAGS: u32 = 0x81;
const BOOK_READ: u8 = 0x10;
const WRITE: u8 = 2;
const EVERYTHING: u8 = 2;
const NO_BOOK: u8 = 0xFF;
/// in the save: the book it is
const SAVE_BOOK: u32 = 0x518;

/// the battle's sound object, and the player of every sound, with the byte that turns Dialogue on
const SOUND: u32 = 0x00D6_36BC;
const PLAYER: u32 = 0x00D6_38BC;
const PLAYER_DIALOGUE: u32 = 0x32E8;
/// (sound, 0 off, 1 upper, 2 lower)
const SET_SUBTITLES: u32 = 0x0051_AD14;
/// (sound, on)
const SET_DIALOGUE: u32 = 0x00A3_1420;
/// (sound, dialogue on, music, voice, SFX)
const SET_VOLUMES: u32 = 0x00A3_167C;

/// where the game draws what is said
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtitlePlace {
    Off,
    Upper,
    Lower,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GamePreferences {
    pub guide_arrow: bool,
    pub aim_assist: bool,
    pub shot_homing: bool,
    pub autofire: bool,
    pub subtitles: SubtitlePlace,
    /// none until the save unlocks it
    pub dialogue: Option<bool>,
    pub music: f32,
    pub voice: f32,
    pub sfx: f32,
}

/// whose settings page was about to open
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doorway {
    MainMenu,
    /// Controls on the game's Options Screen
    Options,
    Pause,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Call {
    Subtitles,
    Dialogue,
    Volumes,
    MainMenuOptions(u32),
}

struct Back {
    regs: [u32; 16],
    cpsr: zakuro_cpu::psr::Psr,
    vfp: [u32; 32],
}

#[derive(Default)]
pub(super) struct Doorways {
    /// whether the frontend's Settings stand in for the game's pages
    replaced: bool,
    opened: Option<Doorway>,
    /// the Main Menu whose Options were asked for last
    main_menu: Option<u32>,
    /// the next press on Options goes to the game's own
    let_through: bool,
    calls: Vec<Call>,
    back: Option<Back>,
    /// the frame the save last changed in, until it is written
    unsaved: Option<u64>,
}

/// how long the preferences stay as they are, in frames, before they are written: a slider changes every frame it is dragged
const SETTLED: u64 = 30;

impl super::AimMouse {
    /// has the game's settings pages open the frontend's Settings, which takes `take_doorway` to them
    pub fn replace_settings_pages(&mut self) {
        self.doorways.replaced = true;
    }

    pub fn take_doorway(&mut self) -> Option<Doorway> {
        self.doorways.opened.take()
    }

    /// opens the game's own Options Screen from the Main Menu that last opened Settings,
    /// for Profile and SpotPass, which are the game's alone
    pub fn open_game_options(&mut self) {
        if let Some(menu) = self.doorways.main_menu.take() {
            self.doorways.calls.push(Call::MainMenuOptions(menu));
        }
    }

    /// after a saved state loads, what was asked of the session before it is forgotten
    pub(crate) fn reset_doorways_after_load(&mut self) {
        self.doorways = Doorways { replaced: self.doorways.replaced, ..Doorways::default() };
    }
}

fn byte(system: &mut System, at: u32) -> u8 {
    let mut byte = [0];
    system.memory.read_bytes(at, &mut byte);
    byte[0]
}

/// the save manager, once the player has picked a file: before that the save holds the defaults
fn manager(system: &mut System) -> Option<u32> {
    let manager = read_fixed(system, SAVE_MANAGER);
    (manager != 0 && system.memory.is_readable(manager + ASKED, 8) && byte(system, manager + MANAGER_FLAGS) & BOOK_READ != 0
        && byte(system, manager + BOOK) != NO_BOOK).then_some(manager)
}

fn save(system: &mut System) -> Option<u32> {
    manager(system)?;
    let save = read_fixed(system, SAVE);
    (save != 0 && system.memory.is_readable(save + VOLUMES, 12) && system.memory.is_readable(save + SAVE_SUBTITLES, 4)).then_some(save)
}

/// the Game Preferences of the running game, none before the player's save is read
pub fn game_preferences(system: &mut System) -> Option<GamePreferences> {
    system.aim_mouse.as_ref()?;
    let save = save(system)?;
    let bits = byte(system, save + ASSISTS);
    let subtitles = read_word(system, save + SAVE_SUBTITLES);
    let unlocked = byte(system, save + UNLOCKS) & DIALOGUE_UNLOCKED != 0;
    let [music, voice, sfx] = [0, 4, 8].map(|at| f32::from_bits(read_word(system, save + VOLUMES + at)).clamp(0.0, 1.0));
    Some(GamePreferences {
        guide_arrow: bits & GUIDE_ARROW != 0,
        aim_assist: bits & AIM_ASSIST != 0,
        shot_homing: bits & SHOT_HOMING != 0,
        autofire: bits & AUTOFIRE != 0,
        subtitles: match subtitles {
            word if word & SUBTITLES_UPPER != 0 => SubtitlePlace::Upper,
            word if word & SUBTITLES_LOWER != 0 => SubtitlePlace::Lower,
            _ => SubtitlePlace::Off,
        },
        dialogue: unlocked.then_some(bits & DIALOGUE != 0),
        music,
        voice,
        sfx,
    })
}

/// puts the Game Preferences in the save and to use
pub fn set_game_preferences(system: &mut System, to: &GamePreferences) {
    let (Some(from), Some(save)) = (game_preferences(system), save(system)) else { return };
    if from == *to { return; }
    let mut word = read_word(system, save + SAVE_SUBTITLES) & !(SUBTITLES_UPPER | SUBTITLES_LOWER);
    word |= match to.subtitles {
        SubtitlePlace::Off => 0,
        SubtitlePlace::Upper => SUBTITLES_UPPER,
        SubtitlePlace::Lower => SUBTITLES_LOWER,
    };
    // the assists are the same word's top byte
    let dialogue = from.dialogue.map(|on| to.dialogue.unwrap_or(on));
    for (bit, on) in [(GUIDE_ARROW, Some(to.guide_arrow)), (AIM_ASSIST, Some(to.aim_assist)), (SHOT_HOMING, Some(to.shot_homing)), (AUTOFIRE, Some(to.autofire)), (DIALOGUE, dialogue)] {
        let bit = u32::from(bit) << 24;
        match on {
            Some(true) => word |= bit,
            Some(false) => word &= !bit,
            None => {}
        }
    }
    system.memory.write_bytes(save + SAVE_SUBTITLES, &word.to_le_bytes());
    for (at, volume) in [(0, to.music), (4, to.voice), (8, to.sfx)] {
        system.memory.write_bytes(save + VOLUMES + at, &volume.clamp(0.0, 1.0).to_le_bytes());
    }
    let heard = dialogue != from.dialogue;
    let volumes = heard || [from.music, from.voice, from.sfx] != [to.music, to.voice, to.sfx];
    let frame = system.frames;
    let Some(mouse) = &mut system.aim_mouse else { return };
    for (call, due) in [(Call::Subtitles, from.subtitles != to.subtitles), (Call::Dialogue, heard), (Call::Volumes, volumes)] {
        if due && !mouse.doorways.calls.contains(&call) {
            mouse.doorways.calls.push(call);
        }
    }
    // as leaving the game's own Volume page does. a battle's Pause leaves it to the next autosave, and so is it here
    if !mouse.in_battle(frame) && !mouse.pause_menu_shown(frame) {
        mouse.doorways.unsaved = Some(frame);
    }
}

/// asks the save manager to write the book in use, as the game does when its Volume page closes (FINDINGS.md)
fn write_book(system: &mut System) {
    let (Some(manager), Some(save)) = (manager(system), save(system)) else { return };
    let book = byte(system, save + SAVE_BOOK);
    system.memory.write_bytes(manager + ASKED, &[WRITE, EVERYTHING, book, book]);
}

pub(super) fn apply(system: &mut System, pc: u32) {
    match pc {
        MAIN_MENU_OPTIONS | OPTIONS_CONTROLS | PAUSE_OPTIONS => open(system, pc),
        APPLETS_ALLOWED => {
            let frame = system.frames;
            let settled = |mouse: &mut super::AimMouse| mouse.doorways.unsaved.take_if(|changed| frame >= *changed + SETTLED);
            if system.aim_mouse.as_mut().and_then(settled).is_some() {
                write_book(system);
            }
            call(system);
        }
        _ => {}
    }
}

/// turns the game back before its own settings page opens, and has the frontend open Settings
fn open(system: &mut System, pc: u32) {
    let menu = system.cpu.regs[4];
    let (doorway, part, done) = match pc {
        MAIN_MENU_OPTIONS => (Doorway::MainMenu, Some(OPTIONS_PART), MAIN_MENU_DONE),
        OPTIONS_CONTROLS => (Doorway::Options, Some(CONTROLS_PART), OPTIONS_DONE),
        _ => (Doorway::Pause, None, PAUSE_DONE),
    };
    if part.is_some_and(|part| read_word(system, menu + OUTLINED) != part) { return; }
    let done = region::game(system, done);
    let Some(mouse) = &mut system.aim_mouse else { return };
    if !mouse.doorways.replaced || (doorway == Doorway::MainMenu && std::mem::take(&mut mouse.doorways.let_through)) { return; }
    mouse.doorways.opened = Some(doorway);
    mouse.doorways.main_menu = (doorway == Doorway::MainMenu).then_some(menu);
    system.cpu.regs[15] = done;
}

/// makes the calls due, one at a time, each coming back here for the next,
/// with the main loop's own registers put back after each
fn call(system: &mut System) {
    let Some(mouse) = &mut system.aim_mouse else { return };
    if let Some(back) = mouse.doorways.back.take() {
        system.cpu.regs = back.regs;
        system.cpu.cpsr = back.cpsr;
        system.cpu.vfp.regs = back.vfp;
    }
    while let Some(due) = system.aim_mouse.as_mut().and_then(|mouse| (!mouse.doorways.calls.is_empty()).then(|| mouse.doorways.calls.remove(0))) {
        let Some((function, r0, r1, floats)) = prepare(system, due) else { continue };
        let (function, back) = (region::game(system, function), region::game(system, APPLETS_ALLOWED));
        let cpu = &mut system.cpu;
        let kept = Back { regs: cpu.regs, cpsr: cpu.cpsr, vfp: cpu.vfp.regs };
        (cpu.regs[0], cpu.regs[1], cpu.regs[13]) = (r0, r1, cpu.regs[13] & !7);
        (cpu.regs[14], cpu.regs[15]) = (back, function);
        cpu.cpsr.thumb = false;
        for (at, value) in floats.into_iter().enumerate() {
            cpu.vfp.regs[at] = value.to_bits();
        }
        system.aim_mouse.as_mut().unwrap().doorways.back = Some(kept);
        return;
    }
}

/// a call's function, r0, r1 and s0 to s2, none when what it is made on is not there
fn prepare(system: &mut System, call: Call) -> Option<(u32, u32, u32, [f32; 3])> {
    if let Call::MainMenuOptions(menu) = call {
        if read_word(system, menu + OUTLINED) != OPTIONS_PART { return None; }
        system.aim_mouse.as_mut()?.doorways.let_through = true;
        return Some((MAIN_MENU_PRESS, menu, 0, [0.0; 3]));
    }
    let now = game_preferences(system)?;
    let sound = read_fixed(system, SOUND);
    let player = read_fixed(system, PLAYER);
    if sound == 0 || player == 0 { return None; }
    let said = now.dialogue.unwrap_or(true);
    Some(match call {
        Call::Subtitles => (SET_SUBTITLES, sound, match now.subtitles {
            SubtitlePlace::Off => 0,
            SubtitlePlace::Upper => 1,
            SubtitlePlace::Lower => 2,
        }, [0.0; 3]),
        Call::Dialogue => {
            system.memory.write_bytes(player + PLAYER_DIALOGUE, &[u8::from(said)]);
            (SET_DIALOGUE, sound, u32::from(said), [0.0; 3])
        }
        Call::Volumes => (SET_VOLUMES, sound, u32::from(said), [now.music, now.voice, now.sfx]),
        Call::MainMenuOptions(_) => unreachable!("taken above"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aim_mouse::AimMouse;
    use crate::memory::{MemoryState, Permission};

    const BOOK_AT: u32 = 0x1410_0000;
    const MANAGER: u32 = 0x1400_0000;
    const MENU: u32 = 0x1400_1000;

    /// a save on file 1 with everything on but Autofire, and the sound's objects
    fn system() -> System {
        let mut system = System::new(crate::Config::default());
        system.memory.map(0x1400_0000, 0x2000_0000, 0x10000, Permission::RW, MemoryState::Private);
        system.memory.map(BOOK_AT, 0x2010_0000, 0x20000, Permission::RW, MemoryState::Private);
        system.memory.map(0x00D6_3000, 0x2030_0000, 0x1000, Permission::RW, MemoryState::Private);
        for (at, value) in [(SAVE, BOOK_AT), (SAVE_MANAGER, MANAGER), (SOUND, 0x1400_2000), (PLAYER, 0x1400_3000), (BOOK_AT + SAVE_SUBTITLES, 0x7200_0400)] {
            system.memory.write_bytes(at, &value.to_le_bytes());
        }
        for at in [0, 4, 8] {
            system.memory.write_bytes(BOOK_AT + VOLUMES + at, &1.0f32.to_le_bytes());
        }
        system.memory.write_bytes(BOOK_AT + SAVE_BOOK, &[1]);
        system.memory.write_bytes(MANAGER + BOOK, &[1, BOOK_READ]);
        system.aim_mouse = Some(AimMouse::default());
        system.frames = 100;
        system
    }

    /// what the main loop's stop calls, run as the game would return from each
    fn calls(system: &mut System) -> Vec<(u32, [u32; 2])> {
        let mut made = Vec::new();
        let loop_regs = [7; 16];
        system.cpu.regs = loop_regs;
        system.cpu.regs[15] = APPLETS_ALLOWED;
        loop {
            apply(system, APPLETS_ALLOWED);
            if system.cpu.regs[15] == APPLETS_ALLOWED { break; }
            assert_eq!((system.cpu.regs[13] & 7, system.cpu.regs[14]), (0, APPLETS_ALLOWED));
            made.push((system.cpu.regs[15], [system.cpu.regs[0], system.cpu.regs[1]]));
            system.cpu.regs = [0xDEAD; 16];
            system.cpu.regs[15] = APPLETS_ALLOWED;
        }
        assert_eq!(system.cpu.regs[..15], loop_regs[..15], "the main loop goes on as it was");
        made
    }

    #[test]
    fn preferences_are_read_from_the_save_once_there_is_one() {
        let mut system = system();
        let read = game_preferences(&mut system).unwrap();
        assert_eq!(read, GamePreferences {
            guide_arrow: true, aim_assist: true, shot_homing: true, autofire: false,
            subtitles: SubtitlePlace::Upper, dialogue: None, music: 1.0, voice: 1.0, sfx: 1.0,
        });
        system.memory.write_bytes(BOOK_AT + UNLOCKS, &[DIALOGUE_UNLOCKED]);
        assert_eq!(game_preferences(&mut system).unwrap().dialogue, Some(true));
        for [book, flags] in [[1, 0], [NO_BOOK, BOOK_READ]] {
            system.memory.write_bytes(MANAGER + BOOK, &[book, flags]);
            assert_eq!(game_preferences(&mut system), None, "the defaults before a file is picked are not the player's");
        }
    }

    #[test]
    fn a_change_is_saved_and_told_to_the_sound() {
        let mut system = system();
        let before = game_preferences(&mut system).unwrap();
        set_game_preferences(&mut system, &before);
        assert_eq!(byte(&mut system, MANAGER + ASKED), 0, "nothing changed, nothing is written");
        assert!(calls(&mut system).is_empty());

        // an assist takes effect from the save alone
        let assists = GamePreferences { autofire: true, guide_arrow: false, ..before };
        set_game_preferences(&mut system, &assists);
        assert_eq!(read_word(&mut system, BOOK_AT + SAVE_SUBTITLES), 0x6600_0400, "Dialogue is kept as it was while it is locked");
        assert!(calls(&mut system).is_empty());
        assert_eq!(byte(&mut system, MANAGER + ASKED), 0, "more may change yet");
        system.frames += SETTLED;
        assert!(calls(&mut system).is_empty());
        assert_eq!([0, 1, 2, 3].map(|at| byte(&mut system, MANAGER + ASKED + at)), [WRITE, EVERYTHING, 1, 1]);

        let sound = GamePreferences { subtitles: SubtitlePlace::Lower, music: 0.5, ..assists };
        set_game_preferences(&mut system, &sound);
        assert_eq!(game_preferences(&mut system), Some(sound));
        assert_eq!(calls(&mut system), [(SET_SUBTITLES, [0x1400_2000, 2]), (SET_VOLUMES, [0x1400_2000, 1])]);

        system.memory.write_bytes(BOOK_AT + UNLOCKS, &[DIALOGUE_UNLOCKED]);
        set_game_preferences(&mut system, &GamePreferences { dialogue: Some(false), ..sound });
        assert_eq!(calls(&mut system), [(SET_DIALOGUE, [0x1400_2000, 0]), (SET_VOLUMES, [0x1400_2000, 0])]);
        assert_eq!(byte(&mut system, 0x1400_3000 + PLAYER_DIALOGUE), 0);
    }

    #[test]
    fn a_battle_leaves_the_writing_to_the_next_autosave() {
        let mut system = system();
        system.aim_mouse.as_mut().unwrap().battle_drawn = Some(100);
        let to = GamePreferences { autofire: true, ..game_preferences(&mut system).unwrap() };
        set_game_preferences(&mut system, &to);
        assert_eq!(game_preferences(&mut system), Some(to));
        system.frames += SETTLED;
        calls(&mut system);
        assert_eq!(byte(&mut system, MANAGER + ASKED), 0);
    }

    #[test]
    fn the_doorways_open_settings_only_when_it_stands_in() {
        for (place, part, done, doorway) in [
            (MAIN_MENU_OPTIONS, OPTIONS_PART, MAIN_MENU_DONE, Doorway::MainMenu),
            (OPTIONS_CONTROLS, CONTROLS_PART, OPTIONS_DONE, Doorway::Options),
            (PAUSE_OPTIONS, 0, PAUSE_DONE, Doorway::Pause),
        ] {
            let mut system = system();
            system.memory.write_bytes(MENU + OUTLINED, &part.to_le_bytes());
            let press = |system: &mut System| {
                system.cpu.regs[4] = MENU;
                system.cpu.regs[15] = place;
                apply(system, place);
                (system.cpu.regs[15], system.aim_mouse.as_mut().unwrap().take_doorway())
            };
            assert_eq!(press(&mut system), (place, None));
            system.aim_mouse.as_mut().unwrap().replace_settings_pages();
            assert_eq!(press(&mut system), (done, Some(doorway)));
            if place != PAUSE_OPTIONS {
                system.memory.write_bytes(MENU + OUTLINED, &0x928B_EAA4u32.to_le_bytes());
                assert_eq!(press(&mut system), (place, None), "another Control keeps its own page");
            }
        }
    }

    #[test]
    fn the_games_own_options_open_once_when_asked_for() {
        let mut system = system();
        system.memory.write_bytes(MENU + OUTLINED, &OPTIONS_PART.to_le_bytes());
        system.aim_mouse.as_mut().unwrap().replace_settings_pages();
        system.aim_mouse.as_mut().unwrap().open_game_options();
        assert!(calls(&mut system).is_empty(), "no Main Menu asked for them");
        let press = |system: &mut System| {
            system.cpu.regs[4] = MENU;
            system.cpu.regs[15] = MAIN_MENU_OPTIONS;
            apply(system, MAIN_MENU_OPTIONS);
            system.cpu.regs[15]
        };
        assert_eq!(press(&mut system), MAIN_MENU_DONE);
        system.aim_mouse.as_mut().unwrap().open_game_options();
        assert_eq!(calls(&mut system), [(MAIN_MENU_PRESS, [MENU, 0])]);
        assert_eq!(press(&mut system), MAIN_MENU_OPTIONS);
        assert_eq!(press(&mut system), MAIN_MENU_DONE);
    }
}
