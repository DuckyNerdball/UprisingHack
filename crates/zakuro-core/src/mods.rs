//! mods, in the data dir's mods folder under the title id, each a subfolder laid out the way Luma3DS and Citra take one,
//! and the files loose at the top one more, laid in the Load Order its mods.toml keeps (docs/adr/0010-mod-load-order.md)

use std::path::{Path, PathBuf};

use zakuro_common::memory_map::PAGE_SIZE;
use zakuro_fs::layered::Own;
use zakuro_fs::ncch::ExHeader;
use zakuro_fs::{lz77, patch, FsError, Title};

/// the folder a title's mods go in
pub fn dir(data_dir: &Path, program_id: u64) -> PathBuf {
    let mods = data_dir.join("mods");
    let upper = mods.join(format!("{program_id:016X}"));
    let lower = mods.join(format!("{program_id:016x}"));
    if !upper.exists() && lower.exists() { lower } else { upper }
}

/// the texture pack folder of the title's loose files, laid out like Citra's load/textures/<title id>, where edited textures go
pub fn textures(data_dir: &Path, program_id: u64) -> PathBuf {
    dir(data_dir, program_id).join("textures")
}

/// the Dynamic Input Textures folder of the title's loose files, its configs and pictures, like Dolphin's Load/DynamicInputTextures/<game id>
pub fn dynamic_input_textures(data_dir: &Path, program_id: u64) -> PathBuf {
    dir(data_dir, program_id).join("dynamic_input_textures")
}

/// files changing a title's code, each in the mod's folder or its exefs folder
const CODE: [&str; 3] = ["code.bin", "code.ips", "code.bps"];

/// the exheader a mod gives instead of the title's, in its folder, needed by mods that grow the code
const EXHEADER: &str = "exheader.bin";

/// the folders a mod is made of, a subfolder of the mods folder w/ another name is a mod of its own
const PARTS: [&str; 5] = ["romfs", "romfs_ext", "exefs", "textures", "dynamic_input_textures"];

/// the name the files loose at the top of the mods folder go by
pub const LOOSE: &str = "(loose files)";

/// the file keeping a title's Load Order
const ORDER: &str = "mods.toml";

/// a mod of a title
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mod {
    /// its folder's name, or LOOSE
    pub name: String,
    /// its folder, the mods folder itself for the loose files
    pub dir: PathBuf,
    pub enabled: bool,
}

impl Mod {
    /// is this the files loose at the top of the mods folder
    pub fn loose(&self) -> bool {
        self.name == LOOSE
    }

    /// does it change the game's code or its modules, so the game gets recompiled when it's switched on or off
    pub fn changes_code(&self) -> bool {
        let mut files = Vec::new();
        romfs_files(&self.dir.join("romfs"), "", &mut files);
        romfs_files(&self.dir.join("romfs_ext"), "", &mut files);
        let module = |path: &String| {
            let path = path.to_lowercase();
            let path = [".ips", ".bps", ".stub"].iter().find_map(|patch| path.strip_suffix(patch)).unwrap_or(&path);
            path.ends_with(".cro") || path.ends_with("static.crs")
        };
        CODE.iter().any(|name| find(&self.dir, name).is_some()) || self.dir.join(EXHEADER).is_file() || files.iter().any(module)
    }

    /// does it change the game's files or code, what a recompile can need
    fn changes_game(&self) -> bool {
        let files = ["romfs", "romfs_ext"].iter().any(|part| not_empty(&self.dir.join(part)));
        files || CODE.iter().any(|name| find(&self.dir, name).is_some()) || self.dir.join(EXHEADER).is_file()
    }

    /// does it hold anything a mod is made of
    fn holds_any(&self) -> bool {
        self.changes_game() || ["textures", "dynamic_input_textures"].iter().any(|part| not_empty(&self.dir.join(part)))
    }
}

