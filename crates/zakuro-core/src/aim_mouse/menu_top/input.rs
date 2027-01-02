use super::*;

pub(super) const NAVIGABLE_SCREENS: [usize; 17] = [0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 20, 21, 24];

/// A Control the editor can link: a graph node, or a weapon category
/// tile (and Back), which the game steps by index rather than by name.
pub(super) fn navigation_control(screen: usize, part: &Part) -> bool {
    !part.top && (part.model.and_then(button_hash).is_some() || (screen == 20 && part.model.is_some()))
}


/// The weapon category step, at its loop head: r5 the screen, r7 the
/// direction's table, r6 the candidate tried, r4 the candidate taken at
/// 0x001C670C, which also handles Back's return to its previous tile.
pub(super) const CATEGORY_STEP: u32 = 0x001C66CC;
pub(super) const CATEGORY_TAKE: u32 = 0x001C670C;
pub(super) const CATEGORY_NONE: u32 = 0x001C66E4;
pub(crate) const TARGETS: [u32; 4] = [CATEGORY_TAKE, CATEGORY_NONE, 0x002BC66C, 0x002BC6E8];
pub(super) const CATEGORY: u32 = 0xDC;
pub(super) const CATEGORY_BEFORE: u32 = 0xE0;
pub(super) const CATEGORY_BACK: usize = 10;

pub(super) fn navigate_categories(system: &mut System) {
    if system.cpu.regs[6] != 0 { return; }
    let (object, table) = (system.cpu.regs[5], region::usa(system, system.cpu.regs[7]));
    let direction = match table {
        0x00CA3180 => NavigationDirection::Left,
        0x00CA2AA0 => NavigationDirection::Right,
        0x00CA2730 => NavigationDirection::Up,
        0x00CA2E10 => NavigationDirection::Down,
        _ => return,
    };
    let from = read_word(system, object + CATEGORY) as usize;
    let Some(mouse) = system.aim_mouse.as_ref().filter(|mouse| mouse.menus_on_top
        && mouse.menu_screen.is_some_and(|(screen, owner, ..)| screen == 20 && owner == object)) else { return };
    if !mouse.menu_top.parts.get(from).is_some_and(|part| mouse.menu_top.enabled(part)) { return; }
    let Some(to) = mouse.navigation_links.iter().find(|link| link.screen == 20 && link.from == from && link.direction == direction)
        .map(|link| link.to).filter(|&to| to <= CATEGORY_BACK && mouse.menu_top.parts.get(to).is_some_and(|part| mouse.menu_top.enabled(part))) else { return };
    if to == from {
        system.cpu.regs[15] = region::game(system, CATEGORY_NONE);
        return;
    }
    if !category_unlocked(system, to as u32) { return; }
    if from == CATEGORY_BACK {
        // Back always returns to the tile saved here.
        system.memory.write_bytes(object + CATEGORY_BEFORE, &(to as u32).to_le_bytes());
    }
    system.cpu.regs[4] = to as u32;
    system.cpu.regs[15] = region::game(system, CATEGORY_TAKE);
}

