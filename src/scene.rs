//! Turns the document, as seen by a camera, into a flat list of capsules for the GPU.
//!
//! Everything here is in pixels relative to the centre of the view, y down.

use bytemuck::{Pod, Zeroable};
use glam::DVec2;

use crate::doc::{Camera, Doc, Geom, Inh, NodeId, Draft, Rgba, Seg, Stroke, Z_MIN};
use crate::geom::{Capsule, Far};

/// The light background. Strokes stored in this colour are "paper": they are drawn in
/// whatever the background currently is, so erasing survives a change of background.
pub const PAPER: Rgba = [246, 243, 234, 255];
pub const BLACK: Rgba = [0, 0, 0, 255];

/// Capsules with a larger radius than this (in pixels) are drawn in the far form.
const FAR_PX: f64 = 16384.0;
/// Cells smaller than this on screen are skipped: their strokes are under a pixel.
const LOD_PX: f64 = Z_MIN / 4096.0;
/// Points closer together than this on screen are merged.
const MERGE_PX: f64 = 0.75;

pub const FLAG_FAR: u32 = 1;
/// The capsule continues a stroke: the disc at its start is already drawn.
pub const FLAG_JOIN: u32 = 2;

/// One capsule, laid out for the shader (see `shader.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct Instance {
    /// Plain: a.xy, b.xy. Far: e.xy, ta, tb.
    pub p0: [f32; 4],
    /// Plain: radius. Far: side, sn.xy, k.
    pub p1: [f32; 4],
    /// Far: da, va.xy.
    pub p2: [f32; 4],
    /// Far: db, vb.xy.
    pub p3: [f32; 4],
    pub color: Rgba,
    pub flags: u32,
}

pub struct Scene {
    /// The background colour: `PAPER` or `BLACK`.
    pub paper: Rgba,
    /// What the view is cleared to (the paper, or a stroke that covers the view).
    pub bg: Rgba,
    pub inst: Vec<Instance>,
    half: DVec2,
    /// Half the view's diagonal.
    reach: f64,
}

impl Scene {
    pub fn new() -> Scene {
        Scene { paper: PAPER, bg: PAPER, inst: Vec::new(), half: DVec2::ONE, reach: 1.0 }
    }

    /// An opaque shape hides everything drawn before it.
    fn cover(&mut self, color: Rgba) {
        self.inst.clear();
        self.bg = self.tint(color);
    }

    /// Paper-coloured strokes follow the current background.
    fn tint(&self, color: Rgba) -> Rgba {
        if color == PAPER { self.paper } else { color }
    }

    /// Draw a capsule given in pixels.
    pub fn capsule(&mut self, a: DVec2, b: DVec2, r: f64, color: Rgba, join: bool) {
        let color = self.tint(color);
        let pad = r + 1.0;
        if (a.min(b) - pad).cmpgt(self.half).any() || (a.max(b) + pad).cmplt(-self.half).any() {
            return;
        }
        let cap = Capsule { a, b, r };
        if r > self.reach {
            let d = cap.sdf(DVec2::ZERO);
            if d > self.reach + 1.0 {
                return;
            }
            if d < -self.reach - 1.0 && color[3] == 255 {
                return self.cover(color);
            }
        }
        if r > FAR_PX {
            return self.far(&Far::from_capsule(&cap, DVec2::ZERO), color, join);
        }
        // Thinner than a pixel: keep it a pixel wide and fade it instead.
        let (r, color) = if r < 0.5 {
            (0.5, [color[0], color[1], color[2], (color[3] as f64 * r * 2.0).round() as u8])
        } else {
            (r, color)
        };
        // Keep the numbers small enough for the GPU's 32-bit floats.
        let (a, b) = if a.abs().max(b.abs()).max_element() > 30000.0 {
            match clip_segment(a, b, self.half + r + 4.0) {
                Some(ab) => ab,
                None => return,
            }
        } else {
            (a, b)
        };
        self.inst.push(Instance {
            p0: [a.x as f32, a.y as f32, b.x as f32, b.y as f32],
            p1: [r as f32, 0.0, 0.0, 0.0],
            p2: [0.0; 4],
            p3: [0.0; 4],
            color,
            flags: if join { FLAG_JOIN } else { 0 },
        });
    }

