//! The dialogue in Kid Icarus: Uprising's stage archives (`stage/*.zrc`). Each
//! holds every language of its cartridge: `stage/bin.arc` in it has a message
//! table per language, `bin/msg_00.bin` on, in runs of five. The European game
//! fills a run (English, French, Spanish, German, Italian), the USA game its
//! first three, and a second run holds what's said in Together.

use crate::menu::{darc_read, darc_replace, darc_write, lz11_compress, lz11_decompress};
use crate::FsError;

/// the archive the tables are in, inside the stage's
const TABLES: &str = "stage/bin.arc";
const RUN: usize = 5;
/// the languages the USA game has of each run
const USA: usize = 3;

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

/// a European stage's tables in the language at `place` in its runs, named as
/// the USA game's English ones; none when nobody speaks in it
pub fn in_place_of_english(stage: &[u8], place: usize) -> Result<Vec<(String, Vec<u8>)>, FsError> {
    let Some((_, files)) = open(stage)? else { return Ok(Vec::new()) };
    Ok(files
        .into_iter()
        .filter_map(|(name, data)| Some((table(&name).filter(|table| table % RUN == place)? - place, data)))
        .map(|(table, data)| (format!("msg_{table:02}.bin"), data))
        .collect())
}

/// a European stage with only the tables the USA game's has, the language at
/// `place` in the English ones; none when nobody speaks in it
pub fn for_usa(stage: &[u8], place: usize) -> Result<Option<Vec<u8>>, FsError> {
    let Some((data, mut files)) = open(stage)? else { return Ok(None) };
    let spoken: Vec<_> = files.iter().filter(|(name, _)| table(name).is_some_and(|table| table % RUN == place)).cloned().collect();
    if spoken.is_empty() {
        return Ok(None);
    }
    for (name, words) in spoken {
        let english = table(&name).map(|table| table - place);
        let into = files.iter_mut().find(|(name, _)| table(name) == english);
        into.ok_or(FsError::BadMenu("a stage without its English messages"))?.1 = words;
    }
    files.retain(|(name, _)| table(name).is_none_or(|table| table % RUN < USA));
    close(&data, files).map(Some)
}

/// a stage with these tables (as `in_place_of_english` names them) in place of its own
pub fn with_tables(stage: &[u8], tables: &[(String, Vec<u8>)]) -> Result<Vec<u8>, FsError> {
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
    use crate::testing::stage;

    fn read(archive: &[u8]) -> Vec<(String, String)> {
        let (data, files) = open(archive).unwrap().unwrap();
        assert!(darc_read(&data).unwrap().contains(&("stage/mdl.arc".to_owned(), b"models".to_vec())));
        files.into_iter().map(|(name, data)| (name, String::from_utf8(data).unwrap())).collect()
    }

    fn named(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files.iter().map(|(name, data)| (format!("bin/{name}"), (*data).to_owned())).collect()
    }

    #[test]
    fn a_language_takes_the_place_of_english_in_each_run() {
        let european = stage(&[
            ("msg_00.bin", b"hello"), ("msg_01.bin", b"bonjour"), ("msg_02.bin", b"hola"), ("msg_03.bin", b"guten tag, engel"), ("msg_04.bin", b"ciao"),
            ("msg_05.bin", b"go"), ("msg_06.bin", b"allez"), ("msg_07.bin", b"vamos"), ("msg_08.bin", b"los"), ("msg_09.bin", b"via"),
            ("sec_00.bin", b"layout"),
        ]);
        assert_eq!(read(&for_usa(&european, 3).unwrap().unwrap()), named(&[
            ("msg_00.bin", "guten tag, engel"), ("msg_01.bin", "bonjour"), ("msg_02.bin", "hola"),
            ("msg_05.bin", "los"), ("msg_06.bin", "allez"), ("msg_07.bin", "vamos"), ("sec_00.bin", "layout"),
        ]));
        let italian = in_place_of_english(&european, 4).unwrap();
        assert_eq!(italian, [("msg_00.bin".to_owned(), b"ciao".to_vec()), ("msg_05.bin".to_owned(), b"via".to_vec())]);
        let usa = stage(&[("msg_00.bin", b"hello"), ("msg_05.bin", b"go"), ("sec_00.bin", b"its own layout")]);
        assert_eq!(read(&with_tables(&usa, &italian).unwrap()), named(&[("msg_00.bin", "ciao"), ("msg_05.bin", "via"), ("sec_00.bin", "its own layout")]));
        assert!(with_tables(&stage(&[("msg_00.bin", b"hello")]), &italian).is_err());
    }

    #[test]
    fn a_stage_where_nobody_speaks_is_left_alone() {
        let silent = stage(&[("sec_00.bin", b"layout")]);
        assert_eq!(for_usa(&silent, 3).unwrap(), None);
        assert_eq!(in_place_of_english(&silent, 3).unwrap(), []);
    }
}
