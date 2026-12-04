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

/// where a Layer sits across: from the left edge, the middle or the right
/// edge, at a share of the room between the edges (0 the left edge, 1 the
/// right), or spanning, its edges following the window's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Horizontal { Left, Centre, Right, Share(f32), Span }

/// where a Layer sits down: from the top, the middle or the bottom, at a
/// share of the room between them (0 the top, 1 the bottom), or spanning,
/// its edges following the window's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Vertical { Top, Middle, Bottom, Share(f32), Span }

/// a share as the words an anchor is written in: "share:0.37".
fn share_name(share: f32) -> String { format!("share:{share}") }

fn share_named(text: &str) -> Option<f32> {
    text.strip_prefix("share:")?.parse().ok().filter(|share: &f32| share.is_finite())
}

/// a share as the editor shows it: "Share 37%".
fn share_label(share: f32) -> String { format!("Share {:.0}%", share * 100.0) }

/// one of the window's nine points a Layer is placed from, or a span
/// across or down it; the offset is kept beside it in the `LayerRule`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Anchor {
    pub h: Horizontal,
    pub v: Vertical,
}

impl Anchor {
    pub const TOP_LEFT: Anchor = Anchor { h: Horizontal::Left, v: Vertical::Top };

    /// "top-left", "middle-centre", "top-span", "span-span",
    /// "share:0.25-left" and so on: the row, then the column.
    pub fn name(self) -> String {
        let v = match self.v { Vertical::Top => "top".into(), Vertical::Middle => "middle".into(), Vertical::Bottom => "bottom".into(), Vertical::Share(share) => share_name(share), Vertical::Span => "span".into() };
        let h = match self.h { Horizontal::Left => "left".into(), Horizontal::Centre => "centre".into(), Horizontal::Right => "right".into(), Horizontal::Share(share) => share_name(share), Horizontal::Span => "span".into() };
        format!("{v}-{h}")
    }

    /// as the editor shows it, across then down: "Left / Top",
    /// "Share 37% / Middle".
    pub fn label(self) -> String {
        let h = match self.h { Horizontal::Left => "Left".into(), Horizontal::Centre => "Centre".into(), Horizontal::Right => "Right".into(), Horizontal::Share(share) => share_label(share), Horizontal::Span => "Span".into() };
        let v = match self.v { Vertical::Top => "Top".into(), Vertical::Middle => "Middle".into(), Vertical::Bottom => "Bottom".into(), Vertical::Share(share) => share_label(share), Vertical::Span => "Span".into() };
        format!("{h} / {v}")
    }
}

impl From<Anchor> for String {
    fn from(anchor: Anchor) -> String { anchor.name() }
}

