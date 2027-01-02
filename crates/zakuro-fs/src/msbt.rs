//! Kid Icarus: Uprising's message files: MSBT (`MsgStdBn`), as in each
//! language's `0.arc` (`resident/03.bin` holds the Options messages),
//! read and given new messages.
//!
//! An MSBT is a header (0x20 bytes, the section count at 0x0E, the file's
//! size at 0x12) and sections, each a magic, its size, 8 bytes of padding,
//! then its data padded with 0xAB to 16:
//! - `LBL1`: a hash table of the labels. A bucket count, then per bucket its
//!   label count and where its labels start; a label is its length, its
//!   ASCII and the index of its message. A label's bucket is its hash
//!   (`hash * 0x492 + byte`, over its bytes) modulo the bucket count.
//! - `ATR1`: a count and an entry size, then an attribute per message: none
//!   (the size is 0) but in the stages' dialogue, 11 bytes there, the first
//!   three the speaker's portrait in the Japanese, the USA and the European
//!   game (`portraits_of`)
//! - `TXT2`: a count, an offset per message from the section's data, then
//!   the messages, UTF-16 with a 0 at each end; tags such as furigana are
//!   0x000E, a group, a type, their parameters' size in bytes, then those.

use crate::FsError;

fn bad(what: &'static str) -> FsError {
    FsError::BadMessages(what)
}

fn u16_at(d: &[u8], at: usize) -> Result<u16, FsError> {
    d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or(bad("short"))
}

fn u32_at(d: &[u8], at: usize) -> Result<u32, FsError> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or(bad("short"))
}

const HEADER: usize = 0x20;

/// the file's sections: magic and data
fn sections(m: &[u8]) -> Result<Vec<([u8; 4], &[u8])>, FsError> {
    if m.get(..8) != Some(b"MsgStdBn") || u16_at(m, 8)? != 0xFEFF {
        return Err(bad("not a little-endian MSBT"));
    }
    let count = u16_at(m, 0x0E)? as usize;
    let mut at = HEADER;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let magic: [u8; 4] = m.get(at..at + 4).ok_or(bad("short"))?.try_into().unwrap();
        let size = u32_at(m, at + 4)? as usize;
        let data = m.get(at + 16..at + 16 + size).ok_or(bad("a section outside the file"))?;
        out.push((magic, data));
        at = (at + 16 + size).next_multiple_of(16);
    }
    Ok(out)
}

fn section<'a>(sections: &[([u8; 4], &'a [u8])], magic: &[u8; 4]) -> Result<&'a [u8], FsError> {
    sections.iter().find(|(m, _)| m == magic).map(|&(_, data)| data).ok_or(bad("a section is missing"))
}

/// the label's bucket among `buckets`
pub fn bucket(label: &str, buckets: u32) -> u32 {
    label.bytes().fold(0u32, |hash, byte| hash.wrapping_mul(0x492).wrapping_add(u32::from(byte))) % buckets
}

/// LBL1's buckets, each its labels and their message indices in order
fn labels(lbl1: &[u8]) -> Result<Vec<Vec<(String, u32)>>, FsError> {
    let buckets = u32_at(lbl1, 0)? as usize;
    let mut out = Vec::with_capacity(buckets);
    for b in 0..buckets {
        let count = u32_at(lbl1, 4 + b * 8)? as usize;
        let mut at = u32_at(lbl1, 8 + b * 8)? as usize;
        let mut bucket = Vec::with_capacity(count);
        for _ in 0..count {
            let len = *lbl1.get(at).ok_or(bad("short"))? as usize;
            let name = lbl1.get(at + 1..at + 1 + len).ok_or(bad("short"))?;
            let name = std::str::from_utf8(name).map_err(|_| bad("a label isn't text"))?.to_owned();
            bucket.push((name, u32_at(lbl1, at + 1 + len)?));
            at += 1 + len + 4;
        }
        out.push(bucket);
    }
    Ok(out)
}

