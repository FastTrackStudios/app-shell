//! app-shell's shot test app (`tests/shots.rs`): a main window and a
//! pop-out (`probe`), each with a custom paint widget that fills a GPU
//! texture of its own with a colour of its own. A shot that is the
//! window's presented frame has that colour where the widget is; the CPU
//! repaint does not.
//!
//! `SHOT_PROBE_SOCKET` names its control socket (`app-shell-shot-probe`
//! without it).

use anyrender::{PaintRef, RenderContext, ResourceId, Scene};
use anyrender_vello::{DeviceHandle, wgpu};
use app_shell::ui::Windows;
use app_shell::{Rect, WindowId};
use dioxus::prelude::*;
use dioxus_native::{CustomWidgetAttr, Widget};

/// The main window's widget: its colour, where it is (logical points).
pub const MAIN_FILL: [u8; 4] = [18, 196, 138, 255];
pub const MAIN_BOX: (f64, f64, f64, f64) = (40.0, 40.0, 120.0, 80.0);
/// The pop-out's.
pub const PROBE_FILL: [u8; 4] = [201, 37, 140, 255];
pub const PROBE_BOX: (f64, f64, f64, f64) = (20.0, 20.0, 100.0, 60.0);

fn main() {
    let control =
        std::env::var("SHOT_PROBE_SOCKET").unwrap_or_else(|_| "app-shell-shot-probe".to_owned());
    app_shell_native::launch(
        Main,
        popout,
        app_shell_native::Config {
            title: "Shot probe".to_owned(),
            size: (480.0, 320.0),
            control: Some(control),
            app_id: Some("app-shell-shot-probe".to_owned()),
            ..Default::default()
        },
    );
}

#[component]
fn Main() -> Element {
    // The second window, opened as the shell opens a pop-out.
    let windows = use_context::<Windows>();
    use_hook(move || {
        windows.0.open(
            &WindowId::new("probe"),
            "Shot probe: pop-out",
            Some(Rect::new(560.0, 80.0, 320.0, 240.0)),
        );
    });
    rsx! { Filled { colour: MAIN_FILL, at: MAIN_BOX } }
}

fn popout(_: WindowId) -> Element {
    rsx! { Filled { colour: PROBE_FILL, at: PROBE_BOX } }
}

/// A white page with the GPU-filled widget at `at`.
#[component]
fn Filled(colour: [u8; 4], at: (f64, f64, f64, f64)) -> Element {
    // Write-once: the widget is built once, in a hook.
    let attr = use_hook(|| CustomWidgetAttr::new(GpuFill::new(colour)));
    let (x, y, w, h) = at;
    rsx! {
        div { style: "position:absolute; inset:0; margin:0; background:#ffffff;",
            object {
                "data": attr,
                style: "position:absolute; left:{x}px; top:{y}px; width:{w}px; height:{h}px; display:block;",
            }
        }
    }
}

/// A custom paint widget that draws on the GPU only: a texture on the
/// window's device, cleared to its colour by a render pass, registered with
/// the renderer and painted as a resource. The CPU repaint can't see it.
struct GpuFill {
    colour: [u8; 4],
    texture: Option<(wgpu::Texture, ResourceId)>,
}

impl GpuFill {
    const fn new(colour: [u8; 4]) -> Self {
        Self {
            colour,
            texture: None,
        }
    }

    /// A texture `width` × `height` filled on `device`'s GPU.
    fn fill(&self, device: &DeviceHandle, width: u32, height: u32) -> wgpu::Texture {
        let texture = device.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shot probe fill"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let c = |v: u8| f64::from(v) / 255.0;
        let mut encoder = device
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shot probe fill"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &texture.create_view(&wgpu::TextureViewDescriptor::default()),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: c(self.colour[0]),
                        g: c(self.colour[1]),
                        b: c(self.colour[2]),
                        a: c(self.colour[3]),
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        device.queue.submit([encoder.finish()]);
        texture
    }
}

impl Widget for GpuFill {
    fn paint(
        &mut self,
        ctx: &mut dyn RenderContext,
        _styles: &blitz_dom::node::ComputedStyles,
        width: u32,
        height: u32,
        _scale: f64,
    ) -> Scene {
        let mut scene = Scene::new();
        let current = self
            .texture
            .as_ref()
            .is_some_and(|(t, _)| (t.width(), t.height()) == (width, height));
        if !current {
            if let Some((_, id)) = self.texture.take() {
                ctx.unregister_resource(id);
            }
            // The window's device, as a GPU widget gets it; none on the CPU.
            let Some(device) = ctx
                .renderer_specific_context()
                .and_then(|c| c.downcast::<DeviceHandle>().ok())
            else {
                return scene;
            };
            let texture = self.fill(&device, width, height);
            let Ok(id) = ctx.try_register_custom_resource(Box::new(texture.clone())) else {
                return scene;
            };
            self.texture = Some((texture, id));
        }
        if let Some((_, id)) = &self.texture {
            use anyrender::PaintScene as _;
            scene.fill(
                peniko::Fill::NonZero,
                peniko::kurbo::Affine::IDENTITY,
                PaintRef::Resource(peniko::ImageBrush {
                    image: *id,
                    sampler: peniko::ImageSampler::default(),
                }),
                None,
                &peniko::kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height)),
            );
        }
        scene
    }
}
