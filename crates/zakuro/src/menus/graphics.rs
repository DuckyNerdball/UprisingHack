use super::{Action, GraphicsPack, GraphicsView, Settings, choices, heading, host, look};
use crate::graphics_pack::{Graphics, Stage};
use egui::RichText;

/// the Graphics Pack: its size, what's being downloaded and what's new
fn pack(ui: &mut egui::Ui, settings: &mut Settings, pack: &GraphicsPack, actions: &mut Vec<Action>) {
    heading(ui, "HD graphics");
    let list = pack.catalogue.as_ref().and_then(|list| list.as_ref().ok());
    let going = matches!(pack.download, Some((_, Stage::Downloading(_) | Stage::Installing)));
    ui.add_enabled_ui(!going, |ui| {
        let mut picked = settings.graphics;
        egui::ComboBox::from_label("Redrawn pictures").selected_text(picked.name()).show_ui(ui, |ui| {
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
        .response
        .on_hover_text("Menus and battle pictures redrawn for a 1080p or a 4K window, downloaded when you pick one. Your Mods go over them.");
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
            if ui.button("Download").clicked() {
                actions.push(Action::GetGraphics);
            }
        });
    }
    if settings.graphics != Graphics::Original && !settings.texture_packs {
        ui.label(RichText::new("They don't show while Texture packs, below, is off.").color(look::SOFT));
    }
    if pack.offered && ui.checkbox(&mut settings.graphics_updates, "Look for new graphics at launch").changed() {
        actions.push(Action::Settings);
    }
}

pub(super) fn show(ui: &mut egui::Ui, settings: &mut Settings, view: &GraphicsView, graphics: &GraphicsPack, actions: &mut Vec<Action>) {
    if graphics.offered || graphics.installed.is_some() {
        pack(ui, settings, graphics, actions);
    }
    heading(ui, "Renderer");
    host::show(ui, settings, host::Group::Graphics, host::NO_DUMP, None);
    ui.label(RichText::new("Restart UprisingHack to apply a graphics API change.").color(look::SOFT));
    let mut native = settings.native_preview;
    if ui.checkbox(&mut native, "Native renderer").on_hover_text("Shows the port's own renderer where it can draw what the game does, and the emulator's picture elsewhere.").changed() {
        actions.push(Action::Native(native));
    }
    if native {
        for line in &view.state {
            ui.label(RichText::new(line).weak().small());
        }
        let mut only = settings.native_only;
        if ui.checkbox(&mut only, "Native only").on_hover_text("The emulator stops drawing once both screens are native. A picture that can't be drawn leaves the last one up for up to half a second, and the log says why.").changed() {
            actions.push(Action::NativeOnly(only));
        }
        heading(ui, "Image quality");
        let mut af = settings.native_anisotropy;
        let af_label = |level: u8| match level {
            1 => "Native",
            2 => "2x AF",
            4 => "4x AF",
            8 => "8x AF",
            _ => "16x AF",
        };
        ui.horizontal(|ui| {
            ui.label("Filtering");
            egui::ComboBox::from_id_salt("native af")
                .selected_text(af_label(af))
                .show_ui(ui, |ui| {
                    for level in [1u8, 2, 4, 8, 16] {
                        if ui.selectable_value(&mut af, level, af_label(level)).changed() {
                            actions.push(Action::NativeAnisotropy(level));
                        }
                    }
                });
        });
        let mut aa = settings.native_antialiasing;
        let aa_label = |samples: u32| if samples <= 1 { "Off".to_owned() } else { format!("{samples}x") };
        ui.horizontal(|ui| {
            ui.label("Antialiasing").on_hover_text("Smooths the outlines of models.");
            egui::ComboBox::from_id_salt("native antialiasing")
                .selected_text(aa_label(aa))
                .show_ui(ui, |ui| {
                    for samples in [1u32, 2, 4, 8] {
                        if ui.selectable_value(&mut aa, samples, aa_label(samples)).changed() {
                            actions.push(Action::NativeAntialiasing(samples));
                        }
                    }
                });
        });
        if view.upscaling {
            use kiu_renderer::Upscaling;
            let mut upscaling = settings.native_upscaling;
            let label = |mode: Upscaling| match mode {
                Upscaling::Off => "Off",
                Upscaling::Quality => "Quality",
                Upscaling::Balanced => "Balanced",
                Upscaling::Performance => "Performance",
            };
            ui.horizontal(|ui| {
                ui.label("Upscaling (FSR 3.1)").on_hover_text("Draws battles smaller and makes them as large again from several pictures, which costs the graphics card less. Antialiasing then only counts in menus, as it adds nothing you could see to an upscaled battle.");
                egui::ComboBox::from_id_salt("native upscaling").selected_text(label(upscaling)).show_ui(ui, |ui| {
                    for mode in Upscaling::ALL {
                        if ui.selectable_value(&mut upscaling, mode, label(mode)).changed() {
                            actions.push(Action::NativeUpscaling(mode));
                        }
                    }
                });
            });
        }
        let mut lod = settings.native_lod_bias;
        let lod_slider = egui::Slider::new(&mut lod, -3.0..=2.0)
            .step_by(0.25)
            .custom_formatter(|v, _| if v.abs() < 0.01 { "Native".into() } else { format!("{v:+.2}") })
            .text("LOD bias");
        if ui.add(lod_slider).on_hover_text("Texture mipmap LOD bias. Negative values keep distant textures sharper.").changed() {
            actions.push(Action::NativeLodBias(lod));
        }
        heading(ui, "Lighting and shadows");
        let mut ao = settings.native_ao;
        let slider = egui::Slider::new(&mut ao, 0.0..=2.0)
            .step_by(0.05)
            .custom_formatter(|v, _| if v <= 0.001 { "Off".into() } else { format!("{v:.2}") })
            .text("SSAO");
        if ui.add(slider).on_hover_text("Screen-space ambient occlusion strength.").changed() {
            actions.push(Action::NativeAo(ao));
        }
        let mut shadows = settings.native_shadows;
        let shadow_label = |res: u32| match res {
            0 => "Off",
            1 => "Ray traced",
            1024 => "1024",
            2048 => "2048",
            4096 => "4096",
            _ => "8192",
        };
        ui.horizontal(|ui| {
            ui.label("Shadows");
            egui::ComboBox::from_id_salt("native shadows")
                .selected_text(shadow_label(shadows))
                .show_ui(ui, |ui| {
                    for res in [0u32, 1024, 2048, 4096, 8192] {
                        if ui.selectable_value(&mut shadows, res, shadow_label(res)).changed() {
                            actions.push(Action::NativeShadows(res));
                        }
                    }
                    if view.ray_tracing {
                        if ui.selectable_value(&mut shadows, 1u32, shadow_label(1)).changed() {
                            actions.push(Action::NativeShadows(1));
                        }
                    }
                });
        });
        if view.ray_tracing {
            let mut refl = settings.native_rt_reflections;
            let refl_slider = egui::Slider::new(&mut refl, 0.0..=1.0)
                .step_by(0.05)
                .custom_formatter(|v, _| if v <= 0.001 { "Off".into() } else { format!("{v:.2}") })
                .text("RT Reflections");
            if ui.add(refl_slider).on_hover_text("Hardware ray-traced reflections on reflective materials and texture-pack roughness maps.").changed() {
                actions.push(Action::NativeRtReflections(refl));
            }
        }
        heading(ui, "Post-processing");
        let mut motion_blur = settings.native_motion_blur;
        if ui.checkbox(&mut motion_blur, "Motion blur").on_hover_text("Camera-velocity screen-space motion blur on the 3D scene.").changed() {
            actions.push(Action::NativeMotionBlur(motion_blur));
        }
        let mut chromatic_aberration = settings.native_chromatic_aberration;
        if ui.checkbox(&mut chromatic_aberration, "Chromatic aberration").on_hover_text("Subtle radial RGB lens fringe toward the screen edges.").changed() {
            actions.push(Action::NativeChromaticAberration(chromatic_aberration));
        }
        let mut film_grain = settings.native_film_grain;
        if ui.checkbox(&mut film_grain, "Film grain").on_hover_text("Subtle animated photographic film grain over the 3D scene.").changed() {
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
                if ui.checkbox(&mut hdr, "HDR").on_hover_text(tip).changed() {
                    actions.push(Action::NativeHdr(hdr));
                }
            });
            if hdr {
                ui.label(RichText::new(view.hdr_mode.label()).weak().small());
            }
        });
        if hdr {
            let mut peak = settings.native_hdr_peak_nits;
            if ui.add(
                egui::Slider::new(&mut peak, 300.0..=2000.0)
                    .step_by(50.0)
                    .suffix(" nits")
                    .text("Peak"),
            )
            .on_hover_text("Display peak luminance target for the HDR highlight roll-off and HDR10 metadata.")
            .changed()
            {
                actions.push(Action::NativeHdrPeak(peak));
            }
            let mut paper = settings.native_hdr_paper_white_nits;
            if ui.add(
                egui::Slider::new(&mut paper, 80.0..=400.0)
                    .step_by(10.0)
                    .suffix(" nits")
                    .text("Paper white"),
            )
            .on_hover_text("SDR reference brightness for normal scene midtones and the bottom screen.")
            .changed()
            {
                actions.push(Action::NativeHdrPaperWhite(paper));
            }
            let mut ui_nits = settings.native_hdr_ui_nits;
            if ui.add(
                egui::Slider::new(&mut ui_nits, 80.0..=400.0)
                    .step_by(10.0)
                    .suffix(" nits")
                    .text("UI brightness"),
            )
            .on_hover_text("Brightness of battle HUD overlays, subtitles, and host menus.")
            .changed()
            {
                actions.push(Action::NativeHdrUi(ui_nits));
            }
            let mut boost = settings.native_hdr_boost;
            if ui.add(
                egui::Slider::new(&mut boost, 0.0..=1.0)
                    .step_by(0.05)
                    .custom_formatter(|v, _| if v <= 0.001 { "Off".into() } else { format!("{:.0}%", v * 100.0) })
                    .text("Highlight boost"),
            )
            .on_hover_text("Gentle hue-preserving expansion for bright authored 3D highlights (sun, sky, glow). 0% keeps only additive/bloom/specular HDR.")
            .changed()
            {
                actions.push(Action::NativeHdrBoost(boost));
            }
        }
    }
}
