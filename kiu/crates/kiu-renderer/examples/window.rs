//! Shows an original scene in a window, drawn straight to it. Needs no game data.
//!
//! Drag to look around. V turns vsync on and off, and Escape closes the window.
//! docs/reconstruction/r5-window.md has the results.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kiu_engine::identity::Eye;
use kiu_engine::scene::{InspectionCamera, ResourceStore};
use kiu_renderer::{Place, ProjectionMode, UnlitRenderer, WindowOptions};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

#[allow(dead_code)]
#[path = "bench_frame/scene.rs"]
mod scene;

use scene::{Failure, Stage, SKY};

/// the top screen's
const SHAPE: [u32; 2] = [400, 240];

struct Options {
    /// closes by itself after this many
    frames: Option<usize>,
    vsync: bool,
    check: bool,
    /// goes through sizes by itself
    resize: bool,
}

struct Shown {
    window: Arc<Window>,
    renderer: UnlitRenderer,
}

struct App {
    options: Options,
    store: ResourceStore,
    shown: Option<Shown>,
    begun: Instant,
    /// yaw and pitch
    look: [f32; 2],
    drag: Option<[f64; 2]>,
    pointer: [f64; 2],
    frames: usize,
    hidden: usize,
    checked: usize,
    sizes: Vec<[u32; 2]>,
    calls: Vec<f64>,
    gaps: Vec<f64>,
    last: Option<Instant>,
    failure: Option<Failure>,
}

