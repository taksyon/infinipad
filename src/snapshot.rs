//! `infinipad --snapshot <dir>`: draws a scripted picture without a window and saves
//! PNGs at several depths. Used to check the renderer by eye.

use std::fs::File;
use std::io::BufWriter;

use glam::DVec2;

use crate::doc::{Camera, Doc, Rgba};
use crate::gpu::Gpu;
use crate::hud;
use crate::scene::{BLACK, Scene};

const SIZE: (u32, u32) = (1000, 700);

struct Shot {
    gpu: Gpu,
    texture: wgpu::Texture,
    doc: Doc,
    cam: Camera,
    home_zoom: f64,
    scene: Scene,
    dir: String,
}

impl Shot {
    fn size(&self) -> DVec2 {
        DVec2::new(SIZE.0 as f64, SIZE.1 as f64)
    }

    /// Draw a polyline given in pixels from the view centre.
    fn draw(&mut self, pts: &[DVec2], r: f64, color: Rgba) {
        let mut draft = self.doc.begin(&self.cam, self.cam.at(pts[0]), r / self.cam.zoom, color);
        for p in &pts[1..] {
            draft.add(self.cam.at(*p));
        }
        self.doc.commit(draft);
    }

    /// Zoom by 2^levels around pixel `p`.
    fn zoom(&mut self, p: DVec2, levels: f64) {
        let steps = levels.abs().ceil().max(1.0) as usize;
        let factor = 2f64.powf(levels / steps as f64);
        for _ in 0..steps {
            self.cam.center += p / self.cam.zoom * (1.0 - 1.0 / factor);
            self.cam.zoom *= factor;
            self.doc.normalize(&mut self.cam);
        }
    }

    /// Distance in pixels from the view centre to the nearest edge of a stroke from a
    /// shallower level (negative inside it).
    fn edge(&mut self) -> f64 {
        let cam = self.cam;
        let near = self.doc.inherited(cam.cell).iter().map(|i| i.sdf(cam.center)).fold(f64::INFINITY, f64::min);
        near * cam.zoom
    }

    fn save(&mut self, name: &str) {
        let size = self.size();
        self.scene.build(&mut self.doc, &self.cam, size, None);
        let shapes = self.scene.inst.len();
        let log2 = self.doc.level(self.cam.cell) as f64 + (self.cam.zoom / self.home_zoom).log2();
        let text = hud::zoom_text(log2 * std::f64::consts::LOG10_2);
        let dark = self.scene.paper == BLACK;
        hud::draw(&mut self.scene, size, 1.0, &text, 3.0, [27, 27, 31, 255], dark);

        let view = self.texture.create_view(&Default::default());
        self.gpu.render(&view, SIZE, &self.scene);

        let row = (SIZE.0 * 4).next_multiple_of(256);
        let buffer = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (row * SIZE.1) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            self.texture.size(),
        );
        self.gpu.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("map"));
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
        let data = buffer.slice(..).get_mapped_range().expect("mapped");
        let mut pixels = Vec::with_capacity((SIZE.0 * SIZE.1 * 4) as usize);
        for y in 0..SIZE.1 {
            let start = (y * row) as usize;
            pixels.extend_from_slice(&data[start..start + SIZE.0 as usize * 4]);
        }

        let path = format!("{}/{name}.png", self.dir);
        let file = BufWriter::new(File::create(&path).expect("create png"));
        let mut enc = png::Encoder::new(file, SIZE.0, SIZE.1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&pixels).unwrap();
        println!("{path}: zoom {text}, {shapes} shapes");
    }
}

fn circle(c: DVec2, r: f64, n: usize) -> Vec<DVec2> {
    (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64 * std::f64::consts::TAU;
            c + DVec2::new(t.cos(), t.sin()) * r
        })
        .collect()
}

