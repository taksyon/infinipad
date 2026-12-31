//! infinipad: a drawing pad you can zoom into forever.

mod doc;
mod geom;
mod gpu;
mod hud;
mod scene;
mod snapshot;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use glam::DVec2;
use winit::application::ApplicationHandler;
use winit::cursor::CursorIcon;
use winit::event::{
    ButtonSource, ElementState, MouseButton, MouseScrollDelta, PointerKind, PointerSource,
    TabletToolButton, TabletToolKind, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::platform::wayland::WindowAttributesWayland;
use winit::monitor::Fullscreen;
use winit::window::{Window, WindowAttributes, WindowId};

use doc::{Camera, Doc, Draft, NodeId, Rgba, Stroke};
use gpu::Gpu;
use scene::Scene;

/// Keys 1-9 and 0. The last one is the paper colour, which works as an eraser.
const PALETTE: [Rgba; 10] = [
    [27, 27, 31, 255],
    [224, 49, 49, 255],
    [240, 140, 0, 255],
    [252, 196, 25, 255],
    [47, 158, 68, 255],
    [25, 113, 194, 255],
    [112, 72, 232, 255],
    [230, 73, 128, 255],
    [255, 255, 255, 255],
    scene::PAPER,
];

/// Zoom per wheel notch or key press, as a natural logarithm.
const ZOOM_STEP: f64 = 0.2;
/// New stroke points must be this many pixels apart.
const MIN_GAP: f64 = 1.5;

/// What is drawing the current stroke. Each only continues or ends its own.
#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Mouse,
    Finger,
    Pen,
}

enum Touch {
    Down,
    Move,
    Up,
    Cancel,
}

struct View {
    window: Arc<dyn Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
}

struct App {
    view: Option<View>,
    doc: Doc,
    cam: Camera,
    home: Camera,
    scene: Scene,

    /// The stroke being drawn, and what is drawing it.
    draft: Option<Draft>,
    tool: Tool,
    undo: Vec<(NodeId, u64)>,
    redo: Vec<(NodeId, Rc<Stroke>)>,
    color: usize,
    /// Brush radius, before display scaling.
    brush: f64,
    /// Black background instead of paper.
    dark: bool,

    /// Pointer position in pixels from the window's top-left corner.
    cursor: DVec2,
    last_point: DVec2,
    panning: bool,
    space: bool,
    mods: ModifiersState,
    touches: Vec<(usize, DVec2)>,
    /// The pen is hovering over or touching the window, so touches are a resting hand.
    pen_near: bool,
    /// The pen's side button is held: it slides the canvas instead of drawing.
    pen_pan: bool,

    /// Zoom still to be applied, as a natural logarithm. Eased in over a few frames.
    zoom_pending: f64,
    last_frame: Instant,
    title: String,
    /// For smoke tests: quit after this many frames.
    frames_left: Option<u32>,
}

impl App {
    fn new(dark: bool) -> App {
        let (doc, cam) = Doc::new();
        let mut scene = Scene::new();
        scene.paper = if dark { scene::BLACK } else { scene::PAPER };
        App {
            view: None,
            doc,
            cam,
            home: cam,
            scene,
            draft: None,
            tool: Tool::Mouse,
            undo: Vec::new(),
            redo: Vec::new(),
            // Start with ink that shows up: white on black.
            color: if dark { 8 } else { 0 },
            brush: 2.0,
            dark,
            cursor: DVec2::ZERO,
            last_point: DVec2::ZERO,
            panning: false,
            space: false,
            mods: ModifiersState::empty(),
            touches: Vec::new(),
            pen_near: false,
            pen_pan: false,
            zoom_pending: 0.0,
            last_frame: Instant::now(),
            title: String::new(),
            frames_left: std::env::var("INFINIPAD_EXIT_AFTER").ok().and_then(|v| v.parse().ok()),
        }
    }

    fn size(&self) -> DVec2 {
        self.view.as_ref().map_or(DVec2::ONE, |v| DVec2::new(v.config.width as f64, v.config.height as f64))
    }

    fn ui_scale(&self) -> f64 {
        self.view.as_ref().map_or(1.0, |v| v.window.scale_factor())
    }

    fn brush_px(&self) -> f64 {
        self.brush * self.ui_scale()
    }

    fn request_redraw(&self) {
        if let Some(v) = &self.view {
            v.window.request_redraw();
        }
    }

    /// Canvas position under a window pixel, in the camera cell's coordinates.
    fn canvas(&self, p: DVec2) -> DVec2 {
        self.cam.at(p - self.size() * 0.5)
    }

    fn start_stroke(&mut self, p: DVec2, tool: Tool, color: Rgba) {
        if self.draft.is_some() || self.panning {
            return;
        }
        self.zoom_pending = 0.0;
        let r = self.brush_px() / self.cam.zoom;
        self.draft = Some(self.doc.begin(&self.cam, self.canvas(p), r, color));
        self.tool = tool;
        self.last_point = p;
        self.request_redraw();
    }

