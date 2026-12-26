//! Scripted menus drawn by the game's scene renderer, with the same boxes
//! used to place their controls and to undo that placement for input.

use super::*;
use super::screen_transform::LayoutKind;
use super::layer_rule::{Edge, Horizontal, Room, Vertical};

pub(super) const SCISSOR: u32 = 0x009164A8;
pub(super) const SCISSOR_DONE: u32 = 0x00916580;
pub(super) const BOTTOM_TEXT: u32 = 0x007C912C;
pub(super) const BOTTOM_TRANSLUCENT: u32 = 0x007C90F8;
pub(super) const START: u32 = 0x0072A050;
pub(super) const FINISHED: u32 = 0x0072A0B4;
/// the `CircleShadow` draw (this in r0: positions at +0, count at +0x14),
/// run inside each scene pass: the Idols' floor shadow.
pub(super) const CIRCLE_SHADOW_DRAW: u32 = 0x0080B100;
#[cfg(test)]
pub(super) const FONT_CALL: [u32; 7] = [0x00A36E64, 0x00A36EC8, 0x00A36EE4, 0x00A36F00, 0x00A36F1C, 0x00A36F74, 0x00A36FA4];
pub(super) const FONT_DONE: [u32; 7] = [0x00A36E68, 0x00A36ECC, 0x00A36EE8, 0x00A36F04, 0x00A36F20, 0x00A36F78, 0x00A36FA8];
/// what every FONT_CALL calls, 0x005CB24C(text, ...): it copies the text's
/// 0x64 bytes (its size and place at +0x24) and draws from the copy, then
/// returns at FONT_DRAWN. Hooked here, not at its calls, so their caller,
/// 0x00A36AF8, which draws every menu's words, stays compiled.
pub(super) const FONT_DRAW: u32 = 0x005CB24C;
pub(super) const FONT_DRAWN: u32 = 0x005CB2A8;

/// Per-Screen layout edits, indexed by part index so seating and editor
/// lookups never scan other Screens' edits.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ScreenEdits {
    pub(super) rules: std::collections::BTreeMap<usize, LayerRule>,
    pub(super) hidden: std::collections::BTreeSet<usize>,
    pub(super) parents: std::collections::BTreeMap<usize, usize>,
    pub(super) order: Option<Vec<usize>>,
}

impl ScreenEdits {
    pub(super) fn from_flat(
        screen: usize,
        overrides: &[(usize, usize, LayerRule)],
        hidden: &[(usize, usize)],
        parents: &[(usize, usize, usize)],
    ) -> ScreenEdits {
        let mut edits = ScreenEdits::default();
        for &(kept, part, rule) in overrides {
            if kept == screen { edits.rules.insert(part, rule); }
        }
        for &(kept, part) in hidden {
            if kept == screen { edits.hidden.insert(part); }
        }
        for &(kept, child, board) in parents {
            if kept == screen { edits.parents.insert(child, board); }
        }
        edits
    }

    /// One-level Board parents: a Board that sits in another Board carries nothing.
    pub(super) fn boards(&self) -> Vec<(usize, usize)> {
        self.parents.iter()
            .filter(|&(&child, &board)| child != board && !self.parents.contains_key(&board))
            .map(|(&child, &board)| (child, board))
            .collect()
    }

    pub(super) fn background_parts(&self) -> Vec<usize> {
        self.rules.iter()
            .filter(|(_, rule)| rule.role == Role::Background)
            .map(|(&part, _)| part)
            .collect()
    }

    pub(super) fn board_design(&self, screen: usize, board: usize) -> [f32; 2] {
        match self.rules.get(&board) {
            Some(rule) => rule.size,
            None => screen_meta(screen).and_then(|meta| meta.design_sizes.get(board).copied()).unwrap_or([400.0, 240.0]),
        }
    }
}

/// Host-persisted layout edits across all Scripted Screens.
#[derive(Clone, Debug, Default)]
pub(super) struct LayoutEdits {
    pub(super) screens: std::collections::BTreeMap<usize, ScreenEdits>,
}

impl LayoutEdits {
    pub(super) fn screen(&self, screen: usize) -> Option<&ScreenEdits> {
        self.screens.get(&screen)
    }

    pub(super) fn rule(&self, screen: usize, part: usize) -> Option<LayerRule> {
        self.screens.get(&screen)?.rules.get(&part).copied()
    }

    pub(super) fn rule_ref(&self, screen: usize, part: usize) -> Option<&LayerRule> {
        self.screens.get(&screen)?.rules.get(&part)
    }

    pub(super) fn set_rule(&mut self, screen: usize, part: usize, rule: LayerRule) {
        self.screens.entry(screen).or_default().rules.insert(part, rule);
    }

    pub(super) fn remove_rule(&mut self, screen: usize, part: usize) {
        if let Some(edits) = self.screens.get_mut(&screen) {
            edits.rules.remove(&part);
        }
    }

    pub(super) fn is_hidden(&self, screen: usize, part: usize) -> bool {
        self.screens.get(&screen).is_some_and(|edits| edits.hidden.contains(&part))
    }

    pub(super) fn set_hidden(&mut self, screen: usize, part: usize, hidden: bool) {
        let edits = self.screens.entry(screen).or_default();
        if hidden { edits.hidden.insert(part); } else { edits.hidden.remove(&part); }
    }

    pub(super) fn set_parent(&mut self, screen: usize, child: usize, board: Option<usize>) {
        let edits = self.screens.entry(screen).or_default();
        match board {
            Some(board) => { edits.parents.insert(child, board); }
            None => { edits.parents.remove(&child); }
        }
    }

    pub(super) fn order(&self, screen: usize) -> Option<&[usize]> {
        self.screens.get(&screen)?.order.as_deref()
    }

    pub(super) fn set_order(&mut self, screen: usize, order: Option<Vec<usize>>) {
        self.screens.entry(screen).or_default().order = order;
    }

    pub(super) fn overrides_vec(&self) -> Vec<(usize, usize, LayerRule)> {
        self.screens.iter()
            .flat_map(|(&screen, edits)| edits.rules.iter().map(move |(&part, &rule)| (screen, part, rule)))
            .collect()
    }

    pub(super) fn set_overrides_vec(&mut self, overrides: Vec<(usize, usize, LayerRule)>) {
        for edits in self.screens.values_mut() { edits.rules.clear(); }
        for (screen, part, rule) in overrides {
            self.screens.entry(screen).or_default().rules.insert(part, rule);
        }
    }

    pub(super) fn hidden_vec(&self) -> Vec<(usize, usize)> {
        self.screens.iter()
            .flat_map(|(&screen, edits)| edits.hidden.iter().map(move |&part| (screen, part)))
            .collect()
    }

    pub(super) fn set_hidden_vec(&mut self, hidden: Vec<(usize, usize)>) {
        for edits in self.screens.values_mut() { edits.hidden.clear(); }
        for (screen, part) in hidden {
            self.screens.entry(screen).or_default().hidden.insert(part);
        }
    }

    pub(super) fn parents_vec(&self) -> Vec<(usize, usize, usize)> {
        self.screens.iter()
            .flat_map(|(&screen, edits)| edits.parents.iter().map(move |(&child, &board)| (screen, child, board)))
            .collect()
    }

    pub(super) fn set_parents_vec(&mut self, parents: Vec<(usize, usize, usize)>) {
        for edits in self.screens.values_mut() { edits.parents.clear(); }
        for (screen, child, board) in parents {
            self.screens.entry(screen).or_default().parents.insert(child, board);
        }
    }

    pub(super) fn orders_vec(&self) -> Vec<(usize, Vec<usize>)> {
        self.screens.iter()
            .filter_map(|(&screen, edits)| Some((screen, edits.order.clone()?)))
            .collect()
    }

    pub(super) fn set_orders_vec(&mut self, orders: Vec<(usize, Vec<usize>)>) {
        for edits in self.screens.values_mut() { edits.order = None; }
        for (screen, order) in orders {
            self.screens.entry(screen).or_default().order = Some(order);
        }
    }
}

#[derive(Default)]
pub(super) struct MenuTop {
    drawn: Option<(u64, usize, u32, f32)>,
    /// the Dialog over the drawn Screen, while one is up.
    dialog: Option<Dialog>,
    /// the Screen's own layers drawing the Dialog's model, off meanwhile.
    dialog_owners: Vec<usize>,
    idol_revealing: bool,
    /// the Idols List page is shown, not one idol's description.
    idols_list: bool,
    /// Fuse Weapons' phase (`FUSE_PHASE`).
    fuse_phase: u32,
    controls_page: ControlsPage,
    bottom_controls: Option<(u64, u32)>,
    bottom_hidden: Option<Vec<(u32, Vec<u8>)>>,
    controls_list: ControlsList,
    physics: Option<PhysicsCall>,
    drag_target: Option<(u32, [f32; 2])>,
    parts: Vec<Part>,
    /// Per-Screen dev editor rules, visibility, Boards and stacking orders (ADR 0019).
    edits: LayoutEdits,
    /// a Tile's copy each step of `draw_order` replays, by the same index;
    /// none for a step drawn where its part is.
    tile_places: Vec<Option<[f32; 4]>>,
    /// this frame's stacking of every part, back to front: the game's
    /// order with the edited Screen's saved order over it.
    layer_order: Vec<usize>,
    /// whether the edited Screen has a saved order.
    ordered: bool,
    draw_order: Vec<usize>,
    batch_next: usize,
    native: Vec<(u32, Vec<u8>)>,
    /// where this frame has the Screen's sliding card (`SLIDING_CARDS`).
    card_slide: Option<CardSlide>,
    clip: Option<(Placement, bool)>,
    scissor_back: Option<(u32, [u8; 16])>,
    pointer: Option<[f32; 2]>,
    hit_frame: Option<u64>,
    retrying_hit: bool,
    candidates: Vec<(usize, (f32, f32))>,
    candidate: usize,
    active: Option<(usize, u32, u32, bool)>,
    passthrough: bool,
    started: u64,
    duration: u64,
    /// the top's text being drawn is the Fiend's Cauldron's hint line,
    /// placed by its Hint rule (see cauldron_hint).
    pub(super) cauldron_font: bool,
    pub(super) font_back: Option<(u32, [u8; 16])>,
    text_parent: Option<Box<Saved>>,
    drawing_text: bool,
    /// Chapter Select's Rows: the chapter number of each part from
    /// `CHAPTER_FIRST_ROW` on, the scroll shown and the one it eases to (in
    /// Rows, fractional), how many are open and fit, the chapter last
    /// outlined, and the List's camera this frame.
    chapter_rows: Vec<u32>,
    chapter_scroll: f32,
    chapter_target: f32,
    chapter_span: (usize, usize),
    chapter_outlined: Option<u32>,
    chapter_lens: Option<ListLens>,
    pub(super) grab: Option<usize>,
    pub(super) blocked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdolGroup { Counters, Back, Launcher, Fountain, Eggs }

impl IdolGroup {
    /// whether the group draws this mesh node of this model. The counters'
    /// model `MenColVisionBt0005` also holds the bottom screen's scenery:
    /// its pedestal goes with the fountain and its rail with the eggs; its
    /// curtain (`NN_B0002`, `NN_B0000`) and ground (`NN_B0004`) stay off,
    /// the top's own scene being behind, and with the ground the
    /// fountain's mist (`MN_B0001`), a band that ends where the bottom
    /// screen did.
    fn shows(self, name: &str, node: &str) -> bool {
        match (self, name) {
            (Self::Counters, "MenColVisionBt0005") => matches!(node, "BL_B0000" | "coin" | "NN_B00010" | "NN_B0006"),
            (Self::Counters, "MenColVisionBt0007") => true,
            (Self::Back, "MenColVisionBt9999") => true,
            (Self::Launcher, "MenColVisionBt0000" | "MenColVisionBt0001" | "MenColVisionBt0002" | "MenColVisionBt0003") => true,
            (Self::Fountain, "MenColVisionBt0006") => node != "MN_B0001",
            (Self::Fountain, "MenColVisionBt0005") => node == "NN_B0007",
            (Self::Eggs, "MenColVisionBt0002") => true,
            (Self::Eggs, "MenColVisionBt0005") => node == "NN_B0005",
            _ => false,
        }
    }

