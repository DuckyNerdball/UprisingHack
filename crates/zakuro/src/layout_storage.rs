//! Loading, saving, and legacy migration for menu-layout.toml.

use std::path::PathBuf;
use zakuro_core::aim_mouse::{
    CauldronRules, DialogRules, LegacyCauldronRules, LegacyDialogRules, LegacyLoadingRules,
    LegacyPauseRules, LoadingRules, NavigationLink, PauseRules,
};

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub(crate) struct SavedLayout {
    /// fingerprints of the port's rules an older file was saved over, one
    /// per set (`layout_sections`): a set that still matches one was not
    /// edited and follows the port's Layers. Read, never written.
    #[serde(default, skip_serializing)]
    pub(crate) base: Vec<String>,
    /// which split Layers the file knows (`layout_file::SPLITS_KNOWN`); a
    /// file without it was saved while older Layers drew them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) splits: Option<u32>,
    /// index-keyed Scripted Menu edits, as files before ADR 0019 kept them:
    /// read once and converted to `screens`, never written.
    #[serde(default, skip_serializing)]
    pub(crate) hidden: Vec<(usize, usize)>,
    #[serde(default, skip_serializing)]
    pub(crate) layers: Vec<SavedLayer>,
    #[serde(default, skip_serializing)]
    pub(crate) orders: Vec<SavedOrder>,
    /// Pause's rules as files before ADR 0019's step 5 kept them: read
    /// once, converted to its Layers under `screens`, never written.
    #[serde(default, skip_serializing)]
    pub(crate) pause: Option<LegacyPauseRules>,
    /// the Retreat Dialog's rules as files before ADR 0019's step 5 kept
    /// them: read once, converted to its Layers under `screens`, never
    /// written.
    #[serde(default, skip_serializing)]
    pub(crate) dialog: Option<LegacyDialogRules>,
    #[serde(default, skip_serializing)]
    pub(crate) navigation: Vec<NavigationLink>,
    /// the Fiend's Cauldron's rules as files before ADR 0019's step 5 kept
    /// them, an array of tables: read once, converted to its Layers under
    /// `screens`, never written.
    #[serde(default, skip_serializing)]
    pub(crate) cauldron: Option<LegacyCauldronRules>,
    /// the Midstage Loading's rules as files before ADR 0019's step 5 kept
    /// them, a list of tables like the Cauldron's: read once, converted to
    /// its Layers under `screens`, never written.
    #[serde(default, skip_serializing)]
    pub(crate) loading: Option<LegacyLoadingRules>,
    #[serde(default, skip_serializing)]
    pub(crate) folders: Vec<crate::layout_file::EditorFolder>,
    #[serde(default, skip_serializing)]
    pub(crate) names: Vec<crate::layout_file::EditorName>,
    /// the Scripted Menus' layouts by name (ADR 0019): all of them in the
    /// port's file, only what was edited in the data folder's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) screens: Vec<crate::layout_file::SavedScreen>,
}

impl SavedLayout {
    /// whether it keeps Scripted Menu edits by index, as before ADR 0019.
    pub(crate) fn legacy(&self) -> bool {
        !(self.hidden.is_empty() && self.layers.is_empty() && self.orders.is_empty() && self.navigation.is_empty()
            && self.folders.is_empty() && self.names.is_empty())
    }

    /// its index-keyed edits, made rules.
    fn legacy_runtime(&self) -> crate::layout_file::Scripted {
        crate::layout_file::Scripted {
            overrides: self.layers.iter().map(|layer| (layer.screen, layer.part, crate::layout_file::legacy_rule(layer.screen, layer.part, layer.to))).collect(),
            hidden: self.hidden.clone(),
            orders: self.orders.iter().map(|order| (order.screen, order.parts.clone())).collect(),
            navigation: self.navigation.clone(),
            folders: self.folders.clone(),
            names: self.names.clone(),
            margins: Vec::new(),
            parents: Vec::new(),
        }
    }

    /// its Scripted Menus by name, a legacy file's converted whole.
    pub(crate) fn keyed_screens(&self) -> Vec<crate::layout_file::SavedScreen> {
        if self.legacy() { crate::layout_file::from_runtime(&self.legacy_runtime(), &[]) } else { self.screens.clone() }
    }
}