fn not_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// mods.toml, the Load Order top first
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Order {
    #[serde(default, rename = "mod")]
    mods: Vec<Entry>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Entry {
    name: String,
    #[serde(default = "enabled")]
    enabled: bool,
}

fn enabled() -> bool {
    true
}

/// the title's mods in their Load Order, the top (the one that wins) first:
/// those mods.toml doesn't name yet, then those it names in its order, then the loose files when it doesn't name them
pub fn list(data_dir: &Path, program_id: u64) -> Vec<Mod> {
    let dir = dir(data_dir, program_id);
    let mut found: Vec<Mod> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && !PARTS.iter().any(|part| part.eq_ignore_ascii_case(name)))
        .map(|name| Mod { dir: dir.join(&name), name, enabled: true })
        .collect();
    found.sort_by_key(|found| found.name.to_lowercase());
    let loose = Mod { name: LOOSE.to_owned(), dir: dir.clone(), enabled: true };
    if loose.holds_any() {
        found.push(loose);
    }
    let order = match std::fs::read_to_string(dir.join(ORDER)) {
        Ok(text) => toml::from_str::<Order>(&text).unwrap_or_else(|error| {
            log::warn!("mods: {} can't be read, {error}, every mod is enabled", dir.join(ORDER).display());
            Order::default()
        }),
        Err(_) => Order::default(),
    };
    let mut listed = Vec::new();
    for entry in order.mods {
        if let Some(at) = found.iter().position(|found| found.name == entry.name) {
            let mut listed_mod = found.remove(at);
            listed_mod.enabled = entry.enabled;
            listed.push(listed_mod);
        }
    }
    let unlisted_loose = found.iter().position(Mod::loose).map(|at| found.remove(at));
    found.extend(listed);
    found.extend(unlisted_loose);
    found
}

/// keeps mods, top first, as the title's Load Order
pub fn save(data_dir: &Path, program_id: u64, mods: &[Mod]) -> std::io::Result<()> {
    let dir = dir(data_dir, program_id);
    std::fs::create_dir_all(&dir)?;
    let order = Order { mods: mods.iter().map(|each| Entry { name: each.name.clone(), enabled: each.enabled }).collect() };
    let text = toml::to_string(&order).map_err(std::io::Error::other)?;
    std::fs::write(dir.join(ORDER), format!("# the Load Order, the top mod wins where two change the same thing\n{text}"))
}

/// a name for a Mod of the title's loose files, after the ones the port's docs had put there:
/// the 60 FPS patch's code.ips alone, or the C-Stick & Gyro Patch's code.bin
pub fn loose_name(data_dir: &Path, program_id: u64) -> String {
    let dir = dir(data_dir, program_id);
    let code_bin = find(&dir, "code.bin").is_some();
    let ips_only = find(&dir, "code.ips").is_some() && !code_bin && !["romfs", "romfs_ext"].iter().any(|part| not_empty(&dir.join(part)));
    let name = if code_bin { "C-Stick & Gyro Patch" } else if ips_only { "60 FPS" } else { "Loose files" };
    // one free, a Mod of that name can be there
    (1..).map(|n| if n == 1 { name.to_owned() } else { format!("{name} {n}") }).find(|name| !dir.join(name).exists()).unwrap_or_default()
}

/// moves the title's loose files into a Mod named name, which takes their place in the Load Order
pub fn gather_loose(data_dir: &Path, program_id: u64, name: &str) -> std::io::Result<()> {
    let dir = dir(data_dir, program_id);
    let bad = name.trim().is_empty() || name.starts_with('.') || name.contains(['/', '\\']) || name == LOOSE || PARTS.iter().any(|part| part.eq_ignore_ascii_case(name));
    if bad {
        return Err(std::io::Error::other(format!("\"{name}\" can't be a Mod's name")));
    }
    let target = dir.join(name);
    if target.exists() {
        return Err(std::io::Error::other(format!("there's a Mod named \"{name}\" already")));
    }
    let before = list(data_dir, program_id);
    std::fs::create_dir_all(&target)?;
    let loose: Vec<PathBuf> = PARTS.iter().map(|part| dir.join(part)).chain(CODE.iter().map(|code| dir.join(code))).chain([dir.join(EXHEADER)]).collect();
    for path in loose.into_iter().filter(|path| path.exists()) {
        let Some(file_name) = path.file_name() else { continue };
        std::fs::rename(&path, target.join(file_name))?;
    }
    let after: Vec<Mod> = before
        .into_iter()
        .map(|each| if each.loose() { Mod { name: name.to_owned(), dir: target.clone(), enabled: each.enabled } } else { each })
        .collect();
    save(data_dir, program_id, &after)
}