    /// whether any of this model's nodes are the group's.
    fn owns(self, name: &str) -> bool {
        match self {
            Self::Counters => matches!(name, "MenColVisionBt0005" | "MenColVisionBt0007"),
            _ => self.shows(name, ""),
        }
    }

    /// the launcher and the scenery around it keep the game's depth,
    /// shading and translucent pass, and the scenery takes no touches.
    fn scenery(self) -> bool {
        matches!(self, Self::Fountain | Self::Eggs)
    }

    fn uncut(self) -> bool {
        !matches!(self, Self::Counters)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Counters => "Counters", Self::Back => "Back", Self::Launcher => "Launcher",
            Self::Fountain => "Fountain", Self::Eggs => "Egg queue",
        }
    }
}

#[derive(Clone)]
struct Part {
    place: Placement,
    visible: bool,
    /// the game's own top-screen drawing: the details card or the scene
    /// behind a menu. it is placed by `begin`, not drawn as a Control.
    backdrop: bool,
    top: bool,
    model: Option<&'static str>,
    idol: Option<IdolGroup>,
    chapter: bool,
    /// the game's choice box, over whatever Screen is drawn (`Dialog`).
    dialog: bool,
}

impl Part {
    // Only split top text replays. Mesh-only parts, scrolling Rows and
    // the native backdrop have their own clipping contracts.
    fn text_source(&self, index: usize) -> Option<[f32; 2]> {
        (self.top && !self.backdrop && self.model.is_none() && self.idol.is_none()
            && !self.dialog && !(self.chapter && chapter_scenery(index)))
            .then_some([self.place.from[2], self.place.from[3]])
    }

    fn file_book(&self) -> Option<usize> {
        match self.model {
            Some("MenSelfileBt0000") => Some(0),
            Some("MenSelfileBt0001") => Some(1),
            Some("MenSelfileBt0002") => Some(2),
            _ => None,
        }
    }

    fn hit(&self, point: [f32; 2]) -> bool {
        inside(point, self.place.to)
    }
}

impl MenuTop {
    /// the screen and layer an edit to shown layer `index` is saved under;
    /// the Dialog, appended after the Screen's own layers, is not saved.
    fn saved_as(&self, screen: usize, index: usize) -> Option<(usize, usize)> {
        if self.dialog.is_some_and(|dialog| dialog.part == index) { None } else { Some((screen, index)) }
    }

    fn file_select(&self) -> bool {
        self.active.map(|(index, ..)| index).or_else(|| self.drawn.map(|(_, index, ..)| index))
            .is_some_and(|index| index < ScreenTransform::scripted_len()
                && matches!(ScreenTransform::scripted(index).layout, LayoutKind::FileSelect))
    }

    fn part(&self, sequence: usize) -> Option<&Part> {
        // A draw order lists the Details card only when split layers replay
        // it last (its words skip the native pass then); otherwise the native
        // pass draws it and no replay may.
        self.parts.get(self.part_index(sequence)?).filter(|part| self.enabled(part) && (!part.backdrop || !self.draw_order.is_empty()))
    }

    /// Chapter Select's top layer a replay draws, by its `CHAPTER_LAYERS` index.
    fn chapter_top_layer(&self, sequence: usize) -> Option<usize> {
        let index = self.part_index(sequence)?;
        self.parts.get(index).filter(|part| part.chapter && part.top).map(|_| index)
    }

    fn padded_text(&self, step: usize) -> Option<(&LayerRule, [f32; 2])> {
        let screen = self.active?.0;
        let index = self.part_index(step / 8)?;
        let source = self.parts.get(index)?.text_source(index)?;
        let rule = self.edits.rule_ref(screen, index)?;
        (rule.clip_padding != [0.0; 4]).then_some((rule, source))
    }

    fn part_index(&self, sequence: usize) -> Option<usize> {
        if self.draw_order.is_empty() && self.active.is_none() { Some(sequence) } else { self.draw_order.get(sequence).copied() }
    }

    fn enabled(&self, part: &Part) -> bool {
        part.visible && self.available(part)
    }

    fn available(&self, part: &Part) -> bool {
        self.on_page(part) && !part.model.is_some_and(|model| self.controls_list.offscreen(model))
    }

    fn on_page(&self, part: &Part) -> bool {
        if self.idol_revealing && matches!(part.idol, Some(IdolGroup::Launcher | IdolGroup::Fountain)) {
            return false;
        }
        if fuse_dialog_part(part.model) && !part.top && !fuse_dialog(self.fuse_phase) { return false; }
        if fuse_board_part(part.model) && !part.top && fuse_dialog(self.fuse_phase) { return false; }
        if let Some(model) = part.model.filter(|m| m.starts_with("MenOptionControlBt")) {
            return self.controls_page.models.contains(&model);
        }
        true
    }

    /// The chapter a Chapter Select Row shows, by part index.
    fn row_chapter(&self, index: usize) -> Option<u32> {
        let part = self.parts.get(index)?;
        if !part.chapter || part.top { return None; }
        self.chapter_rows.get(index.checked_sub(CHAPTER_FIRST_ROW)?).copied()
    }
}

/// Chapter Select's List as one row: Rows follow `CHAPTER_LAYERS`, each cut
/// around its chapter's thumbnail.
const CHAPTER_FIRST_ROW: usize = CHAPTER_LAYERS.len();
/// A thumbnail with its outline, in bottom-screen pixels, around its bone.
const CHAPTER_ROW_SOURCE: [f32; 2] = [144.0, 90.0];
const CHAPTER_ROW_SCALE: f32 = 0.52;
const CHAPTER_ROW_GAP: f32 = 4.0;
/// The row's bottom edge, just above Back.
const CHAPTER_ROW_BOTTOM: f32 = 214.0;
/// The List model's skeleton, and its bones' world matrices (3x4, 48 bytes).
const MODEL_SKELETON: u32 = 0x22C;
const SKELETON_WORLD: u32 = 0x40;

/// Where the visible Rows go: their row index and box, `scroll` Rows
/// (fractional while it glides) along, and how many fit `width` whole.
/// A Row part-way in at either end is still placed, so the next chapter
/// shows at the right edge before the wheel reaches it. A short List starts
/// at the left.
fn chapter_slots(width: f32, count: usize, scroll: f32) -> (Vec<(usize, [f32; 4])>, usize) {
    let size = CHAPTER_ROW_SOURCE.map(|value| value * CHAPTER_ROW_SCALE);
    let pitch = size[0] + CHAPTER_ROW_GAP;
    let fit = (((width - CHAPTER_ROW_GAP) / pitch).floor() as usize).max(1);
    let scroll = scroll.clamp(0.0, count.saturating_sub(fit) as f32);
    let first = scroll.floor() as usize;
    // every Row that starts inside the window, the next one peeking in at
    // the right edge before the wheel reaches it
    let end = count.min(((width - CHAPTER_ROW_GAP) / pitch + scroll).ceil() as usize);
    let slots = (first..end).map(|row| {
        (row, [CHAPTER_ROW_GAP + (row as f32 - scroll) * pitch, CHAPTER_ROW_BOTTOM - size[1], size[0], size[1]])
    }).collect();
    (slots, fit)
}

/// One frame of the row's glide toward where the wheel or keys sent it:
/// a share of the way each frame, settling exactly once close.
fn ease_scroll(shown: f32, target: f32) -> f32 {
    const SHARE: f32 = 0.3;
    let next = shown + (target - shown) * SHARE;
    if (target - next).abs() < 0.005 { target } else { next }
}

/// The bottom camera as a Row's placed drawing uses it: where a world
/// position draws on the bottom screen, read from the camera every frame
/// rather than measured. A Row's source must follow its art exactly, or the
/// art slides in its slot each time the game scrolls its own List.
#[derive(Clone, Copy)]
struct ListLens {
    /// 3x4 view at camera +0x3C, 4x4 projection at +0x6C.
    view: [f32; 12],
    projection: [f32; 16],
    /// the lens's widening, which `cropped_projection` undoes.
    widen: f32,
    /// the camera's own screen, in pixels.
    size: [f32; 2],
}

impl ListLens {
    fn of(system: &mut System, drawing: u32) -> Option<Self> {
        let screen = read_word(system, drawing + 0x58);
        Self::at(system, drawing, screen, [320.0, 240.0])
    }

    /// The camera a drawing's scene keeps for one of its screens.
    fn at(system: &mut System, drawing: u32, screen: u32, size: [f32; 2]) -> Option<Self> {
        let scene = read_word(system, drawing + 0x40);
        let camera = read_word(system, scene + SCENE_CAMERAS + screen * 4);
        if camera == 0 || !system.memory.is_readable(camera, 0xAC) { return None; }
        let mut floats = |at: u32, out: &mut [f32]| for (index, value) in out.iter_mut().enumerate() {
            *value = f32::from_bits(read_word(system, camera + at + index as u32 * 4));
        };
        let (mut view, mut projection) = ([0.0; 12], [0.0; 16]);
        floats(0x3C, &mut view);
        floats(0x6C, &mut projection);
        let widen = super::lens_widen(system, camera, size);
        Some(Self { view, projection, widen, size })
    }

    /// The camera's own screen's pixel a world position draws at. The bottom's
    /// projection is turned: its first row goes up the screen from the
    /// bottom, its second across from the right edge.
    fn pixel(&self, at: [f32; 3]) -> [f32; 2] {
        let point = [at[0], at[1], at[2], 1.0];
        let view: Vec<f32> = (0..3).map(|row| (0..4).map(|column| self.view[row * 4 + column] * point[column]).sum()).collect();
        let view = [view[0], view[1], view[2], 1.0];
        let clip = |row: usize| (0..4).map(|column| self.projection[row * 4 + column] * view[column]).sum::<f32>();
        let w = clip(3);
        if w.abs() < 1e-6 { return [f32::NAN; 2]; }
        let up = clip(0) / w;
        let across = clip(1) / w * self.widen;
        [self.size[0] * 0.5 * (1.0 - across), self.size[1] * 0.5 * (1.0 - up)]
    }
}

