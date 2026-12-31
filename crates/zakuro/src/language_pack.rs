//! Languages taken from another region's Kid Icarus: Uprising dump, for a game
//! that lacks them: German and Italian from the European one and Japanese from
//! the Japanese one, played in by the USA game (and the Undub, whose code is
//! the same). The game keeps its own code, voices and saves.
//!
//! Each is kept in `<data_dir>/language_packs/<its folder in that dump>/`, laid
//! out as the USA game's `us/` is. `zakuro_fs::layered::Language` puts it in place of the
//! game's English when it loads, under the player's Mods.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use zakuro_core::aim_mouse::{language_folders, EUR_PROGRAM_ID, JPN_PROGRAM_ID};
use zakuro_fs::dialogue::{self, for_usa, in_place_of_english, Spoken};
use zakuro_fs::romfs::{DirEntry, FileEntry, RomFs};
use zakuro_fs::{FsError, Title};

use crate::settings::Language;

/// the folder of the data folder that holds them
pub const LANGUAGE_PACKS_DIR: &str = "language_packs";

/// what a game localizes, in its language's folder. Japanese is in the folder
/// that has the whole Japanese game, of which this is the text.
const LOCALIZED: [&str; 4] = ["0.arc", "00.arc", "info", "menu"];

/// another region's game
struct Dump {
    program_id: u64,
    /// the folder of its stages, which hold every language's dialogue (`zakuro_fs::dialogue`)
    stages: &'static str,
    /// the last chapter by its number, which is the USA game's 27. The empty
    /// file of the other number trades places with it. And its stage has the
    /// credits, which each game lays out for its own staff: only the dialogue
    /// is taken, for the USA game's own.
    last: &'static str,
    /// the archive with the shared messages has sounds of its own too
    shared_sounds: bool,
    /// the stages with sounds of their own, voices among them, of which only
    /// the dialogue is taken as well. The others are the USA game's but for it.
    sounds: &'static [&'static str],
}

const EUROPEAN: Dump = Dump { program_id: EUR_PROGRAM_ID, stages: "eu", last: "a280", shared_sounds: false, sounds: &[] };
const JAPANESE: Dump = Dump {
    program_id: JPN_PROGRAM_ID,
    stages: "jp",
    last: "a260",
    shared_sounds: true,
    sounds: &[
        "a0300", "a0400", "a2200", "a2300", "a2500", "a2502", "a2504", "b0200", "b0400", "b0500", "b0700", "b0900",
        "b0904", "b0906", "b1300", "b1400", "b1700", "b1900", "b2000", "b2200", "b2406", "g0400", "g0500", "g2400",
    ],
};

/// the USA game's number of the last chapter
const LAST: &str = "a270";
/// the archive with the messages every menu shares
const SHARED: &str = "0.arc";

/// each language a dump has to give: the dump, the language's folder in it,
/// and how its stages keep it
const SOURCES: [(&Dump, &str, Spoken, Language); 3] = [
    (&EUROPEAN, "eu_de", dialogue::GERMAN, Language::German),
    (&EUROPEAN, "eu_it", dialogue::ITALIAN, Language::Italian),
    (&JAPANESE, "jp", dialogue::JAPANESE, Language::Japanese),
];

/// the languages imported so far
pub fn installed(data_dir: &Path) -> Vec<Language> {
    SOURCES.iter().map(|&(_, _, _, language)| language).filter(|&language| dir(data_dir, language).is_some()).collect()
}

/// the language the title plays in when the player picked `wanted`, and the
/// folder it comes from when it was imported and the title lacks it
pub fn playing(data_dir: Option<&Path>, program_id: Option<u64>, wanted: Language) -> (Language, Option<PathBuf>) {
    let takes = program_id.is_some_and(|id| language_folders(id).is_some());
    match data_dir.filter(|_| takes).and_then(|data_dir| dir(data_dir, wanted)) {
        Some(dir) => (wanted, Some(dir)),
        None => (wanted.for_title(program_id, &[]), None),
    }
}

/// the folder of an imported language, none when it isn't there. An import
/// puts it there whole, so one that's there is complete.
pub fn dir(data_dir: &Path, language: Language) -> Option<PathBuf> {
    let (_, folder, _, _) = SOURCES.iter().find(|(_, _, _, each)| *each == language)?;
    let dir = data_dir.join(LANGUAGE_PACKS_DIR).join(folder);
    // a folder when only its messages were taken
    dir.join(SHARED).exists().then_some(dir)
}