/// Redirect the native graph lookup, not pad input. The native caller keeps
/// its repeat, availability checks, outline updates, sound and activation.
pub(crate) fn navigate(system: &mut System, pc: u32) {
    if pc == 0x00241368 {
        let object = system.cpu.regs[4];
        let Some(_) = system.aim_mouse.as_ref().filter(|mouse| mouse.menus_on_top
            && mouse.menu_top.dialog.is_none()
            && mouse.menu_screen.is_some_and(|(screen, owner, ..)| screen == CHOICE_BOX && owner == object)) else { return };
        let direction = match region::usa(system, system.cpu.regs[14]) {
            0x002412A4 => NavigationDirection::Left,
            0x0024130C => NavigationDirection::Right,
            _ => return,
        };
        let from = read_word(system, object + DIALOG_PICKED) as usize + 1;
        let mouse = system.aim_mouse.as_ref().unwrap();
        if !mouse.menu_top.parts.get(from).is_some_and(|part| mouse.menu_top.enabled(part)) { return; }
        if let Some(link) = mouse.navigation_links.iter().find(|link|
            link.screen == 11 && link.from == from && link.direction == direction && (1..=2).contains(&link.to)
                && mouse.menu_top.parts.get(link.to).is_some_and(|part| mouse.menu_top.enabled(part))) {
            system.cpu.regs[0] = link.to as u32 - 1;
        }
        return;
    }
    if matches!(pc, 0x002D590C | 0x002D5B40 | 0x002D5D74 | 0x002D699C) {
        let direction = match pc {
            0x002D590C => NavigationDirection::Up,
            0x002D5B40 => NavigationDirection::Down,
            0x002D5D74 => NavigationDirection::Left,
            _ => NavigationDirection::Right,
        };
        let object = system.cpu.regs[0];
        let hash = read_word(system, object + BUTTONS_OUTLINED);
        let Some(mouse) = system.aim_mouse.as_ref().filter(|mouse| mouse.menus_on_top
            && mouse.menu_screen.is_some_and(|(screen, owner, ..)| screen == 8 && owner == object)) else { return };
        let Some(from) = mouse.menu_top.parts.iter().position(|part|
            mouse.menu_top.enabled(part) && part.model.and_then(button_hash) == Some(hash)) else { return };
        let Some(link) = mouse.navigation_links.iter().find(|link|
            link.screen == 8 && link.from == from && link.direction == direction) else { return };
        let Some(target) = mouse.menu_top.parts.get(link.to).filter(|part| mouse.menu_top.enabled(part))
            .and_then(|part| part.model).and_then(button_hash) else { return };
        // The native repeat controller has already selected this direction.
        // A link replaces navigation, not the slider's value adjustment.
        if read_word(system, system.cpu.regs[1]) & 5 == 0 {
            system.cpu.regs[15] = system.cpu.regs[14];
            return;
        }
        let owner = read_word(system, object + BUTTONS_SOUND_OWNER);
        let descriptor = kept_of_kind(system, owner, 0x00D70ED8);
        if descriptor == 0 { return; }
        for offset in (0x18..0x400).step_by(4) {
            let name = descriptor + offset;
            if read_word(system, name) != target || read_word(system, name + 8) != 0x20 { continue; }
            let text = read_word(system, name + 4);
            if !system.memory.is_readable(text, 1) { continue; }
            let flags = read_word(system, object + QUEUED);
            system.memory.write_bytes(object + QUEUED, &[(flags as u8 & !2) | 1]);
            system.memory.write_bytes(object + VOLUME_HELD, &[0; 8]);
            system.cpu.regs[0] = object + QUEUED_PART;
            system.cpu.regs[1] = name;
            system.cpu.regs[15] = region::game(system, QUEUE_PART);
            return;
        }
        return;
    }
    if pc == CATEGORY_STEP {
        navigate_categories(system);
        return;
    }
    let (direction, slot) = match pc {
        0x003506C4 => {
            let Some(direction) = NavigationDirection::from_native_code(system.cpu.regs[1]) else { return };
            (direction, None)
        }
        // These key handlers inline the same graph lookup.
        0x002BC5A4 | 0x00321720 | 0x0026E0A0 | 0x00284898 | 0x00219A64 | 0x0023C1AC | 0x002E135C |
        0x002474B0 | 0x0019560C | 0x002535C0 | 0x002B75E4 => (NavigationDirection::Left, Some(0x64)),
        0x002BC618 | 0x0032178C | 0x0026E114 | 0x00284948 | 0x00219AD8 | 0x0023C238 | 0x002E1854 |
        0x0024751C | 0x0019568C | 0x00253610 | 0x002B7638 => (NavigationDirection::Right, Some(0x38)),
        0x002BC688 | 0x003217F8 | 0x0026E18C | 0x002849F8 | 0x00219B50 | 0x0023C2C8 | 0x00293848 |
        0x00247588 | 0x0019570C | 0x00253660 | 0x002B7688 => (NavigationDirection::Up, Some(0x90)),
        0x002BC6CC | 0x00321864 | 0x0026E204 | 0x00284AA8 | 0x00219BC8 | 0x0023C384 | 0x002938CC |
        0x002475F4 | 0x00195784 | 0x002536B0 | 0x002B76E0 => (NavigationDirection::Down, Some(0xBC)),
        _ => return,
    };
    let record = system.cpu.regs[0];
    let hash = read_word(system, record + 0xc);
    let Some(mouse) = system.aim_mouse.as_ref() else { return };
    let target = if mouse.menus_on_top || mouse.bottom_controls_shown(system.frames) {
        let Some((screen, ..)) = mouse.menu_screen else { return };
        let available = |part: &Part| if screen == 5 {
            // Selecting a linked Row can bring it into the window.
            part.visible && mouse.menu_top.on_page(part)
        } else {
            mouse.menu_top.enabled(part)
        };
        let Some(from) = mouse.menu_top.parts.iter().position(|part|
            available(part) && !part.top && part.model.and_then(button_hash) == Some(hash)).or((screen == 5).then_some(usize::MAX)) else { return };
        match mouse.navigation_links.iter().find(|link|
            link.screen == screen && link.from == from && link.direction == direction) {
            Some(link) => {
                let Some(target) = mouse.menu_top.parts.get(link.to).filter(|part| available(part))
                    .and_then(|part| part.model).and_then(button_hash) else { return };
                target
            }
            None => {
                let Some(target) = (screen == 5).then(|| mouse.menu_top.controls_page.step(hash, direction)).flatten() else { return };
                target
            }
        }
    } else {
        // The generated Rows are parked below the native bottom screen, so
        // Up and Down step over a copy to its source or the Row below it.
        let Some(slot) = slot else { return };
        let next = read_word(system, record + slot);
        let Some(row) = GENERATED_ROWS.iter().find(|row| name_hash(row.body) == next) else { return };
        match pc {
            0x00293848 => name_hash(row.source_body),
            0x002938CC => name_hash(row.below_body),
            _ => return,
        }
    };
    // The graph is a bounded circular list; each node owns its current name
    // at +0xc and its next/previous pointers at +4/+8.
    let mut at = record;
    for _ in 0..128 {
        if at == 0 || !system.memory.is_readable(at, 0x38) { return; }
        if read_word(system, at + 0xc) == target {
            if matches!(pc, 0x002BC5A4 | 0x002BC618 | 0x002BC688 | 0x002BC6CC) {
                // A graph-slot substitution is insufficient here: Left/Right
                // also steps the book index. The native outline helper updates
                // the destination name, book index and animation together.
                let resume = if matches!(direction, NavigationDirection::Left | NavigationDirection::Right) {
                    0x002BC66C
                } else { 0x002BC6E8 };
                let resume = region::game(system, resume);
                if target == hash {
                    system.cpu.regs[15] = resume;
                } else {
                    system.cpu.regs[0] = system.cpu.regs[5];
                    system.cpu.regs[1] = at + 0xc;
                    system.cpu.regs[14] = resume;
                    system.cpu.regs[15] = region::game(system, OUTLINE_FILE_PART);
                }
                return;
            }
            if let Some(slot) = slot {
                // The caller loads the name at this directional slot.
                system.cpu.regs[0] = at + 0xc - slot;
            } else {
                system.cpu.regs[0] = at;
                system.cpu.regs[1] = 9; // native self-name lookup
            }
            return;
        }
        at = read_word(system, at + 4);
        if at == record { return; }
    }
}