/// The native bottom-screen rectangle a model's shown meshes cover, for the
/// meshes whose node `owned` takes: each mesh's shape box (CGFX `SOBJ`
/// shape `+0x1C`, an oriented box) carried by its bone's world matrix and
/// the camera, its depth too when `deep`, which only a solid model has.
/// None when no owned mesh shows.
fn mesh_rect(system: &mut System, model: u32, lens: &ListLens, deep: bool, owned: impl Fn(&str) -> bool) -> Option<[f32; 4]> {
    let cmdl = read_word(system, model + 8);
    let dictionary = read_word(system, cmdl + 0xD0);
    let skeleton = read_word(system, model + MODEL_SKELETON);
    if cmdl == 0 || !system.memory.is_readable(skeleton, SKELETON_WORLD + 4) { return None; }
    let named = dictionary != 0;
    let dictionary = cmdl + 0xD0 + dictionary;
    let flags = read_word(system, model + MODEL_NODES);
    let node_count = if named { read_word(system, dictionary + 8).min(read_word(system, model + MODEL_NODES + 4).wrapping_sub(flags) / 8) } else { 0 };
    let (shape_count, shapes) = (read_word(system, cmdl + 0xC4), read_word(system, cmdl + 0xC8));
    let shapes = cmdl + 0xC8 + shapes;
    let world = read_word(system, skeleton + SKELETON_WORLD);
    let float = |system: &mut System, at: u32| f32::from_bits(read_word(system, at));
    let mut rect: Option<[f32; 4]> = None;
    let meshes = super::model_meshes(system, model);
    let nodeless = super::nodeless(system, &meshes);
    for (index, mesh) in meshes.into_iter().enumerate() {
        if read_word(system, mesh + 0x24) & 0xFF == 0 { continue; }
        if nodeless {
            if !owned(&super::mesh_label(index)) { continue; }
        } else {
            let node = read_word(system, mesh + 0x24) >> 16;
            if node >= node_count || read_word(system, flags + node * 8 + 4) & 0xFF == 0 { continue; }
            let at = dictionary + 0x24 + node * 0x10;
            let name_at = at.wrapping_add(read_word(system, at));
            if !owned(&c_string(system, name_at)) { continue; }
        }
        let shape = read_word(system, mesh + 0x18);
        if shape >= shape_count { continue; }
        let shape = (shapes + shape * 4).wrapping_add(read_word(system, shapes + shape * 4));
        let obb = (shape + 0x1C).wrapping_add(read_word(system, shape + 0x1C));
        let subs = (shape + 0x30).wrapping_add(read_word(system, shape + 0x30));
        let sub = subs.wrapping_add(read_word(system, subs));
        let bones = (sub + 4).wrapping_add(read_word(system, sub + 4));
        if !system.memory.is_readable(obb, 0x40) || read_word(system, sub) == 0 { continue; }
        let bone = read_word(system, bones);
        let matrix = world + bone * 48;
        if bone > 255 || !system.memory.is_readable(matrix, 48) { continue; }
        let m: Vec<f32> = (0..12).map(|index| float(system, matrix + index * 4)).collect();
        let center: Vec<f32> = (0..3).map(|index| float(system, obb + 4 + index * 4)).collect();
        let axes: Vec<f32> = (0..9).map(|index| float(system, obb + 0x10 + index * 4)).collect();
        let size: Vec<f32> = (0..3).map(|index| float(system, obb + 0x34 + index * 4)).collect();
        for corner in 0..if deep { 8 } else { 4 } {
            let sign: [f32; 3] = std::array::from_fn(|axis| if corner >> axis & 1 == 0 { -0.5 } else { 0.5 });
            let local: Vec<f32> = (0..3).map(|row| center[row]
                + (0..if deep { 3 } else { 2 }).map(|axis| axes[row * 3 + axis] * size[axis] * sign[axis]).sum::<f32>()).collect();
            let at: [f32; 3] = std::array::from_fn(|row| (0..3).map(|column| m[row * 4 + column] * local[column]).sum::<f32>() + m[row * 4 + 3]);
            let [x, y] = lens.pixel(at);
            if !(x.is_finite() && y.is_finite()) { continue; }
            rect = Some(match rect {
                None => [x, y, x, y],
                Some([a, b, c, d]) => [a.min(x), b.min(y), c.max(x), d.max(y)],
            });
        }
    }
    rect.map(|[left, top, right, bottom]| [left, top, right - left, bottom - top])
}

/// HARNESS: the native rectangle each bottom node layer of the shown
/// Screen covers, by `mesh_rect`.
pub fn layer_rects(system: &mut System) -> Vec<(String, Option<[f32; 4]>)> {
    let Some(mouse) = system.aim_mouse.as_ref() else { return Vec::new() };
    let Some(bottom) = mouse.bottom_scene else { return Vec::new() };
    let Some(index) = mouse.menu_top.drawn.map(|(_, index, ..)| index) else { return Vec::new() };
    let Some(lens) = ListLens::of(system, bottom) else { return Vec::new() };
    let mut out = Vec::new();
    for &(layer, owner, _) in bottom_layers(index) {
        let mut rect: Option<[f32; 4]> = None;
        for (_, model, name, _) in super::scene_models(system) {
            let owns = owner.strip_suffix('*').map_or(owner == name, |prefix| name.starts_with(prefix));
            if !owns { continue; }
            if let Some(r) = mesh_rect(system, model, &lens, false, |node| top_layer(bottom_layers(index), &name, node) == Some(layer)) {
                rect = Some(rect.map_or(r, |other| union(other, r)));
            }
        }
        out.push((layer.to_owned(), rect));
    }
    out
}

/// Where each of the edited Scripted Menu's layers shows its meshes on the
/// top screen, by layer index, for the layout editor to outline instead of
/// the layer's box, which is often much larger. The upper screen's art can
/// hang past its box and still draws whole, so it is followed to the window's
/// edges. A bottom Control stops at its box, which is where it takes clicks:
/// its mesh can have wide clear edges, unless it is a `whole_card`. None for a layer without meshes of its
/// own (words, Chapter Select's cuts) or with none in reach.
pub fn art_rects(system: &mut System) -> Vec<Option<[f32; 4]>> {
    let Some(mouse) = system.aim_mouse.as_ref() else { return Vec::new() };
    let (Some(screen), Some(bottom)) = (mouse.editor_scripted_index(), mouse.bottom_scene) else { return Vec::new() };
    let window = mouse.top_size().bounds();
    // each layer's label, its Placement, whether the top camera draws it and
    // what its outline stays within
    let parts: Vec<_> = mouse.menu_top.parts.iter().map(|part| {
        let label = part.model.filter(|_| !part.backdrop && !part.dialog && !part.chapter && part.idol.is_none());
        (label, part.place, part.top, if part.top || whole_card(screen, part.model) { window } else { part.place.to })
    }).collect();
    let (top, bottom) = (ListLens::at(system, bottom, TOP_CAMERA, [400.0, 240.0]), ListLens::of(system, bottom));
    let models = super::scene_models(system);
    parts.into_iter().map(|(label, place, on_top, within)| {
        let (label, lens) = (label?, if on_top { top? } else { bottom? });
        let mut native: Option<[f32; 4]> = None;
        for (_, model, name, nodes) in &models {
            if !nodes.iter().any(|(node, shown)| *shown && editor::layer_owns(screen, label, name, node)) { continue; }
            let Some(rect) = mesh_rect(system, *model, &lens, true, |node| editor::layer_owns(screen, label, name, node)) else { continue };
            native = Some(native.map_or(rect, |other| union(other, rect)));
        }
        // words have no mesh: the box their anchors are in stands for them
        let native = native.or_else(|| top_words(screen).find(|&(name, _)| name == label).map(|(_, area)| area));
        let [x, y, width, height] = match top_cut(screen, Some(label)) { Some(cut) => intersection(native?, cut)?, None => native? };
        let ([left, top], [right, bottom]) = (place.map_point([x, y]), place.map_point([x + width, y + height]));
        let (left, top) = (left.max(within[0]), top.max(within[1]));
        let (width, height) = (right.min(within[0] + within[2]) - left, bottom.min(within[1] + within[3]) - top);
        (width >= 1.0 && height >= 1.0).then_some([left, top, width, height])
    }).collect()
}

/// What two rectangles share, if anything.
fn intersection(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let (left, top) = (a[0].max(b[0]), a[1].max(b[1]));
    let (width, height) = ((a[0] + a[2]).min(b[0] + b[2]) - left, (a[1] + a[3]).min(b[1] + b[3]) - top);
    (width > 0.0 && height > 0.0).then_some([left, top, width, height])
}

/// The smallest rectangle around two.
fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let (left, top) = (a[0].min(b[0]), a[1].min(b[1]));
    [left, top, (a[0] + a[2]).max(b[0] + b[2]) - left, (a[1] + a[3]).max(b[1] + b[3]) - top]
}

/// The slot of a scene's top-screen camera (`SCENE_CAMERAS`).
const TOP_CAMERA: u32 = 0;

/// HARNESS: the native rectangle each node of a bottom model covers, by
/// `mesh_rect`.
pub fn node_rects(system: &mut System, name: &str) -> Vec<(String, Option<[f32; 4]>)> {
    let Some(bottom) = system.aim_mouse.as_ref().and_then(|mouse| mouse.bottom_scene) else { return Vec::new() };
    let Some(lens) = ListLens::of(system, bottom) else { return Vec::new() };
    let Some((_, model, _, nodes)) = super::scene_models(system).into_iter().find(|(_, _, model, _)| model == name) else { return Vec::new() };
    nodes.into_iter().map(|(node, _)| {
        let rect = mesh_rect(system, model, &lens, false, |owned| owned == node);
        (node, rect)
    }).collect()
}

/// Open chapters, by number, with their thumbnails' centers on the bottom
/// screen as the game has scrolled them this frame. Locked chapters' mesh
/// nodes are hidden by the game.
fn chapter_list(system: &mut System, bottom: u32, lens: ListLens) -> Vec<(u32, [f32; 2])> {
    let scene = read_word(system, bottom + 0x40);
    let layers = read_word(system, scene + SCENE_LAYERS);
    for layer in BOTTOM_LAYERS {
        let list = read_word(system, layers + layer * LAYER_SIZE + 4);
        if list == 0 { continue; }
        let (start, end) = (read_word(system, list + 0x18), read_word(system, list + 0x1C));
        if end < start || end - start > 0x1000 { continue; }
        for at in (start..end).step_by(4) {
            let model = read_word(system, at);
            if model_name(system, model) == "MenStageselectBt0000" { return chapter_bones(system, model, lens); }
        }
    }
    Vec::new()
}

