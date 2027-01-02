//! a game's RomFS w/ a mod laid over it, from the folders Luma3DS and Citra take mods in
//! romfs/ holds files that replace the game's or get added to them,
//! romfs_ext/ holds .ips and .bps patches for the game's files plus .stub files,
//! each removing the file it's named after
//! the game's own file data stays where it is in the ROM, the new tree's metadata goes in front of it and the mod's files after it

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

use crate::romfs::RomFs;
use crate::romfs_build::{self, Dir, File};
use crate::{dialogue, patch, FsError};

/// what a mod changed in the RomFS
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Changes {
    pub replaced: usize,
    pub added: usize,
    pub patched: usize,
    pub removed: usize,
}

impl Changes {
    pub fn any(&self) -> bool {
        self.replaced + self.added + self.patched + self.removed > 0
    }
}

/// where some of the layered image's bytes come from
enum Source {
    /// the ROM image, from this offset
    Image(u64),
    /// a file of the mod's
    Host(PathBuf),
    /// a patched file, kept whole
    Memory(Vec<u8>),
}

/// a stretch of the layered image after the metadata
struct Piece {
    start: u64,
    size: u64,
    source: Source,
}

/// a game's RomFS w/ a mod over it, read like the level 3 image it stands in for
pub struct Layered {
    /// the header and the metadata tables, up to where the file data starts
    meta: Vec<u8>,
    /// the file data, in order
    pieces: Vec<Piece>,
    size: u64,
    pub changes: Changes,
}

impl std::fmt::Debug for Layered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Layered").field("size", &self.size).field("changes", &self.changes).finish()
    }
}

/// An in-memory edit to stock files, below any changes made by Mods.
pub struct StockEdit<'a> {
    pub paths: &'a [&'a str],
    /// (the path, its stock bytes, a reader of other stock files by path)
    pub apply: fn(&str, &[u8], &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<u8>, FsError>,
}

/// What stands in for files of the game's before the mods do. These count as
/// the game's own.
#[derive(Default, Clone, Copy)]
pub struct Own<'a> {
    pub language: Option<&'a Language<'a>>,
    pub voices: Option<&'a Voices<'a>>,
    /// goes over both
    pub edit: Option<&'a StockEdit<'a>>,
}

/// Another cartridge's voices, whatever language the text is in.
#[derive(Debug, Clone, Copy)]
pub struct Voices<'a> {
    /// the host folder with them, laid out as the game's folder is. A folder
    /// in it named after an archive, as a `Language`'s, has only what they
    /// change in it.
    pub dir: &'a Path,
    /// the game's folder they stand in for (`us`)
    pub over: &'a str,
}

/// Another cartridge's language, standing in for the folder the game reads its
/// text from. Its files count as the game's own: a `StockEdit` still edits
/// them and Mods go over them.
#[derive(Debug, Clone, Copy)]
pub struct Language<'a> {
    /// the host folder with the language's files, laid out as its folder in the
    /// other RomFS. A folder in it named after an archive (`0.arc`, or a stage
    /// without its `.zrc`) has only messages, put into the game's own.
    pub dir: &'a Path,
    /// what that folder was called there (`eu_de`), the locale a `StockEdit` is given
    pub locale: &'a str,
    /// the game's folder they stand in for (`us`)
    pub over: &'a str,
    /// a localized folder of the game's (`us_fr`): only the files it has are taken,
    /// since the rest of `over` belongs to this cartridge's code. The stages are
    /// too, which no localized folder has: each holds every language's dialogue.
    pub like: &'a str,
}

/// the folder of a language's stages
const STAGES: &str = "stage";

impl Layered {
    /// romfs, a RomFS in image, w/ the mod in dir over it, None when the mod changes nothing in it
    pub fn new(romfs: &RomFs, image: &[u8], dir: &Path) -> Result<Option<Layered>, FsError> {
        Layered::stack(romfs, image, &[dir])
    }

    /// romfs w/ the mods in dirs over it, the lowest first: a higher mod's file wins,
    /// then every mod's patches go on top lowest first, and a stub takes a file from the mods under it
    pub fn stack(romfs: &RomFs, image: &[u8], dirs: &[&Path]) -> Result<Option<Layered>, FsError> {
        Self::stack_over(romfs, image, dirs, &Own::default())
    }