/// copies the languages of the dump at source into data_dir, and says which;
/// one imported before is replaced
pub fn import(source: &Path, data_dir: &Path) -> Result<Vec<Language>, String> {
    let title = Title::load(source).map_err(|error| format!("It can't be read: {error}"))?;
    if !title.ncch.is_decrypted() {
        return Err("It's encrypted, UprisingHack needs a decrypted dump.".to_owned());
    }
    let program_id = title.program_id();
    let found: Vec<_> = SOURCES.iter().filter(|(dump, _, _, _)| dump.program_id == program_id).collect();
    if found.is_empty() {
        return Err(match zakuro_core::aim_mouse::kid_icarus(program_id) {
            true => "The USA game has no languages to add. Choose a European dump for German and Italian, or a Japanese one for Japanese.".to_owned(),
            false => format!("That's {program_id:016X}, not Kid Icarus: Uprising. Choose a European dump for German and Italian, or a Japanese one for Japanese."),
        });
    }
    let packs = data_dir.join(LANGUAGE_PACKS_DIR);
    let mut added = Vec::new();
    for &&(dump, folder, spoken, language) in &found {
        // copied beside its place and moved in whole, so one that stops halfway leaves nothing a game would take
        let partial = packs.join(format!("{folder}.partial"));
        let copied = clear(&partial).and_then(|()| extract(&title, dump, folder, &partial)).and_then(|()| renumber(dump, &partial));
        let result = copied.and_then(|()| dialogue(&title, dump, spoken, &partial)).and_then(|()| {
            let place = packs.join(folder);
            clear(&place)?;
            fs::rename(&partial, &place).map_err(|error| format!("{}: {error}", place.display()))
        });
        if let Err(error) = result {
            let _ = clear(&partial);
            return Err(error);
        }
        added.push(language);
    }
    Ok(added)
}

/// removes a folder an import made, when it's there
fn clear(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {error}", dir.display())),
        _ => Ok(()),
    }
}

/// a file the import made, at its place in the partial copy
fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let error = |error| format!("{}: {error}", path.display());
    path.parent().map_or(Ok(()), fs::create_dir_all).map_err(error)?;
    fs::write(path, bytes).map_err(error)
}

/// the whole of a file in the dump
fn read<'a>(title: &'a Title, file: &FileEntry) -> Result<&'a [u8], String> {
    let bytes = title.read_romfs(file, 0, file.data_size as usize).filter(|bytes| bytes.len() as u64 == file.data_size);
    bytes.ok_or_else(|| format!("The dump ends in the middle of {}.", file.name))
}

/// a folder at the top of the title's RomFS, or one inside it
fn find(romfs: &RomFs, path: &[&str]) -> Option<DirEntry> {
    let root = romfs.root().ok()?;
    // some images keep everything in a nameless folder under the root
    let nameless = romfs.subdirs(&root).into_iter().map(|(_, dir)| dir).find(|dir| dir.name.is_empty());
    path.iter().try_fold(nameless.unwrap_or(root), |dir, name| romfs.subdirs(&dir).into_iter().map(|(_, dir)| dir).find(|dir| dir.name == *name))
}

/// gives the files of a copied language the USA game's numbers
fn renumber(dump: &Dump, pack: &Path) -> Result<(), String> {
    let info = |chapter: &str| pack.join("info").join(format!("{chapter}.zrc"));
    let mut moved = Vec::new();
    for (from, to) in [(dump.last, LAST), (LAST, dump.last)] {
        let from = info(from);
        if from.is_file() {
            moved.push((fs::read(&from).map_err(|error| format!("{}: {error}", from.display()))?, to));
        }
    }
    moved.into_iter().try_for_each(|(bytes, to)| write(&info(to), &bytes))
}