/// TXT2's messages, each without its closing 0
fn texts(txt2: &[u8]) -> Result<Vec<Vec<u16>>, FsError> {
    let count = u32_at(txt2, 0)? as usize;
    let offsets = (0..count).map(|i| u32_at(txt2, 4 + i * 4).map(|o| o as usize)).collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::with_capacity(count);
    for (i, &start) in offsets.iter().enumerate() {
        let end = offsets.get(i + 1).copied().unwrap_or(txt2.len());
        let bytes = txt2.get(start..end).ok_or(bad("a message outside its section"))?;
        let mut units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        if units.last() == Some(&0) {
            units.pop();
        }
        out.push(units);
    }
    Ok(out)
}

/// the message under `label`, without its closing 0
pub fn message(m: &[u8], label: &str) -> Result<Option<Vec<u16>>, FsError> {
    let sections = sections(m)?;
    let labels = labels(section(&sections, b"LBL1")?)?;
    let Some(index) = labels.iter().flatten().find(|(name, _)| name == label).map(|&(_, index)| index) else {
        return Ok(None);
    };
    Ok(texts(section(&sections, b"TXT2")?)?.into_iter().nth(index as usize))
}

/// `m` with each (label, message) added as a new message after the
/// others; a label it has already is an error. The other messages, their
/// indices and the other sections are kept as they are.
pub fn add(m: &[u8], added: &[(&str, Vec<u16>)]) -> Result<Vec<u8>, FsError> {
    let old = sections(m)?;
    let lbl1 = section(&old, b"LBL1")?;
    let txt2 = section(&old, b"TXT2")?;
    let mut buckets = labels(lbl1)?;
    let mut messages = texts(txt2)?;
    if buckets.is_empty() {
        return Err(bad("no label buckets"));
    }
    let first = messages.len() as u32;
    for (i, (label, text)) in added.iter().enumerate() {
        if label.is_empty() || label.len() > 255 || !label.is_ascii() {
            return Err(bad("a new label isn't 1 to 255 ASCII bytes"));
        }
        if buckets.iter().flatten().any(|(name, _)| name == label) {
            return Err(bad("a new label is there already"));
        }
        let at = bucket(label, buckets.len() as u32) as usize;
        buckets[at].push((label.to_string(), first + i as u32));
        messages.push(text.clone());
    }
    let count = messages.len() as u32;

    let mut new_lbl1 = (buckets.len() as u32).to_le_bytes().to_vec();
    let mut names = Vec::new();
    let table = 4 + buckets.len() * 8;
    for bucket in &buckets {
        new_lbl1.extend_from_slice(&(bucket.len() as u32).to_le_bytes());
        new_lbl1.extend_from_slice(&((table + names.len()) as u32).to_le_bytes());
        for (name, index) in bucket {
            names.push(name.len() as u8);
            names.extend_from_slice(name.as_bytes());
            names.extend_from_slice(&index.to_le_bytes());
        }
    }
    new_lbl1.extend_from_slice(&names);

    let mut new_txt2 = count.to_le_bytes().to_vec();
    let mut body = Vec::new();
    let start = 4 + messages.len() * 4;
    for text in &messages {
        new_txt2.extend_from_slice(&((start + body.len()) as u32).to_le_bytes());
        for unit in text.iter().chain(std::iter::once(&0)) {
            body.extend_from_slice(&unit.to_le_bytes());
        }
    }
    new_txt2.extend_from_slice(&body);

    let mut out = m[..HEADER].to_vec();
    for &(magic, data) in &old {
        let data = match &magic {
            b"LBL1" => new_lbl1.clone(),
            b"TXT2" => new_txt2.clone(),
            b"ATR1" => {
                // an attribute per message, of `size` bytes: zeros for the new
                let size = u32_at(data, 4)? as usize;
                let mut atr1 = data.to_vec();
                atr1[..4].copy_from_slice(&count.to_le_bytes());
                atr1.truncate(8 + first as usize * size);
                atr1.resize(8 + count as usize * size, 0);
                atr1
            }
            b"NLI1" => data.to_vec(),
            _ => return Err(bad("a section this can't add messages to")),
        };
        out.extend_from_slice(&magic);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&data);
        out.resize(out.len().next_multiple_of(16), 0xAB);
    }
    let size = out.len() as u32;
    out[0x12..0x16].copy_from_slice(&size.to_le_bytes());
    Ok(out)
}

