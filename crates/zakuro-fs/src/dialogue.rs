//! The dialogue in Kid Icarus: Uprising's stage archives (`stage/*.zrc`). Each
//! holds every language of its cartridge: `stage/bin.arc` in it has a message
//! table per language, `bin/msg_00.bin` on, in runs of five. The European game
//! fills a run (English, French, Spanish, German, Italian), the USA game its
//! first three, the Japanese one its first alone, and a second run holds
//! what's said in Together. A message also says which portrait each game
//! shows beside it, and a game's chapters only have its own (`msbt`).
//!
//! What's said aloud is mostly in files of its own (`voice/stream/`), but
//! shouts and the like are in the sounds of some stages and of `0.arc`, and
//! the characters of a cutscene (`demo/*.zrc`) move their mouths to it.

use crate::msbt;
use crate::menu::{darc_read, darc_replace, darc_write, lz11_compress, lz11_decompress};
use crate::FsError;

/// the archive the tables are in, inside the stage's
const TABLES: &str = "stage/bin.arc";
const RUN: usize = 5;
/// the languages the USA game has of each run
const USA: usize = 3;
/// the folder of the files in `0.arc`, which is one archive and not compressed
const RESIDENT: &str = "resident";
/// the archive of a cutscene's characters and how they move
const CHARACTERS: &str = "demo/mdl.arc";

/// a language in its own game's stages
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spoken {
    /// its place in each run
    pub place: usize,
    /// its game's among the portraits of a message
    pub portraits: usize,
}

pub const GERMAN: Spoken = Spoken { place: 3, portraits: 2 };
pub const ITALIAN: Spoken = Spoken { place: 4, portraits: 2 };
pub const JAPANESE: Spoken = Spoken { place: 0, portraits: 0 };

/// which table a file of `TABLES` is
fn table(name: &str) -> Option<usize> {
    name.strip_prefix("bin/msg_")?.strip_suffix(".bin")?.parse().ok()
}

/// the decompressed stage and the files of its `TABLES`, none when it has none
#[allow(clippy::type_complexity)]
fn open(stage: &[u8]) -> Result<Option<(Vec<u8>, Vec<(String, Vec<u8>)>)>, FsError> {
    let stage = lz11_decompress(stage)?;
    let tables = darc_read(&stage)?.into_iter().find(|(name, _)| name == TABLES);
    Ok(match tables {
        Some((_, tables)) => Some((stage, darc_read(&tables)?)),
        None => None,
    })
}