impl AimMouse {
    /// A stationary pointer is normally re-tested as the artwork moves.
    /// Once the player navigates, leave focus with the game's Outline until
    /// the next pointer event. HID has already applied the stick threshold.
    pub(crate) fn options_navigation(&mut self, buttons: crate::services::hid::PadState) {
        use crate::services::hid::PadState as Pad;
        let directions = Pad::UP | Pad::DOWN | Pad::LEFT | Pad::RIGHT
            | Pad::CIRCLE_UP | Pad::CIRCLE_DOWN | Pad::CIRCLE_LEFT | Pad::CIRCLE_RIGHT;
        if !buttons.intersects(directions) || self.menu_button_down || self.menu_click || self.menus_top_dragging() {
            return;
        }
        self.mouse_mode = false;
        self.clear_menus_top_pointer();
        self.menu_top.retrying_hit = false;
        self.pointer = None;
        self.menu_looked = None;
        self.menu_part = None;
    }

    pub fn bottom_controls_shown(&self, frame: u64) -> bool {
        !self.menus_on_top && self.menu_top.bottom_controls.is_some_and(|(drawn, owner)|
            frame.saturating_sub(drawn) <= 3 && self.menu_screen.is_some_and(|(index, object, seen)|
                index == 5 && owner == object && frame.saturating_sub(seen) <= 3))
    }