fn percentile(times: &[f64], share: f64) -> f64 {
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (share * sorted.len() as f64).ceil() as usize;
    sorted.get(rank.max(1) - 1).copied().unwrap_or(f64::NAN)
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

impl App {
    fn open(&self, window: Arc<Window>) -> Result<Shown, Failure> {
        let size: [u32; 2] = window.inner_size().into();
        let place = Place::fit(SHAPE, size);
        let options = WindowOptions {
            size,
            vsync: self.options.vsync,
            check: self.options.check,
        };
        let (width, height) = (place.width.max(1), place.height.max(1));
        let renderer = UnlitRenderer::for_window(window.clone(), width, height, options)?;
        println!("{} at {}x{}", renderer.device_name(), size[0], size[1]);
        Ok(Shown { window, renderer })
    }

    fn draw(&mut self) -> Result<(), Failure> {
        let Some(Shown { window, renderer }) = &mut self.shown else {
            return Ok(());
        };
        let size: [u32; 2] = window.inner_size().into();
        let place = Place::fit(SHAPE, size);
        renderer.resize_window(size[0], size[1]);
        if place.width > 0 && place.height > 0 {
            // as sharp as the window is
            renderer.resize(place.width, place.height)?;
        }
        let (width, height) = renderer.dimensions();
        let snapshot = scene::snapshot(&self.store, Stage::Overlay, [width, height]);
        let snapshot = snapshot.map_err(|e| format!("{e:?}"))?;
        // checked pictures must not depend on the time
        let sway = if self.options.check {
            0.0
        } else {
            (self.begun.elapsed().as_secs_f32() * 0.5).sin() * 0.3
        };
        let still = scene::camera(width, height);
        let camera = InspectionCamera {
            yaw: still.yaw + self.look[0] + sway,
            pitch: still.pitch + self.look[1],
            ..still
        };
        let begun = Instant::now();
        let mode = ProjectionMode::VulkanStandard;
        let (store, eye) = (&mut self.store, Eye::Left);
        let frame = renderer.present_eye(store, &snapshot, eye, SKY, mode, Some(&camera), place)?;
        let now = Instant::now();
        if !frame.shown {
            self.hidden += 1;
            // the system wakes us up when there is something to draw
            std::thread::sleep(Duration::from_millis(5));
            return Ok(());
        }
        self.calls.push(ms(now - begun));
        if let Some(last) = self.last.replace(now) {
            self.gaps.push(ms(now - last));
        }
        self.frames += 1;
        let size = renderer.window_size().unwrap_or_default();
        if self.sizes.last() != Some(&size) {
            self.sizes.push(size);
        }
        if let Some(picture) = frame.picture {
            let still = Some(&camera);
            let drawn = renderer.render_eye(store, &snapshot, eye, SKY, still)?;
            let mut differ = 0;
            for (i, pixel) in picture.rgba8.as_chunks::<4>().0.iter().enumerate() {
                let x = (i as u32 % picture.width) as i32 - place.left;
                let y = (i as u32 / picture.width) as i32 - place.top;
                let inside = x >= 0 && y >= 0 && x < width as i32 && y < height as i32;
                let want = if inside {
                    drawn.pixel(x as u32, y as u32)
                } else {
                    [0; 4]
                };
                differ += usize::from(pixel[..3] != want[..3]);
            }
            if differ > 0 {
                return Err(format!("{differ} pixels of the window are wrong").into());
            }
            self.checked += 1;
        }
        Ok(())
    }

    fn report(&mut self) {
        let mode = if self.options.vsync {
            "with"
        } else {
            "without"
        };
        for (name, times) in [("present_eye", &self.calls), ("between frames", &self.gaps)] {
            println!(
                "{name} {mode} vsync: p50 {:.3}, p95 {:.3} ms of {} frames",
                percentile(times, 0.5),
                percentile(times, 0.95),
                times.len()
            );
        }
        self.calls.clear();
        self.gaps.clear();
        self.last = None;
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.shown.is_some() {
            return;
        }
        let looks = Window::default_attributes()
            .with_title("kiu-renderer")
            .with_inner_size(LogicalSize::new(1280, 720));
        let opened = events.create_window(looks).map_err(Failure::from);
        match opened.and_then(|window| self.open(Arc::new(window))) {
            Ok(shown) => self.shown = Some(shown),
            Err(failure) => {
                self.failure = Some(failure);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::RedrawRequested => {
                if let Err(failure) = self.draw() {
                    self.failure = Some(failure);
                    events.exit();
                }
                if self.options.frames.is_some_and(|most| self.frames >= most) {
                    events.exit();
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => self.drag = (state == ElementState::Pressed).then_some(self.pointer),
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = position.into();
                if let Some(from) = self.drag {
                    self.look[0] += (from[0] - self.pointer[0]) as f32 * 0.003;
                    let pitch = self.look[1] + (from[1] - self.pointer[1]) as f32 * 0.003;
                    self.look[1] = pitch.clamp(-1.2, 1.2);
                    self.drag = Some(self.pointer);
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                match event.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) => events.exit(),
                    Key::Character("v") => {
                        self.report();
                        self.options.vsync = !self.options.vsync;
                        let window = self.shown.take().map(|shown| shown.window);
                        // the old surface is gone before the window gets a new one
                        match window.map(|window| self.open(window)).transpose() {
                            Ok(shown) => {
                                self.store = scene::store();
                                self.shown = shown;
                            }
                            Err(failure) => {
                                self.failure = Some(failure);
                                events.exit();
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// The surface must go before the connection to the system does.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.shown = None;
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(shown) = &self.shown {
            if self.options.resize && self.frames % 20 == 10 {
                let step = (self.frames / 20 % 4) as u32;
                let size = PhysicalSize::new(500 + step * 210, 640 - step * 90);
                let _ = shown.window.request_inner_size(size);
            }
            shown.window.request_redraw();
        }
    }
}

fn main() -> Result<(), Failure> {
    let mut options = Options {
        frames: None,
        vsync: true,
        check: false,
        resize: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        match name.as_str() {
            "--frames" => options.frames = Some(args.next().ok_or("how many frames?")?.parse()?),
            "--no-vsync" => options.vsync = false,
            "--check" => options.check = true,
            "--resize" => options.resize = true,
            _ => return Err(format!("unknown option {name}").into()),
        }
    }
    let events = EventLoop::new()?;
    events.set_control_flow(ControlFlow::Poll);
    let mut app = App {
        options,
        store: scene::store(),
        shown: None,
        begun: Instant::now(),
        look: [0.0; 2],
        drag: None,
        pointer: [0.0; 2],
        frames: 0,
        hidden: 0,
        checked: 0,
        sizes: Vec::new(),
        calls: Vec::new(),
        gaps: Vec::new(),
        last: None,
        failure: None,
    };
    events.run_app(&mut app)?;
    if let Some(failure) = app.failure {
        return Err(failure);
    }
    app.report();
    println!(
        "{} frames, {} checked, {} not shown, window sizes {:?}",
        app.frames, app.checked, app.hidden, app.sizes
    );
    Ok(())
}
