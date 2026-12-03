//! Azahar's compressed dumps (.zcci, .zcxi, .zcia): the dump in zstd's seekable format behind a 0x20 byte
//! `Z3DS` header and some metadata. games are read thru a memory map, so a compressed one gets unpacked once
//! into a cache folder and is mapped from there; its header, size and date say when the unpacked copy is stale

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::FsError;

pub const MAGIC: [u8; 4] = *b"Z3DS";
const VERSION: u8 = 1;
const HEADER_SIZE: usize = 0x20;

/// the file endings Azahar gives compressed dumps, a .zcci is a compressed .cci and so on
pub const EXTENSIONS: [&str; 3] = ["zcci", "zcxi", "zcia"];

/// the 0x20 bytes at the start of a compressed dump
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// the magic of the dump inside: NCSD for a .cci, NCCH for a .cxi
    pub underlying: [u8; 4],
    pub header_size: u16,
    pub metadata_size: u32,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
}

impl Header {
    /// the header at the start of data, none when data isn't a compressed dump (or one of a version after 1)
    pub fn parse(data: &[u8]) -> Option<Header> {
        let data = data.get(..HEADER_SIZE)?;
        if data[..4] != MAGIC || data[8] != VERSION {
            return None;
        }
        let u16_at = |at: usize| u16::from_le_bytes(data[at..at + 2].try_into().unwrap());
        let u32_at = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        let u64_at = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        Some(Header {
            underlying: data[4..8].try_into().unwrap(),
            header_size: u16_at(0xA),
            metadata_size: u32_at(0xC),
            compressed_size: u64_at(0x10),
            uncompressed_size: u64_at(0x18),
        })
    }

    /// where the zstd frames start
    fn data_offset(&self) -> u64 {
        u64::from(self.header_size) + u64::from(self.metadata_size)
    }

    /// the ending the unpacked dump gets, for whoever looks in the cache folder
    fn extension(&self) -> &'static str {
        match &self.underlying {
            b"NCSD" => "cci",
            b"NCCH" => "cxi",
            _ => "cia",
        }
    }
}

/// the folder a frontend chose for unpacked dumps, see set_unpack_dir
static UNPACK_DIR: OnceLock<PathBuf> = OnceLock::new();

/// keeps unpacked dumps in dir in place of the system's cache folder, for a frontend that keeps everything in one
/// folder of its own (Portable Mode); set once before a game is read, false when one was set already
pub fn set_unpack_dir(dir: PathBuf) -> bool {
    UNPACK_DIR.set(dir).is_ok()
}

/// where unpacked dumps go: the folder set_unpack_dir chose, else `UprisingHack/unpacked` in the system's cache folder,
/// else the temp folder
pub fn unpack_dir() -> PathBuf {
    if let Some(dir) = UNPACK_DIR.get() {
        return dir.clone();
    }
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let cache = if cfg!(test) {
        None
    } else if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library/Caches"))
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|home| home.join(".cache")))
    };
    cache.unwrap_or_else(std::env::temp_dir).join("UprisingHack").join("unpacked")
}

/// the header of the compressed dump at path, none when it isn't one
pub fn header_of(path: &Path) -> Option<Header> {
    let mut bytes = [0; HEADER_SIZE];
    File::open(path).ok()?.read_exact(&mut bytes).ok()?;
    Header::parse(&bytes)
}

/// the file to read the dump at path from: path itself, or for a compressed dump its unpacked copy in unpack_dir,
/// unpacking it first when there is none yet or the dump changed since. for anything that opens the dump by its path
/// w/o RomImage, like 3dsrecomp
pub fn readable(path: &Path) -> Result<PathBuf, FsError> {
    match header_of(path) {
        Some(header) => unpacked(path, &header, &unpack_dir()),
        None => Ok(path.to_owned()),
    }
}

/// the unpacked copy of the compressed dump at path in dir, made when it's missing or stale
fn unpacked(path: &Path, header: &Header, dir: &Path) -> Result<PathBuf, FsError> {
    // one unpack at a time in this process, so a library scan and a recompile don't both write the same copy
    static UNPACKING: Mutex<()> = Mutex::new(());
    let _unpacking = UNPACKING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let metadata = std::fs::metadata(path)?;
    let modified = metadata.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |since| since.as_secs());
    let source = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let stem = path.file_stem().map_or_else(|| "dump".to_owned(), |stem| stem.to_string_lossy().into_owned());
    // the same dump's copies share the prefix, its size and date tell them apart
    let prefix = format!("{stem}-{:016x}-", fnv1a(source.to_string_lossy().as_bytes()));
    let name = format!("{prefix}{:x}-{modified:x}.{}", metadata.len(), header.extension());
    let target = dir.join(&name);
    if std::fs::metadata(&target).is_ok_and(|kept| kept.len() == header.uncompressed_size) {
        return Ok(target);
    }

    std::fs::create_dir_all(dir)?;
    // copies of this dump from b4 it changed
    for entry in std::fs::read_dir(dir)?.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        if file.starts_with(&prefix) && file != name {
            log::info!("removing {file}, its dump changed");
            let _ = std::fs::remove_file(entry.path());
        }
    }

    log::info!("unpacking {} ({} MiB) to {}", path.display(), header.uncompressed_size / (1024 * 1024), target.display());
    let started = std::time::Instant::now();
    // another process may be unpacking it too, each writes its own part and the first rename wins
    let part = dir.join(format!("{name}.{}.part", std::process::id()));
    if let Err(error) = unpack(path, header, &part) {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&part, &target) {
        let _ = std::fs::remove_file(&part);
        // the other process got there first
        if !std::fs::metadata(&target).is_ok_and(|kept| kept.len() == header.uncompressed_size) {
            return Err(error.into());
        }
    }
    log::info!("unpacked {} in {:.1}s", path.display(), started.elapsed().as_secs_f32());
    Ok(target)
}