    fn mapped_menu(&self, frame: u64) -> bool {
        self.menus_on_top_shown(frame) || self.bottom_controls_shown(frame)
    }

    pub(crate) fn menu_age(&self) -> u64 { 3 + if self.menus_on_top { self.menu_top.duration } else { 0 } }

    pub fn menus_top_dragging(&self) -> bool { self.menu_top.grab.is_some() || self.menu_top.controls_list.grabbed.is_some() || self.idol_view.dragging() || self.idol_view.panning() }

    pub(crate) fn cancel_controls_scroll(&mut self) {
        self.menu_top.controls_list.grabbed = None;
    }

    pub(crate) fn scroll_controls(&mut self, frame: u64, delta: f32) -> bool {
        let list = &self.menu_top.controls_list;
        if !self.mapped_menu(frame) || self.menu_top.blocked || self.menu_top.dialog.is_some()
            || list.track.is_none() || self.menu_top.pointer.is_none() || !delta.is_finite() || delta == 0.0 {
            return false;
        }
        self.menu_top.controls_list.scroll(delta);
        true
    }

    /// The rail and thumb in the active screen's pixel coordinates.
    pub fn controls_scrollbar(&self, frame: u64) -> Option<[[f32; 4]; 2]> {
        if !self.mapped_menu(frame) || self.menu_top.dialog.is_some() { return None; }
        self.menu_top.controls_list.scrollbar()
    }

    pub(crate) fn invalidate_scripted_placement(&mut self) {
        self.menu_top.drawn = None;
        self.clear_menus_top_pointer();
    }

    pub fn clear_menus_top_pointer(&mut self) {
        self.cancel_controls_scroll();
        self.menu_top.pointer = None;
        self.menu_top.candidates.clear();
        self.menu_top.hit_frame = None;
    }

    pub fn menus_on_top_shown(&self, frame: u64) -> bool {
        let age = 3 + self.menu_top.duration;
        self.menus_on_top && self.menu_top.drawn.is_some_and(|(drawn, index, object, widen)|
            frame >= drawn && frame <= drawn + age && widen == self.widen
                && if index >= ScreenTransform::scripted_len() {
                    self.menu_screen.is_none_or(|(_, _, seen)| seen <= drawn)
                } else {
                    self.menu_screen.is_some_and(|(active, owner, seen)| (active == index && owner == object
                        || self.menu_top.dialog.is_some() && dialog_row(active)) && frame >= seen
                        && (self.menu_top.passthrough || frame <= seen + age))
                })
    }

    pub(crate) fn native_menu_on_top(&self, frame: u64) -> bool {
        self.menus_on_top_shown(frame) && (self.menu_top.passthrough || self.menu_top.drawn.is_some_and(|(_, index, _, _)| index >= ScreenTransform::scripted_len()))
    }