/// A little scene: sun, hills, a house with a door.
fn world(s: &mut Shot, ink: Rgba) {
    let p = DVec2::new;
    s.draw(&circle(p(-260.0, -190.0), 45.0, 48), 5.0, [240, 140, 0, 255]);
    for i in 0..8 {
        let t = i as f64 / 8.0 * std::f64::consts::TAU;
        let d = p(t.cos(), t.sin());
        s.draw(&[p(-260.0, -190.0) + d * 62.0, p(-260.0, -190.0) + d * 88.0], 3.0, [240, 140, 0, 255]);
    }
    let hills: Vec<DVec2> = (0..=120)
        .map(|i| {
            let x = -480.0 + i as f64 * 8.0;
            p(x, 150.0 - 60.0 * (x / 130.0).sin() - 25.0 * (x / 47.0).cos())
        })
        .collect();
    s.draw(&hills, 4.0, [47, 158, 68, 255]);
    s.draw(&[p(-60.0, 90.0), p(-60.0, -30.0), p(100.0, -30.0), p(100.0, 90.0), p(-60.0, 90.0)], 4.0, ink);
    s.draw(&[p(-85.0, -30.0), p(20.0, -120.0), p(125.0, -30.0)], 4.0, [224, 49, 49, 255]);
    s.draw(&[p(10.0, 90.0), p(10.0, 30.0), p(50.0, 30.0), p(50.0, 90.0)], 3.0, ink);
    // Fine detail: hatching, and hairlines of several widths.
    for i in 0..14 {
        let x = 200.0 + i as f64 * 9.0;
        s.draw(&[p(x, -40.0), p(x + 40.0, 40.0)], 0.4 + i as f64 * 0.15, ink);
    }
    // A fast scribble with sharp turns.
    let scribble: Vec<DVec2> =
        (0..40).map(|i| p(230.0 + i as f64 * 5.0, -170.0 + if i % 2 == 0 { -30.0 } else { 30.0 })).collect();
    s.draw(&scribble, 2.0, [25, 113, 194, 255]);
}

pub fn run(dir: &str, dark: bool) {
    std::fs::create_dir_all(dir).expect("create output directory");
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).expect("no GPU adapter");
    println!("adapter: {}", adapter.get_info().name);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&Default::default())).expect("no GPU device");
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: SIZE.0, height: SIZE.1, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let (doc, cam) = Doc::new();
    let mut s = Shot {
        gpu: Gpu::new(device, queue, format),
        texture,
        doc,
        cam,
        home_zoom: cam.zoom,
        scene: Scene::new(),
        dir: dir.to_string(),
    };
    let ink: Rgba = if dark { [255, 255, 255, 255] } else { [27, 27, 31, 255] };
    if dark {
        s.scene.paper = BLACK;
    }
    let p = DVec2::new;

    world(&mut s, ink);
    // An eraser stroke through the roof: it must match the background.
    s.draw(&[p(-40.0, -110.0), p(90.0, -50.0)], 6.0, crate::scene::PAPER);
    // A big blue blob to dive into.
    s.draw(&[p(-250.0, 20.0), p(-200.0, 40.0)], 60.0, [25, 113, 194, 255]);
    s.save("1-home");

    // Its upper edge, 20x closer.
    let axis = p(50.0, 20.0).normalize();
    let out = p(axis.y, -axis.x);
    s.cam.center += (p(-225.0, 30.0) + out * 59.0) / s.cam.zoom;
    s.doc.normalize(&mut s.cam);
    s.zoom(p(0.0, 0.0), 4.3);
    s.save("2-blob-edge-20x");

    // The same edge a trillion trillion times closer: one clean line across the view.
    // Re-aim at the edge as we go, the way a hand would.
    for _ in 0..10 {
        s.zoom(p(0.0, 0.0), 8.0);
        let d = s.edge();
        if d.is_finite() {
            s.cam.center -= out * d / s.cam.zoom;
            s.doc.normalize(&mut s.cam);
        }
    }
    println!("edge is {:.3} px from the centre", s.edge());
    s.save("3-blob-edge-1e25");

    // Slide into the blob and draw a second world on it.
    s.cam.center -= out * 900.0 / s.cam.zoom;
    s.doc.normalize(&mut s.cam);
    world(&mut s, [255, 255, 255, 255]);
    s.save("4-world-inside-blob");

    // Step back: the second world shrinks inside the blob.
    s.zoom(p(0.0, 0.0), -3.0);
    s.save("5-out-8x");
    s.zoom(p(0.0, 0.0), -5.0);
    s.save("6-out-256x");

    // Out the other way: the first world shrinks to a speck, then vanishes.
    s.zoom(p(0.0, 0.0), -76.3);
    s.zoom(p(0.0, 0.0), -3.5);
    s.save("7-first-world-small");
    s.zoom(p(0.0, 0.0), -30.0);
    s.save("8-far-out");
}