/// decompresses the zstd frames of the dump at path into a new file at to. the seek table at the end of the seekable
/// format is a skippable frame, which zstd steps over
fn unpack(path: &Path, header: &Header, to: &Path) -> Result<(), FsError> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(header.data_offset()))?;
    let frames: Box<dyn Read> = if header.compressed_size > 0 { Box::new(file.take(header.compressed_size)) } else { Box::new(file) };
    let mut decoder = zstd::stream::read::Decoder::new(frames)?;
    let mut out = BufWriter::with_capacity(1 << 20, File::create(to)?);
    let written = std::io::copy(&mut decoder, &mut out)?;
    out.flush()?;
    if written != header.uncompressed_size {
        return Err(FsError::Compressed(format!("it unpacked to {written} bytes where its header says {}", header.uncompressed_size)));
    }
    Ok(())
}

/// a hash that stays the same from one build to the next, so a new UprisingHack finds the copy the last one made
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

/// a compressed dump of data, the way Azahar writes one: header, no metadata, zstd frames of frame_size bytes each
/// and the seek table as a skippable frame at the end
#[cfg(any(test, feature = "testing"))]
pub fn compress(data: &[u8], underlying: [u8; 4], frame_size: usize) -> Vec<u8> {
    let mut frames = Vec::new();
    let mut table = Vec::new();
    for chunk in data.chunks(frame_size.max(1)) {
        let frame = zstd::bulk::compress(chunk, 3).unwrap();
        table.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        table.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
        frames.extend_from_slice(&frame);
    }
    let count = (table.len() / 8) as u32;
    // the seek table frame: skippable magic, size, entries, then the count, a descriptor byte and the seekable magic
    let mut seek_table = 0x184D_2A5Eu32.to_le_bytes().to_vec();
    seek_table.extend_from_slice(&((table.len() + 9) as u32).to_le_bytes());
    seek_table.extend_from_slice(&table);
    seek_table.extend_from_slice(&count.to_le_bytes());
    seek_table.push(0);
    seek_table.extend_from_slice(&0x8F92_EAB1u32.to_le_bytes());
    frames.extend_from_slice(&seek_table);

    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&underlying);
    out.push(VERSION);
    out.push(0);
    out.extend_from_slice(&(HEADER_SIZE as u16).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(frames.len() as u64).to_le_bytes());
    out.extend_from_slice(&(data.len() as u64).to_le_bytes());
    out.extend_from_slice(&frames);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ncch, write};

    fn dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zakuro-z3ds-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_compressed_dump_unpacks_to_the_dump() {
        let data: Vec<u8> = (0..300_000u32).map(|at| (at * 7 % 251) as u8).collect();
        let path = write("z3ds-unpack", "game.zcci", &compress(&data, *b"NCSD", 0x1_0000));
        let header = header_of(&path).unwrap();
        assert_eq!((&header.underlying, header.uncompressed_size), (b"NCSD", data.len() as u64));
        let dir = dir("unpack");
        let copy = unpacked(&path, &header, &dir).unwrap();
        assert_eq!(copy.extension().unwrap(), "cci");
        assert_eq!(std::fs::read(&copy).unwrap(), data);
        assert_eq!(unpacked(&path, &header, &dir).unwrap(), copy, "unpacked once, then kept");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_changed_dump_replaces_its_copy() {
        let dir = dir("changed");
        let path = write("z3ds-changed", "game.zcxi", &compress(&[1; 1000], *b"NCCH", 256));
        let first = unpacked(&path, &header_of(&path).unwrap(), &dir).unwrap();
        std::fs::write(&path, compress(&[2; 2000], *b"NCCH", 256)).unwrap();
        let second = unpacked(&path, &header_of(&path).unwrap(), &dir).unwrap();
        assert_ne!(first, second);
        assert!(!first.exists(), "the stale copy goes");
        assert_eq!(std::fs::read(&second).unwrap(), vec![2; 2000]);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_short_dump_fails_to_unpack() {
        let dir = dir("short");
        let mut packed = compress(&[3; 1000], *b"NCCH", 256);
        packed[0x18..0x20].copy_from_slice(&2000u64.to_le_bytes());
        let path = write("z3ds-short", "game.zcxi", &packed);
        assert!(unpacked(&path, &header_of(&path).unwrap(), &dir).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no part left behind");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn plain_dumps_and_other_files_are_not_compressed() {
        let path = write("z3ds-plain", "game.cxi", &ncch(0x0004_0000_00AB_CD00, Some(&[1; 8]), &[]));
        assert_eq!(header_of(&path), None);
        assert_eq!(readable(&path).unwrap(), path);
        std::fs::remove_file(path).unwrap();
        let mut newer = compress(&[0; 10], *b"NCCH", 256);
        newer[8] = 2;
        assert_eq!(Header::parse(&newer), None, "a version after 1");
    }

    #[test]
    fn a_compressed_game_loads_like_the_plain_one() {
        let game = ncch(0x0004_0000_00AB_CD00, Some(&[1; 8]), &[("a.bin", b"game")]);
        let path = write("z3ds-load", "game.zcxi", &compress(&game, *b"NCCH", 0x200));
        let title = crate::Title::load(&path).unwrap();
        assert_eq!(title.program_id(), 0x0004_0000_00AB_CD00);
        assert_eq!(title.code().unwrap(), vec![1; 8]);
        assert_eq!(title.image().path(), path, "it keeps the dump's own path, for the update and DLC beside it");
        std::fs::remove_file(path).unwrap();
    }
}