    /// Frontend top-screen pixels (400 across), converted to native touch.
    pub fn menus_top_touch(&mut self, frame: u64, x: f32, y: f32, pressed: bool) -> Option<(f32, f32)> {
        let began = !std::mem::replace(&mut self.idol_view.held, pressed) && pressed;
        if !self.mapped_menu(frame) || self.menu_top.blocked {
            self.menu_top.grab = None;
            self.cancel_controls_scroll();
            self.idol_view.cancel();
            return None;
        }
        let point = [x * self.widen, y];
        // Together's native touch regions overlap. Send one stable point
        // per Control for both hover and press, even at its visible edges.
        let together = self.menu_screen.is_some_and(|(index, ..)| ScreenTransform::scripted(index).id == super::screen_transform::Screen::Together);
        let target = |part: &Part| {
            if together && !part.dialog && part.model.is_some_and(|name| name.starts_with("MenOnlineTopBt") || name == "CmnBack0000") {
                let [x, y, w, h] = part.place.from;
                (x + w * 0.5, y + h * 0.5)
            } else {
                mapped(point, part.place.to, part.place.from)
            }
        };
        // An Orbit owns its drag until release, wherever the pointer goes.
        if self.idol_view.dragging() {
            if pressed { self.idol_view.drag(point); return None; }
            self.idol_view.release(self.idol_orbit_gain);
        }
        if let Some([track, thumb]) = self.controls_scrollbar(frame) {
            let grabbed = self.menu_top.controls_list.grabbed.is_some();
            let over = inside(point, track);
            if grabbed || over {
                if pressed && (began || grabbed) {
                    self.menu_top.controls_list.drag(y, began, track, thumb);
                } else if !pressed {
                    self.cancel_controls_scroll();
                }
                self.menu_top.pointer = Some(point);
                self.menu_top.grab = None;
                self.menu_top.candidates.clear();
                self.menu_looked = None;
                self.menu_part = None;
                return None;
            }
        }
        if !pressed { self.menu_top.grab = None; }
        if self.menu_top.pointer != Some(point) {
            self.menu_top.pointer = Some(point);
            let file = self.menu_top.file_select();
            let cropped = self.menu_screen.is_some_and(|(index, ..)| board_cut(index));
            let on_screen = inside(point, self.top_size().bounds());
            let idols = self.menu_screen.is_some_and(|(index, ..)| ScreenTransform::scripted(index).id == super::screen_transform::Screen::Idols);
            let fuse = self.menu_screen.is_some_and(|(index, ..)| ScreenTransform::scripted(index).id == super::screen_transform::Screen::ArmoryFuseWeapons);
            // a Background takes no pointer
            let backgrounds = self.menu_screen
            .and_then(|(screen, ..)| self.menu_top.edits.screen(screen))
            .map_or_else(Vec::new, ScreenEdits::background_parts);
            self.menu_top.candidates = self.menu_top.parts.iter().enumerate().rev().filter_map(|(index, part)| {
                if !self.menu_top.enabled(part) || part.top || part.idol == Some(IdolGroup::Fountain) || backgrounds.contains(&index)
                    || (self.menu_top.dialog.is_some() && !part.dialog)
                    || self.menu_top.dialog_owners.contains(&index)
                    // a Dialog takes the pointer by its own rule, whichever Screen it is over
                    || (!part.dialog && idols && !idols_takes_pointer(part.model, self.menu_top.idols_list))
                    || (!part.dialog && fuse && !fuse_takes_pointer(part.model, self.menu_top.fuse_phase)) { return None; }
                let addressable = part.model.and_then(button_hash).is_some();
                if file && !addressable { return None; }
                // the Dialog takes the pointer over its window, and only there
                let hit = match self.menu_top.dialog.filter(|_| part.dialog) {
                    Some(dialog) => inside(point, dialog.shown),
                    None => part.hit(point),
                };
                if part.dialog && !hit { return None; }
                // Together uses native touches. An off-button candidate (especially
                // Back) must never take a press meant for another Placement.
                if !hit && together { return None; }
                let isolated = addressable && !cropped && on_screen && (!file || part.file_book().is_some());
                if !hit && (!self.menus_on_top || !isolated || self.menu_top.controls_list.track.is_some()
                    && part.model.is_some_and(|model| self.menu_top.controls_list.rows.contains(&model))) { return None; }
                let native = target(part);
                if file && !hit && !inside([native.0, native.1], [0.0, 0.0, 320.0, 240.0]) { return None; }
                Some((index, native))
            }).collect();
            // with the layers arranged in the editor, the front-most Control
            // under the pointer takes it first, as it draws
            if self.menu_top.ordered {
                let order = &self.menu_top.layer_order;
                self.menu_top.candidates.sort_by_key(|&(index, _)| std::cmp::Reverse(order.iter().position(|&part| part == index)));
            }
            self.menu_top.candidate = 0;
        }
        // A press on the Idol View, off every Control, starts an Orbit.
        if began && self.menu_top.grab.is_none() && self.menu_top.candidates.is_empty() && self.idol_view_scale(point).is_some() {
            self.idol_view.press(frame, point);
            self.menu_part = None;
            return None;
        }
        let over = self.menu_top.candidates.get(self.menu_top.candidate).map(|&(index, _)| index);
        let grab = self.menu_top.grab.filter(|_| pressed).map(|grab| {
            // An egg crosses separately placed groups without releasing its native touch.
            if self.menu_top.parts[grab].idol == Some(IdolGroup::Eggs) {
                over.filter(|&index| self.menu_top.parts[index].idol == Some(IdolGroup::Launcher)).unwrap_or(grab)
            } else { grab }
        });
        let Some(index) = grab.or(over) else {
            self.menu_part = None;
            self.menu_looked = None;
            return None;
        };
        let part = &self.menu_top.parts[index];
        let validated = part.model.and_then(button_hash).is_none_or(|expected|
            self.menu_part.is_some_and(|found| found.hash == expected)
                && self.menu_looked.is_some_and(|(point, _)| Some(point) == self.pointer));
        self.menu_top.grab = (pressed && (self.menu_top.grab.is_some() || validated)).then_some(index);
        let native = target(part);
        Some(if part.model.and_then(button_hash).is_some() { native } else { touch_point(native) })
    }

