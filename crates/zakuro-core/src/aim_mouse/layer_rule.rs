//! A Layer's declared rules (ADR 0019): its Role, its Anchor with an offset,
//! its size at the 400×240 design and its Scale Mode, resolved to a target
//! box for any top-screen width. Nothing is guessed from where a Layer
//! sits, except once, when an index-keyed layout is converted
//! (`LayerRule::from_box`).

use serde::{Deserialize, Serialize};

/// the top screen's design size, which offsets and sizes are kept at.
pub const DESIGN_WIDTH: f32 = 400.0;
pub const DESIGN_HEIGHT: f32 = 240.0;

/// What a Layer is for (GLOSSARY.md). Stored and shown; inputs are still
/// decided by the Screen's `ScreenSpec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Background,
    Board,
    Control,
    Information,
    Hint,
    Decoration,
}

impl Role {
    pub const ALL: [Role; 6] = [Role::Background, Role::Board, Role::Control, Role::Information, Role::Hint, Role::Decoration];

    pub fn name(self) -> &'static str {
        match self {
            Role::Background => "Background",
            Role::Board => "Board",
            Role::Control => "Control",
            Role::Information => "Information",
            Role::Hint => "Hint",
            Role::Decoration => "Decoration",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Horizontal { Left, Centre, Right }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vertical { Top, Middle, Bottom }

/// one of the window's nine points a Layer is placed from; the offset is
/// kept beside it in the `LayerRule`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Anchor {
    pub h: Horizontal,
    pub v: Vertical,
}

impl Anchor {
    pub const TOP_LEFT: Anchor = Anchor { h: Horizontal::Left, v: Vertical::Top };

    /// "top-left", "middle-centre", "bottom-right" and so on.
    pub fn name(self) -> &'static str {
        use Horizontal::*;
        use Vertical::*;
        match (self.v, self.h) {
            (Top, Left) => "top-left", (Top, Centre) => "top-centre", (Top, Right) => "top-right",
            (Middle, Left) => "middle-left", (Middle, Centre) => "middle-centre", (Middle, Right) => "middle-right",
            (Bottom, Left) => "bottom-left", (Bottom, Centre) => "bottom-centre", (Bottom, Right) => "bottom-right",
        }
    }
}

impl From<Anchor> for String {
    fn from(anchor: Anchor) -> String { anchor.name().to_owned() }
}

impl TryFrom<String> for Anchor {
    type Error = String;
    fn try_from(text: String) -> Result<Anchor, String> {
        let (v, h) = text.split_once('-').ok_or_else(|| format!("{text:?} is not an anchor such as \"top-left\""))?;
        let v = match v { "top" => Vertical::Top, "middle" => Vertical::Middle, "bottom" => Vertical::Bottom, _ => return Err(format!("{text:?}: no row {v:?}")) };
        let h = match h { "left" => Horizontal::Left, "centre" | "center" => Horizontal::Centre, "right" => Horizontal::Right, _ => return Err(format!("{text:?}: no column {h:?}")) };
        Ok(Anchor { h, v })
    }
}

/// How a Layer's size follows the window. Stretch, Cover and Tile are for
/// Backgrounds only (`LayerRule::new` makes them Fit elsewhere).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum ScaleMode {
    /// its own size at every width.
    Fixed,
    /// shrinks evenly when there is no room (narrower than the design),
    /// keeping its shape; offsets shrink with it.
    Fit,
    /// across the window out of shape: the design box scaled by width/400.
    Stretch,
    /// grows evenly to fill the window, cropping the overflow.
    Cover,
    /// repeats at its own size from its Anchor. Drawn as Stretch's box
    /// until tiling is drawn (ADR 0019, a later step).
    Tile { mirror: bool },
}

impl ScaleMode {
    pub fn name(self) -> &'static str {
        match self {
            ScaleMode::Fixed => "Fixed",
            ScaleMode::Fit => "Fit",
            ScaleMode::Stretch => "Stretch",
            ScaleMode::Cover => "Cover",
            ScaleMode::Tile { mirror: false } => "Tile",
            ScaleMode::Tile { mirror: true } => "Tile mirrored",
        }
    }

    /// whether only a Background may take it.
    pub fn background_only(self) -> bool {
        matches!(self, ScaleMode::Stretch | ScaleMode::Cover | ScaleMode::Tile { .. })
    }
}