    /// `stack` w/ a language and voices under the mods, and an edit of the files no mod changed
    pub fn stack_over(romfs: &RomFs, image: &[u8], dirs: &[&Path], own: &Own<'_>) -> Result<Option<Layered>, FsError> {
        let Own { language, voices, edit } = *own;
        let mut tree = Tree::read(romfs)?;
        let content = tree.content();
        let mut changes = Changes::default();
        let mut parts = Parts::new();
        if let Some(language) = language {
            tree.lay_language(language, content, &mut parts, &mut changes)?;
        }
        if let Some(voices) = voices {
            match tree.find_dir(content, voices.over) {
                Some(over) => tree.stand_in(voices.dir, over, None, false, &mut parts, &mut changes)?,
                None => log::warn!("the game has no {} folder, playing with its own voices", voices.over),
            }
        }
        tree.put_in(parts, (romfs, image), &mut changes);
        for (rank, dir) in dirs.iter().enumerate() {
            let files = dir.join("romfs");
            if files.is_dir() {
                tree.lay(&files, content, rank, &mut changes)?;
            }
        }
        for (rank, dir) in dirs.iter().enumerate() {
            let patches = dir.join("romfs_ext");
            if patches.is_dir() {
                tree.patch(&patches, content, rank, (romfs, image), &mut changes)?;
            }
        }
        if let Some(edit) = edit {
            for &path in edit.paths {
                let Some((dir, name)) = path.rsplit_once('/') else { continue };
                let at = dir.split('/').try_fold(content, |at, name| tree.find_dir(at, name));
                let Some(leaf) = at.and_then(|at| tree.find_file(at, name)) else { continue };
                if tree.leaves[leaf].changed() { continue; }
                // a language's file is edited as the locale it is, not the folder it stands in
                let translated = language.filter(|_| tree.leaves[leaf].language);
                let named = translated.and_then(|language| Some(format!("{}/{}", language.locale, path.strip_prefix(language.over)?.strip_prefix('/')?)));
                let stock = |other: &str| -> Option<Vec<u8>> {
                    let here = translated.and_then(|language| Some(format!("{}/{}", language.over, other.strip_prefix(language.locale)?.strip_prefix('/')?)));
                    let (dir, name) = here.as_deref().unwrap_or(other).rsplit_once('/')?;
                    let at = dir.split('/').try_fold(content, |at, name| tree.find_dir(at, name))?;
                    let leaf = tree.find_file(at, name)?;
                    if tree.leaves[leaf].changed() { return None; }
                    tree.data(leaf, (romfs, image)).ok()
                };
                let edited = tree.data(leaf, (romfs, image)).and_then(|data| (edit.apply)(named.as_deref().unwrap_or(path), &data, &stock));
                match edited {
                    Ok(bytes) => {
                        tree.leaves[leaf].size = bytes.len() as u64;
                        tree.leaves[leaf].modded = Some(Source::Memory(bytes));
                        tree.leaves[leaf].own = false;
                        changes.patched += 1;
                    }
                    Err(error) => log::warn!("stock RomFS edit of {path}: {error}"),
                }
            }
        }
        if !changes.any() {
            return Ok(None);
        }
        Ok(Some(tree.layout(romfs, changes)))
    }

    /// how many bytes the layered image has
    pub fn len(&self) -> u64 {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    /// reads the layered image from offset into out (image is the ROM's bytes), returns how many bytes there were to read
    /// `ahead` is told where in the image each part of it is, b4 it's copied
    pub fn read(&self, image: &[u8], offset: u64, out: &mut [u8], ahead: impl Fn(usize, usize)) -> usize {
        if offset >= self.size {
            return 0;
        }
        let count = (out.len() as u64).min(self.size - offset) as usize;
        let out = &mut out[..count];
        // what no piece covers is padding
        out.fill(0);
        let end = offset + count as u64;

        let meta_end = self.meta.len() as u64;
        if offset < meta_end {
            let to = meta_end.min(end);
            out[..(to - offset) as usize].copy_from_slice(&self.meta[offset as usize..to as usize]);
        }

        let first = self.pieces.partition_point(|piece| piece.start + piece.size <= offset);
        for piece in self.pieces[first..].iter().take_while(|piece| piece.start < end) {
            let from = piece.start.max(offset);
            let to = (piece.start + piece.size).min(end);
            if from >= to {
                continue;
            }
            let dest = &mut out[(from - offset) as usize..(to - offset) as usize];
            let within = from - piece.start;
            match &piece.source {
                Source::Image(at) => {
                    let start = (at + within) as usize;
                    ahead(start, dest.len());
                    if let Some(bytes) = image.get(start..start + dest.len()) {
                        dest.copy_from_slice(bytes);
                    }
                }
                Source::Memory(data) => dest.copy_from_slice(&data[within as usize..within as usize + dest.len()]),
                Source::Host(path) => read_host(path, within, dest),
            }
        }
        count
    }

    /// the files the mod put in (replacing, patching or adding them) whose paths wanted takes, w/ their bytes
    /// a path goes from where the mod's paths start, / separated
    pub fn modded_files(&self, wanted: impl Fn(&str) -> bool) -> Vec<(String, Vec<u8>)> {
        let mut files = Vec::new();
        let Ok(romfs) = RomFs::parse_level3(&self.meta, 0) else { return files };
        let Ok(root) = romfs.root() else { return files };
        let mut pending = vec![(String::new(), root)];
        while let Some((path, dir)) = pending.pop() {
            for (_, file) in romfs.files(&dir) {
                let path = join(&path, &file.name);
                if !wanted(&path) {
                    continue;
                }
                if let Some(bytes) = self.modded(romfs.file_data_offset(&file), file.data_size) {
                    files.push((path, bytes));
                }
            }
            for (_, child) in romfs.subdirs(&dir) {
                pending.push((join(&path, &child.name), child));
            }
        }
        files
    }

    /// the size bytes at start in the image, when they're a file the mod put there
    fn modded(&self, start: u64, size: u64) -> Option<Vec<u8>> {
        let piece = self.pieces.iter().find(|piece| piece.start == start && piece.size == size)?;
        let mut bytes = vec![0; size as usize];
        match &piece.source {
            Source::Image(_) => return None,
            Source::Memory(data) => bytes.copy_from_slice(data),
            Source::Host(path) => read_host(path, 0, &mut bytes),
        }
        Some(bytes)
    }
}

/// a file of the tree being put together
struct Leaf {
    name: String,
    size: u64,
    /// where its data is from the start of the game's file data, while it's the game's
    game: Option<u64>,
    /// what the mod puts in its place
    modded: Option<Source>,
    /// the rank of the mod whose romfs/ put it there, the highest when several did
    laid_by: Option<usize>,
    /// what's in its place is a language's or the voices', which counts as the game's own
    own: bool,
    /// a language's is in it
    language: bool,
}

/// the folders of files that go into archives of the game's, by the archive's leaf
type Parts = std::collections::BTreeMap<usize, Vec<PathBuf>>;

impl Leaf {
    /// whether a mod or an edit changed it
    fn changed(&self) -> bool {
        self.modded.is_some() && !self.own
    }
}

/// the game's tree, with the mod's changes made to it
struct Tree {
    dirs: Vec<Dir>,
    leaves: Vec<Leaf>,
    /// where the game's file data ends
    game_data: u64,
}

impl Tree {
    fn read(romfs: &RomFs) -> Result<Tree, FsError> {
        let root = romfs.root()?;
        let mut tree = Tree { dirs: vec![dir(root.name.clone(), 0)], leaves: Vec::new(), game_data: 0 };
        let mut pending = vec![(root, 0)];
        while let Some((entry, index)) = pending.pop() {
            for (_, file) in romfs.files(&entry) {
                tree.game_data = tree.game_data.max(file.data_offset + file.data_size);
                tree.leaves.push(Leaf { name: file.name, size: file.data_size, game: Some(file.data_offset), modded: None, laid_by: None, own: false, language: false });
                tree.dirs[index].files.push(tree.leaves.len() - 1);
            }
            for (_, child) in romfs.subdirs(&entry) {
                tree.dirs.push(dir(child.name.clone(), index));
                let child_index = tree.dirs.len() - 1;
                tree.dirs[index].children.push(child_index);
                pending.push((child, child_index));
            }
        }
        Ok(tree)
    }

