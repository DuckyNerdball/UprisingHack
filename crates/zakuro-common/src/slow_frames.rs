//! Says what a slow frame did. Off, a span costs one relaxed load.
//!
//! `KIU_SLOW_FRAMES=<ms>` turns it on: each frame that takes longer goes to `KIU_SLOW_FRAMES_FILE`
//! (`slow-frames.jsonl` in the working directory without it) as one line of JSON, with the time each kind of work
//! took, its longest operations and the frames before it. A frame that doesn't end is written while it is stuck.
//! At 0 every frame is written, for following time through ordinary ones.
//! docs/slow-frames.md explains the fields.
//!
//! Spans nest on the thread that called `start` and other threads' are ignored. A span's own time leaves out the
//! spans inside it, so a frame's kinds add up to the frame.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::{Duration, Instant};

/// What the host was doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    /// anything in the frame outside the spans below: the scheduler, the frontend
    Other,
    /// recompiled code, at its entry; the detail is where it stopped
    Compiled,
    /// an instruction the interpreter ran, at its address
    Interpreted,
    /// one of the port's hooks, at its address
    Hook,
    /// a system call, its number
    Syscall,
    /// a request to a service, its command header; the detail starts the service's name
    Service,
    /// a read or write of a host file: bytes
    File,
    /// the DSP and the devices polled with it
    Audio,
    /// the console's end of frame
    FrameEnd,
    /// a GPU command list: physical address, bytes
    GpuCommands,
    /// making a pipeline on the game's thread: 0 compiled, 1 looked up in the cache; the detail is how many there were
    Pipeline,
    /// a copy, fill or transfer the game asked the GPU for: its number, bytes
    GpuTransfer,
    /// waiting for the host GPU: 0 for the renderer's work, 1 for the presenter's, 2 to hand it work, 3 for the
    /// native renderer's last picture
    GpuWait,
    /// the native renderer's probe, its `watch::Part`
    Probe,
    /// making and submitting a picture: the screen, or `UPLOAD` or `PIPELINES` inside one
    Render,
    /// handing the pictures to the display
    Present,
    /// waiting for the display: 0 to get an image, 1 to queue it, 2 for the picture before it to be shown
    DisplayWait,
    /// waiting for the frame's time on purpose
    Sleep,
}

/// `Kind::Render`: new meshes and textures on their way to the GPU; the detail is how many
pub const UPLOAD: u32 = 0x10;
/// `Kind::Render`: finding and making the picture's pipelines; the detail is how many were made
pub const PIPELINES: u32 = 0x11;

pub const KINDS: usize = Kind::Sleep as usize + 1;
const NAMES: [&str; KINDS] = [
    "other", "compiled", "interpreted", "hook", "syscall", "service", "file", "audio", "frame_end", "gpu_commands", "pipeline", "gpu_transfer", "gpu_wait",
    "probe", "render", "present", "display_wait", "sleep",
];

/// an operation this long is listed by itself
const LONG: Duration = Duration::from_micros(200);
/// the longest operations kept of a frame
const MOST_LONG: usize = 24;
/// frames kept from before a slow one
const HISTORY: usize = 120;
/// of those, the ones written with their kinds
const DETAILED: usize = 8;
/// a frame running this long is written before it ends
const STUCK: Duration = Duration::from_secs(1);
/// reports in a row, after which one a second is written and the rest are counted
const BURST: u32 = 30;

static ON: AtomicBool = AtomicBool::new(false);
/// what runs now, for the writer to read while a frame is stuck: kind and address, detail, when the frame began in
/// ms since the recorder started (0 for none)
static NOW: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

#[derive(Clone, Copy)]
struct Open {
    kind: Kind,
    at: u32,
    detail: u32,
    since: Instant,
    /// time spent in spans inside this one
    inside: Duration,
}

#[derive(Clone, Copy, Default)]
struct Spent {
    time: Duration,
    calls: u32,
}