fn chapter_bones(system: &mut System, model: u32, lens: ListLens) -> Vec<(u32, [f32; 2])> {
    let cmdl = read_word(system, model + 8);
    let dictionary = read_word(system, cmdl + 0xD0);
    let skeleton = read_word(system, model + MODEL_SKELETON);
    if dictionary == 0 || !system.memory.is_readable(skeleton, SKELETON_WORLD + 4) { return Vec::new(); }
    let dictionary = cmdl + 0xD0 + dictionary;
    let nodes = read_word(system, model + MODEL_NODES);
    let count = read_word(system, dictionary + 8).min(read_word(system, model + MODEL_NODES + 4).wrapping_sub(nodes) / 8);
    let mut open = Vec::new();
    for node in 0..count {
        let at = dictionary + 0x24 + node * 0x10;
        let name_at = at.wrapping_add(read_word(system, at));
        let name = c_string(system, name_at);
        let number = name.strip_prefix("ML_B").filter(|digits| digits.len() == 4).and_then(|digits| digits.parse::<u32>().ok());
        if let Some(number) = number.filter(|_| read_word(system, nodes + node * 8 + 4) != 0) { open.push(number); }
    }
    // the skeleton's SOBJ names its bones in the order of their matrices
    let sobj = read_word(system, skeleton + 8);
    let bones = sobj + 0x1C;
    let bones = bones.wrapping_add(read_word(system, bones));
    let world = read_word(system, skeleton + SKELETON_WORLD);
    let bone_count = read_word(system, bones + 8).min(64);
    let names: Vec<String> = (0..bone_count).map(|bone| {
        let at = bones + 0x24 + bone * 0x10;
        let name_at = at.wrapping_add(read_word(system, at));
        c_string(system, name_at)
    }).collect();
    open.into_iter().filter_map(|number| {
        let bone = names.iter().position(|name| *name == format!("ML_B{number:04}"))? as u32;
        let matrix = world + bone * 48;
        if !system.memory.is_readable(matrix, 48) { return None; }
        let at = [0xC, 0x1C, 0x2C].map(|at| f32::from_bits(read_word(system, matrix + at)));
        Some((number, lens.pixel(at))).filter(|(_, center)| center.iter().all(|value| value.is_finite()))
    }).collect()
}

/// Node layers drawn behind an earlier layer of their table, as the game
/// draws them: (model, layer, the layer it goes under). Idols' white panel
/// reaches under the Title bar's band, which a cut at its box hid.
const UNDER_LAYERS: &[(&str, &str, &str)] = &[("MenColViewerBt0000", "Description", "Title bar")];

/// `full`, the game's stacking back to front, rearranged by `saved`: its
/// parts in its order, and any part it does not name after the part it
/// follows in `full` (at the back when none does).
fn merge_order(full: &[usize], saved: Option<&[usize]>) -> Vec<usize> {
    let Some(saved) = saved else { return full.to_vec() };
    let mut order: Vec<usize> = Vec::with_capacity(full.len());
    for &part in saved {
        if full.contains(&part) && !order.contains(&part) { order.push(part); }
    }
    for (at, &part) in full.iter().enumerate() {
        if order.contains(&part) { continue; }
        let after = full[..at].iter().rev().find_map(|earlier| order.iter().position(|placed| placed == earlier));
        order.insert(after.map_or(0, |position| position + 1), part);
    }
    order
}

/// The parts' drawing order, back to front. `details_front` keeps the
/// leftover top replay over everything: a Board's Details card is its
/// words, beside the Controls. A Group's leftover is scenery (the Vault's
/// item picture), so it stays with the top's layers, behind the Controls.
#[cfg(test)]
fn draw_order(system: &mut System, bottom: u32, parts: &[Part], replay_details: bool, details_front: bool, screen: usize) -> Vec<usize> {
    let mut order = full_order(system, bottom, parts, details_front, screen);
    order.retain(|&index| drawable(&parts[index], replay_details)
        && system.aim_mouse.as_ref().is_none_or(|mouse| mouse.menu_top.enabled(&parts[index])));
    order
}

/// whether a part replays from the draw order: the Details card only when
/// split layers replay it.
fn drawable(part: &Part, replay_details: bool) -> bool {
    !part.backdrop || replay_details
}

/// Every part's place in the game's stacking, back to front, whether it
/// draws this frame or not: the order the editor's layer list shows.
fn full_order(system: &mut System, bottom: u32, parts: &[Part], details_front: bool, screen: usize) -> Vec<usize> {
    let (layers_above, layers_below) = (top_layers(screen), bottom_layers(screen));
    let words: Vec<&str> = top_words(screen).map(|(name, _)| name).collect();
    let names = bottom_model_names(system, bottom);
    let mut order: Vec<usize> = (0..parts.len()).collect();
    // each key searches the names: work it out once per part
    order.sort_by_cached_key(|&index| {
        let part = &parts[index];
        // The leftover goes over the top's node layers, the hint band over
        // it (the Vault's item picture runs under it), and the heart
        // counter over all of them (the Solo Hub's hall).
        if part.top {
            let leftovers = part.model.is_none() || split_from(screen, part.model) == Some(super::screen_transform::LEFTOVER);
            if leftovers && details_front {
                // the leftover's own pieces under it, and its words over it
                let words = part.model.is_some_and(|name| words.contains(&name));
                return (usize::MAX, if part.model.is_none() { usize::MAX - 1 } else if words { usize::MAX } else { index });
            }
            // node layers in their table's order, whatever their indices
            if let Some(at) = part.model.and_then(|name| layers_above.iter().position(|&(layer, ..)| layer == name)) { return (0, at); }
            // Chapter Select's scenery is under its words and picture
            if part.chapter && chapter_scenery(index) { return (0, 1); }
            return (0, layers_above.len() + match part.model {
                None if part.backdrop => 1,
                None => 3,
                Some("MenCmnUpHeart0000") => 4,
                // words were the leftover's, over its meshes
                Some(name) if words.contains(&name) => 2,
                Some(_) => 0,
            });
        }
        // Idol Toss's scenery is behind its bowl and Controls.
        if let Some(group) = part.idol { return (1, usize::from(!group.scenery())); }
        // A node layer draws where its model does, in its table's order.
        if let Some(at) = part.model.and_then(|name| layers_below.iter().position(|&(layer, ..)| layer == name)) {
            let (layer, owner, _) = layers_below[at];
            let under = UNDER_LAYERS.iter().find(|&&(model, name, _)| model == owner && name == layer)
                .and_then(|&(_, _, over)| layers_below.iter().position(|&(name, ..)| name == over));
            return (1 + names.iter().position(|model| model == owner).unwrap_or(0), under.map_or(at * 2 + 1, |over| over * 2));
        }
        (1 + part.model.and_then(|name| names.iter().position(|model| model == name)).unwrap_or(0), 0)
    });
    order
}

/// the names of the bottom scene's models, back to front
fn bottom_model_names(system: &mut System, bottom: u32) -> Vec<String> {
    bottom_models(system, bottom).into_iter().map(|(name, _)| name).collect()
}

/// the bottom screen's models, each by name and where it is
fn bottom_models(system: &mut System, bottom: u32) -> Vec<(String, u32)> {
    let scene = read_word(system, bottom + 0x40);
    let layers = read_word(system, scene + SCENE_LAYERS);
    let mut names = Vec::new();
    for layer in BOTTOM_LAYERS {
        let list = read_word(system, layers + layer * LAYER_SIZE + 4);
        if list == 0 { continue; }
        let (start, end) = (read_word(system, list + 0x18), read_word(system, list + 0x1C));
        if end >= start && end - start <= 0x1000 {
            for at in (start..end).step_by(4) {
                let model = read_word(system, at);
                names.push((model_name(system, model), model));
            }
        }
    }
    names
}

fn fitted(from: [f32; 4], area: [f32; 4]) -> Placement {
    let scale = (area[2] / from[2]).min(area[3] / from[3]);
    let (width, height) = (from[2] * scale, from[3] * scale);
    Placement { from, to: [area[0] + (area[2] - width) * 0.5, area[1] + (area[3] - height) * 0.5, width, height] }
}

fn inside(point: [f32; 2], rect: [f32; 4]) -> bool {
    point.into_iter().enumerate().all(|(axis, value)| value.is_finite() && value >= rect[axis] && value < rect[axis] + rect[axis + 2])
}

fn mapped(point: [f32; 2], from: [f32; 4], to: [f32; 4]) -> (f32, f32) {
    let [x, y] = Placement { from, to }.map_point(point);
    (x, y)
}

// Avoid dropping an exact native pixel to the previous row after a float
// round trip through the frontend's 400-pixel coordinate space.
fn touch_point(point: (f32, f32)) -> (f32, f32) {
    let pixel = |value: f32, limit: f32| {
        let rounded = value.round();
        (if (value - rounded).abs() < 0.0001 { rounded } else { value }).clamp(0.0, limit)
    };
    (pixel(point.0, 319.0), pixel(point.1, 239.0))
}

/// the two hashes the game's Back buttons report.
const BACK: u32 = 0x9A07E025;
const OPTIONS_BACK: u32 = 0x928BEAA4;

pub(super) fn button_hash(model: &str) -> Option<u32> {
    Some(match model {
        "MenSelfileBt0000" => FILE_PARTS[0], "MenSelfileBt0001" => FILE_PARTS[1],
        "MenSelfileBt0002" => FILE_PARTS[2], "MenSelfileBt0003" => FILE_PARTS[3],
        "MenSelfileBt0004" => FILE_PARTS[4],
        "MenSgHomeBt0001" => 0x94CE5E14, "MenSgHomeBt0002" => 0x79BCE02D,
        "MenSgHomeBt0003" => 0x38C8C232, "MenSgHomeBt0004" => 0xED263933,
        "MenSgHomeBt0005" => 0x71966FCC, "MenSgHomeBt0006" => 0x4F73A4C0,
        "MenTopBt0000" => 0xFD90A21D, "MenTopBt0001" => 0x2E49363F,
        "MenTopBt0002" => 0xE2DCC735, "MenTopBt0003" => 0xE250C577,
        "MenTopBt0004" => 0x5407F273, "MenTopBt0005" => 0xD929D345,
        "MenTopBt0006" => 0x9A07E025, "MenTopBt0007" => 0x4A7AE3E3,
        "MenAlterBt0001" => 0x1B80430F, "MenAlterBt0002" => 0xC59BD435,
        "MenAlterBt0003" => 0xE43D88E9, "MenAlterBt0004" => 0x71966FCC,
        "MenOptionTopBt0001" => 0x6C7DCDF1, "MenOptionTopBt0002" => 0x53977FC2,
        "MenOptionTopBt0003" => 0xFB57B10C,
        "MenTrymissionBt0001" => 0xE50FA312, "MenTrymissionBt0002" => 0xADD1FD65,
        "MenTrymissionBt0003" => 0x71966FCC,
        "MenCollectionTopBt0001" => 0xE1D05CA4, "MenCollectionTopBt0002" => 0x0A9FA648,
        "MenCollectionTopBt0005" => 0xABC93BCF, "MenCollectionTopBt0006" => 0x04E786EA,
        "MenCollectionTopBt0007" => 0x84D28812, "MenCollectionTopBt0003" => 0x9EC09AD0,
        "MenCollectionTopBt0009" => 0xBEA7E6CA,
        "MenEquipBt0001" => 0xA754BFE8, "MenEquipBt0002" => 0xCE77C7CF,
        "MenSgHomeBt9999" | "MenAlterBt9999" | "MenTrymissionBt9999" | "CmnBack0000" | "MenEquipBt9999" => 0x9A07E025,
        "MenOptionTopBt9999" => 0x928BEAA4,
        "MenOptionOtherBt0001" => 0x49C14849,
        "MenOptionOtherBt0002" => 0xF28BAA60,
        "MenOptionOtherBt0003" => 0x817C63BB,
        "MenOptionOtherBt0004" => 0x9E610C53,
        "MenOptionControlBt0001" => 0xDE4F96DF,
        "MenOptionControlBt0002" => 0x56866028,
        "MenOptionControlBt0006" => 0xFB565F88,
        "MenOptionControlBt0003" => 0x4A0F894B,
        "MenOptionControlBt0004" => 0x8D79D12E,
        "MenOptionControlBt0007" => 0x4A0C9579,
        "MenOptionControlBt0008" => 0x4998C4E7,
        "MenOptionControlBt0005" => 0x49B8FADA,
        "MenOptionCtlTpenBt0001" => 0xE84BA0DD,
        "MenOptionCtlTpenBt0002" => 0x21E46FF0,
        "MenOptionOtherCaptionBt0001" => 0x6A1911BF,
        "MenOptionOtherCaptionBt0002" => 0xE76D363A,
        "MenOptionOtherCaptionBt0003" => 0xDD5F933C,
        "MenOptionSoundBt0002" => 0x6AFB5539,
        "MenOptionSoundBt0003" => 0xCD949985,
        "MenOptionSoundBt0004" => 0x002A0EEA,
        "MenOptionSoundBt0005" => 0x1C05D789,
        "MenOptionNameBt0001" => 0x4A41C1D7,
        "MenOptionNameBt9999" => 0x9A07E025,
        "MenSelnameBt0001" => 0x3837AABD,
        "MenSelnameBt0002" => 0x4F14658D,
        "MenSelnameBt9999" => 0x3B8915AB,
        "MenOptionOtherBt9999" | "MenOptionControlBt9999" |
        "MenOptionCtlTpenBt9999" | "MenOptionSoundBt9999" => 0x928BEAA4,
        "MenCmnWindowBt0000" => 0xB1EBC922,
        _ => return generated_row(model).map(|row| name_hash(row.body)),
    })
}