    /// the dir a mod's paths start from, the root or the nameless one under it some images keep everything in
    fn content(&self) -> usize {
        match self.dirs[0].children.as_slice() {
            &[only] if self.dirs[0].files.is_empty() && self.dirs[only].name.is_empty() => only,
            _ => 0,
        }
    }

    /// the dir named name in parent, names get matched exactly first then ignoring case, mods made on Windows can have them either way
    fn find_dir(&self, parent: usize, name: &str) -> Option<usize> {
        let children = &self.dirs[parent].children;
        let by = |same: &dyn Fn(&str) -> bool| children.iter().copied().find(|&child| same(&self.dirs[child].name));
        by(&|other| other == name).or_else(|| by(&|other| other.eq_ignore_ascii_case(name)))
    }

    /// the file named name in parent, as a leaf
    fn find_file(&self, parent: usize, name: &str) -> Option<usize> {
        let files = &self.dirs[parent].files;
        let by = |same: &dyn Fn(&str) -> bool| files.iter().copied().find(|&leaf| same(&self.leaves[leaf].name));
        by(&|other| other == name).or_else(|| by(&|other| other.eq_ignore_ascii_case(name)))
    }

    /// a language's files in place of those the game has in both folders, and its stages
    fn lay_language(&mut self, language: &Language<'_>, content: usize, parts: &mut Parts, changes: &mut Changes) -> Result<(), FsError> {
        let (Some(over), Some(like)) = (self.find_dir(content, language.over), self.find_dir(content, language.like)) else {
            log::warn!("the game has no {} and {} folders, playing without the {} language", language.over, language.like, language.locale);
            return Ok(());
        };
        self.stand_in(language.dir, over, Some(like), true, parts, changes)?;
        let stages = language.dir.join(STAGES);
        match self.find_dir(over, STAGES).filter(|_| stages.is_dir()) {
            Some(over) => self.stand_in(&stages, over, None, true, parts, changes),
            None => Ok(()),
        }
    }

    /// the files in host in place of those the game has in the directory over,
    /// and in like too when there's one. A folder for an archive of the game's
    /// joins the parts of that archive.
    fn stand_in(&mut self, host: &Path, over: usize, like: Option<usize>, language: bool, parts: &mut Parts, changes: &mut Changes) -> Result<(), FsError> {
        let mut pending = vec![(host.to_path_buf(), over, like)];
        while let Some((host, over, like)) = pending.pop() {
            for (path, name) in entries(&host)? {
                let within = |dir: usize| self.find_file(dir, &name).or_else(|| self.find_file(dir, &format!("{name}.zrc")).filter(|_| path.is_dir()));
                if let Some(leaf) = within(over).filter(|_| like.is_none_or(|like| within(like).is_some())) {
                    self.leaves[leaf].language |= language;
                    if path.is_dir() {
                        parts.entry(leaf).or_default().push(path);
                    } else {
                        self.replace(leaf, std::fs::metadata(&path)?.len(), Source::Host(path), changes);
                    }
                } else if let Some(over) = self.find_dir(over, &name).filter(|_| path.is_dir()) {
                    match like.map(|like| self.find_dir(like, &name)) {
                        None => pending.push((path, over, None)),
                        Some(Some(like)) => pending.push((path, over, Some(like))),
                        Some(None) => {}
                    }
                }
            }
        }
        Ok(())
    }