struct Long {
    kind: Kind,
    at: u32,
    detail: u32,
    own: Duration,
    /// after the frame began
    began: Duration,
}

struct Past {
    number: u64,
    length: Duration,
    spent: [Spent; KINDS],
}

struct Recorder {
    limit: Duration,
    epoch: Instant,
    open: Vec<Open>,
    spent: [Spent; KINDS],
    long: Vec<Long>,
    past: VecDeque<Past>,
    burst: u32,
    last_report: Option<Instant>,
    unreported: u64,
    reports: SyncSender<String>,
}

thread_local! {
    static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
}

/// Whether spans are kept.
#[inline]
pub fn on() -> bool {
    ON.load(Relaxed)
}

/// Turns the recorder on for this thread if the environment asks for it.
pub fn start_from_env() {
    let Some(limit) = std::env::var("KIU_SLOW_FRAMES").ok().and_then(|limit| limit.parse::<f64>().ok()).filter(|limit| *limit >= 0.0) else { return };
    let path = std::env::var_os("KIU_SLOW_FRAMES_FILE").map_or_else(|| "slow-frames.jsonl".into(), std::path::PathBuf::from);
    match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(file) => {
            log::info!("frames over {limit} ms go to {}", path.display());
            start(Duration::from_secs_f64(limit / 1000.0), Box::new(file));
        }
        Err(error) => log::error!("slow frames can't be kept in {}: {error}", path.display()),
    }
}

/// Turns the recorder on for this thread.
pub fn start(limit: Duration, to: Box<dyn std::io::Write + Send>) {
    let epoch = Instant::now();
    // the game never waits for the writer: a full queue drops the report and counts it
    let (reports, written) = sync_channel(64);
    std::thread::Builder::new().name("slow frames".into()).spawn(move || write(&written, to, epoch)).expect("start the slow frame writer");
    RECORDER.with(|recorder| {
        *recorder.borrow_mut() = Some(Recorder {
            limit,
            epoch,
            open: Vec::with_capacity(16),
            spent: [Spent::default(); KINDS],
            long: Vec::with_capacity(MOST_LONG + 1),
            past: VecDeque::with_capacity(HISTORY),
            burst: 0,
            last_report: None,
            unreported: 0,
            reports,
        });
    });
    ON.store(true, Relaxed);
}

/// Counts time as `kind` until the span is dropped.
#[inline]
#[must_use]
pub fn span(kind: Kind, at: u32, detail: u32) -> Span {
    if on() { open(kind, at, detail) } else { Span { depth: 0 } }
}

/// An open span. Depth 0 is none.
pub struct Span {
    depth: usize,
}

impl Span {
    /// What is only known once the work is done.
    #[inline]
    pub fn detail(&self, detail: u32) {
        if self.depth != 0 {
            RECORDER.with_borrow_mut(|recorder| {
                if let Some(open) = recorder.as_mut().and_then(|recorder| recorder.open.get_mut(self.depth - 1)) {
                    open.detail = detail;
                }
            });
        }
    }
}

impl Drop for Span {
    #[inline]
    fn drop(&mut self) {
        if self.depth != 0 {
            close(self.depth);
        }
    }
}

/// Counts time that work inside the open span measured by itself, and that just ended, as `kind`.
#[inline]
pub fn credit(kind: Kind, at: u32, detail: u32, time: Duration) {
    if on() && time != Duration::ZERO {
        credit_open(kind, at, detail, time);
    }
}

#[cold]
fn credit_open(kind: Kind, at: u32, detail: u32, time: Duration) {
    RECORDER.with_borrow_mut(|recorder| {
        let Some(recorder) = recorder.as_mut().filter(|recorder| !recorder.open.is_empty()) else { return };
        let now = Instant::now();
        // never more than the span around it has left
        let left = recorder.open.last().map_or(Duration::ZERO, |open| (now - open.since).saturating_sub(open.inside));
        let time = time.min(left);
        recorder.open.push(Open { kind, at, detail, since: now - time, inside: Duration::ZERO });
        recorder.close(now);
    });
}