    /// On Idols, across the full top screen (off every Control): the native
    /// pixels a top-screen pixel spans at the Idol layer's Placement scale.
    fn idol_view_scale(&self, point: [f32; 2]) -> Option<[f32; 2]> {
        if !self.menu_screen.is_some_and(|(index, ..)| ScreenTransform::scripted(index).id == super::screen_transform::Screen::Idols) { return None; }
        let part = self.menu_top.parts.iter().find(|part| part.top && part.model == Some(IDOL_VIEW_LAYER)
            && self.menu_top.enabled(part))?;
        if !inside(point, self.top_size().bounds()) { return None; }
        Some([part.place.from[2] / part.place.to[2], part.place.from[3] / part.place.to[3]])
    }

    /// what the pointer is doing with the Idol View, for its look: over it
    /// off every Control, Orbiting or Panning it; none elsewhere.
    pub fn idol_view_pointer(&self, frame: u64) -> Option<IdolPointer> {
        if self.idol_view.dragging() { return Some(IdolPointer::Orbit); }
        if self.idol_view.panning() { return Some(IdolPointer::Pan); }
        let point = self.menu_top.pointer.filter(|_| self.menus_on_top_shown(frame) && !self.menu_top.blocked)?;
        (self.menu_top.candidates.is_empty() && self.idol_view_scale(point).is_some()).then_some(IdolPointer::Hover)
    }