/// the folders of the title's enabled mods, the lowest in the Load Order first, the order they get laid in
pub fn laid(data_dir: &Path, program_id: u64) -> Vec<PathBuf> {
    list(data_dir, program_id).into_iter().rev().filter(|each| each.enabled).map(|each| each.dir).collect()
}

/// the folder of the Graphics Pack the frontend downloads, with a folder for each of its parts
pub const GRAPHICS_PACK: &str = "graphics_pack";

/// the parts of the Graphics Pack, laid out as Mods are. It isn't one: every region's game takes it, and Mods go over it
fn graphics_pack(data_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(data_dir.join(GRAPHICS_PACK)) else { return Vec::new() };
    let mut parts: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    parts.sort();
    parts
}

/// the texture pack folders of the Graphics Pack and the title's enabled mods, the lowest first
pub fn texture_packs(data_dir: &Path, program_id: u64) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = graphics_pack(data_dir).into_iter().map(|part| part.join("textures")).filter(|dir| dir.is_dir()).collect();
    for item in list(data_dir, program_id).into_iter().rev().filter(|item| item.enabled) {
        let base = item.dir.join("textures");
        if base.is_dir() {
            paths.push(base);
        }
        match crate::settings_schema::ModSettings::load(data_dir, program_id, &item) {
            Ok(Some(settings)) => paths.extend(settings.packs(&item.dir)),
            Ok(None) => {}
            Err(error) => log::warn!("Mod settings for {}: {error}", item.name),
        }
    }
    paths
}

/// the Dynamic Input Textures folders of the Graphics Pack and the title's enabled mods, the lowest first
pub fn dynamic_input_texture_dirs(data_dir: &Path, program_id: u64) -> Vec<PathBuf> {
    graphics_pack(data_dir).into_iter().chain(laid(data_dir, program_id)).map(|dir| dir.join("dynamic_input_textures")).filter(|dir| dir.is_dir()).collect()
}

/// two or more enabled mods replacing the same thing, where only the top one's is taken
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// the file in the RomFS, / separated, or code.bin
    pub path: String,
    /// the mods replacing it, top first
    pub mods: Vec<String>,
}

/// what the enabled mods in mods (top first) replace more than one of
pub fn conflicts(mods: &[Mod]) -> Vec<Conflict> {
    let mut by_path: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut add = |path: String, name: &str| {
        let key = path.to_lowercase();
        match by_path.iter_mut().find(|(known, ..)| *known == key) {
            Some((_, _, names)) => names.push(name.to_owned()),
            None => by_path.push((key, path, vec![name.to_owned()])),
        }
    };
    for each in mods.iter().filter(|each| each.enabled) {
        if find(&each.dir, "code.bin").is_some() {
            add("code.bin".to_owned(), &each.name);
        }
        let mut files = Vec::new();
        romfs_files(&each.dir.join("romfs"), "", &mut files);
        for path in files {
            add(path, &each.name);
        }
    }
    by_path.into_iter().filter(|(.., names)| names.len() > 1).map(|(_, path, mods)| Conflict { path, mods }).collect()
}

/// the files under dir, / separated from it
fn romfs_files(dir: &Path, prefix: &str, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        if entry.path().is_dir() {
            romfs_files(&entry.path(), &path, out);
        } else {
            out.push(path);
        }
    }
}

/// does an enabled mod of the title change its files or code
pub fn present(data_dir: &Path, program_id: u64) -> bool {
    list(data_dir, program_id).iter().any(|each| each.enabled && each.changes_game())
}

