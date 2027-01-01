use super::{Action, GraphicsPack, GraphicsView, Settings, choices, host};
use super::look::{self, Hint, Slide, heading};
use crate::graphics_pack::{Graphics, Stage};
use egui::RichText;

/// the Graphics Pack: its size, what's being downloaded and what's new
fn pack(ui: &mut egui::Ui, settings: &mut Settings, pack: &GraphicsPack, actions: &mut Vec<Action>) {
    heading(ui, "HD graphics");
    let list = pack.catalogue.as_ref().and_then(|list| list.as_ref().ok());
    let going = matches!(pack.download, Some((_, Stage::Downloading(_) | Stage::Installing)));
    ui.add_enabled_ui(!going, |ui| {
        let mut picked = settings.graphics;
        // a list rather than arrows, which would start a download on the way past
        look::list(ui, "Redrawn pictures", picked.name(), |ui| {
            for size in Graphics::ALL {
                let bytes = list.and_then(|list| list.bytes(size, &pack.languages));
                let label = match bytes {
                    Some(bytes) if pack.installed != Some(size) => format!("{} ({})", size.name(), choices::megabytes(bytes)),
                    _ => size.name().to_owned(),
                };
                let can = size == Graphics::Original || pack.installed == Some(size) || pack.offered;
                ui.add_enabled_ui(can, |ui| ui.selectable_value(&mut picked, size, label));
            }
        })
        .hint("Menus and battle pictures redrawn for a 1080p or a 4K window, downloaded when you pick one. Your Mods go over them.");
        if picked != settings.graphics {
            actions.push(Action::SetGraphics(picked));
        }
    });
    if let Some((size, stage)) = &pack.download {
        choices::progress(ui, *size, stage, actions);
        if going && ui.link("Cancel").clicked() {
            actions.push(Action::CancelGraphics);
        }
    } else if pack.behind {
        ui.horizontal(|ui| {
            ui.label("There are new graphics.");
            if look::press(ui, "Download").clicked() {
                actions.push(Action::GetGraphics);
            }
        });
    }
    if settings.graphics != Graphics::Original && !settings.texture_packs {
        ui.label(RichText::new("They don't show while Texture packs, below, is off.").color(look::soft(ui)));
    }
    if pack.offered && look::toggle(ui, &mut settings.graphics_updates, "Look for new graphics at launch").changed() {
        actions.push(Action::Settings);
    }
}

/// The current values identify the preset, including after a manual edit or reload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    pub filtering: u8,
    pub samples: u32,
    pub ao: f32,
    pub shadows: u32,
    pub reflections: f32,
}

impl Quality {
    const PRESETS: [(Self, &'static str); 4] = [
        (Self { filtering: 1, samples: 1, ao: 0.0, shadows: 0, reflections: 0.0 }, "Low"),
        (Self { filtering: 8, samples: 2, ao: 0.0, shadows: 1024, reflections: 0.0 }, "Steam Deck"),
        (Self { filtering: 16, samples: 4, ao: 1.0, shadows: 2048, reflections: 0.0 }, "Medium"),
        (Self { filtering: 16, samples: 8, ao: 1.0, shadows: 4096, reflections: 0.0 }, "High"),
    ];

    fn current(settings: &Settings) -> Self {
        Self {
            filtering: settings.native_anisotropy,
            samples: settings.native_antialiasing,
            ao: settings.native_ao,
            shadows: settings.native_shadows,
            reflections: settings.native_rt_reflections,
        }
    }

    fn label(&self) -> &'static str {
        Self::PRESETS.iter().find(|(quality, _)| quality == self).map_or("Custom", |(_, name)| *name)
    }

    pub fn apply(self, settings: &mut Settings) {
        settings.native_anisotropy = self.filtering;
        settings.native_antialiasing = self.samples;
        settings.native_ao = self.ao;
        settings.native_shadows = self.shadows;
        settings.native_rt_reflections = self.reflections;
    }
}

