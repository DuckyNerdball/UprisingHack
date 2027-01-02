//! Options → Controls. Keep the game's models, labels, hints and dispatch.
//! Each entry supplies the source box for ScreenTransform and the button
//! identity used for both pointer and directional input.

pub(crate) struct Button {
    pub model: &'static str,
    pub hash: u32,
    top: f32,
}

impl Button {
    pub const fn source(&self) -> (&'static str, [f32; 4]) {
        (self.model, [0.0, self.top, 320.0, 62.0])
    }
}

pub(crate) const CONFIGURATION: Button = Button { model: "MenOptionControlBt0001", hash: 0xDE4F96DF, top: 12.0 };
pub(crate) const CAMERA: Button = Button { model: "MenOptionControlBt0002", hash: 0x56866028, top: 74.0 };
pub(crate) const MORE: Button = Button { model: "MenOptionControlBt0006", hash: 0xFB565F88, top: 136.0 };

pub(super) const ORIGINAL: [&str; 3] = [CONFIGURATION.model, CAMERA.model, MORE.model];
pub(super) const EXTENDED: [&str; 5] = [
    CONFIGURATION.model, CAMERA.model, MORE.model, "MenOptionControlBt0022", "MenOptionControlBt0021",
];

pub(super) fn buttons() -> &'static [&'static str] {
    static ORIGINAL_ONLY: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var("KIU_ORIGINAL_CONTROLS").as_deref() == Ok("1"));
    if *ORIGINAL_ONLY { &ORIGINAL } else { &EXTENDED }
}