/// the hash the game knows a part by, from its body's name (0x001BA2B8):
/// boost's hash_combine over its signed bytes.
pub(super) fn name_hash(name: &str) -> u32 {
    name.bytes().fold(0u32, |hash, byte| {
        hash ^ (byte as i8 as i32 as u32).wrapping_add(0x9E37_79B9).wrapping_add(hash << 6).wrapping_add(hash >> 2)
    })
}

/// A Row the port adds to a Scripted Menu, copied from one of its own
/// (`zakuro_fs::menu::RowCopy`): drawn and placed as its own part, on its
/// source's page, after its source.
#[derive(Clone)]
pub(super) struct GeneratedRow {
    pub model: &'static str,
    /// its body in the menu's json; the game knows the part by its hash
    pub body: &'static str,
    /// that Row's body, and the body natively below it, which pad Up and
    /// Down reach from the copy on the bottom screen
    pub source_body: &'static str,
    pub below_body: &'static str,
}

macro_rules! generated_slot {
    ($model:literal, $body:literal) => {
        GeneratedRow { model: $model, body: $body, source_body: "auto", below_body: "test" }
    };
}

/// The generated parts. Each is also in its Screen's group table, after
/// the native parts, with its native box: parked below the screen, so that
/// the game's hit test finds it apart from its source. First the Rows the
/// More Controls page's submenus share, whose settings and art come and go
/// with the submenu (`generated_rows::submenus`), then the buttons that
/// open the HUD and System submenus.
pub(super) const GENERATED_ROWS: &[GeneratedRow] = &[
    generated_slot!("MenOptionControlBt0010", "kiurow01"),
    generated_slot!("MenOptionControlBt0011", "kiurow02"),
    generated_slot!("MenOptionControlBt0012", "kiurow03"),
    generated_slot!("MenOptionControlBt0013", "kiurow04"),
    generated_slot!("MenOptionControlBt0014", "kiurow05"),
    generated_slot!("MenOptionControlBt0015", "kiurow06"),
    generated_slot!("MenOptionControlBt0016", "kiurow07"),
    generated_slot!("MenOptionControlBt0017", "kiurow08"),
    generated_slot!("MenOptionControlBt0018", "kiurow09"),
    generated_slot!("MenOptionControlBt0019", "kiurow10"),
    generated_slot!("MenOptionControlBt0020", "kiurow11"),
    GeneratedRow { model: "MenOptionControlBt0021", body: "system",
        source_body: "touch", below_body: "opt" },
    GeneratedRow { model: "MenOptionControlBt0022", body: "hud",
        source_body: "touch", below_body: "opt" },
];

/// the generated Rows the submenus share, in order
pub(super) fn generated_slots() -> impl Iterator<Item = &'static GeneratedRow> {
    GENERATED_ROWS.iter().filter(|row| !generated_rows::submenus::button(row.body))
}

fn generated_row(model: &str) -> Option<&'static GeneratedRow> {
    GENERATED_ROWS.iter().find(|row| row.model == model)
}

/// More Controls' Rows sit 48 apart. A Row's box can be taller than its
/// art (Guide Arrow's adds 10 of margin above) or cut short (Autofire's
/// ends at Try It!); its art is the last 48 of it, from its top at most.
const MORE_CONTROLS_PITCH: f32 = 48.0;

fn row_art(box_: [f32; 4]) -> [f32; 4] {
    let height = box_[3].min(MORE_CONTROLS_PITCH);
    [box_[0], box_[1] + box_[3] - height, box_[2], height]
}

/// A Row shown in another Row's slot: its art at the slot Row's scale, top
/// on the slot's art top, cropped to the shorter of the two; not fitted to
/// the slot's box, which would shrink a taller Row such as Guide Arrow's
/// copies.
fn in_slot(from: [f32; 4], slot: Placement) -> Placement {
    let (art, room) = (row_art(from), row_art(slot.from));
    let scale = [slot.to[2] / slot.from[2], slot.to[3] / slot.from[3]];
    let height = art[3].min(room[3]);
    Placement {
        from: [art[0], art[1], art[2], height],
        to: [
            slot.to[0] + (art[0] - slot.from[0]) * scale[0],
            slot.to[1] + (room[1] - slot.from[1]) * scale[1],
            art[2] * scale[0],
            height * scale[1],
        ],
    }
}

const MORE_CONTROLS_ROWS: [&str; 4] = [
    "MenOptionControlBt0004", "MenOptionControlBt0008", "MenOptionControlBt0007", "MenOptionControlBt0003",
];

/// More Controls as a scrolling list. Credit: Darkshade's KIU v355 PC-recomp
/// handoff (`options_scroll_v308.c`, used with his permission) scrolls this
/// page the same way: four Rows shown, the selection kept in view
/// (`offset` follows it unless the bar is held), and a bar dragged or
/// wheeled through the same steps.
#[derive(Default)]
struct ControlsList {
    rows: Vec<&'static str>,
    track: Option<[f32; 4]>,
    offset: usize,
    shown: usize,
    outlined: Option<u32>,
    wheel: f32,
    grabbed: Option<f32>,
}

impl ControlsList {
    fn last(&self) -> usize {
        self.rows.len().saturating_sub(MORE_CONTROLS_ROWS.len())
    }

    fn offscreen(&self, model: &str) -> bool {
        self.rows.iter().position(|&row| row == model)
            .is_some_and(|row| !(self.shown..self.shown + MORE_CONTROLS_ROWS.len()).contains(&row))
    }

    fn scrollbar(&self) -> Option<[[f32; 4]; 2]> {
        let track = self.track?;
        let height = track[3] * MORE_CONTROLS_ROWS.len() as f32 / self.rows.len() as f32;
        let travel = track[3] - height;
        let thumb = [track[0], track[1] + travel * self.shown as f32 / self.last() as f32, track[2], height];
        Some([track, thumb])
    }

    fn drag(&mut self, y: f32, began: bool, track: [f32; 4], thumb: [f32; 4]) {
        if began {
            self.grabbed = Some(if (thumb[1]..thumb[1] + thumb[3]).contains(&y) { y - thumb[1] } else { thumb[3] * 0.5 });
        }
        if let Some(grab) = self.grabbed {
            let fraction = ((y - track[1] - grab) / (track[3] - thumb[3])).clamp(0.0, 1.0);
            self.offset = (fraction * self.last() as f32).round() as usize;
        }
    }

    fn scroll(&mut self, delta: f32) {
        self.wheel = (self.wheel + delta).clamp(-(self.last() as f32), self.last() as f32);
        let steps = self.wheel.trunc();
        self.wheel -= steps;
        self.offset = self.offset.saturating_add_signed(steps as isize).min(self.last());
    }

    /// The four native slots form the window. Each visible Row keeps its
    /// own source box, so the replay and hit test move together. `rows` are
    /// the open submenu's, in order; the page's others are not shown.
    fn place(&mut self, parts: &mut [Part], rows: &[&'static str], outlined: u32) {
        let native = MORE_CONTROLS_ROWS.map(|model| {
            parts.iter().position(|part| part.model == Some(model)).expect("More Controls slot")
        });
        let slots = native.map(|at| parts[at].place);
        let generated = |model: &str| generated_slots().any(|row| row.model == model);
        for part in parts.iter_mut() {
            if part.model.is_some_and(|model| (generated(model) || MORE_CONTROLS_ROWS.contains(&model)) && !rows.contains(&model)) {
                part.visible = false;
            }
        }
        let rows: Vec<usize> = rows.iter().filter_map(|&row| parts.iter().position(|part| part.model == Some(row))).collect();
        self.rows = rows.iter().filter_map(|&at| parts[at].model).collect();
        let last = self.last();
        self.offset = self.offset.min(last);
        if self.outlined != Some(outlined) {
            self.outlined = Some(outlined);
            if self.grabbed.is_none() {
                if let Some(row) = self.rows.iter().position(|model| button_hash(model) == Some(outlined)) {
                    let first = row.saturating_sub(slots.len() - 1);
                    self.offset = self.offset.clamp(first, row).min(last);
                }
            }
        }
        self.shown = self.offset;
        self.track = None;
        if rows == native { return; }
        if last > 0 {
            let right = slots.iter().map(|slot| slot.to[0] + slot.to[2]).fold(f32::NEG_INFINITY, f32::max);
            let top = slots.iter().map(|slot| slot.to[1]).fold(f32::INFINITY, f32::min);
            let bottom = slots.iter().map(|slot| slot.to[1] + slot.to[3]).fold(f32::NEG_INFINITY, f32::max);
            self.track = Some([right + 4.0, top, 12.0, bottom - top]);
        }
        for (&at, slot) in rows[self.shown..].iter().zip(slots) {
            parts[at].place = in_slot(parts[at].place.from, slot);
        }
    }
}

const TRY_IT: &str = "MenOptionControlBt0005";
const CONTROLS_BACK: &str = "MenOptionControlBt9999";

/// One ordered page. Only the prefix of setting Rows scrolls.
#[derive(Default)]
pub(super) struct ControlsPage {
    models: Vec<&'static str>,
    rows: usize,
    opener: Option<u32>,
}

impl ControlsPage {
    fn build(parts: &[Part], menus: &generated_rows::submenus::Submenus, more: bool) -> Self {
        let visible = |model: &&str| parts.iter().any(|part| part.visible && part.model == Some(*model));
        let mut page = Self::default();
        if more {
            let submenu = menus.submenu();
            page.opener = Some(name_hash(submenu.button().unwrap_or("opt")));
            if submenu == generated_rows::submenus::Submenu::MoreControls {
                page.models.extend(MORE_CONTROLS_ROWS.into_iter().filter(visible));
            }
            page.models.extend(menus.models().filter(visible));
            page.rows = page.models.len();
            page.models.extend([TRY_IT].into_iter().filter(visible));
        } else {
            page.models.extend(CONTROLS_BUTTONS.into_iter().filter(visible));
        }
        page.models.extend([CONTROLS_BACK].into_iter().filter(visible));
        page
    }

