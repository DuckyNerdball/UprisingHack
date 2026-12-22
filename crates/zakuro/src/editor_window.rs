//! The layout editor popped out into a window of its own (ADR 0019), so
//! it can sit beside the game window or on another screen. It is a second
//! egui context fed by its own winit window and drawn on the CPU
//! (`soft_raster`) into a softbuffer surface: the GPU presenters keep only
//! the game window. The canvas (outlines, handles, guides) stays over the
//! game; only the panel moves here.

use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::Instant;

use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

use crate::soft_raster::SoftRaster;

/// where the popped-out editor was last, for the next pop-out this run.
#[derive(Clone, Copy, Debug, Default)]
pub struct EditorPlace {
    pub position: Option<PhysicalPosition<i32>>,
    pub size: Option<PhysicalSize<u32>>,
}

pub struct EditorWindow {
    window: Rc<Window>,
    pub ctx: egui::Context,
    state: egui_winit::State,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    raster: SoftRaster,
    /// the window asked to close: the editor docks again.
    pub closing: bool,
    /// whether input, resize, or egui repaint requires CPU rasterization.
    dirty: bool,
    /// when egui asked to draw again by itself: a tooltip's wait, the text
    /// cursor's blink.
    wake: Option<Instant>,
    last_size: PhysicalSize<u32>,
}

impl EditorWindow {
    pub fn open(event_loop: &ActiveEventLoop, place: EditorPlace, main: &egui::Context) -> Result<EditorWindow, String> {
        let mut attributes = Window::default_attributes()
            .with_title("Menu editor")
            .with_inner_size(LogicalSize::new(420.0, 640.0))
            .with_min_inner_size(LogicalSize::new(280.0, 240.0));
        if let Some(size) = place.size { attributes = attributes.with_inner_size(size); }
        if let Some(position) = place.position { attributes = attributes.with_position(position); }
        let window = Rc::new(event_loop.create_window(attributes).map_err(|error| format!("could not open the editor's window, {error}"))?);
        let context = softbuffer::Context::new(window.clone()).map_err(|error| format!("could not draw the editor's window, {error}"))?;
        let surface = softbuffer::Surface::new(&context, window.clone()).map_err(|error| format!("could not draw the editor's window, {error}"))?;
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::gui::fonts(crate::gui::system_fonts()));
        follow(&ctx, main);
        let state = egui_winit::State::new(ctx.clone(), egui::ViewportId::ROOT, window.as_ref(), Some(window.scale_factor() as f32), None, Some(8192));
        Ok(EditorWindow { window, ctx, state, surface, raster: SoftRaster::default(), closing: false, dirty: true, wake: None, last_size: PhysicalSize::new(0, 0) })
    }

    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    /// where it is now, for the next pop-out.
    pub fn place(&self) -> EditorPlace {
        EditorPlace { position: self.window.outer_position().ok(), size: Some(self.window.inner_size()) }
    }

    /// one of its own window's events.
    pub fn event(&mut self, event: &WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.closing = true,
            WindowEvent::RedrawRequested => self.dirty = true,
            _ => {
                let response = self.state.on_window_event(&self.window, event);
                if response.repaint || matches!(event, WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Focused(_)) {
                    self.dirty = true;
                }
            }
        }
    }

    /// runs the panel for a frame and shows it when its UI or the edited layout changed.
    pub fn frame(&mut self, main: &egui::Context, layout_changed: bool, ui: impl FnMut(&mut egui::Ui)) {
        let size = self.window.inner_size();
        let woken = self.wake.is_some_and(|at| Instant::now() >= at);
        if !self.dirty && !woken && !layout_changed && size == self.last_size {
            return;
        }
        follow(&self.ctx, main);
        let input = self.state.take_egui_input(&self.window);
        let mut output = self.ctx.run_ui(input, ui);
        self.state.handle_platform_output(&self.window, std::mem::take(&mut output.platform_output));
        let delay = output.viewport_output.values().map(|viewport| viewport.repaint_delay).min();
        self.dirty = delay.is_some_and(|delay| delay.is_zero());
        // none for "never", a delay too long to add
        self.wake = delay.and_then(|delay| Instant::now().checked_add(delay));
        self.last_size = size;
        self.raster.set_textures(&output.textures_delta);
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            // minimized: the textures are kept for the next frame shown
            self.raster.free(&output.textures_delta);
            output.textures_delta.clear();
            return;
        };
        let primitives = self.ctx.tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point);
        if self.surface.resize(width, height).is_ok() {
            if let Ok(mut buffer) = self.surface.buffer_mut() {
                let fill = self.ctx.global_style().visuals.panel_fill;
                self.raster.draw(&primitives, output.pixels_per_point, [size.width as usize, size.height as usize], [fill.r(), fill.g(), fill.b()], &mut buffer);
                let _ = buffer.present();
            }
        }
        self.raster.free(&output.textures_delta);
        // handled: egui checks a delta isn't dropped unapplied
        output.textures_delta.clear();
    }
}

/// the game window's look: its theme and style.
fn follow(ctx: &egui::Context, main: &egui::Context) {
    ctx.set_theme(main.theme());
    ctx.set_global_style(main.global_style());
}
