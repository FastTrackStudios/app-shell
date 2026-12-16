//! The app hands over a picture of its own window as a PNG: no screen
//! capture, no permission. For development tools and agents that need to
//! see the app.
//!
//! A shot is the window's **presented frame**: on a request, the window
//! asks its renderer for the next frame's final target (everything drawn,
//! custom paint widgets' GPU textures included, before it is shown) and
//! copies it into a readback buffer on the window's own wgpu device. A
//! frame nobody asked for costs nothing extra. Where the target can't be
//! copied (no `COPY_SRC`), it is first drawn into an offscreen texture that
//! can. The renderer hands the frame over through a [`FrameGrab`]; a
//! renderer without one (the published `anyrender_vello`; see
//! `patches/anyrender_vello/PATCH.md`), a window that draws no frame (hidden,
//! minimised) or a renderer not running (no GPU) gets the fallback: the
//! window's Blitz document painted again on the CPU, which misses what
//! draws on the GPU. The answer always says which it is (`source`).
//!
//! [`serve`] answers on a local socket, one request a line:
//!
//! ```text
//! shot /tmp/app.png              →  {"path":"/tmp/app.png","width":2560,"height":1600,"scale":2,
//!                                    "window":"main","source":"presented frame",
//!                                    "readback":"offscreen copy of the final target"}
//! shot /tmp/mixer.png window mixer   (a pop-out, by its window id)
//! ```
//!
//! and on the fallback `"source":"repainted without GPU widgets"` with
//! `"why"`. It listens only when the app asks for it (`Config::control`),
//! at `$XDG_RUNTIME_DIR/app-shell/<name>.sock` (the temp dir without one),
//! a socket only this user can open.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use anyrender::{RegisterResourceErrorKind, RenderContext, ResourceId};
use anyrender_vello::wgpu;
use blitz_dom::BaseDocument;

/// When the app started: the clock a repaint lays its document out at.
fn started() -> &'static std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now)
}

/// Start the shots' clock (at launch).
pub(crate) fn start_clock() {
    let _ = started();
}

/// The main window's id in a request: `shot <path> window main`, the
/// default.
pub const MAIN: &str = "main";

/// How long a window has to draw the frame asked of it before the shot
/// falls back to a repaint.
const FRAME_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(3)
};

/// What a window's renderer is handed to look at its next frame: called
/// once with the device, the queue and the frame's final target, after
/// everything is drawn into it and before it is presented. Registered as a
/// custom resource; a renderer without the hook refuses it. Spelled with
/// std and wgpu types only: the renderer's fork names the same type
/// (`anyrender_vello::FrameGrab` in `patches/anyrender_vello`).
pub type FrameGrab = Box<dyn FnOnce(&wgpu::Device, &wgpu::Queue, &wgpu::Texture)>;

/// The main window's document, in the main root's context.
#[derive(Clone)]
pub struct LiveDocument(pub(crate) Rc<RefCell<BaseDocument>>);

impl LiveDocument {
    /// The document itself.
    #[must_use]
    pub fn document(&self) -> Rc<RefCell<BaseDocument>> {
        Rc::clone(&self.0)
    }
}

/// A shot taken: where it was written, its size in pixels, the window it
/// is of and where its pixels came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    /// The window's id ([`MAIN`] or a pop-out's).
    pub window: String,
    pub source: Source,
}

/// Where a shot's pixels came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The window's own frame, read back from its GPU device.
    Presented(Readback),
    /// The window's document painted again on the CPU: what draws itself
    /// on the GPU (custom paint widgets) is missing. Why it fell back.
    Repainted(String),
}

impl Source {
    /// The answer's `source`.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Presented(_) => "presented frame",
            Self::Repainted(_) => "repainted without GPU widgets",
        }
    }
}

/// How a presented frame was read back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readback {
    /// The final target copied as it is.
    Copied,
    /// The final target has no `COPY_SRC`: drawn into an offscreen texture
    /// first, then copied.
    Offscreen,
}

impl Readback {
    /// The answer's `readback`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Copied => "final target",
            Self::Offscreen => "offscreen copy of the final target",
        }
    }
}