fn publish(open: Option<&Open>) {
    if let Some(open) = open {
        NOW[0].store((open.kind as u64) << 32 | u64::from(open.at), Relaxed);
        NOW[1].store(u64::from(open.detail), Relaxed);
    }
}

#[cold]
fn open(kind: Kind, at: u32, detail: u32) -> Span {
    RECORDER.with_borrow_mut(|recorder| {
        // outside a frame nothing is open, and spans stay out of the count
        let Some(recorder) = recorder.as_mut().filter(|recorder| !recorder.open.is_empty()) else { return Span { depth: 0 } };
        recorder.open.push(Open { kind, at, detail, since: Instant::now(), inside: Duration::ZERO });
        publish(recorder.open.last());
        Span { depth: recorder.open.len() }
    })
}

#[cold]
fn close(depth: usize) {
    RECORDER.with_borrow_mut(|recorder| {
        let Some(recorder) = recorder else { return };
        // a frame that ended inside the span closed it already
        if recorder.open.len() == depth {
            recorder.close(Instant::now());
        }
    });
}

impl Recorder {
    fn close(&mut self, now: Instant) {
        let Some(open) = self.open.pop() else { return };
        let length = now - open.since;
        let own = length.saturating_sub(open.inside);
        if let Some(outer) = self.open.last_mut() {
            outer.inside += length;
        }
        let spent = &mut self.spent[open.kind as usize];
        spent.time += own;
        spent.calls += 1;
        if own >= LONG && !matches!(open.kind, Kind::Other | Kind::Sleep) {
            let frame = self.open.first().map_or(open.since, |frame| frame.since);
            self.long.push(Long { kind: open.kind, at: open.at, detail: open.detail, own, began: open.since - frame });
            if self.long.len() > MOST_LONG {
                let shortest = (0..self.long.len()).min_by_key(|&i| self.long[i].own).unwrap_or(0);
                self.long.remove(shortest);
            }
        }
        publish(self.open.last());
    }

    fn report(&self, number: u64, length: Duration, work: Duration, context: &str) -> String {
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        let mut out = String::with_capacity(4096);
        let _ = write!(
            out,
            "{{\"event\":\"slow\",\"at_s\":{:.3},\"frame\":{number},\"work_ms\":{:.3},\"length_ms\":{:.3},\"unreported\":{},\"kinds\":",
            self.epoch.elapsed().as_secs_f64(),
            ms(work),
            ms(length),
            self.unreported
        );
        kinds(&mut out, &self.spent);
        out.push_str(",\"longest\":[");
        let mut long: Vec<&Long> = self.long.iter().collect();
        long.sort_by_key(|long| std::cmp::Reverse(long.own));
        for (i, long) in long.into_iter().enumerate() {
            let comma = if i == 0 { "" } else { "," };
            let _ = write!(
                out,
                "{comma}{{\"kind\":\"{}\",\"at\":\"0x{:08X}\",\"detail\":\"0x{:08X}\",\"ms\":{:.3},\"began_ms\":{:.3}}}",
                NAMES[long.kind as usize],
                long.at,
                long.detail,
                ms(long.own),
                ms(long.began)
            );
        }
        out.push_str("],\"before_ms\":[");
        for (i, past) in self.past.iter().enumerate() {
            let _ = write!(out, "{}{:.2}", if i == 0 { "" } else { "," }, ms(past.length));
        }
        out.push_str("],\"before\":[");
        for (i, past) in self.past.iter().rev().take(DETAILED).enumerate() {
            let _ = write!(out, "{}{{\"frame\":{},\"length_ms\":{:.3},\"kinds\":", if i == 0 { "" } else { "," }, past.number, ms(past.length));
            kinds(&mut out, &past.spent);
            out.push('}');
        }
        let _ = write!(out, "],\"context\":{}}}", if context.is_empty() { "null" } else { context });
        out
    }
}