/// one Screen's layers as the editor stacked them: stable part indices,
/// back to front. Index-keyed files only.
#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
pub(crate) struct SavedOrder {
    pub(crate) screen: usize,
    pub(crate) parts: Vec<usize>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedLayer {
    pub(crate) screen: usize,
    pub(crate) part: usize,
    pub(crate) to: [f32; 4],
}

/// the port's menu layout, which every launch starts from: the editor's
/// saved layout, made the defaults. `--menu-editor` reads the data folder's
/// menu-layout.toml over it instead, once Save layout has written one.
const DEFAULT_LAYOUT: &str = include_str!("../../../kiu/menu-layout.toml");

pub(crate) fn default_layout() -> SavedLayout {
    toml::from_str(DEFAULT_LAYOUT).expect("kiu/menu-layout.toml is a layout")
}

pub(crate) fn layout_path(data_dir: &Option<PathBuf>) -> PathBuf {
    data_dir.clone().unwrap_or_default().join("menu-layout.toml")
}

/// where Save layout also writes the whole layout, the port's with the
/// edits over it, ready to copy over `kiu/menu-layout.toml`.
pub(crate) fn full_layout_path(data_dir: &Option<PathBuf>) -> PathBuf {
    data_dir.clone().unwrap_or_default().join("menu-layout-full.toml")
}

/// the data folder's file as written, or the port's when there is none.
pub(crate) fn load_layout(data_dir: &Option<PathBuf>) -> Result<SavedLayout, String> {
    let path = layout_path(data_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(default_layout()),
        Err(error) => return Err(format!("Could not read {}: {error}", path.display())),
    };
    toml::from_str(&text).map_err(|error| format!("Could not read {}: {error}", path.display()))
}

/// the layout the editor starts from: the data folder's edits over the
/// port's layout, `screens` whole.
pub(crate) fn editor_layout(data_dir: &Option<PathBuf>) -> Result<SavedLayout, String> {
    Ok(over_defaults(load_layout(data_dir)?, default_layout()))
}

/// `saved` (the data folder's) over `defaults` (the port's), `screens`
/// whole. Scripted Menus: the saved edits by name over the port's; an
/// index-keyed file is converted once, its Screens the user never edited
/// (by `base` or `SHIPPED_SECTIONS`) left to the port. Rules: a set the user
/// never edited is the port's as it is now.
pub(crate) fn over_defaults(saved: SavedLayout, defaults: SavedLayout) -> SavedLayout {
    let known: std::collections::HashSet<String> = saved.base.iter().cloned()
        .chain(SHIPPED_SECTIONS.iter().map(|&hash| format!("{hash:016x}"))).collect();
    let port = defaults.keyed_screens();
    let mut edits = if saved.legacy() { legacy_edits(&saved, &known, &port) } else { saved.screens.clone() };
    if saved.legacy() { crate::layout_file::forget_pieces(&mut edits); }
    crate::layout_file::inherit_splits(&mut edits, &port, saved.splits.unwrap_or(0));
    // a file without a set of rules was saved before they were kept
    let unset = |key: &SectionKey, layout: &SavedLayout| match key {
        SectionKey::Screen(_) => true,
        SectionKey::Pause => layout.pause.is_none(),
        SectionKey::Dialog => layout.dialog.is_none(),
        SectionKey::Cauldron => layout.cauldron.is_none(),
        SectionKey::Loading => layout.loading.is_none(),
    };
    let edited = |key: &SectionKey, layout: &SavedLayout| !unset(key, layout) && !known.contains(&section_hash(key, layout));
    // a Rust-placed Screen's rules as an older file kept them whole, when
    // edited, become its Layers' edits by name over the port's
    if edited(&SectionKey::Dialog, &saved) {
        if let Some(dialog) = saved.dialog { edits.push(crate::layout_file::ruled_saved(&dialog.rules())); }
    }
    if edited(&SectionKey::Loading, &saved) {
        if let Some(loading) = &saved.loading { edits.push(crate::layout_file::ruled_saved(&loading.rules())); }
    }
    if edited(&SectionKey::Pause, &saved) {
        if let Some(pause) = &saved.pause { edits.push(crate::layout_file::ruled_saved(&pause.rules())); }
    }
    if edited(&SectionKey::Cauldron, &saved) {
        if let Some(cauldron) = &saved.cauldron { edits.push(crate::layout_file::ruled_saved(&cauldron.rules())); }
    }
    SavedLayout {
        screens: crate::layout_file::overlay(&port, &edits),
        ..SavedLayout::default()
    }
}

/// an index-keyed data-folder file's Scripted Menu edits, by name, over the
/// port's layout `port`: each Screen it edited (its section matching no
/// layout the port saved or shipped) as it was saved, every navigation
/// link, folder and name as saved, as before.
fn legacy_edits(saved: &SavedLayout, known: &std::collections::HashSet<String>, port: &[crate::layout_file::SavedScreen]) -> Vec<crate::layout_file::SavedScreen> {
    let (mut scripted, missing) = crate::layout_file::to_runtime(port);
    let old = saved.legacy_runtime();
    for key in layout_sections(saved) {
        let SectionKey::Screen(screen) = key else { continue };
        if known.contains(&section_hash(&key, saved)) { continue; }
        scripted.overrides.retain(|&(at, ..)| at != screen);
        scripted.overrides.extend(old.overrides.iter().filter(|&&(at, ..)| at == screen).copied());
        scripted.hidden.retain(|&(at, _)| at != screen);
        scripted.hidden.extend(old.hidden.iter().filter(|&&(at, _)| at == screen).copied());
        scripted.orders.retain(|(at, _)| *at != screen);
        scripted.orders.extend(old.orders.iter().filter(|(at, _)| *at == screen).cloned());
    }
    scripted.navigation = old.navigation;
    scripted.folders = old.folders;
    scripted.names = old.names;
    // the Rust-placed Screens are not Scripted Menus: an index-keyed file's
    // edits of them come from its own rules (over_defaults)
    let port: Vec<_> = port.iter().filter(|saved| !crate::layout_file::RULED_SCREENS.contains(&saved.screen.as_str())).cloned().collect();
    crate::layout_file::diff(&crate::layout_file::from_runtime(&scripted, &missing), &port)
}

/// every set of rules an older layout may keep whole. Pause, the Retreat
/// Dialog, the Fiend's Cauldron and the Midstage Loading are kept by name
/// under `screens` now (ADR 0019, step 5); their fingerprints only tell
/// whether an older file edited them.
const LEGACY_SECTIONS: [SectionKey; 4] = [SectionKey::Pause, SectionKey::Dialog, SectionKey::Cauldron, SectionKey::Loading];

/// a part of a layout the port may change on its own: one set of rules,
/// or, in an index-keyed file only, one Scripted Menu's moved, hidden and
/// stacked layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SectionKey {
    Screen(usize),
    Pause,
    Dialog,
    Cauldron,
    Loading,
}