    pub(super) fn first(&self) -> Option<u32> {
        self.models.first().and_then(|model| button_hash(model))
    }

    pub(super) fn opener(&self) -> Option<u32> { self.opener }

    fn step(&self, from: u32, direction: NavigationDirection) -> Option<u32> {
        let from = if from == name_hash("returnAdd") { name_hash("return") } else { from };
        let len = self.models.len();
        if len == 0 { return None; }
        let at = self.models.iter().position(|model| button_hash(model) == Some(from));
        let next = match direction {
            NavigationDirection::Up => (at.unwrap_or(0) + len - 1) % len,
            NavigationDirection::Down => at.map_or(0, |i| (i + 1) % len),
            _ => return None,
        };
        button_hash(self.models[next])
    }
}

impl MenuTop {
    pub(super) fn controls_page(&self, menus: &generated_rows::submenus::Submenus) -> ControlsPage {
        ControlsPage::build(&self.parts, menus, true)
    }
}

/// Controls' first page, from its top
const CONTROLS_BUTTONS: [&str; 5] = [
    "MenOptionControlBt0001", "MenOptionControlBt0002", "MenOptionControlBt0006", "MenOptionControlBt0022", "MenOptionControlBt0021",
];

fn hint_of(index: usize) -> Option<[f32; 4]> {
    match index.checked_sub(ScreenTransform::scripted_len()) {
        Some(kind) => hint_extra(kind),
        None => ScreenTransform::scripted(index).layout.hint(),
    }
}

fn details_of(index: usize) -> bool {
    match index.checked_sub(ScreenTransform::scripted_len()) {
        Some(_) => true,
        None => ScreenTransform::scripted(index).layout.details(),
    }
}

/// Hints for the extra child pages past the registry's Scripted Menus.
fn hint_extra(kind: usize) -> Option<[f32; 4]> {
    match kind {
        0 | 3 | 4 => Some([0.0, 210.0, 400.0, 30.0]),
        5 => Some([0.0, 190.0, 400.0, 50.0]),
        _ => None,
    }
}

// Relative to the original one-screen menu sizes. Input uses these same boxes.
const CONTROL_SCALE: f32 = 0.6;
const HINT_SCALE: f32 = 0.7 * CONTROL_SCALE;

/// Birthday Entry's row: one mesh, cut into its Controls.
const BIRTHDAY_ENTRY: usize = 33;

/// Controls cut from one shared Board rather than separated meshes.
fn board_cut(index: usize) -> bool {
    (4..=11).contains(&index) || index == BIRTHDAY_ENTRY || armory_board(index)
}

/// Whether a cut Screen's Controls are also drawn cut at their boxes.
/// Other, Controls/More Controls, Reticle/Camera and Subtitles (4..=7) keep
/// their boxes for layout and touch but draw each Control whole: frames, the
/// Outline's bounce and Try It! reach past the boxes. Volume shares labels
/// and slider pieces in one mesh; Profile and the two dialogs draw their
/// words in the bottom text pass, which a whole draw skips; the Armory
/// Boards share one Board. Those stay cut.
fn drawn_cut(index: usize) -> bool {
    board_cut(index) && !(4..=7).contains(&index)
}

/// Whether one Control is drawn cut at its box. The Armory Boards draw their
/// Controls whole like the Options pages, so frames and Outlines reach past
/// the boxes, except the Controls whose words come from the bottom text pass
/// (`BOARD_TEXT`, such as Gear's Weapons card): that text follows the box,
/// not a whole draw's projection.
fn part_cut(index: usize, model: Option<&str>) -> bool {
    drawn_cut(index) && !(armory_board(index) && model.is_some() && !board_text(index, model))
}

/// Whether a cut Control is drawn past its box all the same: Armory Gear's
/// Weapons card, which runs off the bottom screen on three sides, its round
/// end and ornaments with it. On the top screen that edge showed as a slice.
/// It is drawn through `CARD_BAND`, which its words can follow, as is a
/// Control labelled in words (`WORD_CONTROLS`), whose plate also goes past
/// the bottom screen's edge.
fn whole_card(index: usize, model: Option<&str>) -> bool {
    armory_board(index) && model == Some("MenEquipBt0001") || word_control(index, model)
}

/// The bottom screen with half of it again on every side, about its middle.
const CARD_BAND: [f32; 4] = [-160.0, -120.0, 640.0, 480.0];

/// The top screen with half of it again on every side: what the leftover
/// top layer and the word layers are drawn through.
const TOP_BAND: [f32; 4] = [-200.0, -120.0, 800.0, 480.0];

/// The Idols Screen's top layer that is the Idol View, where an Orbit starts.
const IDOL_VIEW_LAYER: &str = "Idol";
/// what the pointer does with the Idol View (`idol_view_pointer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdolPointer { Hover, Orbit, Pan }

/// Zoom a wheel notch takes, of the game's 0..1.
const ZOOM_STEP: f32 = 0.1;

/// The node layers declared by the Screen's layout row.
fn top_layers(index: usize) -> &'static [super::screen_transform::TopLayer] {
    if index < ScreenTransform::scripted_len() { ScreenTransform::scripted(index).layout.top_layers() } else { &[] }
}

/// Whether a top node layer draws this mesh node of this model: it lists
/// the node, or no layer does and it owns the model's rest. A layer still
/// lists the nodes its pieces took (`TOP_SPLITS`), as its key names them.
fn layer_draws(screen: usize, label: &str, model: &str, node: &str) -> bool {
    let layers = top_layers(screen);
    let owns = |owner: &str| owner.strip_suffix('*').map_or(owner == model, |prefix| model.starts_with(prefix));
    let lists = |label: &str| layers.iter().any(|&(layer, owner, nodes)| layer == label && owns(owner) && nodes.contains(&node));
    if !lists(label) { return top_layer(layers, model, node) == Some(label); }
    !screen_rows(super::screen_transform::TOP_SPLITS, screen).filter(|&(parent, _)| parent == label)
        .any(|(_, pieces)| pieces.iter().any(|&piece| lists(piece) && top_cut(screen, Some(piece)).is_none()))
}

/// `layer_draws` for any of these layers. A replay asks it of every node the
/// scene has, and the answer comes from the layout tables alone, which never
/// change: so the layers that draw a node are found once and remembered.
fn any_layer_draws(screen: usize, labels: &[&str], model: &str, node: &str) -> bool {
    use std::collections::HashMap;
    type Nodes = HashMap<String, Vec<&'static str>>;
    thread_local!(static DRAWN_BY: std::cell::RefCell<HashMap<usize, HashMap<String, Nodes>>> = std::cell::RefCell::default());
    DRAWN_BY.with_borrow_mut(|screens| {
        let known = screens.get(&screen).and_then(|models| models.get(model)?.get(node));
        if let Some(layers) = known { return labels.iter().any(|label| layers.contains(label)); }
        let mut layers: Vec<&'static str> = Vec::new();
        for &(layer, ..) in top_layers(screen) {
            if !layers.contains(&layer) && layer_draws(screen, layer, model, node) { layers.push(layer); }
        }
        let drawn = labels.iter().any(|label| layers.contains(label));
        screens.entry(screen).or_default().entry(model.to_owned()).or_default().insert(node.to_owned(), layers);
        drawn
    })
}

/// The rows `rows` has for a Screen, by name.
fn screen_rows<T: Copy>(rows: &'static [(super::Screen, &'static str, T)], screen: usize) -> impl Iterator<Item = (&'static str, T)> {
    let id = (screen < ScreenTransform::scripted_len()).then(|| ScreenTransform::scripted(screen).id);
    rows.iter().filter(move |row| Some(row.0) == id).map(|&(_, name, row)| (name, row))
}

/// The native box a top layer shows of a mesh it shares, if it is cut, with
/// its card at rest.
fn top_cut(screen: usize, model: Option<&str>) -> Option<[f32; 4]> {
    screen_rows(super::screen_transform::TOP_CUTS, screen).find(|&(name, _)| Some(name) == model).map(|(_, cut)| cut)
}

/// Where a frame has a Screen's sliding card. It comes in over the native
/// screen's edge, so its pieces and words are cut there while it moves:
/// the edge is inside the window for a card laid out away from it.
#[derive(Clone, Copy, Debug)]
struct CardSlide {
    model: &'static str,
    /// how far from rest, in native pixels.
    by: [f32; 2],
}

impl CardSlide {
    fn of(system: &mut System, screen: usize, bottom: u32) -> Option<Self> {
        let (card, rest) = screen_rows(super::screen_transform::SLIDING_CARDS, screen).next()?;
        let lens = ListLens::at(system, bottom, TOP_CAMERA, [400.0, 240.0])?;
        let (_, model, ..) = super::scene_models(system).into_iter().find(|(_, _, name, _)| name == card)?;
        let [x, y, ..] = mesh_rect(system, model, &lens, false, |_| true)?;
        log::debug!("{card} at {x}, {y}");
        Some(Self { model: card, by: [x - rest[0], y - rest[1]] })
    }

    /// Whether it is on its way in or out, or put away.
    fn moving(&self) -> bool {
        self.by.iter().any(|by| by.abs() > 0.5)
    }

    /// A native box of the card at rest, where it is now: none past the
    /// native screen's edge.
    fn shift(&self, [x, y, width, height]: [f32; 4]) -> [f32; 4] {
        if !self.moving() { return [x, y, width, height]; }
        intersection([x + self.by[0], y + self.by[1], width, height], [0.0, 0.0, 400.0, 240.0]).unwrap_or_default()
    }

    /// Whether a top layer is a piece of the card.
    fn owns(&self, screen: usize, label: Option<&str>) -> bool {
        top_layers(screen).iter().any(|&(layer, owner, _)| Some(layer) == label && owner == self.model)
    }
}

/// The Screen's word layers and where their anchors are (`TOP_WORDS`).
fn top_words(screen: usize) -> impl Iterator<Item = (&'static str, [f32; 4])> {
    screen_rows(super::screen_transform::TOP_WORDS, screen)
}

/// The art a word layer lies on, where it is another layer's (`WORD_BASES`).
fn word_base(screen: usize, word: &str) -> Option<&'static str> {
    screen_rows(super::screen_transform::WORD_BASES, screen).find(|(_, words)| words.contains(&word)).map(|(base, _)| base)
}

/// Whether a layer is one another was split into, not one others came from.
fn split_piece(screen: usize, model: &'static str) -> bool {
    split_from(screen, Some(model)).is_some_and(|parent| parent != model)
}