    /// Draw a capsule given in the far form, in pixels relative to the view centre.
    fn far(&mut self, f: &Far, color: Rgba, join: bool) {
        let color = self.tint(color);
        let d = f.sdf(DVec2::ZERO);
        if d > self.reach + 1.0 {
            return;
        }
        if d < -self.reach - 1.0 && color[3] == 255 {
            return self.cover(color);
        }
        let c = |x: f64| x.clamp(-1e18, 1e18) as f32;
        self.inst.push(Instance {
            p0: [f.e.x as f32, f.e.y as f32, c(f.ta), c(f.tb)],
            p1: [c(f.side), f.sn.x as f32, f.sn.y as f32, f.k as f32],
            p2: [c(f.da), f.va.x as f32, f.va.y as f32, 0.0],
            p3: [c(f.db), f.vb.x as f32, f.vb.y as f32, 0.0],
            color,
            flags: FLAG_FAR | if join { FLAG_JOIN } else { 0 },
        });
    }

    /// Draw a stroke whose cell origin is at `base` pixels, with `scale` pixels per unit.
    fn stroke(&mut self, s: &Stroke, base: DVec2, scale: f64) {
        let (lo, hi) = (base + s.min * scale, base + s.max * scale);
        if lo.cmpgt(self.half).any() || hi.cmplt(-self.half).any() {
            return;
        }
        if (hi - lo).max_element() < 0.35 {
            return;
        }
        let r = s.r * scale;
        let mut prev = base + s.pts[0] * scale;
        if s.pts.len() == 1 {
            return self.capsule(prev, prev, r, s.color, false);
        }
        let last = s.pts.len() - 1;
        let mut join = false;
        for (i, p) in s.pts.iter().enumerate().skip(1) {
            let p = base + *p * scale;
            if i < last && p.distance_squared(prev) < MERGE_PX * MERGE_PX {
                continue;
            }
            self.capsule(prev, p, r, s.color, join);
            join = true;
            prev = p;
        }
    }

    fn inherited(&mut self, seg: &Seg, cam: &Camera) {
        let join = seg.seg > 0;
        match &seg.geom {
            Geom::Near(c) => self.capsule(
                (c.a - cam.center) * cam.zoom,
                (c.b - cam.center) * cam.zoom,
                c.r * cam.zoom,
                seg.stroke.color,
                join,
            ),
            Geom::Far(f) => {
                let f = f.recenter(cam.center - 0.5).scaled(cam.zoom);
                self.far(&f, seg.stroke.color, join);
            }
        }
    }