/// the decompressed stage with these files in its `TABLES`
fn filled(stage: &[u8], files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>, FsError> {
    let files: Vec<_> = files.into_iter().map(|(name, data)| (name.trim_start_matches("bin/").to_owned(), data)).collect();
    darc_replace(stage, TABLES, &darc_write("bin", &files))
}

/// a language's tables among a stage's, each with the number of the English
/// one and the portraits of its own game
fn spoken(files: &[(String, Vec<u8>)], language: Spoken) -> Result<Vec<(usize, Vec<u8>)>, FsError> {
    let own = files.iter().filter_map(|(name, words)| Some((table(name).filter(|table| table % RUN == language.place)?, words)));
    own.map(|(table, words)| Ok((table - language.place, msbt::portraits_of(words, language.portraits)?))).collect()
}

/// the language's tables in a stage of its game, named as the USA game's
/// English ones; none when nobody speaks in it
pub fn in_place_of_english(stage: &[u8], language: Spoken) -> Result<Vec<(String, Vec<u8>)>, FsError> {
    let Some((_, files)) = open(stage)? else { return Ok(Vec::new()) };
    Ok(spoken(&files, language)?.into_iter().map(|(table, words)| (format!("msg_{table:02}.bin"), words)).collect())
}

/// a stage of the language's game with none but the USA game's tables, the
/// language in the English ones; none when nobody speaks in it
pub fn for_usa(stage: &[u8], language: Spoken) -> Result<Option<Vec<u8>>, FsError> {
    let Some((data, mut files)) = open(stage)? else { return Ok(None) };
    let spoken = spoken(&files, language)?;
    if spoken.is_empty() {
        return Ok(None);
    }
    for (english, words) in spoken {
        let into = files.iter_mut().find(|(name, _)| table(name) == Some(english));
        into.ok_or(FsError::BadMenu("a stage without its English messages"))?.1 = words;
    }
    files.retain(|(name, _)| table(name).is_none_or(|table| table % RUN < USA));
    Ok(Some(lz11_compress(&filled(&data, files)?)))
}

/// the files of `0.arc` with messages
pub fn messages(archive: &[u8]) -> Result<Vec<(String, Vec<u8>)>, FsError> {
    let files = darc_read(archive)?.into_iter().filter(|(_, data)| data.starts_with(b"MsgStdBn"));
    Ok(files.filter_map(|(name, data)| Some((name.strip_prefix(RESIDENT)?.strip_prefix('/')?.to_owned(), data))).collect())
}

/// the sounds of a stage or a `0.arc`
pub fn sounds(archive: &[u8]) -> Result<Vec<(String, Vec<u8>)>, FsError> {
    let files = match archive.starts_with(b"darc") {
        true => darc_read(archive)?,
        false => darc_read(&lz11_decompress(archive)?)?,
    };
    let sounds = files.into_iter().filter(|(_, data)| data.starts_with(b"CSAR"));
    Ok(sounds.filter_map(|(name, data)| Some((name.rsplit_once('/')?.1.to_owned(), data))).collect())
}

/// characters of a cutscene, by the names of their files
pub fn characters(cutscene: &[u8], names: &[&str]) -> Result<Vec<(String, Vec<u8>)>, FsError> {
    let cutscene = darc_read(&lz11_decompress(cutscene)?)?;
    let missing = || FsError::BadMenu("a cutscene without those characters");
    let characters = darc_read(&cutscene.into_iter().find(|(name, _)| name == CHARACTERS).ok_or_else(missing)?.1)?;
    names.iter().map(|&wanted| characters.iter().find(|(name, _)| name.strip_prefix("mdl/") == Some(wanted)).map(|(_, data)| (wanted.to_owned(), data.clone())).ok_or_else(missing)).collect()
}

/// an archive with these files in place of its own: a stage's messages (as
/// `in_place_of_english` names them) and sounds, a `0.arc`'s (as `messages`
/// does) and sounds, or a cutscene's characters
pub fn with_files(archive: &[u8], files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, FsError> {
    if archive.starts_with(b"darc") {
        return files.iter().try_fold(archive.to_vec(), |archive, (name, data)| darc_replace(&archive, &format!("{RESIDENT}/{name}"), data));
    }
    let (words, others): (Vec<_>, Vec<_>) = files.iter().partition(|(name, _)| name.starts_with("msg_"));
    let mut out = match words.is_empty() {
        true => lz11_decompress(archive)?,
        false => {
            let missing = FsError::BadMenu("a stage without those messages");
            let Some((data, mut tables)) = open(archive)? else { return Err(missing) };
            for (name, words) in words {
                match tables.iter_mut().find(|(file, _)| file.strip_prefix("bin/") == Some(name)) {
                    Some(table) => table.1.clone_from(words),
                    None => return Err(missing),
                }
            }
            filled(&data, tables)?
        }
    };
    for (name, data) in others {
        out = match name.ends_with(".bcres") {
            true => {
                let characters = darc_read(&out)?.into_iter().find(|(name, _)| name == CHARACTERS);
                let (_, characters) = characters.ok_or(FsError::BadMenu("a cutscene without characters"))?;
                darc_replace(&out, CHARACTERS, &darc_replace(&characters, &format!("mdl/{name}"), data)?)?
            }
            false => darc_replace(&out, &format!("stage/{name}"), data)?,
        };
    }
    Ok(lz11_compress(&out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{resident, said, stage, words};

    fn read(archive: &[u8]) -> Vec<(String, Vec<u8>)> {
        let (data, files) = open(archive).unwrap().unwrap();
        assert!(darc_read(&data).unwrap().contains(&("stage/mdl.arc".to_owned(), b"models".to_vec())));
        files
    }

    fn named(files: &[(&str, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
        files.iter().map(|(name, data)| ((*name).to_owned(), data.clone())).collect()
    }

    #[test]
    fn a_language_takes_the_place_of_english_in_each_run() {
        let european = stage(&[
            ("msg_00.bin", b"hello"), ("msg_01.bin", b"bonjour"), ("msg_02.bin", b"hola"), ("msg_03.bin", b"guten tag, engel"), ("msg_04.bin", b"ciao"),
            ("msg_05.bin", b"go"), ("msg_06.bin", b"allez"), ("msg_07.bin", b"vamos"), ("msg_08.bin", b"los"), ("msg_09.bin", b"via"),
            ("sec_00.bin", b"layout"),
        ]);
        let european_portraits = |text: &[u8]| said(text, [2, 2, 2]);
        assert_eq!(read(&for_usa(&european, GERMAN).unwrap().unwrap()), named(&[
            ("bin/msg_00.bin", european_portraits(b"guten tag, engel")), ("bin/msg_01.bin", words(b"bonjour")), ("bin/msg_02.bin", words(b"hola")),
            ("bin/msg_05.bin", european_portraits(b"los")), ("bin/msg_06.bin", words(b"allez")), ("bin/msg_07.bin", words(b"vamos")),
            ("bin/sec_00.bin", b"layout".to_vec()),
        ]));
        let italian = in_place_of_english(&european, ITALIAN).unwrap();
        assert_eq!(italian, named(&[("msg_00.bin", european_portraits(b"ciao")), ("msg_05.bin", european_portraits(b"via"))]));
        let usa = stage(&[("msg_00.bin", b"hello"), ("msg_05.bin", b"go"), ("sec_00.bin", b"its own layout")]);
        assert_eq!(read(&with_files(&usa, &italian).unwrap()), named(&[
            ("bin/msg_00.bin", european_portraits(b"ciao")), ("bin/msg_05.bin", european_portraits(b"via")), ("bin/sec_00.bin", b"its own layout".to_vec()),
        ]));
        assert!(with_files(&stage(&[("msg_00.bin", b"hello")]), &italian).is_err());
    }

    /// Japanese is alone in its runs, and the USA game is to show the portraits the Japanese one has
    #[test]
    fn japanese_comes_with_its_portraits() {
        let japanese = stage(&[("msg_00.bin", b"omatase"), ("msg_05.bin", b"ikuzo"), ("sec_00.bin", b"layout")]);
        let tables = in_place_of_english(&japanese, JAPANESE).unwrap();
        assert_eq!(tables, named(&[("msg_00.bin", said(b"omatase", [1, 1, 1])), ("msg_05.bin", said(b"ikuzo", [1, 1, 1]))]));
        let laid = read(&for_usa(&japanese, JAPANESE).unwrap().unwrap());
        assert_eq!(laid, read(&with_files(&japanese, &tables).unwrap()));
    }

    #[test]
    fn a_stage_where_nobody_speaks_is_left_alone() {
        let silent = stage(&[("sec_00.bin", b"layout")]);
        assert_eq!(for_usa(&silent, GERMAN).unwrap(), None);
        assert_eq!(in_place_of_english(&silent, GERMAN).unwrap(), []);
    }

    #[test]
    fn only_the_messages_of_the_shared_archive_are_taken() {
        let japanese = resident(&[("02.snd", b"japanese voices"), ("03.bin", &words(b"hai"))]);
        let taken = messages(&japanese).unwrap();
        assert_eq!(taken, named(&[("03.bin", words(b"hai"))]));
        let usa = resident(&[("02.snd", b"voices"), ("03.bin", &words(b"yes, please"))]);
        assert_eq!(with_files(&usa, &taken).unwrap(), resident(&[("02.snd", b"voices"), ("03.bin", &words(b"hai"))]));
        assert!(with_files(&resident(&[("02.snd", b"voices")]), &taken).is_err());
    }

    #[test]
    fn voices_go_into_an_archive_with_or_without_words() {
        use crate::testing::{cutscene, loud_stage, sound};
        let english = loud_stage(&[("msg_00.bin", b"hello"), ("sec_00.bin", b"layout")], b"english");
        let japanese = loud_stage(&[("msg_00.bin", b"omatase"), ("sec_00.bin", b"layout")], b"japanese, longer");
        let voices = sounds(&japanese).unwrap();
        assert_eq!(voices, [("sound.snd".to_owned(), sound(b"japanese, longer"))]);
        assert_eq!(with_files(&english, &voices).unwrap(), loud_stage(&[("msg_00.bin", b"hello"), ("sec_00.bin", b"layout")], b"japanese, longer"));
        let both = [voices, named(&[("msg_00.bin", words(b"omatase"))])].concat();
        assert_eq!(with_files(&english, &both).unwrap(), japanese);

        let shared = |voices: &[u8]| resident(&[("02.snd", &sound(voices)), ("03.bin", &words(b"menus"))]);
        assert_eq!(with_files(&shared(b"english"), &sounds(&shared(b"japanese")).unwrap()).unwrap(), shared(b"japanese"));

        // only the characters asked for, by its own script
        let usa = cutscene(b"stage 27", &[("00.bcres", b"room"), ("21.bcres", b"pit"), ("22.bcres", b"palutena")]);
        let own = cutscene(b"stage 26", &[("00.bcres", b"room 26"), ("21.bcres", b"pit in japanese"), ("22.bcres", b"palutena in japanese")]);
        let speaking = characters(&own, &["21.bcres", "22.bcres"]).unwrap();
        assert_eq!(with_files(&usa, &speaking).unwrap(), cutscene(b"stage 27", &[("00.bcres", b"room"), ("21.bcres", b"pit in japanese"), ("22.bcres", b"palutena in japanese")]));
        assert!(characters(&own, &["23.bcres"]).is_err());
        assert!(with_files(&english, &speaking).is_err());
    }
}