    /// puts the parts into their archives. A stage is decompressed and
    /// compressed again, so they're shared out among threads.
    fn put_in(&mut self, parts: Parts, game: (&RomFs, &[u8]), changes: &mut Changes) {
        let parts: Vec<_> = parts.into_iter().collect();
        let one = |leaf: usize, folders: &[PathBuf]| -> Result<Vec<u8>, FsError> {
            let mut files = Vec::new();
            for folder in folders {
                for (path, name) in entries(folder)? {
                    files.push((name, std::fs::read(path)?));
                }
            }
            dialogue::with_files(&self.data(leaf, game)?, &files)
        };
        let (next, done) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
        let threads = std::thread::available_parallelism().map_or(1, |threads| threads.get().div_ceil(2)).min(parts.len());
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    while let Some((leaf, folders)) = parts.get(next.fetch_add(1, Relaxed)) {
                        let archive = one(*leaf, folders);
                        done.lock().unwrap().push((*leaf, archive));
                    }
                });
            }
        });
        for (leaf, archive) in done.into_inner().unwrap() {
            match archive {
                Ok(archive) => self.replace(leaf, archive.len() as u64, Source::Memory(archive), changes),
                Err(error) => log::warn!("{} stays as it is: {error}", self.leaves[leaf].name),
            }
        }
    }

    /// puts what counts as the game's own in a file's place
    fn replace(&mut self, leaf: usize, size: u64, source: Source, changes: &mut Changes) {
        self.leaves[leaf].size = size;
        self.leaves[leaf].modded = Some(source);
        self.leaves[leaf].own = true;
        changes.replaced += 1;
    }

    /// the files in host of the mod ranked rank, over the directory at
    fn lay(&mut self, host: &Path, at: usize, rank: usize, changes: &mut Changes) -> Result<(), FsError> {
        for (path, name) in entries(host)? {
            if path.is_dir() {
                let child = match self.find_dir(at, &name) {
                    Some(child) => child,
                    None => {
                        let child = self.dirs.len();
                        self.dirs.push(dir(name, at));
                        self.dirs[at].children.push(child);
                        child
                    }
                };
                self.lay(&path, child, rank, changes)?;
                continue;
            }
            let size = std::fs::metadata(&path)?.len();
            match self.find_file(at, &name) {
                Some(leaf) => {
                    self.leaves[leaf].size = size;
                    self.leaves[leaf].modded = Some(Source::Host(path));
                    self.leaves[leaf].laid_by = Some(rank);
                    self.leaves[leaf].own = false;
                    changes.replaced += 1;
                }
                None => {
                    let leaf = self.leaves.len();
                    self.leaves.push(Leaf { name, size, game: None, modded: Some(Source::Host(path)), laid_by: Some(rank), own: false, language: false });
                    self.dirs[at].files.push(leaf);
                    changes.added += 1;
                }
            }
        }
        Ok(())
    }

    /// the patches and stubs in host of the mod ranked rank, for the files of the dir at
    fn patch(&mut self, host: &Path, at: usize, rank: usize, game: (&RomFs, &[u8]), changes: &mut Changes) -> Result<(), FsError> {
        for (path, name) in entries(host)? {
            if path.is_dir() {
                match self.find_dir(at, &name) {
                    Some(child) => self.patch(&path, child, rank, game, changes)?,
                    None => log::warn!("mods: {} is for a directory the game doesn't have", path.display()),
                }
                continue;
            }
            let Some((target, kind)) = name.rsplit_once('.') else {
                log::warn!("mods: {} is not a patch or a stub", path.display());
                continue;
            };
            let kind = kind.to_ascii_lowercase();
            if !["stub", "ips", "bps"].contains(&kind.as_str()) {
                log::warn!("mods: {} is not a patch or a stub", path.display());
                continue;
            }
            let Some(leaf) = self.find_file(at, target) else {
                log::warn!("mods: {} is for a file the game doesn't have", path.display());
                continue;
            };
            if kind == "stub" {
                // a higher mod put the file back
                if self.leaves[leaf].laid_by.is_some_and(|by| by > rank) {
                    continue;
                }
                self.dirs[at].files.retain(|&other| other != leaf);
                changes.removed += 1;
                continue;
            }
            let patch = std::fs::read(&path)?;
            let data = self.data(leaf, game)?;
            let patched = if kind == "ips" { patch::ips(&patch, &data) } else { patch::bps(&patch, &data) };
            match patched {
                Ok(patched) => {
                    self.leaves[leaf].size = patched.len() as u64;
                    self.leaves[leaf].modded = Some(Source::Memory(patched));
                    self.leaves[leaf].own = false;
                    changes.patched += 1;
                }
                Err(error) => log::warn!("mods: {}: {error}", path.display()),
            }
        }
        Ok(())
    }

    /// a leaf's bytes as they are now, a patch goes over what romfs/ put there when it put something
    fn data(&self, leaf: usize, (romfs, image): (&RomFs, &[u8])) -> Result<Vec<u8>, FsError> {
        let leaf = &self.leaves[leaf];
        match (&leaf.modded, leaf.game) {
            (Some(Source::Host(path)), _) => Ok(std::fs::read(path)?),
            (Some(Source::Memory(data)), _) => Ok(data.clone()),
            (_, Some(at)) => {
                let start = (romfs.base + romfs.header.file_data_offset as u64 + at) as usize;
                let bytes = image.get(start..start + leaf.size as usize);
                Ok(bytes.ok_or(FsError::BadRomFs("a file runs past the end of the image"))?.to_vec())
            }
            _ => Ok(Vec::new()),
        }
    }

    /// the image, the game's file data keeping its offsets and the mod's
    /// coming after it
    fn layout(mut self, romfs: &RomFs, changes: Changes) -> Layered {
        let mut end = self.game_data.next_multiple_of(16);
        let mut files = Vec::new();
        let mut modded = Vec::new();
        for index in 0..self.dirs.len() {
            for leaf in std::mem::take(&mut self.dirs[index].files) {
                let leaf = &mut self.leaves[leaf];
                let data_offset = match leaf.modded.take() {
                    Some(source) => {
                        let at = end;
                        end = (end + leaf.size).next_multiple_of(16);
                        modded.push(Piece { start: at, size: leaf.size, source });
                        at
                    }
                    None => leaf.game.unwrap_or(0),
                };
                self.dirs[index].files.push(files.len());
                files.push(File { name: std::mem::take(&mut leaf.name), parent: index, data_offset, data_size: leaf.size, offset: 0 });
            }
        }

        let meta = romfs_build::metadata(&mut self.dirs, &mut files);
        let base = meta.len() as u64;
        let game = Piece { start: base, size: self.game_data, source: Source::Image(romfs.base + romfs.header.file_data_offset as u64) };
        let mut pieces = vec![game];
        pieces.extend(modded.into_iter().map(|piece| Piece { start: base + piece.start, ..piece }));
        Layered { meta, pieces, size: base + end, changes }
    }
}