    /// A right-button event at a frontend top-screen point (400 across):
    /// a press over the Idol View (off every Control) starts a Pan that holds
    /// the pointer until release. Whether the Pan took it.
    pub fn idol_view_pan(&mut self, frame: u64, x: f32, y: f32, pressed: bool) -> bool {
        let point = [x * self.widen, y];
        if self.idol_view.panning() {
            if pressed { self.idol_view.pan_to(point); } else { self.idol_view.end_pan(); }
            return true;
        }
        if !pressed || !self.menus_on_top_shown(frame) || self.menu_top.blocked || self.idol_view.dragging() || !self.menu_top.candidates.is_empty() { return false; }
        let Some(scale) = self.idol_view_scale(point) else { return false };
        self.idol_view.begin_pan(point, scale);
        true
    }

    /// whether the Idol View takes input: Idols shows it and is not on its
    /// List.
    pub fn idol_view_shown(&self, frame: u64) -> bool {
        self.menus_on_top_shown(frame) && !self.menu_top.blocked
            && self.menu_screen.is_some_and(|(index, ..)| ScreenTransform::scripted(index).id == super::screen_transform::Screen::Idols)
            && self.menu_top.parts.iter().any(|part| part.top && part.model == Some(IDOL_VIEW_LAYER) && self.menu_top.enabled(part))
    }

    /// The Idol View Orbit binding's lean, right and up, past its dead zone.
    pub fn idol_view_stick(&mut self, lean: [f32; 2]) {
        self.idol_view.stick = lean;
    }

    /// Wheel steps over the Idol View (off every Control), positive down,
    /// Zoom it; whether the Idol View took them.
    pub(crate) fn idol_view_wheel(&mut self, frame: u64, steps: f32) -> bool {
        let Some(point) = self.menu_top.pointer.filter(|_| self.menus_on_top_shown(frame) && !self.menu_top.blocked) else { return false };
        if !self.menu_top.candidates.is_empty() || self.idol_view_scale(point).is_none() { return false; }
        self.idol_view.zoom_by(-steps * ZOOM_STEP);
        true
    }

    /// The corresponding top-screen point, useful to drive the same
    /// frontend mapping in the headless harness.
    pub fn menus_top_point(&self, frame: u64, x: f32, y: f32, button: Option<u32>) -> Option<(f32, f32)> {
        if !self.menus_on_top_shown(frame) { return None; }
        let part = self.menu_top.parts.iter().rev().find(|part| self.menu_top.enabled(part) && !part.top
            && (!self.menu_top.file_select() || part.model.and_then(button_hash).is_some())
            && (self.menu_top.dialog.is_none() || part.dialog)
            && (inside([x, y], part.place.from) || button.is_some())
            && button.is_none_or(|button| part.model.and_then(button_hash) == Some(button)))?;
        let [x, y] = part.place.map_point([x, y]);
        Some((x / self.widen, y))
    }

    /// whether the Idols List page, not one idol's description, is shown.
    pub(crate) fn idols_list_shown(&self) -> bool { self.menu_top.idols_list }

    pub fn hovered_menu_part(&self) -> Option<u32> { self.menu_part.map(|part| part.hash) }

    /// The body hash of the generated Row under the pointer, if any. A
    /// Row with a button hash is a candidate wherever the pointer is, for
    /// the game's hit test to settle; a copy is settled here, by its part.
    pub(crate) fn hovered_generated_row(&self) -> Option<u32> {
        let point = self.menu_top.pointer?;
        let &(index, _) = self.menu_top.candidates.get(self.menu_top.candidate)?;
        let part = self.menu_top.parts.get(index).filter(|part| part.hit(point))?;
        let row = generated_row(part.model?)?;
        Some(name_hash(row.body))
    }

    /// The chapter of the Chapter Select Row under the pointer, if any.
    pub(crate) fn hovered_chapter_row(&self) -> Option<u32> {
        let &(index, _) = self.menu_top.candidates.get(self.menu_top.candidate)?;
        self.menu_top.row_chapter(index)
    }