pub(crate) fn layout_sections(layout: &SavedLayout) -> Vec<SectionKey> {
    let screens: std::collections::BTreeSet<usize> = layout.layers.iter().map(|layer| layer.screen)
        .chain(layout.hidden.iter().map(|&(screen, _)| screen))
        .chain(layout.orders.iter().map(|order| order.screen)).collect();
    screens.into_iter().map(SectionKey::Screen).chain(LEGACY_SECTIONS).collect()
}

/// a section's fingerprint: FNV-1a over its canonical TOML, so it is the
/// same on every build.
pub(crate) fn section_hash(key: &SectionKey, layout: &SavedLayout) -> String {
    #[derive(serde::Serialize)]
    struct ScreenSection {
        layers: Vec<(usize, [f32; 4])>,
        hidden: Vec<usize>,
        orders: Vec<Vec<usize>>,
    }
    #[derive(serde::Serialize)]
    struct Rules<T> { rules: Option<T> }
    let text = match *key {
        SectionKey::Screen(screen) => {
            let mut layers: Vec<(usize, [f32; 4])> = layout.layers.iter().filter(|layer| layer.screen == screen).map(|layer| (layer.part, layer.to)).collect();
            layers.sort_by_key(|&(part, _)| part);
            let mut hidden: Vec<usize> = layout.hidden.iter().filter(|&&(at, _)| at == screen).map(|&(_, part)| part).collect();
            hidden.sort_unstable();
            let orders = layout.orders.iter().filter(|order| order.screen == screen).map(|order| order.parts.clone()).collect();
            toml::to_string(&ScreenSection { layers, hidden, orders })
        }
        SectionKey::Pause => toml::to_string(&Rules { rules: layout.pause }),
        SectionKey::Dialog => toml::to_string(&Rules { rules: layout.dialog }),
        SectionKey::Cauldron => toml::to_string(&Rules { rules: layout.cauldron.as_ref().map(LegacyCauldronRules::fingerprint) }),
        SectionKey::Loading => toml::to_string(&Rules { rules: layout.loading.clone() }),
    }.unwrap_or_default();
    let text = format!("{key:?}\n{text}");
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// every section of every layout the port has shipped in
/// `kiu/menu-layout.toml`, by `section_hash`, for files saved before `base`
/// was kept. Regenerate with the ignored test `print_shipped_sections`.
const SHIPPED_SECTIONS: &[u64] = &[
    0x077b125e70835fa9,
    0x08a4d60fc9699e95,
    0x0c5f59a2dd4197ef,
    0x0c9d01c3def2c158,
    0x0e8841e4f61d0ec7,
    0x1a0ef7a60ae5300a,
    0x1b665c21a4c7e13b,
    0x1d9e5b063222141c,
    0x2a1d6fc67cbaec4e,
    0x33dd52f0bb61b762,
    0x3e40f27c1bfadf23,
    0x422ae765d82964bb,
    0x47e115803ba6d7c8,
    0x4cbd9e7293c835ea,
    0x55517d4ba9edffee,
    0x59024edb0a2c18bf,
    0x5ddf01663ec2731b,
    0x5e31b7662117f9cb,
    0x5ec5d6e73445a873,
    0x69f8a8d801ac372d,
    0x6edcc7d6fee50d67,
    0x7064aa4779ea68d5,
    0x737fbe07992c35a9,
    0x8fb8cbfc7a2ec229,
    0x9477856f1f045300,
    0x95bc6522b27055c5,
    0x999ecb52d464a723,
    0x9f27bb139b44dc5a,
    0xa8829490c6923bc6,
    0xaecf6ad61e8b1fe4,
    0xb37de883939987d3,
    0xbad233edaa75cc5e,
    0xbf5277a64b72bb45,
    0xc148a1eba5a0a82d,
    0xc997063970cfb9ad,
    0xca3839d07861e3db,
    0xd9448a3d863d7d55,
    0xdfa7103e4b2bb8eb,
    0xe577fcf9a1f86dda,
    0xeaf66852a711832f,
    0xf3791deb744cdd75,
    0xf61513cf8fb3f3c6,
];

/// what a launch's layout gives the game: the rules, the Scripted Menus'
/// edits by index, and what of the saved layout the port no longer has.
pub(crate) struct StartLayout {
    pub(crate) pause: PauseRules,
    pub(crate) dialog: DialogRules,
    pub(crate) cauldron: CauldronRules,
    pub(crate) loading: LoadingRules,
    pub(crate) scripted: crate::layout_file::Scripted,
    pub(crate) missing: Vec<crate::layout_file::SavedScreen>,
}

impl StartLayout {
    pub(crate) fn of(saved: SavedLayout) -> StartLayout {
        let (scripted, missing) = crate::layout_file::to_runtime(&saved.keyed_screens());
        let screens = saved.keyed_screens();
        StartLayout {
            pause: crate::layout_file::ruled_from(&screens),
            dialog: crate::layout_file::ruled_from(&screens),
            cauldron: crate::layout_file::ruled_from(&screens),
            loading: crate::layout_file::ruled_from(&screens),
            scripted,
            missing,
        }
    }
}

/// writes the data folder's `menu-layout.toml`: of every Screen's Layers
/// only what differs from the port's layout, by name. Beside it, `menu-layout-full.toml` holds
/// the whole layout for `kiu/menu-layout.toml`.
pub(crate) fn save_layout(
    data_dir: &Option<PathBuf>,
    pause: PauseRules,
    dialog: DialogRules,
    cauldron: CauldronRules,
    loading: LoadingRules,
    scripted: &crate::layout_file::Scripted,
    missing: &[crate::layout_file::SavedScreen],
) -> Result<PathBuf, String> {
    let defaults = default_layout();
    let port = defaults.keyed_screens();
    let mut full = crate::layout_file::from_runtime(scripted, missing);
    for ruled in [
        crate::layout_file::ruled_saved(&pause),
        crate::layout_file::ruled_saved(&dialog),
        crate::layout_file::ruled_saved(&loading),
        crate::layout_file::ruled_saved(&cauldron),
    ] {
        // its folders are among the Scripted Menus'
        match full.iter_mut().find(|saved| saved.screen == ruled.screen) {
            Some(saved) => saved.layers = ruled.layers,
            None => full.push(ruled),
        }
    }
    let rules = |screens| SavedLayout { screens, splits: Some(crate::layout_file::SPLITS_KNOWN), ..SavedLayout::default() };
    let saved = rules(crate::layout_file::diff(&full, &port));
    let path = layout_path(data_dir);
    let text = toml::to_string_pretty(&saved).map_err(|error| error.to_string())?;
    std::fs::write(&path, text).map_err(|error| error.to_string())?;
    let whole = toml::to_string_pretty(&rules(full)).map_err(|error| error.to_string())?;
    std::fs::write(full_layout_path(data_dir), whole).map_err(|error| error.to_string())?;
    Ok(path)
}