/// One request from the socket, and where its answer goes.
pub(crate) struct Job {
    path: PathBuf,
    window: Option<String>,
    answer: Sender<Result<Shot, String>>,
}

/// What reaches the event loop: a request, or a shot taken over by the
/// fallback (its window drew no frame in time, or its frame didn't read).
pub(crate) enum Msg {
    Job(Job),
    Fallback { shot: u64, why: String },
}

/// The event loop's inbox, and how to wake it.
#[derive(Clone)]
pub(crate) struct Mailbox {
    tx: Sender<Msg>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Mailbox {
    /// An inbox whose sender wakes the loop with `wake`.
    pub(crate) fn new(wake: impl Fn() + Send + Sync + 'static) -> (Self, Receiver<Msg>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (
            Self {
                tx,
                wake: Arc::new(wake),
            },
            rx,
        )
    }

    fn send(&self, msg: Msg) -> bool {
        let sent = self.tx.send(msg).is_ok();
        (self.wake)();
        sent
    }
}

/// Where the control socket of the app called `name` is.
#[must_use]
pub fn socket_path(name: &str) -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("app-shell");
    let file: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    dir.join(format!("{file}.sock"))
}

/// Listen on the control socket (a thread of its own), handing requests
/// to the event loop through `mailbox`.
pub(crate) fn serve(name: &str, mailbox: Mailbox) {
    let path = socket_path(name);
    #[cfg(unix)]
    {
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")));
        let _ = std::fs::remove_file(&path);
        match std::os::unix::net::UnixListener::bind(&path) {
            Ok(listener) => {
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
                tracing::info!(app_shell.control = %path.display(), "control socket");
                std::thread::spawn(move || accept(&listener, &mailbox));
            }
            Err(error) => {
                tracing::warn!(app_shell.control = %path.display(), %error, "no control socket");
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mailbox);
    }
}

#[cfg(unix)]
fn accept(listener: &std::os::unix::net::UnixListener, mailbox: &Mailbox) {
    for stream in listener.incoming().flatten() {
        let mailbox = mailbox.clone();
        std::thread::spawn(move || {
            let Ok(read) = stream.try_clone() else { return };
            let mut out = stream;
            for line in BufReader::new(read).lines().map_while(Result::ok) {
                let answer = answer(&line, &mailbox);
                if writeln!(out, "{answer}").is_err() {
                    break;
                }
            }
        });
    }
}

/// A request read: `shot [<path>] [window <id>]`.
#[derive(Debug, PartialEq, Eq)]
struct Request {
    path: PathBuf,
    window: Option<String>,
}

fn parse(line: &str) -> Result<Request, String> {
    let line = line.trim();
    let rest = match line.split_once(char::is_whitespace) {
        Some(("shot", rest)) => rest.trim(),
        None if line == "shot" => "",
        _ => {
            return Err(
                "unknown request (try: shot /path/to/file.png, or shot /path.png window <id>)"
                    .to_owned(),
            );
        }
    };
    // `window <id>` ends the line; the path before it may have spaces.
    let (path, window) = match rest.rsplit_once(char::is_whitespace) {
        Some((head, id)) => match head.trim_end().rsplit_once(char::is_whitespace) {
            Some((path, "window")) => (path.trim(), Some(id)),
            None if head.trim_end() == "window" => ("", Some(id)),
            _ => (rest, None),
        },
        None => (rest, None),
    };
    Ok(Request {
        path: target((!path.is_empty()).then_some(path))?,
        window: window.map(str::to_owned),
    })
}

/// One line in, one line of JSON out.
fn answer(line: &str, mailbox: &Mailbox) -> String {
    let request = match parse(line) {
        Ok(r) => r,
        Err(e) => return fail(&e),
    };
    let (answer, answered) = std::sync::mpsc::channel();
    let job = Job {
        path: request.path,
        window: request.window,
        answer,
    };
    if !mailbox.send(Msg::Job(job)) {
        return fail("the app is gone");
    }
    match answered.recv_timeout(Duration::from_secs(20)) {
        Ok(Ok(shot)) => json(&shot),
        Ok(Err(e)) => fail(&e),
        Err(_) => fail("the window did not answer"),
    }
}

fn fail(e: &str) -> String {
    format!("{{\"error\":{}}}", json_string(e))
}

/// A shot's answer: where, how big, which window, and where its pixels
/// came from.
fn json(shot: &Shot) -> String {
    let how = match &shot.source {
        Source::Presented(r) => format!(",\"readback\":{}", json_string(r.label())),
        Source::Repainted(why) => format!(",\"why\":{}", json_string(why)),
    };
    format!(
        "{{\"path\":{},\"width\":{},\"height\":{},\"scale\":{},\"window\":{},\"source\":{}{how}}}",
        json_string(&shot.path.display().to_string()),
        shot.width,
        shot.height,
        shot.scale,
        json_string(&shot.window),
        json_string(shot.source.label()),
    )
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn target(path: Option<&str>) -> Result<PathBuf, String> {
    let path = path.map_or_else(|| std::env::temp_dir().join("app-shot.png"), PathBuf::from);
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
    {
        return Err(format!("{}: a shot's path ends in .png", path.display()));
    }
    std::path::absolute(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// A window a shot is taken of, as the event loop finds it.
pub(crate) struct Target<'a> {
    /// Its renderer (asked for the next frame).
    pub renderer: &'a mut dyn RenderContext,
    /// Its scale (physical pixels a point).
    pub scale: f64,
    /// Asks it to draw a frame.
    pub redraw: &'a dyn Fn(),
    /// Its document (painted again for the fallback).
    pub doc: Rc<RefCell<BaseDocument>>,
    /// Whether the system says nothing of it is on screen: it draws no
    /// frames.
    pub occluded: bool,
}

/// The app's windows as the shots look them up by id: `Ok` with the window,
/// or why there is none.
pub(crate) trait Windows {
    fn with_target(&mut self, id: &str, f: &mut dyn FnMut(Target<'_>)) -> Result<(), String>;
}

/// A shot waiting for its window's next frame.
struct Waiting {
    window: String,
    /// What the frame grab answers; taken by whichever of the grab and the
    /// fallback comes first.
    order: Rc<RefCell<Option<Order>>>,
    /// The grab, as the renderer knows it (dropped if the shot falls back).
    grab: ResourceId,
    doc: Rc<RefCell<BaseDocument>>,
}

/// A shot's answer, still to be given.
struct Order {
    path: PathBuf,
    window: String,
    scale: f64,
    answer: Sender<Result<Shot, String>>,
}

impl Order {
    /// Answer with `pixels`, encoded and written off the window's thread.
    fn finish(self, frame: Frame, source: Source) {
        std::thread::spawn(move || {
            let shot =
                write_png(&self.path, &frame.rgba, frame.width, frame.height).map(|()| Shot {
                    path: self.path,
                    width: frame.width,
                    height: frame.height,
                    scale: self.scale,
                    window: self.window,
                    source,
                });
            let _ = self.answer.send(shot);
        });
    }
}

/// The shots asked of the app, taken on its event loop.
pub(crate) struct Shots {
    inbox: Receiver<Msg>,
    mailbox: Mailbox,
    waiting: HashMap<u64, Waiting>,
    next: u64,
}

impl Shots {
    pub(crate) fn new(inbox: Receiver<Msg>, mailbox: Mailbox) -> Self {
        Self {
            inbox,
            mailbox,
            waiting: HashMap::new(),
            next: 0,
        }
    }

    /// Take what was asked since the last turn, of `windows`.
    pub(crate) fn turn(&mut self, windows: &mut dyn Windows) {
        while let Ok(msg) = self.inbox.try_recv() {
            match msg {
                Msg::Job(job) => self.start(job, windows),
                Msg::Fallback { shot, why } => self.fall_back(shot, &why, windows),
            }
        }
    }

    fn start(&mut self, job: Job, windows: &mut dyn Windows) {
        let id = job.window.clone().unwrap_or_else(|| MAIN.to_owned());
        let shot = self.next;
        self.next += 1;
        let mut job = Some(job);
        let mut started = None;
        let found = windows.with_target(&id, &mut |target| {
            let Some(job) = job.take() else { return };
            started = Some(self.ask(shot, &id, job, target));
        });
        if let Err(why) = found
            && let Some(job) = job
        {
            let _ = job.answer.send(Err(why));
        }
        if let Some(Some(waiting)) = started {
            self.waiting.insert(shot, waiting);
            let mailbox = self.mailbox.clone();
            std::thread::spawn(move || {
                std::thread::sleep(FRAME_WAIT);
                mailbox.send(Msg::Fallback {
                    shot,
                    why: format!(
                        "the window drew no frame in {:.1} s",
                        FRAME_WAIT.as_secs_f32()
                    ),
                });
            });
        }
    }

    /// Ask `target`'s renderer for its next frame; `None` when the shot was
    /// answered at once (by the fallback).
    fn ask(&self, shot: u64, id: &str, job: Job, target: Target<'_>) -> Option<Waiting> {
        let order = Order {
            path: job.path,
            window: id.to_owned(),
            scale: target.scale,
            answer: job.answer,
        };
        if target.occluded {
            repaint(
                &target.doc,
                order,
                "the window is hidden: it draws no frames",
            );
            return None;
        }
        let order = Rc::new(RefCell::new(Some(order)));
        let grab = grab(shot, order.clone(), self.mailbox.clone());
        match target.renderer.try_register_custom_resource(Box::new(grab)) {
            Ok(grab) => {
                (target.redraw)();
                Some(Waiting {
                    window: id.to_owned(),
                    order,
                    grab,
                    doc: target.doc,
                })
            }
            Err(error) => {
                let why = match error.kind {
                    RegisterResourceErrorKind::NotActive => {
                        "the window's renderer is not running (no GPU surface)"
                    }
                    _ => "the window's renderer hands over no frames (no frame grab)",
                };
                if let Some(order) = order.borrow_mut().take() {
                    repaint(&target.doc, order, why);
                }
                None
            }
        }
    }

    /// The shot `shot` didn't get its frame: drop the grab, paint again.
    fn fall_back(&mut self, shot: u64, why: &str, windows: &mut dyn Windows) {
        let Some(waiting) = self.waiting.remove(&shot) else {
            return;
        };
        let Some(order) = waiting.order.borrow_mut().take() else {
            // The frame came first.
            return;
        };
        let _ = windows.with_target(&waiting.window, &mut |target| {
            target.renderer.unregister_resource(waiting.grab);
        });
        repaint(&waiting.doc, order, why);
    }
}

/// The grab a shot hands its window's renderer: the frame read back, the
/// shot answered with it; if it doesn't read, the shot falls back.
fn grab(shot: u64, order: Rc<RefCell<Option<Order>>>, mailbox: Mailbox) -> FrameGrab {
    Box::new(move |device, queue, texture| {
        let Some(taken) = order.borrow_mut().take() else {
            return;
        };
        match readback(device, queue, texture) {
            Ok(frame) => {
                let how = frame.readback;
                taken.finish(frame, Source::Presented(how));
            }
            Err(why) => {
                // The document is the renderer's now (it is mid-frame):
                // the loop's next turn paints it again.
                *order.borrow_mut() = Some(taken);
                mailbox.send(Msg::Fallback {
                    shot,
                    why: format!("the frame did not read back: {why}"),
                });
            }
        }
    })
}

/// A frame's pixels, straight RGBA rows.
pub(crate) struct Frame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub readback: Readback,
}

/// The order of a texture's channels in memory.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Channels {
    Rgba,
    Bgra,
}

fn channels(format: wgpu::TextureFormat) -> Option<Channels> {
    use wgpu::TextureFormat as F;
    match format {
        F::Rgba8Unorm | F::Rgba8UnormSrgb => Some(Channels::Rgba),
        F::Bgra8Unorm | F::Bgra8UnormSrgb => Some(Channels::Bgra),
        _ => None,
    }
}

/// `texture` (a frame's final target) read back on its own device: copied
/// into a buffer if it allows it, else drawn into an offscreen texture that
/// does and copied from there. Waits for the GPU: only ever on a frame a
/// shot asked for.
pub(crate) fn readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> Result<Frame, String> {
    use wgpu::TextureUsages as U;
    let (width, height) = (texture.width(), texture.height());
    if width == 0 || height == 0 {
        return Err("the frame has no pixels".to_owned());
    }
    let (format, usage) = (texture.format(), texture.usage());
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("app-shell shot"),
    });
    let direct = channels(format).filter(|_| usage.contains(U::COPY_SRC));
    let offscreen;
    let (source, order, readback) = if let Some(order) = direct {
        (texture, order, Readback::Copied)
    } else if usage.contains(U::TEXTURE_BINDING) && texture.sample_count() == 1 {
        // Drawn into a texture of the same encoding (sRGB stays sRGB).
        let copy = if format.is_srgb() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        offscreen = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("app-shell shot"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: copy,
            usage: U::RENDER_ATTACHMENT | U::COPY_SRC,
            view_formats: &[],
        });
        wgpu::util::TextureBlitter::new(device, copy).copy(
            device,
            &mut encoder,
            &texture.create_view(&wgpu::TextureViewDescriptor::default()),
            &offscreen.create_view(&wgpu::TextureViewDescriptor::default()),
        );
        (&offscreen, Channels::Rgba, Readback::Offscreen)
    } else {
        return Err(format!(
            "its target ({format:?}, {usage:?}) can be neither copied nor sampled"
        ));
    };
    let row = width * 4;
    let stride =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("app-shell shot"),
        size: u64::from(stride) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: source,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    let submitted = queue.submit([encoder.finish()]);
    let (mapped, mapping) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = mapped.send(result);
        });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submitted),
            timeout: Some(Duration::from_secs(5)),
        })
        .map_err(|e| format!("the GPU didn't finish the copy: {e}"))?;
    mapping
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "the copy never mapped".to_owned())?
        .map_err(|e| format!("the copy didn't map: {e}"))?;
    let mut rgba = Vec::with_capacity(row as usize * height as usize);
    {
        let view = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| format!("the copy didn't map: {e}"))?;
        for line in view.chunks_exact(stride as usize) {
            rgba.extend_from_slice(&line[..row as usize]);
        }
    }
    buffer.unmap();
    if order == Channels::Bgra {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    Ok(Frame {
        rgba,
        width,
        height,
        readback,
    })
}