/// writes the dump's stages with the language in them as the USA game's
/// English, or only its messages where the rest isn't the USA game's
fn dialogue(title: &Title, dump: &Dump, spoken: Spoken, to: &Path) -> Result<(), String> {
    let missing = || "The dump has no dialogue.".to_owned();
    let romfs = title.romfs.as_ref().ok_or_else(missing)?;
    let stages = romfs.files(&find(romfs, &[dump.stages, "stage"]).ok_or_else(missing)?);
    let to = to.join("stage");
    let convert = |file: &FileEntry| -> Result<bool, String> {
        let error = |error: FsError| format!("{}: {error}", file.name);
        let stage = read(title, file)?;
        let name = file.name.strip_suffix(".zrc").unwrap_or(&file.name);
        let last = name.strip_prefix(dump.last).map(|part| format!("{LAST}{part}"));
        if last.is_some() || dump.sounds.contains(&name) {
            let tables = in_place_of_english(stage, spoken).map_err(error)?;
            let to = to.join(plain(last.as_deref().unwrap_or(name))?);
            tables.iter().try_for_each(|(name, words)| write(&to.join(name), words))?;
            return Ok(!tables.is_empty());
        }
        match for_usa(stage, spoken).map_err(error)? {
            Some(stage) => write(&to.join(plain(&file.name)?), &stage).map(|()| true),
            None => Ok(false),
        }
    };
    // each is decompressed and compressed again, a few seconds' work for one thread
    let (next, told) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let work = || -> Result<(), String> {
        while let Some((_, file)) = stages.get(next.fetch_add(1, Relaxed)) {
            told.fetch_add(convert(file)? as usize, Relaxed);
        }
        Ok(())
    };
    let threads = std::thread::available_parallelism().map_or(1, |threads| threads.get().div_ceil(2));
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        workers.into_iter().try_for_each(|worker| worker.join().map_err(|_| "The dump's dialogue can't be read.".to_owned())?)
    })?;
    match told.into_inner() {
        0 => Err(missing()),
        _ => Ok(()),
    }
}

/// writes the localized files of a language's folder in the title to `to`
fn extract(title: &Title, dump: &Dump, folder: &str, to: &Path) -> Result<(), String> {
    let missing = || format!("The dump has no {folder} language folder.");
    let romfs = title.romfs.as_ref().ok_or_else(missing)?;
    let top = find(romfs, &[folder]).ok_or_else(missing)?;
    let mut pending = vec![(top, to.to_path_buf(), true)];
    while let Some((dir, host, outermost)) = pending.pop() {
        let wanted = |name: &str| !outermost || LOCALIZED.contains(&name);
        fs::create_dir_all(&host).map_err(|error| format!("{}: {error}", host.display()))?;
        for (_, file) in romfs.files(&dir) {
            if !wanted(&file.name) {
                continue;
            }
            let (name, bytes) = (plain(&file.name)?, read(title, &file)?);
            if outermost && name == SHARED && dump.shared_sounds {
                let messages = dialogue::messages(bytes).map_err(|error| format!("{name}: {error}"))?;
                messages.iter().try_for_each(|(message, words)| write(&host.join(name).join(message), words))?;
                continue;
            }
            write(&host.join(name), bytes)?;
        }
        for (_, child) in romfs.subdirs(&dir) {
            if wanted(&child.name) {
                let host = host.join(plain(&child.name)?);
                pending.push((child, host, false));
            }
        }
    }
    match to.join(SHARED).exists() {
        true => Ok(()),
        false => Err(format!("The dump's {folder} folder has no text.")),
    }
}