/// how many games' portraits an attribute starts with
const PORTRAITS: usize = 3;

/// `m` with the portraits the game `region` (0 Japan, 1 USA, 2 Europe) shows
/// in every game's place. A file whose messages have none is kept as it is.
pub fn portraits_of(m: &[u8], region: usize) -> Result<Vec<u8>, FsError> {
    let atr1 = section(&sections(m)?, b"ATR1")?.as_ptr_range();
    let (start, end) = (atr1.start as usize - m.as_ptr() as usize, atr1.end as usize - m.as_ptr() as usize);
    let size = u32_at(m, start + 4)? as usize;
    let mut out = m.to_vec();
    if size >= PORTRAITS {
        for attribute in out[start + 8..end].chunks_exact_mut(size) {
            let portrait = attribute[region];
            attribute[..PORTRAITS].fill(portrait);
        }
    }
    Ok(out)
}

/// the game's way to write `text`: UTF-16, with `{漢字|かんじ}` as the
/// kanji with their furigana above, a tag as the Japanese messages have
/// them (0x000E, group 0, type 0, the parameters' size, the kanji's size,
/// the reading's size, the reading), then the kanji
pub fn encode(text: &str) -> Vec<u16> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.extend(rest[..open].encode_utf16());
        let Some(close) = rest[open..].find('}').map(|close| open + close) else { break };
        let inner = &rest[open + 1..close];
        match inner.split_once('|') {
            Some((base, reading)) => {
                let (base, reading): (Vec<u16>, Vec<u16>) = (base.encode_utf16().collect(), reading.encode_utf16().collect());
                let (base_size, reading_size) = (base.len() as u16 * 2, reading.len() as u16 * 2);
                out.extend([0x000E, 0, 0, 4 + reading_size, base_size, reading_size]);
                out.extend(reading);
                out.extend(base);
            }
            None => out.extend(rest[open..=close].encode_utf16()),
        }
        rest = &rest[close + 1..];
    }
    out.extend(rest.encode_utf16());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// an MSBT laid out as the game's (3 buckets, ATR1 of size 0) with
    /// `labels`' messages
    fn file(labels: &[(&str, &str)]) -> Vec<u8> {
        let pairs: Vec<(&str, Vec<u16>)> = labels.iter().map(|&(l, t)| (l, t.encode_utf16().collect())).collect();
        add(&empty(), &pairs).unwrap()
    }

    fn empty() -> Vec<u8> {
        // UTF-16, version 3, 3 sections
        let mut m = b"MsgStdBn".to_vec();
        m.extend_from_slice(&0xFEFFu16.to_le_bytes());
        m.extend_from_slice(&[0, 0, 1, 3, 3, 0]);
        m.resize(HEADER, 0);
        let section = |m: &mut Vec<u8>, magic: &[u8; 4], data: &[u8]| {
            m.extend_from_slice(magic);
            m.extend_from_slice(&(data.len() as u32).to_le_bytes());
            m.extend_from_slice(&[0; 8]);
            m.extend_from_slice(data);
            m.resize(m.len().next_multiple_of(16), 0xAB);
        };
        let mut lbl1 = 3u32.to_le_bytes().to_vec();
        for _ in 0..3 {
            lbl1.extend_from_slice(&0u32.to_le_bytes());
            lbl1.extend_from_slice(&(4u32 + 3 * 8).to_le_bytes());
        }
        section(&mut m, b"LBL1", &lbl1);
        section(&mut m, b"ATR1", &[0; 8]);
        section(&mut m, b"TXT2", &0u32.to_le_bytes());
        let size = m.len() as u32;
        m[0x12..0x16].copy_from_slice(&size.to_le_bytes());
        m
    }

    #[test]
    fn added_messages_read_back_and_the_others_keep_their_place() {
        let m = file(&[("Opt_ctl__015", "Display a green arrow."), ("Opt_ctl__016", "Aim\nassist.")]);
        let added = add(&m, &[("Kiu_hint_fps", "Display the frame rate.".encode_utf16().collect())]).unwrap();
        let text = |m: &[u8], label| message(m, label).unwrap().map(|units| String::from_utf16(&units).unwrap());
        assert_eq!(text(&added, "Opt_ctl__016").as_deref(), Some("Aim\nassist."));
        assert_eq!(text(&added, "Kiu_hint_fps").as_deref(), Some("Display the frame rate."));
        assert_eq!(text(&added, "Opt_ctl__015").as_deref(), Some("Display a green arrow."));
        assert_eq!(u32_at(&added, 0x12).unwrap() as usize, added.len());
        let sections = sections(&added).unwrap();
        assert_eq!(u32_at(section(&sections, b"ATR1").unwrap(), 0).unwrap(), 3);
        // the old messages keep their indices
        let labels = labels(section(&sections, b"LBL1").unwrap()).unwrap();
        let index = |label: &str| labels.iter().flatten().find(|(name, _)| name == label).unwrap().1;
        assert_eq!((index("Opt_ctl__015"), index("Opt_ctl__016"), index("Kiu_hint_fps")), (0, 1, 2));
        assert!(add(&added, &[("Kiu_hint_fps", vec![0x41])]).is_err(), "a label twice");
    }

    #[test]
    fn a_games_portraits_take_every_games_place() {
        let mut m = b"MsgStdBn".to_vec();
        m.extend_from_slice(&[0xFF, 0xFE, 0, 0, 1, 3, 1, 0]);
        m.resize(HEADER, 0);
        m.extend_from_slice(b"ATR1");
        m.extend_from_slice(&18u32.to_le_bytes());
        m.extend_from_slice(&[0; 8]);
        m.extend_from_slice(&[2, 0, 0, 0, 5, 0, 0, 0]);
        let attributes = m.len();
        m.extend_from_slice(&[2, 21, 21, 1, 9, 36, 32, 32, 0, 2]);
        m.resize(m.len().next_multiple_of(16), 0xAB);
        let japanese = portraits_of(&m, 0).unwrap();
        assert_eq!(japanese[attributes..attributes + 10], [2, 2, 2, 1, 9, 36, 36, 36, 0, 2]);
        assert_eq!((&japanese[..attributes], &japanese[attributes + 10..]), (&m[..attributes], &m[attributes + 10..]));
        // the menus' messages have none
        let menus = file(&[("Opt_ctl__015", "Display a green arrow.")]);
        assert_eq!(portraits_of(&menus, 0).unwrap(), menus);
    }

    #[test]
    fn a_label_hashes_into_its_bucket_as_the_game_does() {
        // h = h * 0x492 + byte over "ab": (0x61 * 0x492 + 0x62) % 101
        assert_eq!(bucket("ab", 101), (0x61 * 0x492 + 0x62) % 101);
        assert_eq!(bucket("", 7), 0);
    }

    #[test]
    fn furigana_is_written_as_the_japanese_messages_have_it() {
        // as the game's Air Battle: 0E 00 00 12 06 0E くうちゅうせん 空中戦
        let units = encode("{空中戦|くうちゅうせん}");
        assert_eq!(&units[..6], &[0x0E, 0, 0, 0x12, 0x06, 0x0E]);
        assert_eq!(String::from_utf16(&units[6..]).unwrap(), "くうちゅうせん空中戦");
        assert_eq!(encode("plain {x}"), "plain {x}".encode_utf16().collect::<Vec<_>>());
    }
}
