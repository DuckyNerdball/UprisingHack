use raw_window_handle::{
    AndroidNdkWindowHandle, DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle,
    WindowHandle,
};
use std::ffi::c_void;
use std::fs::File;
use std::io::Write;
use std::os::fd::FromRawFd;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU8, Ordering};
use zakuro_common::Screen;
use zakuro_core::aim_mouse;
use zakuro_core::FrameOutcome;
use zakuro_gpu::ScreenLayout;
use zakuro_gpu::{backend::vulkan::VulkanPresenter, Overlay, PresentError, Presenter, ScreenImage};

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
    fn ANativeWindow_getWidth(window: *mut c_void) -> i32;
    fn ANativeWindow_getHeight(window: *mut c_void) -> i32;
}

struct Window(NonNull<c_void>);

impl Drop for Window {
    fn drop(&mut self) {
        // Release the reference acquired by fromSurface after dropping the presenter.
        unsafe { ANativeWindow_release(self.0.as_ptr()) }
    }
}

// An ANativeWindow reference may be released on any thread.
unsafe impl Send for Window {}

/// Android takes the window back when the app goes to the background: the
/// game holds still without it, and goes on in the window it gets back.
static DETACH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DETACHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NEW_WINDOW: std::sync::Mutex<Option<Window>> = std::sync::Mutex::new(None);
/// the preview closed: a game held without a window ends
static QUIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_PreviewActivity_quit(_: *mut c_void, _: *mut c_void) {
    QUIT.store(true, Ordering::Release);
}

/// gives the window up, returning once the game no longer draws to it
#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_PreviewActivity_detach(_: *mut c_void, _: *mut c_void) {
    if !RUNNING.load(Ordering::Acquire) {
        return;
    }
    DETACH.store(true, Ordering::Release);
    let start = std::time::Instant::now();
    while RUNNING.load(Ordering::Acquire) && !DETACHED.load(Ordering::Acquire) && start.elapsed().as_secs() < 3 {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// a window again after `detach`; false when no game is running to take it
#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_PreviewActivity_attach(env: *mut c_void, _: *mut c_void, surface: *mut c_void) -> u8 {
    if !RUNNING.load(Ordering::Acquire) {
        return 0;
    }
    // JNI supplies the current thread's environment and a live Surface.
    let window = NonNull::new(unsafe { ANativeWindow_fromSurface(env, surface) }).map(Window);
    *NEW_WINDOW.lock().unwrap_or_else(|e| e.into_inner()) = window;
    DETACH.store(false, Ordering::Release);
    1
}

impl HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::android())
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // The NDK reference stays valid throughout this borrow.
        Ok(unsafe { WindowHandle::borrow_raw(AndroidNdkWindowHandle::new(self.0).into()) })
    }
}

fn panel<'a>(
    system: &mut zakuro_core::System,
    screen: Screen,
    buffer: &'a mut Vec<u8>,
) -> ScreenImage<'a> {
    let gpu = system.gpu_screen(screen);
    if gpu.is_none() {
        *buffer = system.read_screen(screen);
    }
    ScreenImage {
        width: screen.width(),
        height: screen.height(),
        pixels: buffer,
        gpu,
    }
}

#[link(name = "log")]
extern "C" {
    fn __android_log_write(priority: i32, tag: *const i8, text: *const i8) -> i32;
}

fn report(text: String) {
    if let Ok(text) = std::ffi::CString::new(text) {
        // Both strings remain valid for the call.
        unsafe {
            __android_log_write(4, c"ZakuroPreview".as_ptr().cast(), text.as_ptr().cast());
        }
    }
}

// Frame header shared with PreviewActivity. Only external frames carry
// pixels alongside a native presentation.
const STACKED: u8 = 0;
const SINGLE: u8 = 1;
const EXTERNAL: u8 = 2;
const LARGE_TOP: u8 = 3;
const SIDE_BY_SIDE: u8 = 4;
static SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_PreviewActivity_resize(
    _: *mut c_void,
    _: *mut c_void,
    width: i32,
    height: i32,
) {
    if width > 0 && height > 0 {
        SIZE.store(((width as u64) << 32) | height as u64, Ordering::Relaxed);
    }
}
static ROUTE: AtomicU8 = AtomicU8::new(STACKED);

mod controls;

