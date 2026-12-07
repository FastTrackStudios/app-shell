//! Shots of a running app: the probe (`src/main.rs`) opens a main window
//! and a pop-out, each with a custom paint widget that fills a GPU texture
//! with a colour of its own. Each shot must be its own window's presented
//! frame: that window's colour where its widget is, white beside it, and
//! not the other window's colour.
//!
//! It needs a display and a GPU: with no display (`WAYLAND_DISPLAY` and
//! `DISPLAY` unset) it says it was skipped. Headless, with no GPU, the
//! window can't start at all; the fallback a shot takes then is tested in
//! `app-shell-native` (`shot::tests`, with dioxus-native's renderer never
//! started).

#![cfg(unix)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

// As in src/main.rs.
const MAIN_FILL: [u8; 4] = [18, 196, 138, 255];
const MAIN_BOX: (f64, f64, f64, f64) = (40.0, 40.0, 120.0, 80.0);
const PROBE_FILL: [u8; 4] = [201, 37, 140, 255];
const PROBE_BOX: (f64, f64, f64, f64) = (20.0, 20.0, 100.0, 60.0);

/// The probe's process, killed (by its pid) when the test ends.
struct Probe(Child);

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ask(socket: &Path, request: &str) -> Value {
    let mut stream = UnixStream::connect(socket).expect("the probe's socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    writeln!(stream, "{request}").unwrap();
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or_else(|e| panic!("{line:?}: {e}"))
}

struct Png {
    width: u32,
    rgba: Vec<u8>,
}

impl Png {
    fn read(path: &Path) -> Self {
        let decoder = png::Decoder::new(BufReader::new(std::fs::File::open(path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut rgba = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut rgba).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        rgba.truncate(info.buffer_size());
        Self {
            width: info.width,
            rgba,
        }
    }

    /// The pixel at `(x, y)` logical points, at `scale`.
    fn at(&self, scale: f64, x: f64, y: f64) -> [u8; 4] {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (x, y) = ((x * scale) as u32, (y * scale) as u32);
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }
}

/// Close enough: a colour through the GPU's blending stays within a step
/// or two.
fn near(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 3)
}

/// A shot of `window`, checked: the presented frame, its widget's colour in
/// the middle of its box, white beside it, and not `other`.
fn check(
    socket: &Path,
    dir: &Path,
    window: &str,
    fill: [u8; 4],
    at: (f64, f64, f64, f64),
    other: [u8; 4],
) {
    let path = dir.join(format!("{window}.png"));
    let answer = ask(socket, &format!("shot {} window {window}", path.display()));
    assert_eq!(answer["error"], Value::Null, "{answer}");
    assert_eq!(answer["window"], window, "{answer}");
    assert_eq!(answer["source"], "presented frame", "{answer}");
    let scale = answer["scale"].as_f64().unwrap();
    let png = Png::read(&path);
    assert_eq!(
        png.width,
        u32::try_from(answer["width"].as_u64().unwrap()).unwrap()
    );
    let (x, y, w, h) = at;
    let inside = png.at(scale, x + w / 2.0, y + h / 2.0);
    assert!(
        near(inside, fill),
        "{window}: {inside:?} where its widget is, not {fill:?} ({answer})"
    );
    let beside = png.at(scale, x + w + 20.0, y + h + 20.0);
    assert!(
        near(beside, [255, 255, 255, 255]),
        "{window}: {beside:?} beside its widget ({answer})"
    );
    assert!(
        !png.rgba.as_chunks::<4>().0.iter().any(|p| near(*p, other)),
        "{window}'s shot has the other window's colour"
    );
}

#[test]
fn each_window_shot_is_its_own_presented_frame() {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none() {
        eprintln!("skipped: no display to open the probe's windows on");
        return;
    }
    let name = format!("app-shell-shot-probe-{}", std::process::id());
    let dir: PathBuf = std::env::temp_dir().join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("probe.log");
    let socket = app_shell_native::shot::socket_path(&name);
    let _ = std::fs::remove_file(&socket);
    let mut probe = Probe(
        Command::new(env!("CARGO_BIN_EXE_app-shell-shot-probe"))
            .env("SHOT_PROBE_SOCKET", &name)
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .expect("the probe starts"),
    );

    // Its socket, then its pop-out drawing frames.
    let start = Instant::now();
    let mut last = Value::Null;
    loop {
        if let Some(status) = probe.0.try_wait().unwrap() {
            panic!(
                "the probe ended ({status}) before it answered:\n{}",
                std::fs::read_to_string(&log).unwrap_or_default()
            );
        }
        if UnixStream::connect(&socket).is_ok() {
            last = ask(
                &socket,
                &format!("shot {} window probe", dir.join("wait.png").display()),
            );
            if last["source"] == "presented frame" {
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the probe's pop-out never gave its presented frame; last answer: {last}\n{}",
            std::fs::read_to_string(&log).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(250));
    }

    check(&socket, &dir, "main", MAIN_FILL, MAIN_BOX, PROBE_FILL);
    check(&socket, &dir, "probe", PROBE_FILL, PROBE_BOX, MAIN_FILL);
    // The main window is the default.
    let answer = ask(
        &socket,
        &format!("shot {}", dir.join("default.png").display()),
    );
    assert_eq!(answer["window"], "main", "{answer}");
    // A window that isn't open is named as such.
    let answer = ask(
        &socket,
        &format!("shot {} window nope", dir.join("nope.png").display()),
    );
    assert!(
        answer["error"]
            .as_str()
            .unwrap()
            .contains("no window \"nope\""),
        "{answer}"
    );

    drop(probe);
    let _ = std::fs::remove_dir_all(&dir);
}