pub(super) fn show(ui: &mut egui::Ui, settings: &mut Settings, advanced: &mut bool, view: &GraphicsView, graphics: &GraphicsPack, actions: &mut Vec<Action>) {
    if graphics.offered || graphics.installed.is_some() {
        pack(ui, settings, graphics, actions);
    }
    heading(ui, "Renderer");
    host::show(ui, settings, host::Group::Graphics, host::NO_DUMP, None);
    ui.label(RichText::new("Restart UprisingHack to apply a graphics API change.").color(look::soft(ui)));
    let mut native = settings.native_preview;
    if look::toggle(ui, &mut native, "Native renderer").hint("Shows the port's own renderer where it can draw what the game does, and the emulator's picture elsewhere.").changed() {
        actions.push(Action::Native(native));
    }
    let current = Quality::current(settings);
    let mut quality = current;
    ui.add_enabled_ui(native, |ui| {
        look::choice(ui, &mut quality, "Graphics quality", Quality::PRESETS.map(|(preset, _)| preset), Quality::label)
            .hint("Steam Deck keeps 2x antialiasing and light shadows with ambient occlusion off. All presets turn off ray tracing.");
    });
    if quality != current {
        actions.push(Action::NativeQuality(quality));
    }
    if !native {
        ui.label(RichText::new("Turn on Native renderer to adjust graphics quality.").color(look::soft(ui)));
    } else {
        if let Some(why) = &view.off {
            ui.label(RichText::new(why).color(look::soft(ui)));
        }
        look::toggle(ui, advanced, "Advanced graphics").hint("Show individual renderer, image quality, lighting, effects and HDR controls.");
        if !*advanced {
            return;
        }
        let mut only = settings.native_only;
        if look::toggle(ui, &mut only, "Native only").hint("The emulator stops drawing once both screens are native. A picture that can't be drawn leaves the last one up for up to half a second, and the log says why.").changed() {
            actions.push(Action::NativeOnly(only));
        }
        heading(ui, "Image quality");
        let mut af = settings.native_anisotropy;
        let af_label = |level: &u8| match level {
            1 => "Native",
            2 => "2x AF",
            4 => "4x AF",
            8 => "8x AF",
            _ => "16x AF",
        };
        if look::choice(ui, &mut af, "Filtering", [1, 2, 4, 8, 16], af_label).hint("Keeps textures sharp where they are seen at a slant.").changed() {
            actions.push(Action::NativeAnisotropy(af));
        }
        let mut aa = settings.native_antialiasing;
        let aa_label = |samples: &u32| if *samples <= 1 { "Off".to_owned() } else { format!("{samples}x") };
        if look::choice(ui, &mut aa, "Antialiasing", [1, 2, 4, 8], aa_label).hint("Smooths the outlines of models.").changed() {
            actions.push(Action::NativeAntialiasing(aa));
        }
        if view.upscaling {
            use kiu_renderer::Upscaling;
            let mut upscaling = settings.native_upscaling;
            let label = |mode: &Upscaling| match mode {
                Upscaling::Off => "Off",
                Upscaling::Quality => "Quality",
                Upscaling::Balanced => "Balanced",
                Upscaling::Performance => "Performance",
            };
            let help = "Draws battles smaller and makes them as large again from several pictures, which costs the graphics card less. Antialiasing then only counts in menus, as it adds nothing you could see to an upscaled battle.";
            if look::choice(ui, &mut upscaling, "Upscaling (FSR 3.1)", Upscaling::ALL, label).hint(help).changed() {
                actions.push(Action::NativeUpscaling(upscaling));
            }
        }
        let mut lod = settings.native_lod_bias;
        let lod_slider = Slide::new(&mut lod, -3.0..=2.0, "LOD bias").step(0.25).reads(|v| if v.abs() < 0.01 { "Native".into() } else { format!("{v:+.2}") });
        if lod_slider.show(ui).hint("Texture mipmap LOD bias. Negative values keep distant textures sharper.").changed() {
            actions.push(Action::NativeLodBias(lod));
        }
        heading(ui, "Lighting and shadows");
        let mut ao = settings.native_ao;
        let slider = Slide::new(&mut ao, 0.0..=2.0, "SSAO").step(0.05).reads(|v| if v <= 0.001 { "Off".into() } else { format!("{v:.2}") });
        if slider.show(ui).hint("Screen-space ambient occlusion strength.").changed() {
            actions.push(Action::NativeAo(ao));
        }
        let mut shadows = settings.native_shadows;
        let shadow_label = |res: &u32| match res {
            0 => "Off",
            1 => "Ray traced",
            1024 => "1024",
            2048 => "2048",
            4096 => "4096",
            _ => "8192",
        };
        let choices = [0, 1024, 2048, 4096, 8192].into_iter().chain(view.ray_tracing.then_some(1));
        if look::choice(ui, &mut shadows, "Shadows", choices, shadow_label).changed() {
            actions.push(Action::NativeShadows(shadows));
        }
        if view.ray_tracing {
            let mut refl = settings.native_rt_reflections;
            let refl_slider = Slide::new(&mut refl, 0.0..=1.0, "RT Reflections").step(0.05).reads(|v| if v <= 0.001 { "Off".into() } else { format!("{v:.2}") });
            if refl_slider.show(ui).hint("Hardware ray-traced reflections on reflective materials and texture-pack roughness maps.").changed() {
                actions.push(Action::NativeRtReflections(refl));
            }
        }
        heading(ui, "Post-processing");
        let mut motion_blur = settings.native_motion_blur;
        if look::toggle(ui, &mut motion_blur, "Motion blur").hint("Camera-velocity screen-space motion blur on the 3D scene.").changed() {
            actions.push(Action::NativeMotionBlur(motion_blur));
        }
        let mut chromatic_aberration = settings.native_chromatic_aberration;
        if look::toggle(ui, &mut chromatic_aberration, "Chromatic aberration").hint("Subtle radial RGB lens fringe toward the screen edges.").changed() {
            actions.push(Action::NativeChromaticAberration(chromatic_aberration));
        }
        let mut film_grain = settings.native_film_grain;
        if look::toggle(ui, &mut film_grain, "Film grain").hint("Subtle animated photographic film grain over the 3D scene.").changed() {
            actions.push(Action::NativeFilmGrain(film_grain));
        }
        heading(ui, "High dynamic range");
        let mut hdr = settings.native_hdr;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(view.hdr_supported || hdr, |ui| {
                let tip = if view.hdr_supported {
                    "FP16 high dynamic range rendering and HDR10/scRGB Vulkan swapchain output on the native renderer."
                } else {
                    "The current Vulkan surface does not advertise an HDR10 or scRGB format (enable HDR in your OS/compositor display settings)."
                };
                if look::toggle(ui, &mut hdr, "HDR").hint(tip).changed() {
                    actions.push(Action::NativeHdr(hdr));
                }
            });
            if hdr {
                ui.label(RichText::new(view.hdr_mode.label()).weak().small());
            }
        });
        if hdr {
            let mut peak = settings.native_hdr_peak_nits;
            if Slide::new(&mut peak, 300.0..=2000.0, "Peak").step(50.0).suffix(" nits").show(ui).hint("Display peak luminance target for the HDR highlight roll-off and HDR10 metadata.").changed() {
                actions.push(Action::NativeHdrPeak(peak));
            }
            let mut paper = settings.native_hdr_paper_white_nits;
            if Slide::new(&mut paper, 80.0..=400.0, "Paper white").step(10.0).suffix(" nits").show(ui).hint("SDR reference brightness for normal scene midtones and the bottom screen.").changed() {
                actions.push(Action::NativeHdrPaperWhite(paper));
            }
            let mut ui_nits = settings.native_hdr_ui_nits;
            if Slide::new(&mut ui_nits, 80.0..=400.0, "UI brightness").step(10.0).suffix(" nits").show(ui).hint("Brightness of battle HUD overlays, subtitles, and host menus.").changed() {
                actions.push(Action::NativeHdrUi(ui_nits));
            }
            let mut boost = settings.native_hdr_boost;
            if Slide::new(&mut boost, 0.0..=1.0, "Highlight boost").step(0.05).reads(|v| if v <= 0.001 { "Off".into() } else { format!("{:.0}%", v * 100.0) }).show(ui).hint("Gentle hue-preserving expansion for bright authored 3D highlights (sun, sky, glow). 0% keeps only additive/bloom/specular HDR.").changed() {
                actions.push(Action::NativeHdrBoost(boost));
            }
        }
    }
}

#[test]
fn graphics_presets_round_trip_without_changing_display_preferences() {
    let mut settings = Settings { native_hdr: true, native_lod_bias: -0.5, ..Settings::default() };
    assert_eq!(Quality::current(&settings).label(), "Medium");
    for (preset, name) in Quality::PRESETS {
        settings.native_rt_reflections = 0.5;
        assert_eq!(Quality::current(&settings).label(), "Custom");
        preset.apply(&mut settings);
        assert_eq!(Quality::current(&settings).label(), name);
        assert!(settings.native_hdr);
        assert_eq!(settings.native_lod_bias, -0.5);
    }
}
