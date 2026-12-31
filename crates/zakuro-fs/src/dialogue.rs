//! The dialogue in Kid Icarus: Uprising's stage archives (`stage/*.zrc`). Each
//! holds every language of its cartridge: `stage/bin.arc` in it has a message
//! table per language, `bin/msg_00.bin` on, in runs of five. The European game
//! fills a run (English, French, Spanish, German, Italian), the USA game its
//! first three, the Japanese one its first alone, and a second run holds
//! what's said in Together. A message also says which portrait each game
//! shows beside it, and a game's chapters only have its own (`msbt`).

use crate::msbt;
use crate::menu::{darc_read, darc_replace, darc_write, lz11_compress, lz11_decompress};
use crate::FsError;

/// the archive the tables are in, inside the stage's
const TABLES: &str = "stage/bin.arc";
const RUN: usize = 5;
/// the languages the USA game has of each run
const USA: usize = 3;
/// the folder of the messages in `0.arc`, which is one archive and not compressed
const RESIDENT: &str = "resident";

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

fn close(stage: &[u8], files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>, FsError> {
    let files: Vec<_> = files.into_iter().map(|(name, data)| (name.trim_start_matches("bin/").to_owned(), data)).collect();
    Ok(lz11_compress(&darc_replace(stage, TABLES, &darc_write("bin", &files))?))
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
    close(&data, files).map(Some)
}

/// the files of `0.arc` with messages
pub fn messages(archive: &[u8]) -> Result<Vec<(String, Vec<u8>)>, FsError> {
    let files = darc_read(archive)?.into_iter().filter(|(_, data)| data.starts_with(b"MsgStdBn"));
    Ok(files.filter_map(|(name, data)| Some((name.strip_prefix(RESIDENT)?.strip_prefix('/')?.to_owned(), data))).collect())
}

/// a stage with these tables (as `in_place_of_english` names them) in place of
/// its own, or a `0.arc` with these messages (as `messages` does)
pub fn with_tables(stage: &[u8], tables: &[(String, Vec<u8>)]) -> Result<Vec<u8>, FsError> {
    if stage.starts_with(b"darc") {
        return tables.iter().try_fold(stage.to_vec(), |archive, (name, words)| darc_replace(&archive, &format!("{RESIDENT}/{name}"), words));
    }
    let missing = FsError::BadMenu("a stage without those messages");
    let Some((data, mut files)) = open(stage)? else { return Err(missing) };
    for (name, words) in tables {
        match files.iter_mut().find(|(file, _)| file.strip_prefix("bin/") == Some(name)) {
            Some(file) => file.1.clone_from(words),
            None => return Err(missing),
        }
    }
    close(&data, files)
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
        assert_eq!(read(&with_tables(&usa, &italian).unwrap()), named(&[
            ("bin/msg_00.bin", european_portraits(b"ciao")), ("bin/msg_05.bin", european_portraits(b"via")), ("bin/sec_00.bin", b"its own layout".to_vec()),
        ]));
        assert!(with_tables(&stage(&[("msg_00.bin", b"hello")]), &italian).is_err());
    }

    /// Japanese is alone in its runs, and the USA game is to show the portraits the Japanese one has
    #[test]
    fn japanese_comes_with_its_portraits() {
        let japanese = stage(&[("msg_00.bin", b"omatase"), ("msg_05.bin", b"ikuzo"), ("sec_00.bin", b"layout")]);
        let tables = in_place_of_english(&japanese, JAPANESE).unwrap();
        assert_eq!(tables, named(&[("msg_00.bin", said(b"omatase", [1, 1, 1])), ("msg_05.bin", said(b"ikuzo", [1, 1, 1]))]));
        let laid = read(&for_usa(&japanese, JAPANESE).unwrap().unwrap());
        assert_eq!(laid, read(&with_tables(&japanese, &tables).unwrap()));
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
        assert_eq!(with_tables(&usa, &taken).unwrap(), resident(&[("02.snd", b"voices"), ("03.bin", &words(b"hai"))]));
        assert!(with_tables(&resident(&[("02.snd", b"voices")]), &taken).is_err());
    }
}