/// the exheader.bin of the title's top enabled mod that has one (the 0x400 bytes describing the program) and what it says
/// when it looks like the title's (code starting where the title's does, an encrypted one wouldn't)
/// the ExeFS code is the game's own, so compression stays as the game's exheader says
pub fn exheader(title: &Title, data_dir: &Path) -> Option<(Vec<u8>, ExHeader)> {
    let path = laid(data_dir, title.program_id()).into_iter().rev().map(|dir| dir.join(EXHEADER)).find(|path| path.is_file())?;
    let mut bytes = std::fs::read(&path).ok()?;
    let Some(described) = bytes.get(..ExHeader::HASHED_SIZE) else {
        log::warn!("mods: {} is {} bytes, an exheader has {}", path.display(), bytes.len(), ExHeader::HASHED_SIZE);
        return None;
    };
    match ExHeader::parse(described) {
        Ok(mut exheader) if exheader.text.address == title.exheader.text.address => {
            exheader.compress_code = title.exheader.compress_code;
            bytes.truncate(ExHeader::HASHED_SIZE);
            bytes[0x0D] = bytes[0x0D] & !1 | title.exheader.compress_code as u8;
            Some((bytes, exheader))
        }
        Ok(_) => {
            log::warn!("mods: {} is not this game's exheader, or is still encrypted, it is left out", path.display());
            None
        }
        Err(error) => {
            log::warn!("mods: {}: {error}", path.display());
            None
        }
    }
}

fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    [dir.join("exefs").join(name), dir.join(name)].into_iter().find(|path| path.is_file())
}

/// a patch format, applies a patch to data
type Patch = fn(&[u8], &[u8]) -> Result<Vec<u8>, FsError>;

/// the title's code w/ its enabled mods' changes, plus whether there were any:
/// the top mod's code.bin instead of it, then every mod's code.ips and code.bps on top, the lowest mod first
pub fn code(title: &Title, data_dir: Option<&Path>) -> Result<(Vec<u8>, bool), FsError> {
    let original = title.code()?;
    let Some(data_dir) = data_dir else {
        return Ok((original, false));
    };
    let mut code = original.clone();
    let dirs = laid(data_dir, title.program_id());
    if let Some(path) = dirs.iter().rev().find_map(|dir| find(dir, "code.bin")) {
        match std::fs::read(&path) {
            Ok(bytes) => {
                code = decompressed(bytes, title);
                log::info!("mods: the game's code is {}", path.display());
            }
            Err(error) => log::warn!("mods: {}: {error}", path.display()),
        }
    }
    let patches: [(&str, Patch); 2] = [("code.ips", patch::ips), ("code.bps", patch::bps)];
    for dir in &dirs {
        for (name, apply) in patches {
            let Some(path) = find(dir, name) else { continue };
            match std::fs::read(&path).map_err(FsError::from).and_then(|patch| apply(&patch, &code)) {
                Ok(patched) => {
                    code = patched;
                    log::info!("mods: {} patched the game's code", path.display());
                }
                Err(error) => log::warn!("mods: {}: {error}", path.display()),
            }
        }
    }
    let modded = code != original;
    Ok((code, modded))
}


/// a code.bin as the game runs it, most are kept decompressed, one too short for the exheader's segments is still compressed
fn decompressed(bytes: Vec<u8>, title: &Title) -> Vec<u8> {
    let exheader = &title.exheader;
    let needed = (exheader.text.num_pages + exheader.rodata.num_pages) * PAGE_SIZE + exheader.data.size;
    if bytes.len() >= needed as usize {
        return bytes;
    }
    lz77::decompress(&bytes).unwrap_or(bytes)
}

/// lays the title's enabled mods over it in their Load Order, logging what they changed
pub fn lay(title: &mut Title, data_dir: Option<&Path>) {
    lay_over(title, data_dir, None, &Own::default());
}

