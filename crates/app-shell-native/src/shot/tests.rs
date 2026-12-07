use super::*;

use std::sync::mpsc::Receiver;

use blitz_dom::DocumentConfig;
use blitz_traits::shell::{ColorScheme, Viewport};

/// A page 200 × 100 px: white, a red box at its top left (40 × 30 px).
fn page() -> Rc<RefCell<BaseDocument>> {
    let html = r#"<html><body style="margin:0;background:#fff">
        <div style="width:40px;height:30px;background:#ff0000"></div>
    </body></html>"#;
    let mut doc = blitz_html::HtmlDocument::from_html(html, DocumentConfig::default()).into_inner();
    doc.set_viewport(Viewport::new(200, 100, 1.0, ColorScheme::Light));
    Rc::new(RefCell::new(doc))
}

/// One window, `main`, with `renderer`.
struct One<'r> {
    renderer: &'r mut dyn RenderContext,
    doc: Rc<RefCell<BaseDocument>>,
    occluded: bool,
    redraws: Rc<RefCell<u32>>,
}

impl Windows for One<'_> {
    fn with_target(&mut self, id: &str, f: &mut dyn FnMut(Target<'_>)) -> Result<(), String> {
        if id != MAIN {
            return Err(format!("no window {id:?} (open: main)"));
        }
        let redraws = self.redraws.clone();
        let redraw = move || *redraws.borrow_mut() += 1;
        f(Target {
            renderer: &mut *self.renderer,
            scale: 2.0,
            redraw: &redraw,
            doc: self.doc.clone(),
            occluded: self.occluded,
        });
        Ok(())
    }
}

/// A renderer that keeps the frame grabs it is given (`accept`), or
/// refuses them as a renderer without the hook does.
#[derive(Default)]
struct Grabs {
    accept: bool,
    grabs: Vec<(ResourceId, FrameGrab)>,
}

impl RenderContext for Grabs {
    fn try_register_custom_resource(
        &mut self,
        resource: Box<dyn std::any::Any>,
    ) -> Result<ResourceId, anyrender::RegisterResourceError> {
        match resource.downcast::<FrameGrab>() {
            Ok(grab) if self.accept => {
                let id = ResourceId::new();
                self.grabs.push((id, *grab));
                Ok(id)
            }
            _ => Err(RegisterResourceErrorKind::UnsupportedResourceKind.into()),
        }
    }

    fn unregister_resource(&mut self, resource_id: ResourceId) {
        self.grabs.retain(|(id, _)| *id != resource_id);
    }
}

/// The shots, and a request for `path` of `window` sent to them.
fn ask(path: &Path, window: Option<&str>) -> (Shots, Receiver<Result<Shot, String>>) {
    let (mailbox, inbox) = Mailbox::new(|| {});
    let (answer, answered) = std::sync::mpsc::channel();
    mailbox.send(Msg::Job(Job {
        path: path.to_path_buf(),
        window: window.map(str::to_owned),
        answer,
    }));
    (Shots::new(inbox, mailbox), answered)
}

fn answered(rx: &Receiver<Result<Shot, String>>) -> Result<Shot, String> {
    rx.recv_timeout(Duration::from_secs(10))
        .expect("the shot was answered")
}

fn read_png(path: &Path) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut rgba = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut rgba).unwrap();
    rgba.truncate(info.buffer_size());
    (info.width, info.height, rgba)
}

fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("app-shell-shot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn requests_name_a_path_and_a_window() {
    let shot = |line: &str| parse(line).map(|r| (r.path, r.window));
    assert_eq!(shot("shot /tmp/x.png"), Ok(("/tmp/x.png".into(), None)));
    assert_eq!(
        shot("shot /tmp/x.png window mixer"),
        Ok(("/tmp/x.png".into(), Some("mixer".to_owned())))
    );
    assert_eq!(
        shot("shot /tmp/a b.png window main"),
        Ok(("/tmp/a b.png".into(), Some("main".to_owned())))
    );
    // A path that only has "window" in it is a path.
    assert_eq!(
        shot("shot /tmp/window x.png"),
        Ok(("/tmp/window x.png".into(), None))
    );
    let default = std::env::temp_dir().join("app-shot.png");
    assert_eq!(shot("shot"), Ok((default.clone(), None)));
    assert_eq!(
        shot("shot window mixer"),
        Ok((default, Some("mixer".to_owned())))
    );
    assert!(
        shot("shot /tmp/x.jpg")
            .unwrap_err()
            .contains("ends in .png")
    );
    assert!(shot("hello").unwrap_err().contains("unknown request"));
    assert!(
        shot("shots /tmp/x.png")
            .unwrap_err()
            .contains("unknown request")
    );
}