    fn extend_stroke(&mut self, p: DVec2, tool: Tool) {
        if self.draft.is_none() || self.tool != tool || p.distance(self.last_point) < MIN_GAP {
            return;
        }
        let q = self.canvas(p);
        if let Some(draft) = &mut self.draft {
            draft.add(q);
        }
        self.last_point = p;
        self.request_redraw();
    }

    fn end_stroke(&mut self, tool: Tool) {
        if self.tool == tool
            && let Some(draft) = self.draft.take()
        {
            self.undo.push(self.doc.commit(draft));
            self.redo.clear();
            self.request_redraw();
        }
    }

    fn cancel_stroke(&mut self, tool: Tool) {
        if self.tool == tool && self.draft.take().is_some() {
            self.request_redraw();
        }
    }

    fn undo(&mut self) {
        if self.draft.is_some() {
            return;
        }
        if let Some((node, seq)) = self.undo.pop() {
            if let Some(stroke) = self.doc.remove(node, seq) {
                self.redo.push((node, stroke));
            }
            self.request_redraw();
        }
    }

    fn redo(&mut self) {
        if self.draft.is_some() {
            return;
        }
        if let Some((node, stroke)) = self.redo.pop() {
            self.undo.push((node, stroke.seq));
            self.doc.insert(node, stroke);
            self.request_redraw();
        }
    }

    /// Slide the canvas by `d` pixels.
    fn pan(&mut self, d: DVec2) {
        if self.draft.is_some() {
            return;
        }
        self.cam.center -= d / self.cam.zoom;
        self.doc.normalize(&mut self.cam);
        self.request_redraw();
    }

    /// Zoom by `factor`, keeping the canvas under window pixel `p` where it is.
    fn zoom_at(&mut self, p: DVec2, factor: f64) {
        if self.draft.is_some() || !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let factor = factor.clamp(1e-3, 1e3);
        let off = (p - self.size() * 0.5) / self.cam.zoom;
        self.cam.center += off * (1.0 - 1.0 / factor);
        self.cam.zoom *= factor;
        self.doc.normalize(&mut self.cam);
        self.request_redraw();
    }

    /// Queue a smooth zoom of `amount` (natural logarithm).
    fn zoom_smooth(&mut self, amount: f64) {
        if self.draft.is_some() {
            return;
        }
        if self.zoom_pending == 0.0 {
            self.last_frame = Instant::now();
        }
        self.zoom_pending += amount;
        self.request_redraw();
    }

    /// How far in we are compared to the starting view, as a power of ten.
    fn zoom_log10(&self) -> f64 {
        let log2 = self.doc.level(self.cam.cell) as f64 + (self.cam.zoom / self.home.zoom).log2();
        log2 * std::f64::consts::LOG10_2
    }