fn word_layer(screen: usize, model: Option<&str>) -> bool {
    model.is_some_and(|model| top_words(screen).any(|(name, _)| name == model))
}

/// Whether a part of a Screen laid out by its models is its hint's words.
fn is_hint(part: &Part) -> bool {
    part.top && part.model.is_none() && !part.backdrop && !part.dialog && !part.chapter && part.idol.is_none()
}

/// Whether a top layer is words taken out of the hint.
fn hint_word(screen: usize, model: Option<&'static str>) -> bool {
    split_from(screen, model) == Some(super::screen_transform::HINT)
}

/// The layer a top layer was split from: itself for one others came from.
fn split_from(screen: usize, model: Option<&'static str>) -> Option<&'static str> {
    let model = model?;
    screen_rows(super::screen_transform::TOP_SPLITS, screen).find(|&(parent, pieces)| parent == model || pieces.contains(&model)).map(|(parent, _)| parent)
}

/// How many layers from step `next` one replay draws. Words: every word
/// layer in a row, each string placed on its own (`font`). Pieces of one
/// split layer that sit where it did: they were one replay before the
/// split, and still look and cost the same. A cut piece joins only with
/// all the others of its mesh, which need no cut then.
fn batch_len(menu_top: &MenuTop, screen: usize, next: usize) -> usize {
    let Some(first) = menu_top.part(next).filter(|part| part.top) else { return 1 };
    let run = |keep: &dyn Fn(usize, &Part) -> bool| (next..).take_while(|&step| menu_top.part(step).is_some_and(|part| part.top && keep(step, part))).count().max(1);
    if word_layer(screen, first.model) {
        // the hint's words replay as the hint does, apart from the others
        let hint = hint_word(screen, first.model);
        return run(&|_, part| word_layer(screen, part.model) && hint_word(screen, part.model) == hint);
    }
    let Some(family) = split_from(screen, first.model) else { return 1 };
    let place = |step: usize, part: &Part| menu_top.tile_places.get(step).copied().flatten().map_or(part.place, |to| Placement { from: part.place.from, to });
    let at = place(next, first);
    let len = run(&|step, part| !word_layer(screen, part.model) && split_from(screen, part.model) == Some(family) && replay::same_placement(place(step, part), at));
    let labels: Vec<&str> = (next..next + len).filter_map(|step| menu_top.part(step)?.model).collect();
    let nodes = |label: &str| top_layers(screen).iter().filter(|&&(layer, ..)| layer == label).map(|&(_, owner, nodes)| (owner, nodes)).collect::<Vec<_>>();
    let whole = |label: &str| top_cut(screen, Some(label)).is_none()
        || top_layers(screen).iter().all(|&(layer, ..)| labels.contains(&layer) || nodes(layer) != nodes(label));
    labels.iter().take_while(|&&label| whole(label)).count().max(1)
}

/// The bottom Board's node layers declared by the Screen's layout row.
fn bottom_layers(index: usize) -> &'static [super::screen_transform::TopLayer] {
    if index < ScreenTransform::scripted_len() { ScreenTransform::scripted(index).layout.bottom_layers() } else { &[] }
}

/// The texture layers declared by the Screen's layout row.
fn texture_layers(index: usize) -> &'static [super::screen_transform::TextureLayer] {
    if index < ScreenTransform::scripted_len() { ScreenTransform::scripted(index).layout.texture_layers() } else { &[] }
}

/// A texture layer's own label, model and native box, if the part is one.
fn texture_layer(index: usize, model: Option<&str>) -> Option<super::screen_transform::TextureLayer> {
    texture_layers(index).iter().copied().find(|&(layer, ..)| Some(layer) == model)
}

/// The Placement that draws a texture layer's model: the node layer owning
/// it, or the Details card when no node layer does.
fn texture_owner(index: usize, parts: &[Part], model: &str) -> Option<Placement> {
    let owner = top_layers(index).iter().find(|&&(_, owns, _)| owns == model).map(|&(layer, ..)| layer);
    parts.iter().find(|part| match owner { Some(layer) => part.model == Some(layer), None => part.backdrop }).map(|part| part.place)
}

/// A texture layer's box as shown, kept inside where its texture can draw:
/// the native box moved with its owner's Placement. Its size never exceeds
/// that box and it slides back inside, so the drawing matches the editor.
fn clamp_texture_box(to: [f32; 4], native: [f32; 4], owner: Placement) -> [f32; 4] {
    let area = owner.to_box(native);
    // max then min, not clamp: a full-size box rounds its bounds a hair apart
    let (width, height) = (to[2].max(1.0).min(area[2].max(1.0)), to[3].max(1.0).min(area[3].max(1.0)));
    [to[0].min(area[0] + area[2] - width).max(area[0]), to[1].min(area[1] + area[3] - height).max(area[1]), width, height]
}

/// The material's texture Scale and Translate (U, V) that draw a texture
/// whose identity box is `native` into `shown`, both in the owner's native
/// pixels. Measured on the Idols emblem: Scale divides the box about its
/// bottom left corner and Translate moves it right and up by its size.
fn texture_transform(native: [f32; 4], shown: [f32; 4]) -> [f32; 4] {
    let [x, y, width, height] = native;
    [width / shown[2].max(0.01), height / shown[3].max(0.01), (shown[0] - x) / width, (y + height - shown[1] - shown[3]) / height]
}

/// Texture coordinator 0 of a CGFX material (`MTOB`): Scale U and V,
/// Rotate, Translate U and V, then flags whose low byte asks the engine to
/// rebuild the matrix from them (it clears it once done).
const MTOB_COORDINATOR: u32 = 0x16C;
const COORDINATOR_SCALE: u32 = 0x10;
const COORDINATOR_TRANSLATE: u32 = 0x1C;
const COORDINATOR_FLAGS: u32 = 0x24;
/// The Idols backdrop's texture-unit-0 commands in its `MTOB`: the border
/// colour, then (after the header for registers 0x81..0x84) the size and
/// the sampler parameters. ClampToBorder with a white border keeps the
/// texture's edge texels from smearing across the mesh when it shrinks
/// or moves; white is "no emblem" in this material.
const MTOB_BORDER: u32 = 0x2F0;
const MTOB_SAMPLER_HEADER: u32 = 0x2F4;
const MTOB_SAMPLER: u32 = 0x2FC;
const SAMPLER_HEADER: u32 = 0x804F_0081;
/// That header writes registers 0x81..0x85, so after the sampler come the
/// LOD word and the texture's physical address over 8; the format (register
/// 0x8E) is the command before the border, its header just after it.
const MTOB_SIZE: u32 = 0x2F8;
const MTOB_ADDRESS: u32 = 0x304;
const MTOB_FORMAT: u32 = 0x2E8;
const MTOB_FORMAT_HEADER: u32 = 0x2EC;
const FORMAT_HEADER: u32 = 0x000F_008E;
const WRAP_BORDER: u32 = 0x1100;
const WRAP_MASK: u32 = 0x7700;

/// Write a texture layer's transform into its model's materials. These
/// writes persist: the engine reads them on its own update, and the model
/// is the Screen's, released with it.
fn place_texture(system: &mut System, model: u32, transform: [f32; 4]) {
    if read_code(system, model) != 0x00D14AF4 { return; }
    let (start, end) = (read_word(system, model + 0x164), read_word(system, model + 0x168));
    if start == 0 || end < start || end - start > 128 * 4 || !system.memory.is_readable(start, end - start) { return; }
    for at in (start..end).step_by(4) {
        let material = read_word(system, at);
        if !system.memory.is_readable(material, 0x18) || read_code(system, material) != 0x00D1510C { continue; }
        for offset in [8, 0x14] {
            let mtob = read_word(system, material + offset);
            if mtob == 0 || !system.memory.is_readable(mtob, MTOB_SAMPLER + 4) || read_word(system, mtob + 4) != u32::from_le_bytes(*b"MTOB") { continue; }
            let coordinator = mtob + MTOB_COORDINATOR;
            // Scale U, V; Translate U, V (Rotate, between them, stays 0)
            let fields = [COORDINATOR_SCALE, COORDINATOR_SCALE + 4, COORDINATOR_TRANSLATE, COORDINATOR_TRANSLATE + 4];
            let old = fields.map(|at| f32::from_bits(read_word(system, coordinator + at)));
            if old != transform {
                for (at, value) in fields.into_iter().zip(transform) {
                    system.memory.write_bytes(coordinator + at, &value.to_le_bytes());
                }
                let flags = read_word(system, coordinator + COORDINATOR_FLAGS);
                system.memory.write_bytes(coordinator + COORDINATOR_FLAGS, &(flags | 1).to_le_bytes());
            }
            if read_word(system, mtob + MTOB_SAMPLER_HEADER) == SAMPLER_HEADER {
                system.memory.write_bytes(mtob + MTOB_BORDER, &u32::MAX.to_le_bytes());
                let sampler = read_word(system, mtob + MTOB_SAMPLER) & !WRAP_MASK | WRAP_BORDER;
                system.memory.write_bytes(mtob + MTOB_SAMPLER, &sampler.to_le_bytes());
            }
        }
    }
}

/// Place every texture layer of the Screen's top models from its part.
fn place_textures(system: &mut System, index: usize, top: u32) {
    if texture_layers(index).is_empty() { return; }
    let parts = system.aim_mouse.as_ref().unwrap().menu_top.parts.clone();
    let scene = read_word(system, top + 0x40);
    let layers = read_word(system, scene + SCENE_LAYERS);
    for layer in 0..0x10 {
        let list = read_word(system, layers + layer * LAYER_SIZE + 4);
        if list == 0 { continue; }
        let (start, end) = (read_word(system, list + 0x18), read_word(system, list + 0x1C));
        if end < start || end - start > 0x1000 { continue; }
        for at in (start..end).step_by(4) {
            let model = read_word(system, at);
            let name = model_name(system, model);
            for &(label, owner, native) in texture_layers(index).iter().filter(|&&(_, owner, _)| owner == name) {
                let (Some(part), Some(place)) = (parts.iter().find(|part| part.model == Some(label)), texture_owner(index, &parts, owner)) else { continue };
                // Hidden, the texture moves wholly off its box.
                let transform = if !part.visible { [1.0, 1.0, 4.0, 4.0] } else {
                    let shown = clamp_texture_box(part.place.to, native, place);
                    let [x, y] = place.unmap_point([shown[0], shown[1]]);
                    texture_transform(native, [x, y, shown[2] * place.from[2] / place.to[2], shown[3] * place.from[3] / place.to[3]])
                };
                place_texture(system, model, transform);
            }
        }
    }
}



/// A Dialog over a Screen: the game's choice box (No/Yes,
/// `MenCmnWindowBt0000`) over the Screen under it (SpotPass's over Other,
/// the play-coin Dialog over Idol Toss, "Return without converting?" over
/// Convert to Hearts), or a Screen's own popup model (`SCREEN_DIALOGS`).
/// The Screen keeps its own layout, edits and order; the Dialog is one more
/// layer after them, drawn in front, centred on the top screen by its
/// window's live bounds, and while it is up it alone takes the pointer and
/// owns the words where it sits.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dialog {
    /// the model it draws; while it is up no other layer draws it, or, when
    /// it draws only `nodes` of it, those nodes.
    model: &'static str,
    nodes: Option<&'static [&'static str]>,
    /// the Dialog's layer, last in `parts`.
    part: usize,
    /// its window on the bottom screen, in native pixels.
    window: [f32; 4],
    /// the window as shown on the top screen.
    shown: [f32; 4],
}