/// a name out of the dump, when it's only a name: one with a path in it could go outside the folder
fn plain(name: &str) -> Result<&str, String> {
    match name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':', '\0']) {
        true => Err(format!("The dump has a file named {name:?}, so it's damaged.")),
        false => Ok(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zakuro_core::aim_mouse::{PROGRAM_ID, UNDUB_PROGRAM_ID};
    use zakuro_fs::dialogue::with_tables;
    use zakuro_fs::testing::{resident, said, stage, words};

    fn spoken() -> Vec<u8> {
        stage(&[("msg_00.bin", b"hello"), ("msg_01.bin", b"salut"), ("msg_02.bin", b"hola"), ("msg_03.bin", b"hallo"), ("msg_04.bin", b"ciao")])
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("uprisinghack-language-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn dump(dir: &Path, program_id: u64, files: &[(&str, &[u8])]) -> PathBuf {
        let path = dir.join(format!("{program_id:016X}.cxi"));
        fs::write(&path, zakuro_fs::testing::ncch(program_id, Some(&[0; 8]), files)).unwrap();
        path
    }

    #[test]
    fn a_european_dump_adds_german_and_italian_to_the_usa_game() {
        let root = folder("europe");
        let source = dump(&root, EUR_PROGRAM_ID, &[
            ("eu/stage/a0100.zrc", &spoken()), ("eu/stage/a0101.zrc", &stage(&[("sec_00.bin", b"layout")])), ("eu/stage/a2800.zrc", &spoken()),
            ("eu_de/info/a270.zrc", b"empty"), ("eu_de/info/a280.zrc", b"the last chapter"),
            ("eu/0.arc", b"english"), ("eu/voice/a.bcstm", b"voice"),
            ("eu_de/0.arc", b"german"), ("eu_de/menu/190.zrc", b"german controls"),
            ("eu_it/0.arc", b"italian"),
        ]);
        let data = root.join("data");
        assert_eq!(installed(&data), []);
        assert_eq!(playing(Some(&data), Some(PROGRAM_ID), Language::German), (Language::English, None));
        assert_eq!(import(&source, &data).unwrap(), [Language::German, Language::Italian]);
        // again, over the ones there
        assert_eq!(import(&source, &data).unwrap(), [Language::German, Language::Italian]);
        let german = dir(&data, Language::German).unwrap();
        assert_eq!(german, data.join("language_packs/eu_de"));
        assert_eq!(fs::read(german.join("menu/190.zrc")).unwrap(), b"german controls");
        // the last chapter by the USA game's number, and of its stage only the words
        assert_eq!(fs::read(german.join("info/a270.zrc")).unwrap(), b"the last chapter");
        assert_eq!(fs::read(german.join("info/a280.zrc")).unwrap(), b"empty");
        assert_eq!(fs::read(german.join("stage/a0100.zrc")).unwrap(), with_tables(&stage(&[("msg_00.bin", b"hello"), ("msg_01.bin", b"salut"), ("msg_02.bin", b"hola")]), &[("msg_00.bin".to_owned(), said(b"hallo", [2, 2, 2]))]).unwrap());
        assert_eq!(fs::read(german.join("stage/a2700/msg_00.bin")).unwrap(), said(b"hallo", [2, 2, 2]));
        assert_eq!(fs::read(data.join("language_packs/eu_it/stage/a2700/msg_00.bin")).unwrap(), said(b"ciao", [2, 2, 2]));
        assert!(!german.join("stage/a0101.zrc").exists() && !german.join("stage/a2800.zrc").exists());
        assert!(!data.join("language_packs/eu_de.partial").exists());
        assert!(dir(&data, Language::English).is_none());
        for title in [PROGRAM_ID, UNDUB_PROGRAM_ID] {
            assert_eq!(playing(Some(&data), Some(title), Language::German), (Language::German, Some(german.clone())));
            assert_eq!(playing(Some(&data), Some(title), Language::French), (Language::French, None));
        }
        assert_eq!(installed(&data), [Language::German, Language::Italian]);
        // the European game has its own
        assert_eq!(playing(Some(&data), Some(EUR_PROGRAM_ID), Language::German), (Language::German, None));
        fs::remove_dir_all(root).unwrap();
    }

    /// `KIU_LANGUAGE_DUMP=dump KIU_LANGUAGE_DATA=dir cargo test -p zakuro -- --ignored a_real_dump`
    /// imports a dump's languages into a data folder, to play in or look through.
    /// With KIU_USA_DUMP too, checks that they change only the words of its credits.
    #[test]
    #[ignore]
    fn a_real_dump_is_imported() {
        let (Ok(source), Ok(data)) = (std::env::var("KIU_LANGUAGE_DUMP"), std::env::var("KIU_LANGUAGE_DATA")) else { return };
        let added = import(Path::new(&source), Path::new(&data)).unwrap();
        println!("added {added:?}");
        assert_eq!(installed(Path::new(&data)).len(), added.len());
        let Ok(usa) = std::env::var("KIU_USA_DUMP") else { return };
        const CREDITS: &str = "us/stage/a2700.zrc";
        for language in added {
            let mut usa = Title::load(&usa).unwrap();
            let own = read(&usa, &usa.romfs.as_ref().unwrap().lookup(CREDITS).unwrap()).unwrap().to_vec();
            let dir = dir(Path::new(&data), language).unwrap();
            let pack = zakuro_fs::layered::Language { dir: &dir, locale: "pack", over: "us", like: "us_fr" };
            let changes = usa.lay_mod_stack_with_edit(&[], Some(&pack), None).unwrap().unwrap();
            println!("{language:?}: {changes:?}");
            let laid = usa.layered.as_ref().unwrap().modded_files(|path| path == CREDITS).remove(0).1;
            const ENGLISH: Spoken = Spoken { place: 0, portraits: 1 };
            let words = in_place_of_english(&laid, ENGLISH).unwrap();
            assert_eq!(words, [("msg_00.bin".to_owned(), fs::read(dir.join("stage/a2700/msg_00.bin")).unwrap())]);
            let english = in_place_of_english(&own, ENGLISH).unwrap();
            assert_ne!(words, english);
            assert_eq!(with_tables(&laid, &english).unwrap(), with_tables(&own, &english).unwrap());
        }
    }

    #[test]
    fn only_the_text_of_the_japanese_game_is_taken() {
        let root = folder("japan");
        let speech = |text: &[u8]| stage(&[("msg_00.bin", text), ("sec_00.bin", b"layout")]);
        let japanese_portraits = |text: &[u8]| said(text, [1, 1, 1]);
        let source = dump(&root, JPN_PROGRAM_ID, &[
            ("jp/0.arc", &resident(&[("02.snd", b"japanese voices"), ("03.bin", &words(b"menus"))])), ("jp/00.arc", b"warnings"),
            ("jp/info/a010.zrc", b"text"), ("jp/info/a260.zrc", b"the last chapter"), ("jp/info/a270.zrc", b"nothing"),
            ("jp/voice/a.bcstm", b"voice"), ("jp/1.arc", b"other"),
            ("jp/stage/a0100.zrc", &speech(b"omatase")), ("jp/stage/a0300.zrc", &speech(b"with sounds of its own")),
            ("jp/stage/a2600.zrc", &speech(b"the end")), ("jp/stage/a2601.zrc", &stage(&[("sec_00.bin", b"layout")])),
        ]);
        assert_eq!(import(&source, &root).unwrap(), [Language::Japanese]);
        let japanese = dir(&root, Language::Japanese).unwrap();
        let read = |path: &str| fs::read(japanese.join(path)).unwrap();
        assert_eq!(read("info/a010.zrc"), b"text");
        assert_eq!((read("info/a270.zrc"), read("info/a260.zrc")), (b"the last chapter".to_vec(), b"nothing".to_vec()));
        assert_eq!(read("0.arc/03.bin"), words(b"menus"));
        assert_eq!(read("00.arc"), b"warnings");
        // a stage whole, with the portraits of its own game, but of one with its own sounds and of the credits only the words
        assert_eq!(read("stage/a0100.zrc"), with_tables(&speech(b"omatase"), &[("msg_00.bin".to_owned(), japanese_portraits(b"omatase"))]).unwrap());
        assert_eq!(read("stage/a0300/msg_00.bin"), japanese_portraits(b"with sounds of its own"));
        assert_eq!(read("stage/a2700/msg_00.bin"), japanese_portraits(b"the end"));
        for other in ["voice", "1.arc", "0.arc/02.snd", "stage/a0300.zrc", "stage/a2600.zrc", "stage/a2600", "stage/a2701"] {
            assert!(!japanese.join(other).exists(), "{other}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_dump_without_them_adds_nothing_and_keeps_what_is_there() {
        let root = folder("refused");
        assert!(import(&dump(&root, PROGRAM_ID, &[("us/0.arc", b"english")]), &root).unwrap_err().contains("USA"));
        import(&dump(&root, EUR_PROGRAM_ID, &[("eu_de/0.arc", b"german"), ("eu_it/0.arc", b"italian"), ("eu/stage/a0100.zrc", &spoken())]), &root).unwrap();
        // one with no text in it
        assert!(import(&dump(&root, EUR_PROGRAM_ID, &[("eu_de/menu/190.zrc", b"controls")]), &root).is_err());
        // and one with no dialogue
        assert!(import(&dump(&root, EUR_PROGRAM_ID, &[("eu_de/0.arc", b"other"), ("eu/stage/a0101.zrc", &stage(&[("sec_00.bin", b"layout")]))]), &root).is_err());
        assert_eq!(fs::read(dir(&root, Language::German).unwrap().join("0.arc")).unwrap(), b"german");
        assert!(!root.join("language_packs/eu_de.partial").exists());
        assert!(plain("..").is_err() && plain("a/b").is_err() && plain("0.arc").is_ok());
        fs::remove_dir_all(root).unwrap();
    }
}
