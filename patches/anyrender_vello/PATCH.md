# anyrender_vello 0.15.0 + a frame grab

The published crates.io release (`anyrender_vello` 0.15.0), verbatim, plus
one hook: `FrameGrab` in `src/window_renderer.rs` (search `app-shell:`).

**Why.** app-shell's shots (`crates/app-shell-native/src/shot.rs`) answer
with the window's presented frame. The window renderer keeps that frame to
itself: dioxus-native wraps it privately (`DioxusNativeWindowRenderer`), its
surface is configured `RENDER_ATTACHMENT` only and its final target (the
intermediate texture vello renders into) has no `COPY_SRC`. What draws on
the GPU (a custom paint widget's texture) is only there.

**The hook.** A `FrameGrab` (a `Box<dyn FnOnce(&wgpu::Device, &wgpu::Queue,
&wgpu::Texture)>`) registered as a custom resource is kept, and called once
with the next frame's final target after vello has drawn it and before it is
blitted to the surface and presented. Unregistering its id drops it; a
suspend drops them all. A frame nobody asked for does nothing extra.
Registration goes through `RenderContext::try_register_custom_resource`,
which dioxus-native's renderer forwards, so no dioxus-native change is
needed; a renderer without the hook refuses the box and app-shell falls back
to its labelled CPU repaint.

**Who uses this copy.** Only app-shell's own workspace (its examples and
tests), through `[patch.crates-io]` in the root `Cargo.toml`. An app that
depends on app-shell uses whatever `anyrender_vello` its own workspace
resolves: Studio patches it to FastTrackStudios/vendor, which needs the same
hook (after its compositor has written the frame) for Studio's shots to be
the presented frame.

`vendor-a1c8c15.patch` is that hook for the fork Studio patches in
(FastTrackStudios/vendor `anyrender_vello` at `a1c8c15`): there the grab
runs after the compositor has written the page and its layers into the
final target. Apply it in the vendor repo with `patch -p1` from the repo
root.