#[test]
fn answers_say_where_the_pixels_came_from() {
    let shot = |source| Shot {
        path: "/tmp/x.png".into(),
        width: 4,
        height: 2,
        scale: 2.0,
        window: "mixer".to_owned(),
        source,
    };
    assert_eq!(
        json(&shot(Source::Presented(Readback::Offscreen))),
        "{\"path\":\"/tmp/x.png\",\"width\":4,\"height\":2,\"scale\":2,\"window\":\"mixer\",\
         \"source\":\"presented frame\",\"readback\":\"offscreen copy of the final target\"}"
    );
    assert_eq!(
        json(&shot(Source::Presented(Readback::Copied))),
        "{\"path\":\"/tmp/x.png\",\"width\":4,\"height\":2,\"scale\":2,\"window\":\"mixer\",\
         \"source\":\"presented frame\",\"readback\":\"final target\"}"
    );
    assert_eq!(
        json(&shot(Source::Repainted("no \"GPU\"".to_owned()))),
        "{\"path\":\"/tmp/x.png\",\"width\":4,\"height\":2,\"scale\":2,\"window\":\"mixer\",\
         \"source\":\"repainted without GPU widgets\",\"why\":\"no \\\"GPU\\\"\"}"
    );
    assert_eq!(json_string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
    assert!(socket_path("Studio App").ends_with("app-shell/studio-app.sock"));
}

/// Headless, no GPU: the window's renderer never started (dioxus-native's
/// own, as every window has it), so the shot is the CPU repaint, and says
/// so.
#[test]
fn a_renderer_that_is_not_running_gives_the_labelled_repaint() {
    let path = scratch("not-running.png");
    let mut renderer = dioxus_native::DioxusNativeWindowRenderer::new();
    let redraws = Rc::new(RefCell::new(0));
    let mut windows = One {
        renderer: &mut renderer,
        doc: page(),
        occluded: false,
        redraws: redraws.clone(),
    };
    let (mut shots, rx) = ask(&path, None);
    shots.turn(&mut windows);
    let shot = answered(&rx).unwrap();
    assert_eq!(shot.source.label(), "repainted without GPU widgets");
    assert!(
        matches!(&shot.source, Source::Repainted(why) if why.contains("not running")),
        "{:?}",
        shot.source
    );
    assert_eq!((shot.window.as_str(), shot.scale), ("main", 2.0));
    assert_eq!(
        *redraws.borrow(),
        0,
        "no frame is asked of a stopped renderer"
    );
    let (width, height, rgba) = read_png(&path);
    assert_eq!((width, height), (200, 100));
    assert_eq!(
        pixel(&rgba, width, 10, 10),
        [255, 0, 0, 255],
        "the page's red box"
    );
    assert_eq!(pixel(&rgba, width, 100, 50), [255, 255, 255, 255]);
}

#[test]
fn a_renderer_without_the_grab_gives_the_labelled_repaint() {
    let path = scratch("no-grab.png");
    let mut renderer = Grabs::default();
    let mut windows = One {
        renderer: &mut renderer,
        doc: page(),
        occluded: false,
        redraws: Rc::default(),
    };
    let (mut shots, rx) = ask(&path, Some("main"));
    shots.turn(&mut windows);
    let shot = answered(&rx).unwrap();
    assert!(
        matches!(&shot.source, Source::Repainted(why) if why.contains("no frame grab")),
        "{:?}",
        shot.source
    );
}

#[test]
fn a_hidden_window_gives_the_labelled_repaint_without_waiting() {
    let path = scratch("hidden.png");
    let mut renderer = Grabs {
        accept: true,
        ..Grabs::default()
    };
    let mut windows = One {
        renderer: &mut renderer,
        doc: page(),
        occluded: true,
        redraws: Rc::default(),
    };
    let (mut shots, rx) = ask(&path, None);
    shots.turn(&mut windows);
    let shot = answered(&rx).unwrap();
    assert!(matches!(&shot.source, Source::Repainted(why) if why.contains("hidden")));
    assert!(
        renderer.grabs.is_empty(),
        "nothing asked of a hidden window"
    );
}

#[test]
fn a_window_that_draws_no_frame_falls_back_and_drops_its_grab() {
    let path = scratch("no-frame.png");
    let mut renderer = Grabs {
        accept: true,
        ..Grabs::default()
    };
    let redraws = Rc::new(RefCell::new(0));
    let doc = page();
    let (mut shots, rx) = ask(&path, None);
    {
        let mut windows = One {
            renderer: &mut renderer,
            doc: doc.clone(),
            occluded: false,
            redraws: redraws.clone(),
        };
        shots.turn(&mut windows);
    }
    assert_eq!(renderer.grabs.len(), 1, "the renderer holds the grab");
    assert_eq!(*redraws.borrow(), 1, "and the window is asked for a frame");
    assert!(rx.try_recv().is_err(), "the shot waits for the frame");
    std::thread::sleep(FRAME_WAIT + Duration::from_millis(200));
    let mut windows = One {
        renderer: &mut renderer,
        doc,
        occluded: false,
        redraws,
    };
    shots.turn(&mut windows);
    let shot = answered(&rx).unwrap();
    assert!(matches!(&shot.source, Source::Repainted(why) if why.contains("drew no frame")));
    assert!(renderer.grabs.is_empty(), "the grab is taken back");
}

#[test]
fn an_unknown_window_is_an_error_naming_the_open_ones() {
    let mut renderer = Grabs::default();
    let mut windows = One {
        renderer: &mut renderer,
        doc: page(),
        occluded: false,
        redraws: Rc::default(),
    };
    let (mut shots, rx) = ask(&scratch("none.png"), Some("mixer"));
    shots.turn(&mut windows);
    let error = answered(&rx).unwrap_err();
    assert!(
        error.contains("no window \"mixer\"") && error.contains("main"),
        "{error}"
    );
}

/// A headless GPU device, when the machine has one (a software adapter
/// counts); `None` and the GPU tests say they were skipped.
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

/// A texture `format`/`usage`, cleared to `colour` on the GPU (a render
/// pass, as a custom paint widget fills its own).
fn filled(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
    colour: [u8; 4],
) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test frame"),
        size: wgpu::Extent3d {
            width: 70,
            height: 33,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let c = |v: u8| f64::from(v) / 255.0;
    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &texture.create_view(&wgpu::TextureViewDescriptor::default()),
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color {
                    r: c(colour[0]),
                    g: c(colour[1]),
                    b: c(colour[2]),
                    a: c(colour[3]),
                }),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    }));
    queue.submit([encoder.finish()]);
    texture
}