/// whether `debug.uprising.threadlog` is 1, read through getprop
fn thread_log() -> bool {
    std::process::Command::new("/system/bin/getprop")
        .arg("debug.uprising.threadlog")
        .output()
        .is_ok_and(|out| out.stdout.starts_with(b"1"))
}

/// the game held still while the pause menu or Settings is open
static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_PreviewActivity_hold(_: *mut c_void, _: *mut c_void, held: u8) {
    HELD.store(held != 0, Ordering::Relaxed);
}

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_PreviewActivity_route(
    _: *mut c_void,
    _: *mut c_void,
    mode: i32,
) {
    ROUTE.store(mode as u8, Ordering::Relaxed);
}

fn install_layout(system: &mut zakuro_core::System) {
    if !system
        .title
        .as_ref()
        .is_some_and(|t| aim_mouse::ported(t.program_id()))
    {
        return;
    }
    if let Some(lib) = &mut system.recompiled {
        for address in aim_mouse::hook_addresses(system.build) {
            let pc = system.build.game(address);
            if !lib.has_hook(pc) && lib.interpret_at(pc) == 0 {
                report(format!("Missing layout hook {pc:x}, keeping both screens"));
                return;
            }
        }
    }
    // menu_hover on, as on PC: a menu lights the part under the finger, and a press uses that part
    let mut mouse = aim_mouse::AimMouse::new(0.7, false, 0.5, false, false, true);
    mouse.native_unfinished_menus = true;
    super::apply_port_layout(&mut mouse);
    system.aim_mouse = Some(mouse);
}

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_TurnipApp_install(
    _: *mut c_void,
    _: *mut c_void,
    address: i64,
) -> u8 {
    // SAFETY: TurnipApp retains the libadrenotools loader for the whole process.
    match unsafe { zakuro_gpu::install_android_loader(address as usize) } {
        Ok(name) => {
            report(format!("Custom Vulkan loader selected: {name}"));
            1
        }
        Err(e) => {
            report(format!("Using stock Vulkan: {e}"));
            0
        }
    }
}