    fn key(&mut self, key: &Key, pressed: bool) {
        if matches!(key, Key::Character(c) if c.as_str() == " ") {
            self.space = pressed;
        }
        if !pressed {
            return;
        }
        let ctrl = self.mods.control_key();
        match key {
            Key::Named(NamedKey::Home) => self.go_home(),
            Key::Named(NamedKey::F11) => {
                if let Some(v) = &self.view {
                    let full = v.window.fullscreen().is_none();
                    v.window.set_fullscreen(full.then_some(Fullscreen::Borderless(None)));
                }
            }
            Key::Character(c) => match c.to_lowercase().as_str() {
                "z" if ctrl && self.mods.shift_key() => self.redo(),
                "z" if ctrl => self.undo(),
                "y" if ctrl => self.redo(),
                "=" | "+" => self.zoom_smooth(ZOOM_STEP),
                "-" | "_" => self.zoom_smooth(-ZOOM_STEP),
                "[" => self.set_brush(self.brush / 1.25),
                "]" => self.set_brush(self.brush * 1.25),
                "h" => self.go_home(),
                "b" => self.toggle_dark(),
                d if d.len() == 1 && d.as_bytes()[0].is_ascii_digit() => {
                    self.color = (d.as_bytes()[0] - b'0' + 9) as usize % 10;
                    self.request_redraw();
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn toggle_dark(&mut self) {
        self.dark = !self.dark;
        self.scene.paper = if self.dark { scene::BLACK } else { scene::PAPER };
        // Keep the ink visible: swap black ink for white, or back.
        self.color = match (self.dark, self.color) {
            (true, 0) => 8,
            (false, 8) => 0,
            (_, c) => c,
        };
        self.request_redraw();
    }

    fn set_brush(&mut self, r: f64) {
        self.brush = r.clamp(0.5, 200.0);
        self.request_redraw();
    }

    fn go_home(&mut self) {
        if self.draft.is_none() {
            self.cam = self.home;
            self.zoom_pending = 0.0;
            self.request_redraw();
        }
    }

    fn touch(&mut self, id: usize, phase: Touch, p: DVec2) {
        let index = self.touches.iter().position(|t| t.0 == id);
        match phase {
            Touch::Down => {
                // With the pen at the screen, a touch is the hand holding it.
                if self.pen_near || index.is_some() {
                    return;
                }
                self.touches.push((id, p));
                match self.touches.len() {
                    1 => self.start_stroke(p, Tool::Finger, PALETTE[self.color]),
                    // A second finger means the first was the start of a pinch.
                    2 => self.cancel_stroke(Tool::Finger),
                    _ => {}
                }
            }
            Touch::Move => {
                let Some(i) = index else { return };
                let old = self.touches[i].1;
                self.touches[i].1 = p;
                if self.touches.len() == 1 {
                    self.extend_stroke(p, Tool::Finger);
                } else if self.touches.len() == 2 {
                    let other = self.touches[1 - i].1;
                    let (before, after) = ((old + other) * 0.5, (p + other) * 0.5);
                    self.pan(after - before);
                    let (d0, d1) = (old.distance(other), p.distance(other));
                    if d0 > 8.0 && d1 > 8.0 {
                        self.zoom_at(after, d1 / d0);
                    }
                }
            }
            Touch::Up | Touch::Cancel => {
                let Some(i) = index else { return };
                self.touches.remove(i);
                if self.touches.is_empty() {
                    match phase {
                        Touch::Up => self.end_stroke(Tool::Finger),
                        _ => self.cancel_stroke(Tool::Finger),
                    }
                }
            }
        }
    }

    /// The pen came within range of the screen, or left it.
    fn pen_proximity(&mut self, near: bool) {
        self.pen_near = near;
        if near {
            // Anything a finger was doing was the hand arriving.
            self.cancel_stroke(Tool::Finger);
            self.touches.clear();
        } else {
            self.end_stroke(Tool::Pen);
            self.pen_pan = false;
        }
    }

    fn pen_button(&mut self, kind: TabletToolKind, button: TabletToolButton, pressed: bool, p: DVec2) {
        match button {
            TabletToolButton::Contact if pressed && !self.pen_pan => {
                // The eraser end of a pen paints with the paper colour.
                let color = if matches!(kind, TabletToolKind::Eraser) { scene::PAPER } else { PALETTE[self.color] };
                self.start_stroke(p, Tool::Pen, color);
            }
            TabletToolButton::Contact => self.end_stroke(Tool::Pen),
            TabletToolButton::Barrel => self.pen_pan = pressed && self.draft.is_none(),
            _ => {}
        }
    }

    fn mouse_button(&mut self, button: MouseButton, pressed: bool) {
        match button {
            MouseButton::Left if pressed && self.space => self.panning = true,
            MouseButton::Left if pressed => {
                if self.touches.is_empty() {
                    self.start_stroke(self.cursor, Tool::Mouse, PALETTE[self.color]);
                }
            }
            MouseButton::Left => {
                self.panning = false;
                self.end_stroke(Tool::Mouse);
            }
            MouseButton::Middle | MouseButton::Right => {
                self.panning = pressed && self.draft.is_none();
            }
            _ => {}
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        if let Some(v) = &mut self.view
            && width > 0
            && height > 0
        {
            v.config.width = width;
            v.config.height = height;
            v.surface.configure(&v.gpu.device, &v.config);
            v.window.request_redraw();
        }
    }

    fn redraw(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.view.is_none() {
            return;
        }
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f64().min(0.05);
        self.last_frame = now;
        let mut animating = false;
        if self.zoom_pending.abs() > 1e-3 {
            let step = self.zoom_pending * (1.0 - (-dt * 14.0).exp());
            self.zoom_pending -= step;
            self.zoom_at(self.cursor, step.exp());
            animating = true;
        } else {
            self.zoom_pending = 0.0;
        }

        let size = self.size();
        self.scene.build(&mut self.doc, &self.cam, size, self.draft.as_ref());
        let text = hud::zoom_text(self.zoom_log10());
        let (ui, brush) = (self.ui_scale(), self.brush_px());
        hud::draw(&mut self.scene, size, ui, &text, brush, PALETTE[self.color], self.dark);

        let v = self.view.as_mut().unwrap();
        let title = format!("infinipad - zoom {text}");
        if title != self.title {
            v.window.set_title(&title);
            self.title = title;
        }

        use wgpu::CurrentSurfaceTexture as Frame;
        let (frame, stale) = match v.surface.get_current_texture() {
            Frame::Success(f) => (f, false),
            Frame::Suboptimal(f) => (f, true),
            Frame::Outdated | Frame::Lost => {
                v.surface.configure(&v.gpu.device, &v.config);
                v.window.request_redraw();
                return;
            }
            // Hidden or busy: try again on the next redraw.
            _ => return,
        };
        let target = frame.texture.create_view(&Default::default());
        v.gpu.render(&target, (v.config.width, v.config.height), &self.scene);
        v.window.pre_present_notify();
        v.gpu.queue.present(frame);
        if stale {
            v.surface.configure(&v.gpu.device, &v.config);
        }
        if animating {
            v.window.request_redraw();
        }

        if let Some(n) = &mut self.frames_left {
            *n = n.saturating_sub(1);
            if *n == 0 {
                event_loop.exit();
            } else {
                v.window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.view.is_some() {
            return;
        }
        let wayland = WindowAttributesWayland::default().with_name("infinipad", "infinipad");
        let attrs = WindowAttributes::default().with_title("infinipad").with_platform_attributes(Box::new(wayland));
        let window: Arc<dyn Window> = Arc::from(event_loop.create_window(attrs).expect("create window"));
        window.set_cursor(CursorIcon::Crosshair.into());

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
            Box::new(event_loop.owned_display_handle()),
        ));
        let surface = instance.create_surface(window.clone()).expect("create surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .expect("no suitable GPU");
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).expect("open GPU device");

        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| !f.has_srgb_suffix()).unwrap_or(caps.formats[0]);
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes[0]
        };
        let size = window.surface_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            // One frame in flight: the least lag between the hand and the ink.
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&device, &config);
        self.cursor = DVec2::new(config.width as f64, config.height as f64) * 0.5;
        self.view = Some(View { window, surface, config, gpu: Gpu::new(device, queue, format) });
        self.request_redraw();
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::SurfaceResized(size) => self.resize(size.width, size.height),
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                self.key(&event.logical_key, event.state == ElementState::Pressed);
            }
            WindowEvent::PointerMoved { position, source, .. } => {
                let p = DVec2::new(position.x, position.y);
                match source {
                    PointerSource::Touch { finger_id, .. } => self.touch(finger_id.into_raw(), Touch::Move, p),
                    // The mouse and the pen both move the pointer.
                    source => {
                        let p = p.clamp(DVec2::ZERO, self.size());
                        let delta = p - self.cursor;
                        self.cursor = p;
                        let pen = matches!(source, PointerSource::TabletTool { .. });
                        if self.panning || (pen && self.pen_pan) {
                            self.pan(delta);
                        } else {
                            self.extend_stroke(p, if pen { Tool::Pen } else { Tool::Mouse });
                        }
                    }
                }
            }
            WindowEvent::PointerButton { state, position, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let p = DVec2::new(position.x, position.y);
                match button {
                    ButtonSource::Mouse(button) => self.mouse_button(button, pressed),
                    ButtonSource::Touch { finger_id, .. } => {
                        self.touch(finger_id.into_raw(), if pressed { Touch::Down } else { Touch::Up }, p);
                    }
                    ButtonSource::TabletTool { kind, button, .. } => {
                        self.cursor = p.clamp(DVec2::ZERO, self.size());
                        self.pen_button(kind, button, pressed, self.cursor);
                    }
                    _ => {}
                }
            }
            WindowEvent::PointerEntered { kind: PointerKind::TabletTool(_), .. } => self.pen_proximity(true),
            WindowEvent::PointerLeft { kind, position, .. } => match kind {
                PointerKind::TabletTool(_) => self.pen_proximity(false),
                // A touch that ended normally is already gone; this catches cancelled ones.
                PointerKind::Touch(finger_id) => {
                    let p = position.map_or(DVec2::ZERO, |p| DVec2::new(p.x, p.y));
                    self.touch(finger_id.into_raw(), Touch::Cancel, p);
                }
                _ => {}
            },
            WindowEvent::MouseWheel { delta, .. } => match delta {
                MouseScrollDelta::LineDelta(_, y) => self.zoom_smooth(y as f64 * ZOOM_STEP),
                // Touchpad: two fingers slide the canvas, with Ctrl they zoom.
                MouseScrollDelta::PixelDelta(d) => {
                    if self.mods.control_key() {
                        self.zoom_at(self.cursor, (d.y * 0.01).exp());
                    } else {
                        self.pan(DVec2::new(d.x, d.y));
                    }
                }
                _ => {}
            },
            WindowEvent::PinchGesture { delta, .. } => self.zoom_at(self.cursor, 1.0 + delta),
            _ => {}
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dark = args.iter().any(|a| a == "--dark");
    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        return snapshot::run(args.get(i + 1).expect("--snapshot needs a directory"), dark);
    }
    let event_loop = EventLoop::new().expect("start event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    event_loop.run_app(Box::new(App::new(dark))).expect("event loop");
}