    /// Rebuild the list for the given camera and view size (in pixels).
    pub fn build(&mut self, doc: &mut Doc, cam: &Camera, size: DVec2, draft: Option<&Draft>) {
        self.inst.clear();
        self.bg = self.paper;
        self.half = size * 0.5;
        self.reach = self.half.length();

        enum Item<'a> {
            Cover(Rgba),
            Seg(&'a Seg),
            Stroke(&'a Stroke, DVec2, f64),
        }
        let mut items: Vec<(u64, u32, Item)> = Vec::new();

        // Strokes from shallower levels.
        let inherited = doc.inherited(cam.cell);
        for inh in inherited.iter() {
            match inh {
                Inh::Cover { seq, color } => items.push((*seq, 0, Item::Cover(*color))),
                Inh::Whole(w) => {
                    let base = (-w.origin - cam.center) * cam.zoom;
                    items.push((w.stroke.seq, 0, Item::Stroke(&w.stroke, base, w.scale * cam.zoom)));
                }
                Inh::Seg(s) => items.push((s.stroke.seq, s.seg, Item::Seg(s))),
            }
        }

        // Strokes at the camera's level and deeper. A stroke can reach one cell beyond
        // its home, so look one cell further than the view in every direction.
        let reach = self.half / cam.zoom;
        let (vmin, vmax) = (cam.center - reach, cam.center + reach);
        let doc = &*doc;
        let mut found: Vec<(NodeId, DVec2, f64)> = Vec::new();
        for dy in vmin.y.floor() as i64 - 1..=vmax.y.floor() as i64 + 1 {
            for dx in vmin.x.floor() as i64 - 1..=vmax.x.floor() as i64 + 1 {
                if let Some(n) = doc.find(cam.cell, dx, dy) {
                    visible(doc, n, DVec2::new(dx as f64, dy as f64), 1.0, cam, vmin, vmax, &mut found);
                }
            }
        }
        for &(n, origin, size) in &found {
            let base = (origin - cam.center) * cam.zoom;
            for s in doc.strokes(n) {
                items.push((s.seq, 0, Item::Stroke(s, base, size * cam.zoom)));
            }
        }
        if let Some(draft) = draft {
            let base = (draft.origin - cam.center) * cam.zoom;
            items.push((draft.stroke.seq, 0, Item::Stroke(&draft.stroke, base, cam.zoom)));
        }

        items.sort_by_key(|i| (i.0, i.1));
        for (_, _, item) in &items {
            match item {
                Item::Cover(color) => self.cover(*color),
                Item::Seg(s) => self.inherited(s, cam),
                Item::Stroke(s, base, scale) => self.stroke(s, *base, *scale),
            }
        }
    }
}

/// Collect the cells at and below `n` that could have something visible.
/// `origin` and `size` place the cell in the camera cell's coordinates.
#[allow(clippy::too_many_arguments)]
fn visible(
    doc: &Doc,
    n: NodeId,
    origin: DVec2,
    size: f64,
    cam: &Camera,
    vmin: DVec2,
    vmax: DVec2,
    out: &mut Vec<(NodeId, DVec2, f64)>,
) {
    if size * cam.zoom < LOD_PX {
        return;
    }
    if (origin - size).cmpgt(vmax).any() || (origin + 2.0 * size).cmplt(vmin).any() {
        return;
    }
    out.push((n, origin, size));
    let half = size * 0.5;
    for (i, child) in doc.children(n).into_iter().enumerate() {
        if let Some(c) = child {
            let slot = DVec2::new((i % 2) as f64, (i / 2) as f64);
            visible(doc, c, origin + slot * half, half, cam, vmin, vmax, out);
        }
    }
}

/// The part of segment a-b inside the box of half-size `half` around the origin.
fn clip_segment(a: DVec2, b: DVec2, half: DVec2) -> Option<(DVec2, DVec2)> {
    let d = b - a;
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for axis in 0..2 {
        let (p, v, h) = (a[axis], d[axis], half[axis]);
        if v == 0.0 {
            if p.abs() > h {
                return None;
            }
            continue;
        }
        let (u0, u1) = ((-h - p) / v, (h - p) / v);
        t0 = t0.max(u0.min(u1));
        t1 = t1.min(u0.max(u1));
    }
    (t0 <= t1).then(|| (a + d * t0, a + d * t1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::pow2;

    const INK: Rgba = [20, 20, 20, 255];
    const SIZE: DVec2 = DVec2::new(800.0, 600.0);

    /// What the fragment shader computes, in the same 32-bit arithmetic.
    fn disc(d: f32, v: [f32; 2], k: f32, w: [f32; 2]) -> f32 {
        let g = 1.0 + k * d;
        let num = d * (1.0 + g) + 2.0 * g * (v[0] * w[0] + v[1] * w[1]) + k * (w[0] * w[0] + w[1] * w[1]);
        let (x, y) = (v[0] * g + w[0] * k, v[1] * g + w[1] * k);
        num / ((x * x + y * y).sqrt() + 1.0)
    }

    fn shade(i: &Instance, p: [f32; 2]) -> f32 {
        let (d, dj);
        if i.flags & FLAG_FAR != 0 {
            let k = i.p1[3];
            let along = i.p0[0] * p[0] + i.p0[1] * p[1];
            dj = disc(i.p2[0], [i.p2[1], i.p2[2]], k, p);
            d = if i.p0[2] + along <= 0.0 {
                dj
            } else if i.p0[3] + along >= 0.0 {
                disc(i.p3[0], [i.p3[1], i.p3[2]], k, p)
            } else {
                let x = i.p1[0] + i.p1[1] * p[0] + i.p1[2] * p[1];
                if k * x >= -1.0 { x } else { -2.0 / k - x }
            };
        } else {
            let (pa, ba) = ([p[0] - i.p0[0], p[1] - i.p0[1]], [i.p0[2] - i.p0[0], i.p0[3] - i.p0[1]]);
            let h = ((pa[0] * ba[0] + pa[1] * ba[1]) / (ba[0] * ba[0] + ba[1] * ba[1]).max(1e-12)).clamp(0.0, 1.0);
            let (x, y) = (pa[0] - ba[0] * h, pa[1] - ba[1] * h);
            d = (x * x + y * y).sqrt() - i.p1[0];
            dj = (pa[0] * pa[0] + pa[1] * pa[1]).sqrt() - i.p1[0];
        }
        let cov = (0.5 - d).clamp(0.0, 1.0);
        let a = i.color[3] as f32 / 255.0;
        if i.flags & FLAG_JOIN != 0 {
            let cj = (0.5 - dj).clamp(0.0, 1.0);
            (a * (cov - cj) / (1.0 - a * cj).max(1e-4)).max(0.0)
        } else {
            a * cov
        }
    }

    /// How much ink is at pixel `p` (0 = paper, 1 = solid), on a paper background.
    fn ink(scene: &Scene, p: DVec2) -> f32 {
        let mut dark = if scene.bg == PAPER { 0.0 } else { 1.0 };
        for i in &scene.inst {
            let a = shade(i, [p.x as f32, p.y as f32]);
            dark = dark * (1.0 - a) + a;
        }
        dark
    }

    fn zoom(doc: &mut Doc, cam: &mut Camera, levels: i32) {
        for _ in 0..levels.abs() {
            cam.zoom *= if levels > 0 { 2.0 } else { 0.5 };
            doc.normalize(cam);
        }
    }

    #[test]
    fn an_edge_looks_the_same_at_every_depth() {
        // A slanted stroke whose edge passes exactly through the view centre.
        let (mut doc, mut cam) = Doc::new();
        let u = pow2(-12);
        let mid = DVec2::new(0.5 + 3.0 * u, 0.5 - 4.0 * u);
        let half = DVec2::new(4.0, 3.0) * pow2(-4);
        let mut draft = doc.begin(&cam, mid - half, 5.0 * u, INK);
        draft.add(mid + half);
        doc.commit(draft);
        cam.center = DVec2::new(0.5, 0.5);
        doc.normalize(&mut cam);

        let normal = DVec2::new(-0.6, 0.8);
        let mut scene = Scene::new();
        for depth in 0..1200 {
            scene.build(&mut doc, &cam, SIZE, None);
            for along in [-250.0, 0.0, 250.0] {
                let on_edge = DVec2::new(0.8, 0.6) * along;
                let at = |off: f64| ink(&scene, on_edge + normal * off);
                assert!((at(0.0) - 0.5).abs() < 0.02, "depth {depth}: edge ink {}", at(0.0));
                assert!(at(3.0) < 0.001, "depth {depth}: ink outside the stroke");
                assert!(at(-3.0) > 0.999, "depth {depth}: gap inside the stroke");
            }
            zoom(&mut doc, &mut cam, 1);
        }
    }

    #[test]
    fn strokes_join_without_seams_or_blobs() {
        let mut scene = Scene::new();
        scene.half = SIZE * 0.5;
        scene.reach = scene.half.length();
        let mut s = Stroke::new(1, INK, 6.0, DVec2::new(-100.0, 0.0));
        s.push(DVec2::new(0.0, 0.0));
        s.push(DVec2::new(80.0, 60.0));
        scene.stroke(&s, DVec2::ZERO, 1.0);
        assert_eq!(scene.inst.len(), 2);
        // Solid right through the joint, and a clean half-covered edge beside it.
        for p in [DVec2::ZERO, DVec2::new(-3.0, 2.0), DVec2::new(4.0, 3.0), DVec2::new(0.0, 5.4)] {
            assert!((ink(&scene, p) - 1.0).abs() < 1e-3, "seam at {p}: {}", ink(&scene, p));
        }
        assert!((ink(&scene, DVec2::new(-20.0, 6.0)) - 0.5).abs() < 0.01);
        // A faded hairline must not get darker where its segments overlap.
        scene.inst.clear();
        let mut thin = Stroke::new(2, INK, 0.2, DVec2::new(-100.0, 0.0));
        thin.push(DVec2::new(0.0, 0.0));
        thin.push(DVec2::new(100.0, 0.0));
        scene.stroke(&thin, DVec2::ZERO, 1.0);
        let body = ink(&scene, DVec2::new(-50.0, 0.0));
        let joint = ink(&scene, DVec2::ZERO);
        assert!((body - 0.4).abs() < 0.01 && (joint - body).abs() < 0.01, "{body} vs {joint}");
    }

    #[test]
    fn tiny_worlds_show_then_fade_out() {
        let (mut doc, mut cam) = Doc::new();
        zoom(&mut doc, &mut cam, 300);
        let mut draft = doc.begin(&cam, cam.at(DVec2::new(-200.0, 0.0)), 8.0 / cam.zoom, INK);
        draft.add(cam.at(DVec2::new(200.0, 0.0)));
        doc.commit(draft);
        let mut scene = Scene::new();

        scene.build(&mut doc, &cam, SIZE, None);
        assert!(ink(&scene, DVec2::ZERO) > 0.99);
        // Three levels out it is an eighth of the size, and still there.
        zoom(&mut doc, &mut cam, -3);
        scene.build(&mut doc, &cam, SIZE, None);
        assert!(ink(&scene, DVec2::ZERO) > 0.99);
        assert!(ink(&scene, DVec2::new(40.0, 0.0)) < 0.01);
        // Far enough out it is gone.
        zoom(&mut doc, &mut cam, -20);
        scene.build(&mut doc, &cam, SIZE, None);
        assert!(scene.inst.is_empty());
        // Back in, past where it was drawn: now it fills the view.
        zoom(&mut doc, &mut cam, 23 + 40);
        scene.build(&mut doc, &cam, SIZE, None);
        assert!(scene.inst.is_empty() && scene.bg == INK);
    }

    #[test]
    fn later_strokes_hide_earlier_ones_across_levels() {
        let (mut doc, mut cam) = Doc::new();
        let red: Rgba = [200, 0, 0, 255];
        // A small mark, drawn deep.
        zoom(&mut doc, &mut cam, 5);
        let mut draft = doc.begin(&cam, cam.at(DVec2::new(-20.0, 0.0)), 4.0 / cam.zoom, INK);
        draft.add(cam.at(DVec2::new(20.0, 0.0)));
        doc.commit(draft);
        // Then a big red blob over it, drawn from further out.
        zoom(&mut doc, &mut cam, -5);
        let draft = doc.begin(&cam, cam.center, 40.0 / cam.zoom, red);
        doc.commit(draft);
        // Zoomed back in, the blob covers the view and the mark under it is gone.
        zoom(&mut doc, &mut cam, 5);
        let mut scene = Scene::new();
        scene.build(&mut doc, &cam, SIZE, None);
        assert!(scene.inst.is_empty() && scene.bg == red, "{} left", scene.inst.len());
    }

    /// Rough timings for a busy canvas: `cargo test --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn timing() {
        use std::time::Instant;
        let size = DVec2::new(2880.0, 1800.0);
        let (mut doc, mut cam) = Doc::new();
        let mut seed = 7u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut points = 0;
        for _ in 0..4000 {
            let mut p = DVec2::new(rnd() - 0.5, rnd() - 0.5) * size;
            let mut dir = rnd() * 6.28;
            let mut draft = doc.begin(&cam, cam.at(p), (1.0 + rnd() * 3.0) / cam.zoom, INK);
            for _ in 0..150 {
                dir += (rnd() - 0.5) * 0.6;
                p += DVec2::new(dir.cos(), dir.sin()) * 3.0;
                draft.add(cam.at(p));
                points += 1;
            }
            doc.commit(draft);
        }
        let mut scene = Scene::new();
        let mut report = |what: &str, doc: &mut Doc, cam: &Camera| {
            let t = Instant::now();
            scene.build(doc, cam, size, None);
            let first = t.elapsed();
            let t = Instant::now();
            scene.build(doc, cam, size, None);
            println!("{what}: {} shapes, first frame {first:.2?}, next {:.2?}", scene.inst.len(), t.elapsed());
        };
        println!("{points} points in 4000 strokes");
        report("where it was drawn", &mut doc, &cam);
        for (levels, what) in [(1, "2x in"), (3, "16x in"), (6, "1000x in"), (40, "1e15x in"), (-56, "64x out")] {
            zoom(&mut doc, &mut cam, levels);
            report(what, &mut doc, &cam);
        }
    }
}