impl TryFrom<String> for Anchor {
    type Error = String;
    fn try_from(text: String) -> Result<Anchor, String> {
        let (v, h) = text.split_once('-').ok_or_else(|| format!("{text:?} is not an anchor such as \"top-left\""))?;
        let v = match v { "top" => Vertical::Top, "middle" => Vertical::Middle, "bottom" => Vertical::Bottom, "span" => Vertical::Span,
            _ => Vertical::Share(share_named(v).ok_or_else(|| format!("{text:?}: no row {v:?}"))?) };
        let h = match h { "left" => Horizontal::Left, "centre" | "center" => Horizontal::Centre, "right" => Horizontal::Right, "span" => Horizontal::Span,
            _ => Horizontal::Share(share_named(h).ok_or_else(|| format!("{text:?}: no column {h:?}"))?) };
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
    /// from the anchored position at the design width, in pixels; on a
    /// spanning axis, where the box starts at the design.
    pub offset: [f32; 2],
    /// at the design size, 400×240.
    pub size: [f32; 2],
    pub scale: ScaleMode,
    pub visible: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Align { Start, Middle, End, Share(f32), Span }

impl From<Horizontal> for Align {
    fn from(h: Horizontal) -> Align { match h { Horizontal::Left => Align::Start, Horizontal::Centre => Align::Middle, Horizontal::Right => Align::End, Horizontal::Share(share) => Align::Share(share), Horizontal::Span => Align::Span } }
}

impl From<Vertical> for Align {
    fn from(v: Vertical) -> Align { match v { Vertical::Top => Align::Start, Vertical::Middle => Align::Middle, Vertical::Bottom => Align::End, Vertical::Share(share) => Align::Share(share), Vertical::Span => Align::Span } }
}

fn horizontal(align: Align) -> Horizontal {
    match align { Align::Start => Horizontal::Left, Align::Middle => Horizontal::Centre, Align::End => Horizontal::Right, Align::Share(share) => Horizontal::Share(share), Align::Span => Horizontal::Span }
}

fn vertical(align: Align) -> Vertical {
    match align { Align::Start => Vertical::Top, Align::Middle => Vertical::Middle, Align::End => Vertical::Bottom, Align::Share(share) => Vertical::Share(share), Align::Span => Vertical::Span }
}

/// where a box `size` long sits on an axis `extent` long at `align`.
fn base(align: Align, extent: f32, size: f32) -> f32 {
    match align {
        Align::Start | Align::Span => 0.0,
        Align::Middle => (extent - size) * 0.5,
        Align::End => extent - size,
        Align::Share(share) => (extent - size) * share,
    }
}

/// how an index-keyed layout's box sat on one axis under `seat_override`:
/// as long as the axis, spanning; on or past an edge, that edge; between
/// them, at its share of the room, the middle kept as Centre. A box the
/// old editor kept 0.01 short of the screen is not spanning: it was drawn
/// at its own size.
fn converted(at: f32, size: f32, extent: f32) -> Align {
    let room = extent - size;
    if room <= 0.0 { return Align::Span; }
    if at <= 0.0 { return Align::Start; }
    if at >= room { return Align::End; }
    let share = at / room;
    if (share - 0.5).abs() < 1e-4 { Align::Middle } else { Align::Share(share) }
}

/// one axis of a box: its start and length on an axis `extent` long (the
/// design's `design`), scaled by `k` unless it spans. A span's edges keep
/// their share of the axis, as `seat_override` kept a box as wide as the
/// screen.
fn place(align: Align, offset: f32, size: f32, extent: f32, design: f32, k: f32) -> [f32; 2] {
    if align == Align::Span { return [offset * extent / design, size * extent / design]; }
    let length = size * k;
    [base(align, extent, length) + offset * k, length]
}

/// `place` the other way: the offset and size that put a box at `at`,
/// `length` long, and the alignment, its share taken from where the box
/// was put.
fn unplace(align: Align, at: f32, length: f32, extent: f32, design: f32, k: f32) -> (Align, [f32; 2]) {
    if align == Align::Span { return (align, [at * design / extent, length * design / extent]); }
    let k = k.max(f32::EPSILON);
    let room = extent - length;
    let align = match align { Align::Share(_) if room > f32::EPSILON => Align::Share(at / room), align => align };
    (align, [(at - base(align, extent, length)) / k, length / k])
}

/// the edge or middle a box sits nearest, by where it sits in the room
/// between the axis' edges: the first third, the middle one or the last.
/// A box on or past an edge keeps that edge, and one as long as the axis
/// spans it.
fn nearest(at: f32, size: f32, extent: f32) -> Align {
    let room = extent - size;
    if room <= 0.0 { return Align::Span; }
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

    /// the alignment across: Stretch and Tile span the width whatever the
    /// Anchor says.
    fn across(self) -> Align {
        if matches!(self.scale, ScaleMode::Stretch | ScaleMode::Tile { .. }) { Align::Span } else { self.anchor.h.into() }
    }

    /// the target box at the design width.
    pub fn design_box(self) -> [f32; 4] {
        self.resolve(DESIGN_WIDTH)
    }

    /// the target box on a top screen `width` wide (and 240 tall).
    pub fn resolve(self, width: f32) -> [f32; 4] {
        let k = self.factor(width);
        let [x, w] = place(self.across(), self.offset[0], self.size[0], width, DESIGN_WIDTH, k);
        let [y, h] = place(self.anchor.v.into(), self.offset[1], self.size[1], DESIGN_HEIGHT, DESIGN_HEIGHT, k);
        [x, y, w, h]
    }

    /// the same rule with its offset and size moved so it resolves to
    /// `shown` at `width`, its Anchor and Scale Mode kept: what an editor
    /// drag, nudge or resize writes. A Share anchor takes its share from
    /// where the box was put, its offset none.
    pub fn moved_to(self, shown: [f32; 4], width: f32) -> LayerRule {
        let k = self.factor(width);
        let (across, [ox, w]) = unplace(self.across(), shown[0], shown[2], width, DESIGN_WIDTH, k);
        let (down, [oy, h]) = unplace(self.anchor.v.into(), shown[1], shown[3], DESIGN_HEIGHT, DESIGN_HEIGHT, k);
        let anchor = Anchor {
            h: match (self.anchor.h, across) { (Horizontal::Share(_), Align::Share(share)) => Horizontal::Share(share), (h, _) => h },
            v: vertical(down),
        };
        LayerRule { anchor, offset: [ox, oy], size: [w, h], ..self }
    }

    /// a rule for a box placed on a top screen `width` wide, with the
    /// Anchor where it sits: a third of the room from either edge or the
    /// middle third, an edge it is on or past kept, and a span on an axis
    /// it is as long as. Fit. It resolves to `to` at `width` exactly.
    pub fn seated(role: Role, to: [f32; 4], width: f32) -> LayerRule {
        let [x, y, w, h] = to;
        let anchor = Anchor { h: horizontal(nearest(x, w, width)), v: vertical(nearest(y, h, DESIGN_HEIGHT)) };
        LayerRule::new(role, anchor, [0.0, 0.0], [w, h], ScaleMode::Fit, true).moved_to(to, width)
    }

    /// an index-keyed layout's 400-wide box as a rule (ADR 0019): the same
    /// box at 400, and where `seat_override` put it at every width: its
    /// Anchor an edge where `seat_override` kept that edge, a span where it
    /// stretched the box, and otherwise the share of the room it sat at.
    pub fn from_box(role: Role, to: [f32; 4]) -> LayerRule {
        let [x, y, w, h] = to;
        let anchor = Anchor { h: horizontal(converted(x, w, DESIGN_WIDTH)), v: vertical(converted(y, h, DESIGN_HEIGHT)) };
        LayerRule::new(role, anchor, [0.0, 0.0], [w, h], ScaleMode::Fit, true).moved_to(to, DESIGN_WIDTH)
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
    fn a_converted_box_keeps_its_share_of_the_room() {
        let anchor = |to| LayerRule::from_box(Role::Control, to).anchor;
        assert_eq!(anchor([10.0, 0.0, 50.0, 30.0]), Anchor { h: Horizontal::Share(10.0 / 350.0), v: Vertical::Top });
        assert_eq!(anchor([175.0, 105.0, 50.0, 30.0]), Anchor { h: Horizontal::Centre, v: Vertical::Middle });
        assert_eq!(anchor([350.0, 210.0, 50.0, 30.0]), Anchor { h: Horizontal::Right, v: Vertical::Bottom });
        assert_eq!(anchor([-5.0, 250.0, 50.0, 30.0]), Anchor { h: Horizontal::Left, v: Vertical::Bottom });
        assert_eq!(anchor([0.0, 0.0, 400.0, 240.0]), Anchor { h: Horizontal::Span, v: Vertical::Span });
        assert_eq!(anchor([8.7, 0.0, 399.99, 239.99]).h, Horizontal::Right, "0.01 short of the screen is drawn at its own size");
    }

    #[test]
    fn the_anchor_is_the_third_a_box_sits_in() {
        let anchor = |to| LayerRule::seated(Role::Control, to, 400.0).anchor;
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
        let rule = LayerRule::seated(Role::Control, [340.0, 200.0, 50.0, 30.0], 400.0);
        for width in [427.0, 560.0, 853.0] {
            let [x, _, w, _] = rule.resolve(width);
            assert!((width - (x + w) - 10.0).abs() < 0.01, "{width}");
        }
        let [x, _, w, _] = LayerRule::seated(Role::Control, [175.0, 0.0, 50.0, 30.0], 400.0).resolve(853.0);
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
    fn a_box_as_wide_as_the_screen_spans_it() {
        for role in Role::ALL {
            let wide = [-8.0, -20.0, 420.0, 260.0];
            let rule = LayerRule::from_box(role, wide);
            assert_eq!(rule.anchor, Anchor { h: Horizontal::Span, v: Vertical::Span });
            assert_eq!(rule.scale, ScaleMode::Fit);
            assert!(close(rule.resolve(800.0), [-16.0, -20.0, 840.0, 260.0]));
        }
        for mode in [ScaleMode::Stretch, ScaleMode::Cover, ScaleMode::Tile { mirror: true }] {
            assert_eq!(LayerRule::new(Role::Control, Anchor::TOP_LEFT, [0.0; 2], [1.0; 2], mode, true).scale, ScaleMode::Fit);
            assert_eq!(LayerRule::new(Role::Background, Anchor::TOP_LEFT, [0.0; 2], [1.0; 2], mode, true).scale, mode);
        }
    }

    /// a converted box is where `seat_override` put it at every width from
    /// 400 to 32:9, wherever it sat or however big it was.
    #[test]
    fn a_converted_box_is_where_seat_override_put_it() {
        for to in [[-8.35, -19.5, 421.9, 261.9], [0.0, 0.0, 400.0, 240.0], [0.0, 30.0, 400.0, 120.0], [-3.0, 0.0, 410.0, 240.0],
            [0.0, 0.0, 50.0, 30.0], [10.0, 10.0, 50.0, 30.0], [175.0, 105.0, 50.0, 30.0], [123.4, 77.7, 140.0, 61.0], [340.0, 200.0, 50.0, 30.0],
            [350.0, 210.0, 50.0, 30.0], [380.0, 230.0, 50.0, 30.0], [-6.0, -4.0, 145.0, 55.0], [12.0, 0.0, 399.0, 100.0]] {
            let rule = LayerRule::from_box(Role::Information, to);
            for width in [400.0, 427.0, 560.0, 853.0] {
                assert!(close(rule.resolve(width), crate::aim_mouse::seat_override(to, width)), "{to:?} at {width}: {:?}", rule.resolve(width));
            }
        }
    }

    #[test]
    fn a_moved_rule_resolves_to_where_it_was_put() {
        for scale in [ScaleMode::Fixed, ScaleMode::Fit, ScaleMode::Stretch, ScaleMode::Cover] {
            for h in [Horizontal::Left, Horizontal::Centre, Horizontal::Right, Horizontal::Share(0.3), Horizontal::Span] {
                for v in [Vertical::Top, Vertical::Middle, Vertical::Bottom, Vertical::Share(0.8), Vertical::Span] {
                    let rule = LayerRule::new(Role::Background, Anchor { h, v }, [3.0, 4.0], [100.0, 60.0], scale, true);
                    for width in [320.0, 400.0, 427.0, 560.0, 853.0] {
                        let to = [37.0, 51.0, 120.0, 70.0];
                        let moved = rule.moved_to(to, width);
                        let same_kind = |a: Anchor, b: Anchor| std::mem::discriminant(&a.h) == std::mem::discriminant(&b.h) && std::mem::discriminant(&a.v) == std::mem::discriminant(&b.v);
                        assert!(same_kind(moved.anchor, rule.anchor), "{:?} became {:?}", rule.anchor, moved.anchor);
                        if let (Horizontal::Share(_), ScaleMode::Fixed | ScaleMode::Fit | ScaleMode::Cover) = (h, scale) {
                            assert_eq!(moved.offset[0], 0.0, "a share drag moves the share, not the offset");
                        }
                        assert!(close(moved.resolve(width), to), "{scale:?} {h:?} {v:?} at {width}: {:?}", moved.resolve(width));
                    }
                }
            }
        }
    }

    #[test]
    fn rules_read_and_write_as_words() {
        for anchor in ["top-left", "middle-centre", "bottom-right", "top-span", "span-span", "share:0.25-left", "top-share:0.37512"] {
            assert_eq!(String::from(Anchor::try_from(anchor.to_owned()).unwrap()), anchor);
        }
        for mode in ["Fixed", "Fit", "Stretch", "Cover", "Tile", "Tile mirrored"] {
            assert_eq!(String::from(ScaleMode::try_from(mode.to_owned()).unwrap()), mode);
        }
        assert!(Anchor::try_from("left".to_owned()).is_err());
        assert!(Anchor::try_from("top-share:x".to_owned()).is_err());
        assert_eq!(Anchor { h: Horizontal::Share(0.372), v: Vertical::Top }.label(), "Share 37% / Top");
    }
}