// Java owns the ROM descriptor for the call and transfers the pipe's write end.
#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_PreviewActivity_render(
    env: *mut c_void,
    _class: *mut c_void,
    rom: i32,
    pipe: i32,
    request_vulkan: u8,
    scale: i32,
    aspect: i32,
    target_hz: f32,
    surface: *mut c_void,
) {
    // SAFETY: ParcelFileDescriptor.detachFd transfers exclusive ownership.
    let mut output = unsafe { File::from_raw_fd(pipe) };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let path = format!("/proc/self/fd/{rom}");
        let resolved_rom = std::fs::read_link(&path).ok();
        let mut config = zakuro_core::Config::default();
        config.data_dir = resolved_rom
            .as_ref()
            .and_then(|p| p.parent().map(|dir| dir.join("Zakuro")));
        config.language = controls::setting(controls::key::LANGUAGE) as u8;
        let imported_code = resolved_rom
            .as_ref()
            .and_then(|p| p.parent().map(|dir| dir.join(super::IMPORTED_LIBRARY)))
            .filter(|p| p.is_file());
        let (expected, library) = if let Some(code_path) = imported_code {
            match super::inspect_library(&code_path) {
                Ok(hash) => (hash, code_path),
                Err(e) => return report(format!("Imported code check failed with status {e}")),
            }
        } else {
            (super::expected_hash().to_owned(), Path::new(super::LIBRARY).to_path_buf())
        };
        let mut system = match super::load_checked(
            Path::new(&path),
            &expected,
            &library,
            config,
        ) {
            Ok((system, _)) => system,
            Err(e) => return report(format!("Load failed with status {e}")),
        };
        // the language the Settings picked, or the dump's own when it has no text in it
        let has: &[u8] = match system.title.as_ref().map(|title| title.program_id()) {
            Some(aim_mouse::PROGRAM_ID | aim_mouse::UNDUB_PROGRAM_ID) => &[1, 2, 5],
            Some(aim_mouse::EUR_PROGRAM_ID) => &[1, 2, 3, 4, 5],
            Some(aim_mouse::JPN_PROGRAM_ID) => &[0],
            _ => &[],
        };
        if !has.is_empty() && !has.contains(&system.config.language) {
            system.config.language = has[0];
        }
        // Keep the surface reference alive until the swapchain has been destroyed.
        let mut window = if request_vulkan != 0 && !surface.is_null() {
            // JNI supplies the current thread's environment and a live Surface.
            NonNull::new(unsafe { ANativeWindow_fromSurface(env, surface) }).map(Window)
        } else {
            None
        };
        let mut presenter = window.as_ref().and_then(|window| {
            let ptr = window.0.as_ptr();
            // The window owns a reference to this ANativeWindow.
            let (w, h) = unsafe { (ANativeWindow_getWidth(ptr), ANativeWindow_getHeight(ptr)) };
            if w <= 0 || h <= 0 {
                return None;
            }
            VulkanPresenter::new(window, (w as u32, h as u32))
                .inspect_err(|e| report(format!("Vulkan surface unavailable: {e}")))
                .ok()
        });
        if let Some(display) = presenter.as_ref() {
            report(format!("Presenter: {}", display.android_device_info()));
        }
        let renderer = if request_vulkan != 0 {
            let id = system.title.as_ref().map(|title| title.program_id());
            let shared = presenter.as_ref().and_then(VulkanPresenter::shared_device);
            match system
                .gpu
                .enable_hardware_renderer(scale.clamp(1, 3) as u32, shared, id)
            {
                Ok(name) => format!("Vulkan · {name}"),
                Err(error) => {
                    report(format!("Vulkan unavailable: {error}"));
                    format!("Software 3D · {error}")
                }
            }
        } else {
            "Software 3D · Vulkan disabled in settings".to_owned()
        };
        report(format!("3D backend: {renderer}"));
        let cpu = if system.recompiled.is_some() {
            "Precompiled code"
        } else {
            "Interpreter"
        };
        let display = if presenter.is_some() {
            "Vulkan display"
        } else {
            "Android canvas"
        };
        let renderer = format!("{renderer}\n{display} · {cpu}");
        report(renderer.clone());
        if output.write_all(&[presenter.is_some() as u8]).is_err()
            || output
                .write_all(&(renderer.len() as u32).to_be_bytes())
                .is_err()
            || output.write_all(renderer.as_bytes()).is_err()
        {
            return;
        }
        let start = std::time::Instant::now();
        let rate = zakuro_core::AUDIO_SAMPLE_RATE.round() as u32;
        if output.write_all(&rate.to_be_bytes()).is_err() {
            return;
        }
        let mut packet = Vec::with_capacity(4096);
        let mut frame = 0;
        let mut previous = None;
        let mut previous_size = 0;
        let mut sample = start;
        let mut count = 0u32;
        let mut core_ms = 0.0;
        let mut output_ms = 0.0;
        let mut last_total = 0u64;
        let mut last_native = 0u64;
        let mut shown = 0;
        let mut rebuilds = 0;
        let mut stats = String::new();
        install_layout(&mut system);
        if target_hz > 0.0 && system.aim_mouse.is_some() {
            system.set_variable_step(true);
        }
        let variable = system.variable_step();
        let hz = if variable {
            system.cpu.overclock = 2;
            system.set_interpolation(false);
            target_hz.clamp(30., 240.) as f64
        } else {
            60.
        };
        let interval = std::time::Duration::from_secs_f64(1. / hz);
        let mut last_tick = None;
        let mut deadline = std::time::Instant::now();
        report(format!("Variable step {variable}, target {hz:.1} Hz"));
        DETACH.store(false, Ordering::Release);
        DETACHED.store(false, Ordering::Release);
        QUIT.store(false, Ordering::Release);
        RUNNING.store(true, Ordering::Release);
        struct Running;
        impl Drop for Running {
            fn drop(&mut self) {
                RUNNING.store(false, Ordering::Release);
            }
        }
        let _running = Running;
        loop {
            if QUIT.load(Ordering::Acquire) {
                return report("Preview closed".to_owned());
            }
            if DETACH.load(Ordering::Acquire) && !DETACHED.load(Ordering::Acquire) {
                if let Some(display) = &mut presenter {
                    display.detach();
                }
                window = None;
                DETACHED.store(true, Ordering::Release);
                report("Window given up, game held".to_owned());
            }
            if DETACHED.load(Ordering::Acquire) {
                let next = NEW_WINDOW.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(next) = next.filter(|_| !DETACH.load(Ordering::Acquire)) {
                    let size = unsafe { (ANativeWindow_getWidth(next.0.as_ptr()), ANativeWindow_getHeight(next.0.as_ptr())) };
                    if let Some(display) = &mut presenter {
                        if let Err(e) = display.attach(&next, (size.0.max(1) as u32, size.1.max(1) as u32)) {
                            return report(format!("Vulkan surface not restored: {e}"));
                        }
                    }
                    window = Some(next);
                    // the layout and size sent again to the new swapchain
                    previous = None;
                    previous_size = 0;
                    DETACHED.store(false, Ordering::Release);
                    report("Window back, game resumed".to_owned());
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    last_tick = None;
                    deadline = std::time::Instant::now();
                    continue;
                }
            }
            if HELD.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(20));
                // no catching up on the time held
                last_tick = None;
                deadline = std::time::Instant::now();
                continue;
            }
            let tick = std::time::Instant::now();
            if variable {
                let dt = tick
                    .saturating_duration_since(last_tick.unwrap_or(tick - interval))
                    .as_secs_f64()
                    .clamp(1. / 480., 0.2);
                system.set_next_frame_cycles(
                    (dt * zakuro_core::kernel::thread::CPU_CLOCK_HZ as f64) as u64,
                );
                last_tick = Some(tick);
            }
            let seconds = tick.duration_since(sample).as_secs_f64();
            stats.clear();
            if seconds >= 1.0 && count > 0 {
                let total = system.interpreted_instructions + system.recompiled_instructions;
                let fallback = system.recompiled.as_ref().map_or(0, |lib| lib.fallbacks());
                let native = system.recompiled_instructions.saturating_sub(fallback);
                let percent = 100.0 * native.saturating_sub(last_native) as f64
                    / total.saturating_sub(last_total).max(1) as f64;
                let n = count as f64;
                stats = format!(
                    "{:.1} FPS · {:.1}% native\nCore {:.1} ms · Output {:.1} ms · Rebuilds {}",
                    shown as f64 / seconds,
                    percent,
                    core_ms / n,
                    output_ms / n,
                    rebuilds
                );
                report(stats.clone());
                last_total = total;
                last_native = native;
                sample = tick;
                count = 0;
                shown = 0;
                rebuilds = 0;
                core_ms = 0.0;
                output_ms = 0.0;
            }
            let size = SIZE.load(Ordering::Relaxed);
            let (width, height) = ((size >> 32) as u32, size as u32);
            if size != previous_size && size != 0 {
                previous_size = size;
                report(format!("Phone surface {width}x{height}"));
                if let Some(display) = &mut presenter {
                    display.resize(width, height);
                }
            }
            let mut mode = ROUTE.load(Ordering::Relaxed);
            if mode == SINGLE {
                if system.aim_mouse.is_none() {
                    mode = STACKED;
                } else if aim_mouse::scripted_layout_fallback(&mut system) {
                    mode = LARGE_TOP;
                }
            }
            if mode == STACKED && width > height {
                mode = SIDE_BY_SIDE;
            }
            let across = 240. * width as f32 / height.max(1) as f32;
            let top_width = match aspect {
                1 => 240. * 16. / 9.,
                2 => 560.,
                3 => match mode {
                    STACKED => across * 2.,
                    SIDE_BY_SIDE => across - 320.,
                    LARGE_TOP => across - 160.,
                    EXTERNAL => 400.,
                    _ => across,
                }
                .clamp(400., 240. * 32. / 9.),
                _ => 400.,
            };
            if previous != Some((mode, top_width)) {
                previous = Some((mode, top_width));
                let single = mode == SINGLE;
                if let Some(m) = &mut system.aim_mouse {
                    m.widen = top_width / 400.;
                    m.narration_on_top = single;
                    m.mirror_bottom = single;
                    m.pause_on_top = single;
                    m.cauldron_on_top = single;
                    m.menus_on_top = single;
                }
                let layout = match mode {
                    SINGLE => ScreenLayout::TopOnly,
                    EXTERNAL => ScreenLayout::BottomOnly,
                    LARGE_TOP => ScreenLayout::LargeTop,
                    SIDE_BY_SIDE => ScreenLayout::SideBySide,
                    _ => ScreenLayout::Stacked,
                };
                report(format!("Phone layout {layout:?}, top {top_width:.1}x240"));
                if let Some(display) = &mut presenter {
                    display.set_top_size(top_width.into());
                    display.set_layout(layout);
                }
            }
            // adb shell setprop debug.uprising.threadlog 1: what each game thread waits on, every 4 seconds
            if frame % 480 == 0 && thread_log() {
                for thread in &system.kernel.threads {
                    let wait = if thread.status.is_blocked() { system.kernel.describe_wait(thread.id) } else { String::new() };
                    report(format!(
                        "Thread {} {:?} prio {} pc {:08X} lr {:08X} {wait}",
                        thread.name, thread.status, thread.priority, thread.context.regs[15], thread.context.regs[14]
                    ));
                }
            }
            if frame % 120 == 0 {
                let fallback = system.recompiled.as_ref().map_or(0, |lib| lib.fallbacks());
                report(format!(
                    "Frame {frame}, native {}, interpreted {}",
                    system.recompiled_instructions.saturating_sub(fallback),
                    system.interpreted_instructions + fallback
                ));
            }
            controls::apply(&mut system, mode, top_width);
            if !matches!(system.run_frame(), FrameOutcome::Completed) {
                return report(format!(
                    "Stopped at frame {frame}, PC {:08x}, broke {}",
                    system.cpu.regs[15], system.broke
                ));
            }
            let output_start = std::time::Instant::now();
            core_ms += output_start.duration_since(tick).as_secs_f64() * 1000.;
            // DataInputStream reads the header big-endian. AudioTrack uses
            // native little-endian stereo PCM on both Android ABIs.
            let audio = system.take_audio();
            packet.clear();
            packet.push(mode);
            packet.extend_from_slice(&top_width.to_be_bytes());
            packet.extend_from_slice(&(stats.len() as u32).to_be_bytes());
            packet.extend_from_slice(stats.as_bytes());
            packet.extend_from_slice(&(audio.len() as u32).to_be_bytes());
            for [left, right] in audio {
                packet.extend_from_slice(&left.to_le_bytes());
                packet.extend_from_slice(&right.to_le_bytes());
            }
            if output.write_all(&packet).is_err() {
                return;
            }
            if presenter.is_none() || mode == EXTERNAL {
                for screen in [Screen::Top, Screen::Bottom] {
                    if screen == Screen::Bottom && (presenter.is_some() || mode == SINGLE) {
                        break;
                    }
                    let mut pixels = system.read_screen(screen);
                    for pixel in pixels.chunks_exact_mut(4) {
                        pixel[3] = 255;
                    }
                    if output.write_all(&pixels).is_err() {
                        return;
                    }
                }
            }
            if let Some(display) = &mut presenter {
                let (mut a, mut b) = (Vec::new(), Vec::new());
                let empty = || ScreenImage {
                    width: 0,
                    height: 0,
                    pixels: &[],
                    gpu: None,
                };
                // Avoid synchronizing or reading back a hidden framebuffer.
                let top = if mode == EXTERNAL {
                    empty()
                } else {
                    panel(&mut system, Screen::Top, &mut a)
                };
                let bottom = if mode == SINGLE {
                    empty()
                } else {
                    panel(&mut system, Screen::Bottom, &mut b)
                };
                if frame % 120 == 0 {
                    report(format!(
                        "Direct GPU images: top={}, bottom={}",
                        top.gpu.is_some(),
                        bottom.gpu.is_some()
                    ));
                }
                match display.present(top, bottom, empty(), &Overlay::default()) {
                    Ok(()) => shown += 1,
                    Err(PresentError::OutOfDate) => rebuilds += 1,
                    Err(e) => return report(format!("Vulkan display stopped: {e}")),
                }
            } else {
                shown += 1;
            }
            output_ms += output_start.elapsed().as_secs_f64() * 1000.;
            count += 1;
            frame += 1;
            deadline += interval;
            let now = std::time::Instant::now();
            if now > deadline + interval {
                deadline = now;
            }
            std::thread::sleep(deadline.saturating_duration_since(now));
        }
    }));
    if let Err(error) = result {
        if let Some(text) = error.downcast_ref::<String>() {
            report(text.clone());
        } else {
            report(format!("Preview panic: {:?}", error.downcast_ref::<&str>()));
        }
    }
}