    /// Whether the pointer is over the weapon list's eighth Row, which the
    /// bottom screen has under the page bar, past the list's own hit box.
    pub(crate) fn over_eighth_weapon(&self) -> bool {
        self.pointer.is_some_and(|(_, y)| y >= WEAPON_WINDOW_END)
            && self.menu_top.candidates.get(self.menu_top.candidate)
                .is_some_and(|&(index, _)| self.menu_top.parts[index].model == Some(WEAPON_LIST_ROWS))
    }

    /// Scrolls Chapter Select's row by wheel steps, positive right. Only
    /// the view moves: the Outline stays on its chapter.
    pub(crate) fn scroll_chapters(&mut self, steps: f32) {
        let menu_top = &mut self.menu_top;
        let (count, fit) = menu_top.chapter_span;
        menu_top.chapter_target = (menu_top.chapter_target + steps).clamp(0.0, count.saturating_sub(fit) as f32);
    }

}

/// Transparent portions of overlapping button boxes must not steal the
/// pointer. Try the next box when the game's own hit test disagrees.
pub(crate) fn refresh_hover(mouse: &mut AimMouse, frame: u64) {
    // Chapter selection scrolls its list as it outlines a thumbnail. Keep
    // that native selection until the pointer moves; re-querying every
    // refresh clears the completed hit before a click can consume it.
    if mouse.menu_top.drawn.is_some_and(|(_, index, _, _)| chapter_select(index)) { return; }
    // A hit query can span a refresh. Finish its candidate chain before
    // starting another query for the same stationary host pointer.
    if std::mem::take(&mut mouse.menu_top.retrying_hit) { return; }
    // An Orbit holds the button down; this re-query would read as a release.
    if mouse.menu_top.hit_frame == Some(frame) || !mouse.mouse_mode || mouse.menu_top.grab.is_some()
        || mouse.menu_top.controls_list.grabbed.is_some() || mouse.idol_view.dragging() || mouse.idol_view.panning() || mouse.menu_click || !mouse.mapped_menu(frame) { return; }
    mouse.menu_top.hit_frame = Some(frame);
    if let Some(point) = mouse.menu_top.pointer {
        mouse.menu_top.pointer = None;
        let pointer = mouse.menus_top_touch(frame, point[0] / mouse.widen, point[1], false);
        mouse.pointer = pointer;
        mouse.menu_looked = None;
    }
}

pub(crate) fn accept_hit(system: &mut System, found: Option<u32>) -> bool {
    let Some(mouse) = system.aim_mouse.as_mut() else { return true };
    let Some(&(index, point)) = mouse.menu_top.candidates.get(mouse.menu_top.candidate) else { return true };
    let point = if mouse.menu_top.parts[index].model.and_then(button_hash).is_some() { point } else { touch_point(point) };
    if mouse.pointer != Some(point) || mouse.menu_top.grab.is_some() { return true; }
    let Some(expected) = mouse.menu_top.parts[index].model.and_then(button_hash) else { return true };
    log::debug!("menu hit {:?} at {point:?}: expected {expected:08X}, found {found:08X?}", mouse.menu_top.parts[index].model);
    if found == Some(expected) { return true; }
    // Back has two hashes: the Offering's CmnBack0000 reports the Options
    // pages' 928BEAA4 rather than 9A07E025
    if expected == BACK && found == Some(OPTIONS_BACK) { return true; }
    // the box's window part is named per use (B1EBC922 over Other, AAB3C02B
    // over Convert to Hearts); it is all the box hit-tests, and its No and
    // Yes are told apart by element (`outline_dialog`)
    if found.is_some() && mouse.menu_top.parts[index].dialog { return true; }
    mouse.menu_top.candidate += 1;
    mouse.menu_top.retrying_hit = true;
    mouse.pointer = mouse.menu_top.candidates.get(mouse.menu_top.candidate).map(|&(index, point)|
        if mouse.menu_top.parts[index].model.and_then(button_hash).is_some() { point } else { touch_point(point) });
    mouse.menu_looked = None;
    mouse.menu_part = None;
    if mouse.pointer.is_none() { mouse.menu_click = false; }
    false
}