fn kinds(out: &mut String, spent: &[Spent; KINDS]) {
    out.push('{');
    let mut comma = "";
    for (name, spent) in NAMES.iter().zip(spent).filter(|(_, spent)| spent.calls != 0) {
        let _ = write!(out, "{comma}\"{name}\":{{\"ms\":{:.3},\"calls\":{}}}", spent.time.as_secs_f64() * 1000.0, spent.calls);
        comma = ",";
    }
    out.push('}');
}

/// A frame begins. One left open is dropped.
pub fn begin_frame() {
    if !on() {
        return;
    }
    RECORDER.with_borrow_mut(|recorder| {
        let Some(recorder) = recorder else { return };
        recorder.open.clear();
        recorder.long.clear();
        recorder.spent = [Spent::default(); KINDS];
        recorder.open.push(Open { kind: Kind::Other, at: 0, detail: 0, since: Instant::now(), inside: Duration::ZERO });
        publish(recorder.open.last());
        NOW[2].store((recorder.epoch.elapsed().as_millis() as u64).max(1), Relaxed);
    });
}

/// The frame begun last ends. `context` gives a JSON value about the game, and is only asked about a slow frame.
/// True if the frame was slow, which its sleeps don't count toward.
pub fn end_frame(number: u64, context: impl FnOnce() -> String) -> bool {
    if !on() {
        return false;
    }
    NOW[2].store(0, Relaxed);
    let slow = RECORDER.with_borrow_mut(|recorder| {
        let recorder = recorder.as_mut()?;
        let since = recorder.open.first()?.since;
        let now = Instant::now();
        while !recorder.open.is_empty() {
            recorder.close(now);
        }
        let length = now - since;
        let work = length.saturating_sub(recorder.spent[Kind::Sleep as usize].time);
        Some((length, work, work > recorder.limit))
    });
    let Some((length, work, slow)) = slow else { return false };
    // the context may read the game's memory, so the recorder isn't borrowed meanwhile
    let context = if slow { context() } else { String::new() };
    RECORDER.with_borrow_mut(|recorder| {
        let Some(recorder) = recorder else { return };
        if slow {
            let rested = recorder.last_report.is_none_or(|last| last.elapsed() >= Duration::from_secs(1));
            if rested {
                recorder.burst = recorder.burst.saturating_sub(1);
            }
            let every = recorder.limit.is_zero();
            if recorder.burst < BURST || rested || every {
                let report = recorder.report(number, length, work, &context);
                recorder.burst += 1;
                recorder.last_report = Some(Instant::now());
                let sent = if every { recorder.reports.send(report).is_ok() } else { recorder.reports.try_send(report).is_ok() };
                recorder.unreported = if sent { 0 } else { recorder.unreported + 1 };
            } else {
                recorder.unreported += 1;
            }
        }
        if recorder.past.len() == HISTORY {
            recorder.past.pop_front();
        }
        recorder.past.push_back(Past { number, length, spent: recorder.spent });
    });
    slow
}

/// The time the last frame that ended spent as `kind`.
pub fn last(kind: Kind) -> Duration {
    RECORDER.with_borrow(|recorder| recorder.as_ref().and_then(|recorder| recorder.past.back()).map_or(Duration::ZERO, |past| past.spent[kind as usize].time))
}

/// Forgets the frame begun last, for one that was a pause.
pub fn drop_frame() {
    if on() {
        NOW[2].store(0, Relaxed);
        RECORDER.with_borrow_mut(|recorder| {
            if let Some(recorder) = recorder {
                recorder.open.clear();
            }
        });
    }
}