/// `lay` over what stands in for the title's own files
pub(crate) fn lay_over(
    title: &mut Title,
    data_dir: Option<&Path>,
    voice_pack_dir: Option<&Path>,
    own: &Own<'_>,
) {
    let mut owned = data_dir.map_or_else(Vec::new, |dir| laid(dir, title.program_id()));
    if let Some(voice) = voice_pack_dir.filter(|dir| dir.is_dir()) {
        owned.push(voice.to_path_buf());
    }
    if owned.is_empty() && own.language.is_none() && own.voices.is_none() && own.edit.is_none() {
        return;
    }
    let dirs: Vec<&Path> = owned.iter().map(PathBuf::as_path).collect();
    let names = dirs.iter().map(|dir| dir.display().to_string()).collect::<Vec<_>>().join(", ");
    if let Some((_, exheader)) = data_dir.and_then(|dir| exheader(title, dir)) {
        log::info!("mods: the game's exheader is a mod's");
        title.exheader = exheader;
    }
    if let Some(language) = own.language {
        log::info!("the language is {} from {}", language.locale, language.dir.display());
    }
    if let Some(voices) = own.voices {
        log::info!("the voices are from {}", voices.dir.display());
    }
    match title.lay_mod_stack_over(&dirs, own) {
        Ok(Some(changes)) if dirs.is_empty() => log::info!("{} stock menu archives updated, {} of the language's and voices' files in place", changes.patched, changes.replaced),
        Ok(Some(changes)) => log::info!(
            "mods from {names}: {} files replaced, {} added, {} patched, {} removed",
            changes.replaced,
            changes.added,
            changes.patched,
            changes.removed
        ),
        Ok(None) if !dirs.is_empty() => log::info!("mods: {names} change nothing in the game's files"),
        Ok(None) => {},
        Err(error) => log::warn!("mods: {names} can't be laid over the game: {error}"),
    }
    // and over the update's files, a game reads those besides its own
    if let Some(update) = title.update_mut() {
        match update.title.lay_mod_stack_over(&dirs, &Own { edit: own.edit, ..Own::default() }) {
            Ok(Some(changes)) => log::info!(
                "mods over the update's files: {} replaced, {} added, {} patched, {} removed",
                changes.replaced,
                changes.added,
                changes.patched,
                changes.removed
            ),
            Ok(None) => {}
            Err(error) => log::warn!("mods: {names} can't be laid over the update: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROGRAM_ID: u64 = 0x0004_0000_0FF3_DE02;

    /// a data folder for one test, empty
    fn data_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zakuro-mods-order-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(dir: &Path, path: &str, data: &[u8]) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    fn names(mods: &[Mod]) -> Vec<(&str, bool)> {
        mods.iter().map(|each| (each.name.as_str(), each.enabled)).collect()
    }

    #[test]
    fn the_graphics_pack_lies_under_every_mod() {
        let data = data_dir("graphics-pack");
        let pack = data.join(GRAPHICS_PACK);
        put(&pack, "installed.toml", b"");
        put(&pack, "ja/textures/pack.json", b"{}");
        put(&pack, "base/textures/pack.json", b"{}");
        put(&pack, "base/dynamic_input_textures/glyphs.json", b"{}");
        let own = dir(&data, PROGRAM_ID).join("Mine");
        put(&own, "textures/pack.json", b"{}");
        // it isn't in the Mod List, and another region's game has it too
        assert_eq!(names(&list(&data, PROGRAM_ID)), [("Mine", true)]);
        assert_eq!(texture_packs(&data, PROGRAM_ID), [pack.join("base/textures"), pack.join("ja/textures"), own.join("textures")]);
        assert_eq!(texture_packs(&data, PROGRAM_ID + 1), [pack.join("base/textures"), pack.join("ja/textures")]);
        assert_eq!(dynamic_input_texture_dirs(&data, PROGRAM_ID).iter().filter(|dir| dir.join("glyphs.json").is_file()).count(), 1);
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn mod_settings_follow_the_installed_folder_and_load_order() {
        use crate::settings_schema::{ModSettings, Value};
        let data = data_dir("declarative");
        let root = dir(&data, PROGRAM_ID);
        for name in ["A", "B"] {
            let base = root.join(name);
            put(&base, "settings.toml", include_bytes!("../../../kiu/examples/marker-pack/settings.toml"));
            put(&base, "textures/pack.json", b"{}");
            put(&base, "variants/contrast/textures/pack.json", b"{}");
            put(&base, "variants/bright/textures/pack.json", b"{}");
        }
        let mut order = list(&data, PROGRAM_ID);
        let load = |item: &Mod| ModSettings::load(&data, PROGRAM_ID, item).unwrap().unwrap();
        let mut a = load(&order[0]);
        a.values.insert("style".into(), Value::Choice("High contrast".into()));
        a.values.insert("brightness".into(), Value::Number(1.0));
        a.save().unwrap();
        assert_eq!(load(&order[0]).values, a.values);
        assert_ne!(load(&order[1]).values, a.values);
        assert_eq!(texture_packs(&data, PROGRAM_ID), [
            root.join("B/textures"), root.join("A/textures"),
            root.join("A/variants/contrast/textures"), root.join("A/variants/bright/textures"),
        ]);
        order[0].enabled = false;
        save(&data, PROGRAM_ID, &order).unwrap();
        assert_eq!(texture_packs(&data, PROGRAM_ID), [root.join("B/textures")]);
        order[0].enabled = true;
        save(&data, PROGRAM_ID, &order).unwrap();
        a.values.insert("custom".into(), Value::Toggle(false));
        a.save().unwrap();
        assert_eq!(texture_packs(&data, PROGRAM_ID), [root.join("B/textures"), root.join("A/textures")]);
        assert_eq!(load(&order[0]).values["brightness"], Value::Number(1.0));
        std::fs::remove_dir_all(data).unwrap();
    }

    /// new mods go to the top enabled, the listed ones keep their order and state, and the loose files sit at the bottom
    #[test]
    fn the_load_order_keeps_what_mods_toml_says() {
        let data = data_dir("order");
        let mods = dir(&data, PROGRAM_ID);
        put(&mods, "Undub/romfs/sound.bin", b"jp");
        put(&mods, "60 FPS/code.ips", b"PATCHEOF");
        put(&mods, "Zeta/romfs/z.bin", b"z");
        put(&mods, "romfs/loose.bin", b"loose");
        assert_eq!(names(&list(&data, PROGRAM_ID)), [("60 FPS", true), ("Undub", true), ("Zeta", true), (LOOSE, true)]);

        let mut order = list(&data, PROGRAM_ID);
        order.swap(0, 1);
        order[1].enabled = false;
        save(&data, PROGRAM_ID, &order[1..]).unwrap();
        put(&mods, "New/romfs/n.bin", b"n");
        assert_eq!(names(&list(&data, PROGRAM_ID)), [("New", true), ("Undub", true), ("60 FPS", false), ("Zeta", true), (LOOSE, true)]);
        assert_eq!(laid(&data, PROGRAM_ID), [mods.clone(), mods.join("Zeta"), mods.join("Undub"), mods.join("New")]);
        std::fs::remove_dir_all(data).unwrap();
    }

    /// the loose files move into a Mod of their own, which takes their place in the Load Order, and the other Mods stay
    #[test]
    fn loose_files_move_into_a_mod_of_their_own() {
        let data = data_dir("gather");
        let mods = dir(&data, PROGRAM_ID);
        put(&mods, "code.ips", b"PATCHEOF");
        assert_eq!(loose_name(&data, PROGRAM_ID), "60 FPS");
        put(&mods, "exefs/code.bin", b"code");
        put(&mods, "exheader.bin", b"exheader");
        put(&mods, "romfs/a.bin", b"a");
        assert_eq!(loose_name(&data, PROGRAM_ID), "C-Stick & Gyro Patch");
        put(&mods, "Undub/romfs/sound.bin", b"jp");
        let mut order = list(&data, PROGRAM_ID);
        order.reverse();
        order[0].enabled = false;
        save(&data, PROGRAM_ID, &order).unwrap();

        assert!(gather_loose(&data, PROGRAM_ID, "Undub").is_err(), "a Mod of that name is there already");
        gather_loose(&data, PROGRAM_ID, "Gyro").unwrap();
        assert_eq!(names(&list(&data, PROGRAM_ID)), [("Gyro", false), ("Undub", true)]);
        assert!(mods.join("Gyro/exefs/code.bin").is_file() && mods.join("Gyro/code.ips").is_file() && mods.join("Gyro/romfs/a.bin").is_file());
        assert!(!mods.join("romfs").exists() && !mods.join("code.ips").exists());
        std::fs::remove_dir_all(data).unwrap();
    }

    /// a folder with the name of a mod's part is the loose files' part, and with no loose files there's no loose mod
    #[test]
    fn parts_of_a_mod_are_not_mods() {
        let data = data_dir("parts");
        let mods = dir(&data, PROGRAM_ID);
        put(&mods, "Undub/romfs/sound.bin", b"jp");
        std::fs::create_dir_all(mods.join("textures")).unwrap();
        std::fs::create_dir_all(mods.join("RomFS_ext")).unwrap();
        assert_eq!(names(&list(&data, PROGRAM_ID)), [("Undub", true)]);
        put(&mods, "textures/pack.json", b"{}");
        assert_eq!(names(&list(&data, PROGRAM_ID)), [("Undub", true), (LOOSE, true)]);
        std::fs::remove_dir_all(data).unwrap();
    }

    /// two enabled mods replacing a file or both bringing a code.bin conflict, a disabled one doesn't
    #[test]
    fn conflicts_name_the_mods_top_first() {
        let data = data_dir("conflicts");
        let mods = dir(&data, PROGRAM_ID);
        put(&mods, "A/romfs/Data/model.bin", b"a");
        put(&mods, "A/code.bin", b"a");
        put(&mods, "B/romfs/data/MODEL.bin", b"b");
        put(&mods, "B/exefs/code.bin", b"b");
        put(&mods, "C/romfs/Data/model.bin", b"c");
        put(&mods, "C/romfs/Data/other.bin", b"c");
        let mut order = list(&data, PROGRAM_ID);
        order[2].enabled = false;
        assert_eq!(
            conflicts(&order),
            [
                Conflict { path: "code.bin".to_owned(), mods: vec!["A".to_owned(), "B".to_owned()] },
                Conflict { path: "Data/model.bin".to_owned(), mods: vec!["A".to_owned(), "B".to_owned()] },
            ]
        );
        std::fs::remove_dir_all(data).unwrap();
    }

    /// a mod changing the code, an exheader or a module changes the code, one changing other files doesn't
    #[test]
    fn code_mods_are_told_apart() {
        let data = data_dir("changes-code");
        let mods = dir(&data, PROGRAM_ID);
        put(&mods, "Fps/exefs/code.ips", b"PATCHEOF");
        put(&mods, "Battle/romfs_ext/cro/Battle.CRO.ips", b"PATCHEOF");
        put(&mods, "Undub/romfs/sound/voice.bcwav", b"jp");
        let changes: Vec<(String, bool)> = list(&data, PROGRAM_ID).into_iter().map(|each| (each.name.clone(), each.changes_code())).collect();
        assert_eq!(changes, [("Battle".to_owned(), true), ("Fps".to_owned(), true), ("Undub".to_owned(), false)]);
        std::fs::remove_dir_all(data).unwrap();
    }

    /// only an enabled mod that changes the game's files or code needs it recompiled
    #[test]
    fn a_disabled_mod_is_not_present() {
        let data = data_dir("present");
        let mods = dir(&data, PROGRAM_ID);
        put(&mods, "60 FPS/code.ips", b"PATCHEOF");
        put(&mods, "Pack/textures/a.png", b"png");
        assert!(present(&data, PROGRAM_ID));
        let mut order = list(&data, PROGRAM_ID);
        order[0].enabled = false;
        save(&data, PROGRAM_ID, &order).unwrap();
        assert!(!present(&data, PROGRAM_ID));
        assert_eq!(texture_packs(&data, PROGRAM_ID), [mods.join("Pack/textures")]);
        std::fs::remove_dir_all(data).unwrap();
    }
}