impl From<ScaleMode> for String {
    fn from(mode: ScaleMode) -> String { mode.name().to_owned() }
}

impl TryFrom<String> for ScaleMode {
    type Error = String;
    fn try_from(text: String) -> Result<ScaleMode, String> {
        Ok(match text.as_str() {
            "Fixed" => ScaleMode::Fixed,
            "Fit" => ScaleMode::Fit,
            "Stretch" => ScaleMode::Stretch,
            "Cover" => ScaleMode::Cover,
            "Tile" => ScaleMode::Tile { mirror: false },
            "Tile mirrored" => ScaleMode::Tile { mirror: true },
            _ => return Err(format!("{text:?} is not a Scale Mode")),
        })
    }
}

/// One Layer's rules: where it goes and how it follows the width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerRule {
    pub role: Role,
    pub anchor: Anchor,
    /// from the anchored position at the design width, in pixels.
    pub offset: [f32; 2],
    /// at the design size, 400×240.
    pub size: [f32; 2],
    pub scale: ScaleMode,
    pub visible: bool,
}

/// where a box `size` long sits on an axis `extent` long at `align`.
fn base(align: Align, extent: f32, size: f32) -> f32 {
    match align {
        Align::Start => 0.0,
        Align::Middle => (extent - size) * 0.5,
        Align::End => extent - size,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Align { Start, Middle, End }

impl From<Horizontal> for Align {
    fn from(h: Horizontal) -> Align { match h { Horizontal::Left => Align::Start, Horizontal::Centre => Align::Middle, Horizontal::Right => Align::End } }
}

impl From<Vertical> for Align {
    fn from(v: Vertical) -> Align { match v { Vertical::Top => Align::Start, Vertical::Middle => Align::Middle, Vertical::Bottom => Align::End } }
}

fn horizontal(align: Align) -> Horizontal {
    match align { Align::Start => Horizontal::Left, Align::Middle => Horizontal::Centre, Align::End => Horizontal::Right }
}

fn vertical(align: Align) -> Vertical {
    match align { Align::Start => Vertical::Top, Align::Middle => Vertical::Middle, Align::End => Vertical::Bottom }
}

/// the edge or middle a box sits nearest, by where it sits in the room
/// between the axis' edges: the first third, the middle one or the last.
/// A box on or past an edge keeps that edge.
fn nearest(at: f32, size: f32, extent: f32) -> Align {
    let room = extent - size;
    if at <= 0.0 { return Align::Start; }
    if at >= room { return Align::End; }
    let share = at / room;
    if share < 1.0 / 3.0 { Align::Start } else if share <= 2.0 / 3.0 { Align::Middle } else { Align::End }
}

impl LayerRule {
    /// a rule, with a Scale Mode only Backgrounds take made Fit elsewhere.
    pub fn new(role: Role, anchor: Anchor, offset: [f32; 2], size: [f32; 2], scale: ScaleMode, visible: bool) -> LayerRule {
        let scale = if scale.background_only() && role != Role::Background { ScaleMode::Fit } else { scale };
        LayerRule { role, anchor, offset, size, scale, visible }
    }

    /// how much the size (and the offset) is scaled at `width`; Stretch and
    /// Tile scale across only and have none.
    fn factor(self, width: f32) -> f32 {
        match self.scale {
            ScaleMode::Fixed | ScaleMode::Stretch | ScaleMode::Tile { .. } => 1.0,
            ScaleMode::Fit => (width / DESIGN_WIDTH).min(1.0),
            ScaleMode::Cover => (width / DESIGN_WIDTH).max(1.0),
        }
    }

    fn stretched(self) -> bool {
        matches!(self.scale, ScaleMode::Stretch | ScaleMode::Tile { .. })
    }

    /// the target box at the design width.
    pub fn design_box(self) -> [f32; 4] {
        let [w, h] = self.size;
        [base(self.anchor.h.into(), DESIGN_WIDTH, w) + self.offset[0], base(self.anchor.v.into(), DESIGN_HEIGHT, h) + self.offset[1], w, h]
    }

    /// the target box on a top screen `width` wide (and 240 tall).
    pub fn resolve(self, width: f32) -> [f32; 4] {
        if self.stretched() {
            let [x, y, w, h] = self.design_box();
            let across = width / DESIGN_WIDTH;
            return [x * across, y, w * across, h];
        }
        let k = self.factor(width);
        let [w, h] = [self.size[0] * k, self.size[1] * k];
        [base(self.anchor.h.into(), width, w) + self.offset[0] * k, base(self.anchor.v.into(), DESIGN_HEIGHT, h) + self.offset[1] * k, w, h]
    }

    /// the same rule with its offset and size moved so it resolves to
    /// `shown` at `width`, its Anchor and Scale Mode kept: what an editor
    /// drag, nudge or resize writes.
    pub fn moved_to(self, shown: [f32; 4], width: f32) -> LayerRule {
        let [x, y, w, h] = shown;
        let (size, at) = if self.stretched() {
            let across = DESIGN_WIDTH / width;
            ([w * across, h], [x * across, y])
        } else {
            let k = self.factor(width).max(f32::EPSILON);
            let size = [w / k, h / k];
            // the position at the design width that lands on `shown`
            let at = [
                (x - base(self.anchor.h.into(), width, w)) / k + base(self.anchor.h.into(), DESIGN_WIDTH, size[0]),
                (y - base(self.anchor.v.into(), DESIGN_HEIGHT, h)) / k + base(self.anchor.v.into(), DESIGN_HEIGHT, size[1]),
            ];
            (size, at)
        };
        let offset = [
            at[0] - base(self.anchor.h.into(), DESIGN_WIDTH, size[0]),
            at[1] - base(self.anchor.v.into(), DESIGN_HEIGHT, size[1]),
        ];
        LayerRule { offset, size, ..self }
    }

    /// a rule for a box placed on a top screen `width` wide, with the
    /// Anchor where it sits: a third of the room from either edge or the
    /// middle third, an edge it is on or past kept. A box as wide as the
    /// window stretches if it is a Background and is centred, Fit,
    /// otherwise. It resolves to `to` at `width` exactly.
    pub fn seated(role: Role, to: [f32; 4], width: f32) -> LayerRule {
        let [x, y, w, h] = to;
        let (h_align, scale) = if w >= width {
            if role == Role::Background { (Align::Start, ScaleMode::Stretch) } else { (Align::Middle, ScaleMode::Fit) }
        } else {
            (nearest(x, w, width), ScaleMode::Fit)
        };
        let v_align = if h >= DESIGN_HEIGHT { Align::Start } else { nearest(y, h, DESIGN_HEIGHT) };
        let anchor = Anchor { h: horizontal(h_align), v: vertical(v_align) };
        LayerRule::new(role, anchor, [0.0, 0.0], [w, h], scale, true).moved_to(to, width)
    }

    /// an index-keyed layout's 400-wide box as a rule (ADR 0019): the same
    /// box at 400, its Anchor where `seat_override` kept its edge.
    pub fn from_box(role: Role, to: [f32; 4]) -> LayerRule {
        LayerRule::seated(role, to, DESIGN_WIDTH)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
    }

    #[test]
    fn a_converted_box_is_the_same_box_at_400() {
        for role in Role::ALL {
            for to in [[0.0, 0.0, 50.0, 30.0], [175.0, 100.0, 50.0, 40.0], [350.0, 210.0, 50.0, 30.0], [-6.0, 120.0, 145.0, 55.0],
                [0.0038, -0.5, 399.99, 241.5], [-8.35, -19.5, 421.9, 261.9], [8.7, 3.0, 399.99, 200.0]] {
                assert!(close(LayerRule::from_box(role, to).resolve(400.0), to), "{role:?} {to:?}");
            }
        }
    }

    #[test]
    fn the_anchor_is_the_third_a_box_sits_in() {
        let anchor = |to| LayerRule::from_box(Role::Control, to).anchor;
        assert_eq!(anchor([10.0, 10.0, 50.0, 30.0]), Anchor::TOP_LEFT);
        assert_eq!(anchor([175.0, 105.0, 50.0, 30.0]), Anchor { h: Horizontal::Centre, v: Vertical::Middle });
        assert_eq!(anchor([340.0, 205.0, 50.0, 30.0]), Anchor { h: Horizontal::Right, v: Vertical::Bottom });
        // on an edge, that edge
        assert_eq!(anchor([350.0, 0.0, 50.0, 30.0]).h, Horizontal::Right);
        assert_eq!(anchor([-5.0, 0.0, 50.0, 30.0]).h, Horizontal::Left);
        assert_eq!(anchor([360.0, 0.0, 50.0, 30.0]).h, Horizontal::Right);
    }

    #[test]
    fn a_right_anchored_box_keeps_its_gap_to_the_right_edge() {
        let rule = LayerRule::from_box(Role::Control, [340.0, 200.0, 50.0, 30.0]);
        for width in [427.0, 560.0, 853.0] {
            let [x, _, w, _] = rule.resolve(width);
            assert!((width - (x + w) - 10.0).abs() < 0.01, "{width}");
        }
        let [x, _, w, _] = LayerRule::from_box(Role::Control, [175.0, 0.0, 50.0, 30.0]).resolve(853.0);
        assert!((x + w * 0.5 - 426.5).abs() < 0.01, "a centred box stays centred");
    }

    #[test]
    fn fit_shrinks_only_without_room() {
        let rule = LayerRule::from_box(Role::Control, [10.0, 10.0, 100.0, 50.0]);
        assert_eq!(rule.resolve(853.0)[2], 100.0);
        assert!((rule.resolve(320.0)[2] - 80.0).abs() < 0.001);
        assert_eq!(rule.scale, ScaleMode::Fit);
    }

    #[test]
    fn only_a_background_stretches() {
        let wide = [-8.0, -20.0, 420.0, 260.0];
        let background = LayerRule::from_box(Role::Background, wide);
        assert_eq!(background.scale, ScaleMode::Stretch);
        assert!(close(background.resolve(800.0), [-16.0, -20.0, 840.0, 260.0]));
        let board = LayerRule::from_box(Role::Board, wide);
        assert_eq!(board.scale, ScaleMode::Fit);
        assert_eq!(board.anchor.h, Horizontal::Centre);
        for mode in [ScaleMode::Stretch, ScaleMode::Cover, ScaleMode::Tile { mirror: true }] {
            assert_eq!(LayerRule::new(Role::Control, Anchor::TOP_LEFT, [0.0; 2], [1.0; 2], mode, true).scale, ScaleMode::Fit);
            assert_eq!(LayerRule::new(Role::Background, Anchor::TOP_LEFT, [0.0; 2], [1.0; 2], mode, true).scale, mode);
        }
    }

    #[test]
    fn a_moved_rule_resolves_to_where_it_was_put() {
        for scale in [ScaleMode::Fixed, ScaleMode::Fit, ScaleMode::Stretch, ScaleMode::Cover] {
            for h in [Horizontal::Left, Horizontal::Centre, Horizontal::Right] {
                for v in [Vertical::Top, Vertical::Middle, Vertical::Bottom] {
                    let rule = LayerRule::new(Role::Background, Anchor { h, v }, [3.0, 4.0], [100.0, 60.0], scale, true);
                    for width in [320.0, 400.0, 427.0, 560.0, 853.0] {
                        let to = [37.0, 51.0, 120.0, 70.0];
                        let moved = rule.moved_to(to, width);
                        assert_eq!(moved.anchor, rule.anchor);
                        assert!(close(moved.resolve(width), to), "{scale:?} {h:?} {v:?} at {width}: {:?}", moved.resolve(width));
                    }
                }
            }
        }
    }

    #[test]
    fn rules_read_and_write_as_words() {
        for anchor in ["top-left", "middle-centre", "bottom-right"] {
            assert_eq!(String::from(Anchor::try_from(anchor.to_owned()).unwrap()), anchor);
        }
        for mode in ["Fixed", "Fit", "Stretch", "Cover", "Tile", "Tile mirrored"] {
            assert_eq!(String::from(ScaleMode::try_from(mode.to_owned()).unwrap()), mode);
        }
        assert!(Anchor::try_from("left".to_owned()).is_err());
    }
}