/// The fallback: `doc` painted again on the CPU, labelled with `why`.
fn repaint(doc: &Rc<RefCell<BaseDocument>>, order: Order, why: &str) {
    tracing::debug!(app_shell.shot.window = %order.window, app_shell.shot.why = why, "shot repainted on the CPU");
    let Ok(mut doc) = doc.try_borrow_mut() else {
        let _ = order
            .answer
            .send(Err("the window's document is busy".to_owned()));
        return;
    };
    let frame = paint(&mut doc);
    drop(doc);
    order.finish(frame, Source::Repainted(why.to_owned()));
}

fn paint(doc: &mut BaseDocument) -> Frame {
    use anyrender::PaintScene as _;
    // Laid out now, not as the last frame left it: a window the compositor
    // is not showing (minimised, on another desktop) gets no frames, so
    // its document would still be as it was when it was last on screen.
    // The clock is the app's own (CSS animations sit at its "now").
    doc.resolve(started().elapsed().as_secs_f64());
    let (width, height) = doc.viewport().window_size;
    let scale = doc.viewport().scale_f64();
    let (width, height) = (width.max(1), height.max(1));
    let rgba = anyrender::render_to_buffer::<anyrender_vello_cpu::VelloCpuImageRenderer, _>(
        |scene| {
            scene.fill(
                peniko::Fill::NonZero,
                peniko::kurbo::Affine::IDENTITY,
                peniko::Color::WHITE,
                Option::<peniko::kurbo::Affine>::None,
                &peniko::kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
            );
            blitz_paint::paint_scene(scene, doc, scale, width, height, 0, 0);
        },
        width,
        height,
    );
    Frame {
        rgba,
        width,
        height,
        readback: Readback::Copied,
    }
}

fn write_png(path: &Path, pixels: &[u8], width: u32, height: u32) -> Result<(), String> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(pixels).map_err(|e| e.to_string())?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let name = path
        .file_name()
        .map_or_else(|| "shot".into(), |n| n.to_string_lossy().into_owned());
    let temporary = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&temporary, &bytes).map_err(|e| format!("{}: {e}", temporary.display()))?;
    std::fs::rename(&temporary, path).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        format!("{}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests;