fn dir(name: String, parent: usize) -> Dir {
    Dir { name, parent, children: Vec::new(), files: Vec::new(), offset: 0 }
}

/// the path of name in the dir at path, paths skip the nameless dirs (the root and the one some images keep everything in)
fn join(path: &str, name: &str) -> String {
    if path.is_empty() || name.is_empty() {
        format!("{path}{name}")
    } else {
        format!("{path}/{name}")
    }
}

/// a host dir's entries and their names, sorted by name so a mod lays out the same way every time
fn entries(host: &Path) -> Result<Vec<(PathBuf, String)>, FsError> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(host)? {
        let path = entry?.path();
        match path.file_name().and_then(|name| name.to_str()) {
            Some(name) => entries.push((path.clone(), name.to_owned())),
            None => log::warn!("mods: {} has a name a RomFS can't hold", path.display()),
        }
    }
    entries.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(entries)
}

/// reads a mod's file from at into out, as much of it as there is
fn read_host(path: &Path, at: u64, out: &mut [u8]) {
    use std::io::{Read, Seek, SeekFrom};
    let _span = zakuro_common::slow_frames::span(zakuro_common::slow_frames::Kind::File, out.len() as u32, 0);
    let Ok(mut file) = std::fs::File::open(path) else {
        log::warn!("mods: {} can't be read", path.display());
        return;
    };
    if file.seek(SeekFrom::Start(at)).is_err() {
        return;
    }
    let mut filled = 0;
    while filled < out.len() {
        match file.read(&mut out[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(read) => filled += read,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romfs_build::BuildFile;

    /// a folder for one test's mod, empty
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zakuro-mods-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, path: &str, data: &[u8]) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    /// a game's RomFS, its files at the root as games have them
    fn game(files: &[(&str, &[u8])]) -> Vec<u8> {
        let files: Vec<BuildFile> = files.iter().map(|(path, data)| BuildFile { path: (*path).into(), data: data.to_vec() }).collect();
        romfs_build::assemble(&files, false)
    }

    /// the whole layered image, read the way a game reads it
    fn whole(layered: &Layered, image: &[u8]) -> Vec<u8> {
        let mut out = vec![0xAA; layered.len() as usize];
        assert_eq!(layered.read(image, 0, &mut out, |_, _| ()), out.len());
        out
    }

    fn file(image: &[u8], path: &str) -> Option<Vec<u8>> {
        let romfs = RomFs::parse_level3(image, 0).unwrap();
        let entry = romfs.lookup(path).ok()?;
        let start = romfs.file_data_offset(&entry) as usize;
        Some(image[start..start + entry.data_size as usize].to_vec())
    }

    /// a language replaces what the game localizes and nothing else, is
    /// edited as its own locale, and gives way to mods
    #[test]
    fn a_language_stands_in_for_the_games_own_under_the_mods() {
        use crate::testing::{resident, words};
        let stage = |words: &[u8]| crate::testing::stage(&[("msg_00.bin", words), ("sec_00.bin", b"layout")]);
        let shared = |text: &[u8]| resident(&[("02.snd", b"voices"), ("03.bin", &words(text))]);
        let image = game(&[
            ("us/stage/a0100.zrc", &stage(b"english")), ("us/stage/a2700.zrc", &stage(b"english credits")), ("us/stage/a0101.zrc", b"silent"),
            ("us/00.arc", &shared(b"messages")), ("us/1.arc", &shared(b"no messages")), ("us_fr/00.arc", &shared(b"messages in french")),
            ("us/0.arc", b"english"), ("us/menu/190.zrc", b"controls"), ("us/menu/500.zrc", b"for this code"), ("us/voice/a.bcstm", b"voice"),
            ("us_fr/0.arc", b"french"), ("us_fr/menu/190.zrc", b"french controls"),
        ]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let pack = folder("language");
        for (path, data) in [("0.arc", "german"), ("menu/190.zrc", "german controls"), ("menu/500.zrc", "for the other"), ("new.arc", "new")] {
            put(&pack, path, data.as_bytes());
        }
        put(&pack, "stage/a0100.zrc", &stage(b"german"));
        put(&pack, "stage/a2700/msg_00.bin", &words(b"german credits"));
        put(&pack, "stage/a9999/msg_00.bin", &words(b"a stage the game lacks"));
        put(&pack, "00.arc/03.bin", &words(b"german messages"));
        put(&pack, "1.arc/03.bin", &words(b"for an archive the game doesn't localize"));
        let language = Language { dir: &pack, locale: "eu_de", over: "us", like: "us_fr" };
        // each edit writes down the path it got, and what it reads of the messages by its own locale
        let edit = StockEdit {
            paths: &["us/menu/190.zrc", "us_fr/menu/190.zrc"],
            apply: |path, data, stock| {
                let messages = stock(&format!("{}/0.arc", path.split('/').next().unwrap())).unwrap_or_default();
                Ok([path.as_bytes(), b"|", data, b"|", &messages].concat())
            },
        };
        let apply = |dirs: &[&Path]| whole(&Layered::stack_over(&romfs, &image, dirs, &Own { language: Some(&language), edit: Some(&edit), voices: None }).unwrap().unwrap(), &image);
        let read = |image: &[u8], path: &str| file(image, path).map(|bytes| String::from_utf8(bytes).unwrap());

        let laid = apply(&[]);
        assert_eq!(read(&laid, "us/0.arc").as_deref(), Some("german"));
        assert_eq!(read(&laid, "us/menu/190.zrc").as_deref(), Some("eu_de/menu/190.zrc|german controls|german"));
        assert_eq!(read(&laid, "us_fr/menu/190.zrc").as_deref(), Some("us_fr/menu/190.zrc|french controls|french"));
        assert_eq!(read(&laid, "us/menu/500.zrc").as_deref(), Some("for this code"));
        assert_eq!(read(&laid, "us/voice/a.bcstm").as_deref(), Some("voice"));
        assert_eq!(read(&laid, "us/new.arc"), None);
        assert_eq!(file(&laid, "us/stage/a0100.zrc"), Some(stage(b"german")));
        assert_eq!(file(&laid, "us/stage/a2700.zrc"), Some(stage(b"german credits")));
        assert_eq!(read(&laid, "us/stage/a0101.zrc").as_deref(), Some("silent"));
        assert_eq!(file(&laid, "us/00.arc"), Some(shared(b"german messages")));
        assert_eq!(file(&laid, "us/1.arc"), Some(shared(b"no messages")));

        let mods = folder("over-language");
        put(&mods, "romfs/us/0.arc", b"modded");
        let laid = apply(&[&mods]);
        assert_eq!(read(&laid, "us/0.arc").as_deref(), Some("modded"));
        assert_eq!(read(&laid, "us/menu/190.zrc").as_deref(), Some("eu_de/menu/190.zrc|german controls|"));
        std::fs::remove_dir_all(mods).unwrap();
        std::fs::remove_dir_all(pack).unwrap();
    }

    /// voices go with any language: an archive with both gets both, and is
    /// still edited in the language of its text
    #[test]
    fn voices_and_a_language_stand_in_apart_and_together() {
        use crate::testing::{loud_stage, resident, sound, words};
        let stage = |text: &[u8], voices: &[u8]| loud_stage(&[("msg_00.bin", text), ("sec_00.bin", b"layout")], voices);
        let shared = |text: &[u8], voices: &[u8]| resident(&[("02.snd", &sound(voices)), ("03.bin", &words(text))]);
        let image = game(&[
            ("us/0.arc", &shared(b"english", b"english")), ("us_fr/0.arc", &shared(b"french", b"english")),
            ("us/stage/a0300.zrc", &stage(b"english", b"english")), ("us/stage/a0400.zrc", &stage(b"english", b"english")),
            ("us/voice/stream/A.bcstm", b"english"), ("us/voice/stream/ONLY.bcstm", b"english"), ("us/demo/003.zrc", b"english"),
        ]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let (pack, voices) = (folder("text"), folder("voices"));
        put(&pack, "0.arc/03.bin", &words(b"japanese"));
        put(&pack, "stage/a0300/msg_00.bin", &words(b"japanese"));
        put(&pack, "stage/a0400.zrc", &stage(b"japanese", b"english"));
        // its own voices, which only `Voices` puts in
        put(&pack, "voices/voice/stream/A.bcstm", b"japanese");
        put(&voices, "0.arc/02.snd", &sound(b"japanese"));
        put(&voices, "stage/a0300/sound.snd", &sound(b"japanese"));
        put(&voices, "stage/a0400/sound.snd", &sound(b"japanese"));
        put(&voices, "voice/stream/A.bcstm", b"japanese");
        put(&voices, "voice/stream/NEW.bcstm", b"japanese");
        put(&voices, "demo/003.zrc", b"japanese");
        let language = Language { dir: &pack, locale: "jp", over: "us", like: "us_fr" };
        let spoken = Voices { dir: &voices, over: "us" };
        let edit = StockEdit { paths: &["us/0.arc"], apply: |path, data, _| Ok([path.as_bytes(), b"|", data].concat()) };
        for (text, aloud) in [("english", "english"), ("english", "japanese"), ("japanese", "english"), ("japanese", "japanese")] {
            let own = Own { language: (text == "japanese").then_some(&language), voices: (aloud == "japanese").then_some(&spoken), edit: Some(&edit) };
            let laid = whole(&Layered::stack_over(&romfs, &image, &[], &own).unwrap().unwrap(), &image);
            let (words, sounds) = (text.as_bytes(), aloud.as_bytes());
            let locale = if text == "japanese" { "jp" } else { "us" };
            assert_eq!(file(&laid, "us/0.arc").unwrap(), [format!("{locale}/0.arc|").as_bytes(), &shared(words, sounds)].concat(), "{text}, {aloud}");
            for each in ["us/stage/a0300.zrc", "us/stage/a0400.zrc"] {
                assert_eq!(file(&laid, each).unwrap(), stage(words, sounds), "{each}: {text}, {aloud}");
            }
            for each in ["us/voice/stream/A.bcstm", "us/demo/003.zrc"] {
                assert_eq!(file(&laid, each).unwrap(), sounds, "{each}: {text}, {aloud}");
            }
            assert_eq!(file(&laid, "us/voice/stream/ONLY.bcstm").unwrap(), b"english");
            assert_eq!(file(&laid, "us/voice/stream/NEW.bcstm"), None);
        }
        // and a mod goes over them
        let mods = folder("over-voices");
        put(&mods, "romfs/us/voice/stream/A.bcstm", b"modded");
        let own = Own { voices: Some(&spoken), ..Own::default() };
        let laid = whole(&Layered::stack_over(&romfs, &image, &[&mods], &own).unwrap().unwrap(), &image);
        assert_eq!(file(&laid, "us/voice/stream/A.bcstm").unwrap(), b"modded");
        for dir in [mods, pack, voices] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_stock_edit_works_without_mods_and_respects_mod_replacements_and_stubs() {
        let path = "us/menu/190.zrc";
        let image = game(&[(path, b"stock")]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let edit = StockEdit { paths: &[path], apply: |_, data, _| Ok([data, b" with Show FPS"].concat()) };
        let apply = |dirs| Layered::stack_over(&romfs, &image, dirs, &Own { edit: Some(&edit), ..Own::default() }).unwrap().unwrap();
        assert_eq!(file(&whole(&apply(&[]), &image), path).as_deref(), Some(b"stock with Show FPS".as_slice()));

        let mods = folder("stock-edit");
        let dirs: [&Path; 1] = [&mods];
        put(&mods, "romfs/us/menu/190.zrc", b"modded");
        assert_eq!(file(&whole(&apply(&dirs), &image), path).as_deref(), Some(b"modded".as_slice()));
        put(&mods, "romfs_ext/us/menu/190.zrc.stub", b"");
        assert_eq!(file(&whole(&apply(&dirs), &image), path), None);
        std::fs::remove_dir_all(mods).unwrap();
    }

    #[test]
    fn a_mod_replaces_adds_patches_and_removes_files() {
        let image = game(&[
            ("Data/model.bin", b"old model"),
            ("Data/text.bin", b"hello"),
            ("Data/unused.bin", b"gone soon"),
            ("Sound/bgm.bin", b"music"),
            ("top.bin", b"top"),
        ]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let mods = folder("all");
        put(&mods, "romfs/Data/model.bin", b"a new, bigger model");
        put(&mods, "romfs/Data/extra.bin", b"extra");
        put(&mods, "romfs/New/inside.bin", b"inside");
        let mut ips = b"PATCH".to_vec();
        ips.extend_from_slice(&[0, 0, 0, 0, 1, b'J']);
        ips.extend_from_slice(b"EOF");
        put(&mods, "romfs_ext/Data/text.bin.ips", &ips);
        put(&mods, "romfs_ext/Data/unused.bin.stub", b"");

        let layered = Layered::new(&romfs, &image, &mods).unwrap().expect("the mod changes the RomFS");
        assert_eq!(layered.changes, Changes { replaced: 1, added: 2, patched: 1, removed: 1 });
        let layered_image = whole(&layered, &image);
        assert_eq!(file(&layered_image, "Data/model.bin").unwrap(), b"a new, bigger model");
        assert_eq!(file(&layered_image, "Data/extra.bin").unwrap(), b"extra");
        assert_eq!(file(&layered_image, "New/inside.bin").unwrap(), b"inside");
        assert_eq!(file(&layered_image, "Data/text.bin").unwrap(), b"Jello");
        assert_eq!(file(&layered_image, "Data/unused.bin"), None);
        assert_eq!(file(&layered_image, "Sound/bgm.bin").unwrap(), b"music");
        assert_eq!(file(&layered_image, "top.bin").unwrap(), b"top");
        std::fs::remove_dir_all(mods).unwrap();
    }

    /// an IPS writing byte at offset
    fn ips(offset: u8, byte: u8) -> Vec<u8> {
        let mut ips = b"PATCH".to_vec();
        ips.extend_from_slice(&[0, 0, offset, 0, 1, byte]);
        ips.extend_from_slice(b"EOF");
        ips
    }

    /// the higher mod's file wins, every mod's patches go on top of it lowest first, and a higher mod gives back what a lower one's stub took
    #[test]
    fn mods_stack_in_their_load_order() {
        let image = game(&[("x.bin", b"xxx"), ("y.bin", b"yyy"), ("w.bin", b"www"), ("z.bin", b"zzz")]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let (lower, higher) = (folder("stack-lower"), folder("stack-higher"));
        put(&lower, "romfs/x.bin", b"aaa");
        put(&lower, "romfs_ext/x.bin.ips", &ips(0, b'J'));
        put(&lower, "romfs_ext/y.bin.ips", &ips(0, b'L'));
        put(&lower, "romfs_ext/w.bin.stub", b"");
        put(&higher, "romfs/x.bin", b"bbb");
        put(&higher, "romfs/w.bin", b"back");
        put(&higher, "romfs_ext/y.bin.ips", &ips(1, b'H'));
        put(&higher, "romfs_ext/z.bin.stub", b"");

        let layered = Layered::stack(&romfs, &image, &[&lower, &higher]).unwrap().unwrap();
        let layered_image = whole(&layered, &image);
        assert_eq!(file(&layered_image, "x.bin").unwrap(), b"Jbb");
        assert_eq!(file(&layered_image, "y.bin").unwrap(), b"LHy");
        assert_eq!(file(&layered_image, "w.bin").unwrap(), b"back");
        assert_eq!(file(&layered_image, "z.bin"), None);
        std::fs::remove_dir_all(lower).unwrap();
        std::fs::remove_dir_all(higher).unwrap();
    }

    /// reads that start and end anywhere get the same bytes as reading the whole image, games read in chunks
    #[test]
    fn reads_in_pieces_match_the_whole() {
        let image = game(&[("a.bin", &[1; 100]), ("b.bin", &[2; 37])]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let mods = folder("pieces");
        put(&mods, "romfs/b.bin", &[3; 50]);
        put(&mods, "romfs/c.bin", &[4; 20]);
        let layered = Layered::new(&romfs, &image, &mods).unwrap().unwrap();
        let all = whole(&layered, &image);
        for start in 0..all.len() {
            for len in [1, 7, 16, 64] {
                let mut out = vec![0xAA; len];
                let read = layered.read(&image, start as u64, &mut out, |_, _| ());
                assert_eq!(&out[..read], &all[start..(start + len).min(all.len())]);
            }
        }
        std::fs::remove_dir_all(mods).unwrap();
    }

    #[test]
    fn names_match_without_case_and_keep_the_games() {
        let image = game(&[("Data/Model.bin", b"old")]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let mods = folder("case");
        put(&mods, "romfs/data/model.bin", b"new");
        let layered = Layered::new(&romfs, &image, &mods).unwrap().unwrap();
        assert_eq!(layered.changes, Changes { replaced: 1, ..Changes::default() });
        let layered_image = whole(&layered, &image);
        let romfs = RomFs::parse_level3(&layered_image, 0).unwrap();
        let root = romfs.root().unwrap();
        assert_eq!(romfs.subdirs(&root)[0].1.name, "Data");
        assert_eq!(file(&layered_image, "Data/Model.bin").unwrap(), b"new");
        std::fs::remove_dir_all(mods).unwrap();
    }

    /// images that keep everything in a nameless dir under the root take a mod's paths from there
    #[test]
    fn a_nameless_content_directory_takes_the_mod() {
        let image = romfs_build::build(&[BuildFile { path: "US/country.bin".into(), data: vec![1] }]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let mods = folder("nameless");
        put(&mods, "romfs/US/country.bin", &[2, 2]);
        let layered = Layered::new(&romfs, &image, &mods).unwrap().unwrap();
        assert_eq!(layered.changes, Changes { replaced: 1, ..Changes::default() });
        assert_eq!(file(&whole(&layered, &image), "US/country.bin").unwrap(), [2, 2]);
        assert_eq!(layered.modded_files(|_| true), [("US/country.bin".to_owned(), vec![2, 2])]);
        std::fs::remove_dir_all(mods).unwrap();
    }

    /// the files a mod replaced, patched or added read back by their paths in the game's spelling,
    /// and the game's own and the ones the mod removed don't
    #[test]
    fn the_files_a_mod_put_in_read_back_by_path() {
        let image = game(&[
            ("cro/Battle.cro", b"old battle"),
            ("cro/Field.cro", b"field"),
            ("cro/Gone.cro", b"gone"),
            ("static.crs", b"crs"),
            ("Data/model.bin", b"model"),
        ]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let mods = folder("modded");
        put(&mods, "romfs/cro/battle.cro", b"new battle");
        put(&mods, "romfs/cro/Extra.cro", b"extra");
        put(&mods, "romfs/Data/model.bin", b"new model");
        let mut ips = b"PATCH".to_vec();
        ips.extend_from_slice(&[0, 0, 0, 0, 1, b'C']);
        ips.extend_from_slice(b"EOF");
        put(&mods, "romfs_ext/static.crs.ips", &ips);
        put(&mods, "romfs_ext/cro/Gone.cro.stub", b"");

        let layered = Layered::new(&romfs, &image, &mods).unwrap().unwrap();
        let mut modules = layered.modded_files(|path| path.ends_with(".cro") || path == "static.crs");
        modules.sort();
        let expected = [("cro/Battle.cro", &b"new battle"[..]), ("cro/Extra.cro", b"extra"), ("static.crs", b"Crs")];
        assert_eq!(modules, expected.map(|(path, bytes)| (path.to_owned(), bytes.to_vec())));
        assert_eq!(layered.modded_files(|_| true).len(), 4);
        std::fs::remove_dir_all(mods).unwrap();
    }

    #[test]
    fn an_empty_mod_changes_nothing() {
        let image = game(&[("a.bin", b"a")]);
        let romfs = RomFs::parse_level3(&image, 0).unwrap();
        let mods = folder("empty");
        std::fs::create_dir_all(mods.join("romfs")).unwrap();
        assert!(Layered::new(&romfs, &image, &mods).unwrap().is_none());
        std::fs::remove_dir_all(mods).unwrap();
    }
}