/// The frame grab a renderer is handed reads the final target back,
/// copied as it is when it allows it, through an offscreen copy when it
/// has no `COPY_SRC` (as the renderer's intermediate texture), BGRA in the
/// right order, and answers with it as the presented frame.
#[test]
fn the_grab_reads_the_presented_frame_back() {
    let Some((device, queue)) = device() else {
        eprintln!("skipped: no GPU adapter on this machine");
        return;
    };
    use wgpu::{TextureFormat as F, TextureUsages as U};
    let colour = [18, 196, 138, 255];
    for (name, format, usage, readback) in [
        ("copied", F::Rgba8Unorm, U::COPY_SRC, Readback::Copied),
        (
            "offscreen",
            F::Rgba8Unorm,
            U::TEXTURE_BINDING | U::STORAGE_BINDING,
            Readback::Offscreen,
        ),
        ("bgra", F::Bgra8Unorm, U::COPY_SRC, Readback::Copied),
    ] {
        let path = scratch(&format!("grab-{name}.png"));
        let mut renderer = Grabs {
            accept: true,
            ..Grabs::default()
        };
        let (mut shots, rx) = ask(&path, None);
        shots.turn(&mut One {
            renderer: &mut renderer,
            doc: page(),
            occluded: false,
            redraws: Rc::default(),
        });
        let (_, grab) = renderer
            .grabs
            .pop()
            .expect("the renderer was handed a grab");
        // The renderer's next frame.
        let texture = filled(&device, &queue, format, usage, colour);
        grab(&device, &queue, &texture);
        let shot = answered(&rx).unwrap();
        assert_eq!(shot.source, Source::Presented(readback), "{name}");
        let (width, height, rgba) = read_png(&path);
        assert_eq!((width, height), (70, 33), "{name}");
        for (x, y) in [(0, 0), (69, 32), (35, 16)] {
            assert_eq!(pixel(&rgba, width, x, y), colour, "{name} at {x},{y}");
        }
    }
}