/// the choice box's model and its window: the background node, the box
/// itself (native 0..320 x 9..231 over Convert to Hearts). `BG_1` spans
/// past the whole screen, and two nodes sit off it, below.
const CHOICE_BOX_DIALOG: DialogModel = ("MenCmnWindowBt0000", &["BG"], None);

/// The registry rows that are the choice box's class rather than a Screen
/// of their own: SpotPass's, and Profile's Yes/No (whose class the game
/// also opens elsewhere). Their own layouts draw only when no Screen is
/// found under them.
fn dialog_row(index: usize) -> bool {
    matches!(index, 10 | CHOICE_BOX)
}

/// a menu text's draw priority, in the record FONT_DRAW takes (its place
/// at +0x2C/+0x30). Every Dialog's words draw at 0x111 (the choice box's
/// question and No/Yes, Redeem Hearts' "Buy this weapon?"); Rows draw at
/// others (Convert to Hearts' names 0 and values 0x22, Redeem Hearts' 0x100
/// and 0x122). A Dialog's own words are those near its window: Redeem's
/// question sits 18 pixels above its buttons.
const TEXT_PRIORITY: u32 = 0x5C;
const DIALOG_PRIORITY: u32 = 0x111;
const DIALOG_WORDS_MARGIN: f32 = 24.0;

/// a Dialog's model, the nodes that are its window (not its dim), and the
/// nodes it draws: all of the model, or only these, the rest staying with
/// the Screen where the game draws it.
type DialogModel = (&'static str, &'static [&'static str], Option<&'static [&'static str]>);

impl Dialog {
    /// whether the Dialog, not the Screen under it, draws this node.
    fn draws(&self, model: &str, node: &str) -> bool {
        model == self.model && self.nodes.is_none_or(|nodes| nodes.contains(&node))
    }
}

/// Screens' own popups, drawn by a model of the Screen's scene and shown
/// by animation, not by a class of their own.
const SCREEN_DIALOGS: &[(Screen, DialogModel)] = &[
    // "Buy this weapon?" No/Yes; `base` is the dim over the list
    (Screen::ArmoryRedeemHearts, ("MenAlterbuyBt0130", &["NN_B0000", "NN_B0001", "cursor", "cursor8", "base2"], None)),
    // Fuse/Cancel (`NN_B0000`, `NN_B0001`) and Equip? No/Yes (`NN_B00003`,
    // `NN_B00005`), one pair shown at a time, with their cursors and
    // `base2`, the line under the question. The model's dim, with its A
    // strip and B column frames (`pPlane2`, `pPlane4`, `A`, `B`, `Kakeru`)
    // that light the two picked weapons, stays with the Board.
    (Screen::ArmoryFuseWeapons, ("MenAltermixBt0010", FUSE_QUESTION, Some(FUSE_QUESTION))),
    // a weapon's Try It!/Equip It!/Back; `base` is the dim
    (Screen::ArmoryWeapons, ("MenEquipBt0130", &["NN_B0000", "NN_B0001", "NN_B0003", "cursor", "cursor7", "cursor8"], None)),
    // the weapon category filter: ten category icons on a board;
    // `NN_B0007` is the dim. Measured closed only (x 2027..2288).
    (Screen::ArmoryWeapons, ("MenEquipBt0131", &["base", "cursor", "icon0", "icon1", "icon2", "icon3",
        "icon4", "icon5", "icon6", "icon7", "icon8", "icon9"], None)),
    // File Select's red Delete Data chord overlay (shown while holding L on a populated book)
    (Screen::FileSelect, ("MenSelfileBt0100", &["BBG", "BBG2"], None)),
];

const FUSE_QUESTION: &[&str] = &["NN_B0000", "NN_B0001", "cursor8", "cursor9",
    "NN_B00003", "NN_B00005", "cursor3", "cursor5", "base2"];

/// the Screen's own popups; at most one is up at a time.
fn screen_dialogs(index: usize) -> impl Iterator<Item = DialogModel> {
    let screen = (index < ScreenTransform::scripted_len()).then(|| ScreenTransform::scripted(index).id);
    SCREEN_DIALOGS.iter().filter(move |&&(owner, _)| Some(owner) == screen).map(|&(_, source)| source)
}

/// the Screen open under the choice box, and its object: the newest other
/// menu still updating whose class is a registry row of its own.
fn dialog_host(system: &mut System) -> Option<(usize, u32)> {
    let open: Vec<(u32, u64)> = system.aim_mouse.as_ref()?.menus_open.iter().map(|&(object, first, _)| (object, first)).collect();
    let mut hosts: Vec<(usize, u32, u64)> = open.into_iter().filter_map(|(object, first)| {
        let vtable = read_code(system, object);
        let row = (0..ScreenTransform::scripted_len()).find(|&row| !dialog_row(row) && ScreenTransform::scripted(row).vtable() == Some(vtable))?;
        Some((screen_of_row(row), object, first))
    }).collect();
    hosts.sort_by_key(|&(.., first)| std::cmp::Reverse(first));
    hosts.first().map(|&(index, object, _)| (index, object))
}

/// a Dialog's window on the bottom screen: its window nodes whose meshes
/// have their middle on the screen; none while it is not up. Popups wait
/// slid off the screen (the Armory's at x 2000, the choice box at x -250
/// over Fuse Weapons and -508 over Treasure Hunt, half of it showing), and
/// Fuse Weapons keeps its other question's buttons off to the side.
fn dialog_window(system: &mut System, bottom: u32, (name, window, _): DialogModel) -> Option<[f32; 4]> {
    let lens = ListLens::of(system, bottom)?;
    let model = super::scene_models(system).into_iter().find(|(_, _, model, _)| model == name)?.1;
    let mut around: Option<[f32; 4]> = None;
    for &node in window {
        let Some(rect) = mesh_rect(system, model, &lens, false, |name| name == node) else { continue };
        if rect[2] <= 1.0 || rect[3] <= 1.0 || !inside([rect[0] + rect[2] * 0.5, rect[1] + rect[3] * 0.5], [0.0, 0.0, 320.0, 240.0]) { continue; }
        around = Some(around.map_or(rect, |other| union(other, rect)));
    }
    around
}

/// the model a layer draws: its own, or a node layer's owner.
fn part_model(index: usize, part: &Part) -> Option<&'static str> {
    let model = part.model?;
    Some(bottom_layers(index).iter().find(|&&(layer, ..)| layer == model).map_or(model, |&(_, owner, _)| owner))
}

/// the Dialog's layer: the bottom screen moved so the window's middle is
/// the top screen's, at its own size unless that does not fit.
fn dialog_part(model: &'static str, window: [f32; 4], width: f32) -> (Part, [f32; 4]) {
    let scale = 1.0_f32.min((width - 8.0) / window[2]).min(232.0 / window[3]);
    let middle = [window[0] + window[2] * 0.5, window[1] + window[3] * 0.5];
    let to = [width * 0.5 - middle[0] * scale, 120.0 - middle[1] * scale, 320.0 * scale, 240.0 * scale];
    let place = Placement { from: [0.0, 0.0, 320.0, 240.0], to };
    let [x, y] = place.map_point([window[0], window[1]]);
    let part = Part { visible: true, backdrop: false, chapter: false, dialog: true, idol: None, top: false, model: Some(model), place };
    (part, [x, y, window[2] * scale, window[3] * scale])
}

/// whether a word of a replay is drawn while a Dialog is up: none when it
/// says nothing. The Dialog draws its own (high priority, inside its
/// window); the Screen under it drops what the window covers, on the bottom
/// screen as the game drew it and on the top screen where it is placed.
fn dialog_word(system: &mut System, step: usize) -> Option<bool> {
    let menu_top = &system.aim_mouse.as_ref()?.menu_top;
    let dialog = menu_top.dialog?;
    let part = menu_top.part(step / 8)?.clone();
    let text = system.cpu.regs[0];
    let point = [f32::from_bits(read_word(system, text + 0x2C)), f32::from_bits(read_word(system, text + 0x30))];
    if part.dialog {
        if dialog.model == "MenSelfileBt0100" {
            return Some(inside(point, dialog.window));
        }
        let [x, y, w, h] = dialog.window;
        let words = [x - DIALOG_WORDS_MARGIN, y - DIALOG_WORDS_MARGIN, w + DIALOG_WORDS_MARGIN * 2.0, h + DIALOG_WORDS_MARGIN * 2.0];
        return Some(inside(point, words) && read_word(system, text + TEXT_PRIORITY) == DIALOG_PRIORITY);
    }
    let covered = (!part.top && inside(point, dialog.window)) || inside(part.place.map_point(point), dialog.shown);
    covered.then_some(false)
}

/// Screens whose graph navigation is redirected by `navigate`.

impl AimMouse {
    pub fn widen(&self) -> f32 {
        self.widen
    }

    /// Host-only pointers and recorded drawings must never survive loading
    /// another console state. Enhancement settings stay with the host.
    pub(crate) fn reset_menu_after_load(&mut self) {
        self.cancel_menu_touch();
        self.menu_top = MenuTop {
            blocked: self.menu_top.blocked,
            edits: std::mem::take(&mut self.menu_top.edits),
            ..MenuTop::default()
        };
        self.pointer = None;
        self.menu_screen = None;
        self.menus_open.clear();
        self.menu_looked = None;
        self.menu_part = None;
        self.menu_calls.clear();
        self.menu_touch = None;
        self.menu_touched = None;
        self.bottom_scene = None;
        self.saved = None;
        self.top_viewport = None;
        self.top_projection = None;
        self.placed.clear();
        self.top_moved.clear();
        self.pause_drawn = Default::default();
        self.pause_settings.reset();
        self.transform.reset();
        self.battle_drawn = None;
    }
}

mod editor;
mod input;
mod layout;
#[cfg(test)]
mod menu_models;
mod physics;
mod replay;
#[cfg(test)]
mod tests;

pub use editor::LayerTexture;
pub use editor::layer_textures;
pub use layout::{armory_rules, check_scripted_screen, scripted_layer_index, scripted_layer_key, scripted_layer_keys, scripted_layer_roles, scripted_layers_at, scripted_split_layers, scripted_word_bases, scripted_screen_name, scripted_screen_named, scripted_screens, seat_override};
pub use replay::{current_menu, current_scripted_screen, scripted_layout_fallback};
pub(super) use editor::label_addresses;
pub(super) use input::{TARGETS, accept_hit, navigate, refresh_hover};
pub(super) use layout::{chapter_select, screen_of_row, EIGHTH_ROW};
pub(super) use physics::physics;
#[cfg(test)]
pub(super) use replay::font;
pub use replay::probe_nodes;
pub(super) use replay::{begin, begin_bottom_controls, bottom_text, bottom_translucent, circle_shadow, draw, draw_bottom_controls, font_done, font_draw, scissor, scissor_done, text};
use input::*;
use layout::*;
use physics::*;
#[cfg(test)]
use replay::*;