/// writes the reports, and a frame that is stuck, once a second while it is
fn write(reports: &Receiver<String>, mut to: Box<dyn std::io::Write + Send>, epoch: Instant) {
    let mut told = (0, 0);
    loop {
        match reports.recv_timeout(Duration::from_millis(100)) {
            Ok(report) => {
                let _ = writeln!(to, "{report}").and_then(|()| to.flush());
            }
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                let began = NOW[2].load(Relaxed);
                let now = epoch.elapsed().as_millis() as u64;
                let seconds = now.saturating_sub(began) / STUCK.as_millis() as u64;
                if began == 0 || seconds == 0 || told == (began, seconds) {
                    continue;
                }
                told = (began, seconds);
                let (what, detail) = (NOW[0].load(Relaxed), NOW[1].load(Relaxed));
                let kind = NAMES.get((what >> 32) as usize).copied().unwrap_or("other");
                let _ = writeln!(
                    to,
                    "{{\"event\":\"stuck\",\"at_s\":{:.3},\"for_ms\":{},\"kind\":\"{kind}\",\"at\":\"0x{:08X}\",\"detail\":\"0x{detail:08X}\"}}",
                    now as f64 / 1000.0,
                    now - began,
                    what as u32
                )
                .and_then(|()| to.flush());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Shared {
        /// the lines written, once there are `count`
        fn lines(&self, count: usize) -> Vec<String> {
            let began = Instant::now();
            loop {
                let text = String::from_utf8(self.0.lock().unwrap().clone()).unwrap();
                let lines: Vec<String> = text.lines().map(str::to_owned).collect();
                if lines.len() >= count || began.elapsed() > Duration::from_secs(5) {
                    return lines;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    // one test, as the switch is the whole process's
    #[test]
    fn a_slow_frame_is_written_with_what_it_did() {
        // off, nothing is kept
        begin_frame();
        drop(span(Kind::File, 1, 2));
        assert!(!end_frame(0, || unreachable!()));

        let out = Shared::default();
        start(Duration::from_millis(20), Box::new(out.clone()));
        // time credited to a kind leaves the span around it, and is never more than that had
        begin_frame();
        {
            let _picture = span(Kind::Render, 0, 0);
            std::thread::sleep(Duration::from_millis(5));
            credit(Kind::GpuWait, 3, 0, Duration::from_millis(3));
            credit(Kind::Render, PIPELINES, 1, Duration::from_secs(9));
        }
        assert!(!end_frame(0, || unreachable!()));
        let waited = last(Kind::GpuWait);
        assert!((Duration::from_micros(2900)..=Duration::from_millis(3)).contains(&waited), "{waited:?}");
        assert!(last(Kind::Render) < Duration::from_secs(1));
        // a quick frame, and one that only slept
        begin_frame();
        assert!(!end_frame(1, || unreachable!()));
        begin_frame();
        {
            let _sleep = span(Kind::Sleep, 0, 0);
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(!end_frame(2, || unreachable!()));

        begin_frame();
        {
            let code = span(Kind::Compiled, 0x10, 0);
            {
                let _file = span(Kind::File, 0x1000, 0);
                std::thread::sleep(Duration::from_millis(30));
            }
            code.detail(0x20);
        }
        assert!(end_frame(3, || "{\"chapter\":1}".into()));
        assert!(last(Kind::File) >= Duration::from_millis(30) && last(Kind::Sleep).is_zero());
        let lines = out.lines(1);
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert!(line.starts_with("{\"event\":\"slow\"") && line.ends_with("\"context\":{\"chapter\":1}}"), "{line}");
        // the file's time isn't the code's too
        assert!(line.contains("\"longest\":[{\"kind\":\"file\",\"at\":\"0x00001000\"") && !line.contains("{\"kind\":\"compiled\""), "{line}");
        assert!(line.contains("\"before\":[{\"frame\":2,"), "{line}");

        // a frame that doesn't end is told of while it runs
        begin_frame();
        {
            let _wait = span(Kind::GpuWait, 7, 0);
            let lines = out.lines(2);
            assert!(lines[1].starts_with("{\"event\":\"stuck\"") && lines[1].contains("\"kind\":\"gpu_wait\",\"at\":\"0x00000007\""), "{}", lines[1]);
        }
        drop_frame();
        ON.store(false, Relaxed);
    }
}
