//! The drawing: an endless quadtree of cells.
//!
//! There is no global coordinate system. Every cell covers the unit square in its own
//! coordinates and has four children, each half its size. A stroke is stored in the cell
//! the camera was at when it was drawn, so its numbers are always small. The tree grows
//! downwards when you zoom in and upwards (new roots) when you zoom or pan out.

use std::collections::HashMap;
use std::rc::Rc;

use glam::DVec2;
use num_bigint::{BigInt, Sign};

use crate::geom::{Capsule, Far, fixed_to_f64, pow2};

/// The camera's cell is always between this many pixels wide and twice that,
/// so the view never spans more than a cell.
pub const Z_MIN: f64 = 16384.0;

/// Inherited capsules stay in plain form while their numbers are below this.
const NEAR_MAX: f64 = 65536.0;

/// Radius around a cell's centre that covers the cell and its eight neighbours.
const BLOCK_R: f64 = 2.13;

/// Strokes from up to this many levels above a cell are kept whole. Beyond that only
/// the few segments still near the cell are kept, each placed exactly.
const WHOLE_LEVELS: i64 = 12;

pub type NodeId = usize;
pub type Rgba = [u8; 4];

pub struct Stroke {
    /// Global draw order.
    pub seq: u64,
    pub color: Rgba,
    /// Radius, in the home cell's units.
    pub r: f64,
    pub pts: Vec<DVec2>,
    /// Bounding box, including the radius.
    pub min: DVec2,
    pub max: DVec2,
}

impl Stroke {
    pub fn new(seq: u64, color: Rgba, r: f64, p: DVec2) -> Stroke {
        Stroke { seq, color, r, pts: vec![p], min: p - r, max: p + r }
    }

    pub fn push(&mut self, p: DVec2) {
        self.pts.push(p);
        self.min = self.min.min(p - self.r);
        self.max = self.max.max(p + self.r);
    }

    pub fn segs(&self) -> usize {
        self.pts.len().saturating_sub(1).max(1)
    }

    pub fn capsule(&self, i: usize) -> Capsule {
        Capsule { a: self.pts[i], b: self.pts[(i + 1).min(self.pts.len() - 1)], r: self.r }
    }
}

pub enum Geom {
    /// In the cell's own coordinates.
    Near(Capsule),
    /// Relative to the cell's centre, in the cell's units.
    Far(Far),
}

/// A stroke drawn a few levels up, still small enough to use as it is.
pub struct Whole {
    pub stroke: Rc<Stroke>,
    home: [i8; 2],
    home_level: i64,
    /// This cell's origin measured from the stroke's home cell, in this cell's units.
    pub origin: DVec2,
    /// This cell's units per home cell unit.
    pub scale: f64,
}

/// One segment of a stroke drawn many levels up, as seen from a deep cell.
pub struct Seg {
    pub stroke: Rc<Stroke>,
    pub seg: u32,
    /// Where the stroke's home cell is, relative to this cell's ancestor at that level.
    home: [i8; 2],
    home_level: i64,
    pub geom: Geom,
}

/// What a cell inherits from all the shallower levels.
pub enum Inh {
    /// A stroke so large it hides everything drawn before it around this cell.
    Cover { seq: u64, color: Rgba },
    Whole(Whole),
    Seg(Seg),
}

impl Inh {
    pub fn seq(&self) -> u64 {
        match self {
            Inh::Cover { seq, .. } => *seq,
            Inh::Whole(w) => w.stroke.seq,
            Inh::Seg(s) => s.stroke.seq,
        }
    }

    /// Signed distance from `p` (in the cell's coordinates) to this shape's edge.
    pub fn sdf(&self, p: DVec2) -> f64 {
        match self {
            Inh::Cover { .. } => f64::NEG_INFINITY,
            Inh::Whole(w) => (0..w.stroke.segs())
                .map(|i| {
                    let c = w.stroke.capsule(i);
                    let local = Capsule { a: c.a * w.scale - w.origin, b: c.b * w.scale - w.origin, r: c.r * w.scale };
                    local.sdf(p)
                })
                .fold(f64::INFINITY, f64::min),
            Inh::Seg(s) => match &s.geom {
                Geom::Near(c) => c.sdf(p),
                Geom::Far(f) => f.sdf(p - 0.5),
            },
        }
    }
}

struct Node {
    parent: Option<NodeId>,
    slot: [i64; 2],
    level: i64,
    children: [Option<NodeId>; 4],
    strokes: Vec<Rc<Stroke>>,
    inherited: Option<Rc<Vec<Inh>>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub cell: NodeId,
    /// View centre, in the cell's coordinates.
    pub center: DVec2,
    /// Pixels per cell.
    pub zoom: f64,
}

impl Camera {
    /// Cell coordinates of a pixel offset from the view centre.
    pub fn at(&self, px: DVec2) -> DVec2 {
        self.center + px / self.zoom
    }
}

/// A stroke being drawn.
pub struct Draft {
    home: NodeId,
    /// The home cell's origin, in the camera cell's coordinates.
    pub origin: DVec2,
    pub stroke: Stroke,
}

impl Draft {
    pub fn add(&mut self, q: DVec2) {
        self.stroke.push(q - self.origin);
    }
}

pub struct Doc {
    nodes: Vec<Node>,
    next_seq: u64,
}

impl Doc {
    pub fn new() -> (Doc, Camera) {
        let root = Node {
            parent: None,
            slot: [0, 0],
            level: 0,
            children: [None; 4],
            strokes: Vec::new(),
            inherited: None,
        };
        // A third never lands on a cell border at any depth, so the view starts as far
        // from every border as it can be.
        let cam = Camera { cell: 0, center: DVec2::splat(1.0 / 3.0), zoom: Z_MIN * 1.5 };
        (Doc { nodes: vec![root], next_seq: 1 }, cam)
    }

    pub fn level(&self, n: NodeId) -> i64 {
        self.nodes[n].level
    }

    pub fn strokes(&self, n: NodeId) -> &[Rc<Stroke>] {
        &self.nodes[n].strokes
    }

    pub fn children(&self, n: NodeId) -> [Option<NodeId>; 4] {
        self.nodes[n].children
    }

    /// The parent, growing the tree upwards if this is the root.
    fn ensure_parent(&mut self, n: NodeId) -> NodeId {
        if let Some(p) = self.nodes[n].parent {
            return p;
        }
        let level = self.nodes[n].level - 1;
        // Alternate corners so the tree grows in every direction.
        let s = level.rem_euclid(2);
        let id = self.nodes.len();
        let mut children = [None; 4];
        children[(s * 2 + s) as usize] = Some(n);
        self.nodes.push(Node {
            parent: None,
            slot: [0, 0],
            level,
            children,
            strokes: Vec::new(),
            inherited: None,
        });
        self.nodes[n].parent = Some(id);
        self.nodes[n].slot = [s, s];
        id
    }

    fn child(&mut self, n: NodeId, slot: [i64; 2]) -> NodeId {
        let i = (slot[1] * 2 + slot[0]) as usize;
        if let Some(c) = self.nodes[n].children[i] {
            return c;
        }
        let id = self.nodes.len();
        self.nodes.push(Node {
            parent: Some(n),
            slot,
            level: self.nodes[n].level + 1,
            children: [None; 4],
            strokes: Vec::new(),
            inherited: None,
        });
        self.nodes[n].children[i] = Some(id);
        id
    }

    /// The cell `(dx, dy)` cells away at the same level, created if missing.
    pub fn relative(&mut self, n: NodeId, dx: i64, dy: i64) -> NodeId {
        if dx == 0 && dy == 0 {
            return n;
        }
        let p = self.ensure_parent(n);
        let [i, j] = self.nodes[n].slot;
        let (x, y) = (i + dx, j + dy);
        let pp = self.relative(p, x.div_euclid(2), y.div_euclid(2));
        self.child(pp, [x.rem_euclid(2), y.rem_euclid(2)])
    }

    /// The cell `(dx, dy)` cells away at the same level, if it exists.
    pub fn find(&self, n: NodeId, dx: i64, dy: i64) -> Option<NodeId> {
        if dx == 0 && dy == 0 {
            return Some(n);
        }
        let p = self.nodes[n].parent?;
        let [i, j] = self.nodes[n].slot;
        let (x, y) = (i + dx, j + dy);
        let pp = self.find(p, x.div_euclid(2), y.div_euclid(2))?;
        self.nodes[pp].children[(y.rem_euclid(2) * 2 + x.rem_euclid(2)) as usize]
    }

    /// Move the camera into the cell that holds its centre at the level that fits its zoom.
    pub fn normalize(&mut self, cam: &mut Camera) {
        for _ in 0..4 {
            let d = cam.center.floor();
            if d == DVec2::ZERO {
                break;
            }
            cam.cell = self.relative(cam.cell, d.x as i64, d.y as i64);
            cam.center -= d;
        }
        while cam.zoom >= 2.0 * Z_MIN {
            let s = (cam.center * 2.0).floor().clamp(DVec2::ZERO, DVec2::ONE);
            cam.cell = self.child(cam.cell, [s.x as i64, s.y as i64]);
            cam.center = cam.center * 2.0 - s;
            cam.zoom *= 0.5;
        }
        while cam.zoom < Z_MIN {
            let p = self.ensure_parent(cam.cell);
            let [i, j] = self.nodes[cam.cell].slot;
            cam.center = (cam.center + DVec2::new(i as f64, j as f64)) * 0.5;
            cam.cell = p;
            cam.zoom *= 2.0;
        }
    }

    /// Start a stroke at `q` (camera cell coordinates) with radius `r` (cell units).
    pub fn begin(&mut self, cam: &Camera, q: DVec2, r: f64, color: Rgba) -> Draft {
        let d = q.floor();
        let home = self.relative(cam.cell, d.x as i64, d.y as i64);
        let seq = self.next_seq;
        self.next_seq += 1;
        Draft { home, origin: d, stroke: Stroke::new(seq, color, r, q - d) }
    }

    pub fn commit(&mut self, draft: Draft) -> (NodeId, u64) {
        let seq = draft.stroke.seq;
        self.insert(draft.home, Rc::new(draft.stroke));
        (draft.home, seq)
    }

    pub fn insert(&mut self, n: NodeId, stroke: Rc<Stroke>) {
        let list = &mut self.nodes[n].strokes;
        let at = list.partition_point(|s| s.seq < stroke.seq);
        list.insert(at, stroke);
        self.invalidate_below(self.nodes[n].level);
    }

    pub fn remove(&mut self, n: NodeId, seq: u64) -> Option<Rc<Stroke>> {
        let list = &mut self.nodes[n].strokes;
        let at = list.iter().position(|s| s.seq == seq)?;
        let stroke = list.remove(at);
        self.invalidate_below(self.nodes[n].level);
        Some(stroke)
    }

    /// A change at `level` changes what every deeper cell inherits.
    fn invalidate_below(&mut self, level: i64) {
        for n in &mut self.nodes {
            if n.level > level {
                n.inherited = None;
            }
        }
    }

    /// Everything from shallower levels that can be seen around cell `n`, in draw order.
    pub fn inherited(&mut self, n: NodeId) -> Rc<Vec<Inh>> {
        let mut todo = Vec::new();
        let mut at = Some(n);
        while let Some(c) = at {
            if self.nodes[c].inherited.is_some() {
                break;
            }
            todo.push(c);
            at = self.nodes[c].parent;
        }
        for c in todo.into_iter().rev() {
            let list = self.compute_inherited(c);
            self.nodes[c].inherited = Some(Rc::new(list));
        }
        self.nodes[n].inherited.clone().unwrap()
    }

    /// Integer position of `c` within its `n`-th ancestor, in `c`-sized cells.
    fn cell_pos(&self, mut c: NodeId, n: u64) -> (BigInt, BigInt) {
        let mut x = vec![0u8; n as usize / 8 + 1];
        let mut y = x.clone();
        for t in 0..n as usize {
            let node = &self.nodes[c];
            x[t / 8] |= (node.slot[0] as u8) << (t % 8);
            y[t / 8] |= (node.slot[1] as u8) << (t % 8);
            c = node.parent.expect("ancestor exists");
        }
        (BigInt::from_bytes_le(Sign::Plus, &x), BigInt::from_bytes_le(Sign::Plus, &y))
    }

    fn compute_inherited(&self, c: NodeId) -> Vec<Inh> {
        let Some(p) = self.nodes[c].parent else { return Vec::new() };
        let level = self.nodes[c].level;
        let slot = DVec2::new(self.nodes[c].slot[0] as f64, self.nodes[c].slot[1] as f64);
        let parent_inh = self.nodes[p].inherited.clone().expect("parent computed first");
        let mut cover: Option<(u64, Rgba)> = parent_inh.iter().find_map(|i| match i {
            Inh::Cover { seq, color } => Some((*seq, *color)),
            _ => None,
        });
        let mut out: Vec<Inh> = Vec::new();
        // This cell and its eight neighbours, in this cell's coordinates.
        let (lo, hi) = (DVec2::splat(-1.0), DVec2::splat(2.0));
        // This cell's position relative to each home cell it has strokes from.
        let mut origins: HashMap<(i64, [i8; 2]), (BigInt, BigInt)> = HashMap::new();

        // Place one segment exactly. Far from its stroke's level this is the only
        // way to know where it is.
        let mut place = |out: &mut Vec<Inh>, stroke: &Rc<Stroke>, seg: u32, home: [i8; 2], home_level: i64| {
            let n = (level - home_level) as u64;
            let (x, y) = origins.entry((home_level, home)).or_insert_with(|| {
                let (x, y) = self.cell_pos(c, n);
                (x - (BigInt::from(home[0]) << n), y - (BigInt::from(home[1]) << n))
            });
            let cap = stroke.capsule(seg as usize);
            let mut geom = None;
            if n <= 40 {
                let s = pow2(n as i64);
                let o = DVec2::new(fixed_to_f64(x, 0), fixed_to_f64(y, 0));
                let near = Capsule { a: cap.a * s - o, b: cap.b * s - o, r: cap.r * s };
                let big = near.a.abs().max(near.b.abs()).max_element().max(near.r);
                if big <= NEAR_MAX {
                    geom = Some(Geom::Near(near));
                }
            }
            let geom = geom.unwrap_or_else(|| Geom::Far(Far::exact(&cap, n, x, y)));
            let d = match &geom {
                Geom::Near(c) => c.sdf(DVec2::splat(0.5)),
                Geom::Far(f) => f.sdf(DVec2::ZERO),
            };
            if d > BLOCK_R {
                return;
            }
            if d < -BLOCK_R && stroke.color[3] == 255 {
                if cover.is_none_or(|(seq, _)| seq < stroke.seq) {
                    cover = Some((stroke.seq, stroke.color));
                }
                return;
            }
            out.push(Inh::Seg(Seg { stroke: stroke.clone(), seg, home, home_level, geom }));
        };

        // Keep a stroke whole while it is only a few levels up.
        type Place<'a> = &'a mut dyn FnMut(&mut Vec<Inh>, &Rc<Stroke>, u32, [i8; 2], i64);
        let carry = |out: &mut Vec<Inh>,
                     place: Place,
                     stroke: &Rc<Stroke>,
                     home: [i8; 2],
                     home_level: i64,
                     origin: DVec2| {
            let n = level - home_level;
            let scale = pow2(n);
            let (smin, smax) = (stroke.min * scale - origin, stroke.max * scale - origin);
            if smin.cmpgt(hi).any() || smax.cmplt(lo).any() {
                return;
            }
            if n <= WHOLE_LEVELS {
                out.push(Inh::Whole(Whole { stroke: stroke.clone(), home, home_level, origin, scale }));
                return;
            }
            for i in 0..stroke.segs() {
                let cap = stroke.capsule(i);
                let (a, b, r) = (cap.a * scale - origin, cap.b * scale - origin, cap.r * scale);
                if (a.min(b) - r).cmpgt(hi).any() || (a.max(b) + r).cmplt(lo).any() {
                    continue;
                }
                place(out, stroke, i as u32, home, home_level);
            }
        };

        for inh in parent_inh.iter() {
            match inh {
                Inh::Cover { .. } => {}
                Inh::Whole(w) => {
                    carry(&mut out, &mut place, &w.stroke, w.home, w.home_level, w.origin * 2.0 + slot)
                }
                Inh::Seg(s) => place(&mut out, &s.stroke, s.seg, s.home, s.home_level),
            }
        }
        // Strokes drawn at the parent's level, in the parent and the cells around it
        // (a stroke can reach one cell beyond its home).
        for dy in -2..=2i64 {
            for dx in -2..=2i64 {
                let Some(nb) = self.find(p, dx, dy) else { continue };
                let origin = slot - DVec2::new(dx as f64, dy as f64) * 2.0;
                for stroke in &self.nodes[nb].strokes {
                    carry(&mut out, &mut place, stroke, [dx as i8, dy as i8], level - 1, origin);
                }
            }
        }

        if let Some((seq, color)) = cover {
            out.retain(|i| i.seq() > seq);
            out.insert(0, Inh::Cover { seq, color });
        }
        // Stable, so the segments of a stroke stay in order.
        out.sort_by_key(|i| i.seq());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Rgba = [0, 0, 0, 255];

    /// Distance from the camera's centre to the nearest inherited edge, in cell units.
    fn edge_at_center(doc: &mut Doc, cam: &Camera) -> f64 {
        doc.inherited(cam.cell).iter().map(|i| i.sdf(cam.center)).fold(f64::INFINITY, f64::min)
    }

    fn line(doc: &mut Doc, cam: &Camera, a: DVec2, b: DVec2, r: f64) {
        let mut draft = doc.begin(cam, a, r, INK);
        draft.add(b);
        doc.commit(draft);
    }

    /// A slanted stroke whose edge and round end pass through exactly known points.
    fn slanted(doc: &mut Doc, cam: &Camera) -> (DVec2, DVec2) {
        let u = pow2(-12);
        let mid = DVec2::new(0.5 + 3.0 * u, 0.5 - 4.0 * u);
        let half = DVec2::new(4.0, 3.0) * pow2(-4);
        line(doc, cam, mid - half, mid + half, 5.0 * u);
        // A point on the straight edge, and one on the round end.
        (DVec2::splat(0.5), mid + half + DVec2::new(3.0, 4.0) * u)
    }

    #[test]
    fn edges_stay_put_at_any_depth() {
        for which in 0..2 {
            let (mut doc, mut cam) = Doc::new();
            let pts = slanted(&mut doc, &cam);
            cam.center = if which == 0 { pts.0 } else { pts.1 };
            doc.normalize(&mut cam);
            for depth in 1..3000 {
                cam.zoom *= 2.0;
                doc.normalize(&mut cam);
                let px = edge_at_center(&mut doc, &cam) * cam.zoom;
                assert!(px.abs() < 1e-4, "edge drifted {px} px at depth {depth} (case {which})");
            }
            assert_eq!(doc.level(cam.cell), 2999);
        }
    }

    #[test]
    fn neighbouring_cells_agree() {
        // The edge passes through the middle of the root, which is a cell corner at
        // every depth. All four cells around it must put the edge in the same place.
        let (mut doc, mut cam) = Doc::new();
        let (corner, _) = slanted(&mut doc, &cam);
        cam.center = corner;
        doc.normalize(&mut cam);
        for depth in 1..400 {
            cam.zoom *= 2.0;
            doc.normalize(&mut cam);
            assert_eq!(cam.center, DVec2::ZERO);
            for (dx, dy) in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
                let cell = doc.relative(cam.cell, dx, dy);
                let near = Camera { cell, center: DVec2::new(-dx as f64, -dy as f64), zoom: cam.zoom };
                let px = edge_at_center(&mut doc, &near) * cam.zoom;
                assert!(px.abs() < 1e-4, "cell ({dx},{dy}) is off by {px} px at depth {depth}");
            }
        }
    }

    #[test]
    fn zooming_inside_a_stroke_becomes_a_cover() {
        let (mut doc, mut cam) = Doc::new();
        line(&mut doc, &cam, DVec2::splat(0.4), DVec2::splat(0.4), 0.05);
        cam.center = DVec2::splat(0.41);
        for _ in 0..200 {
            cam.zoom *= 2.0;
            doc.normalize(&mut cam);
        }
        let inh = doc.inherited(cam.cell);
        assert_eq!(inh.len(), 1);
        assert!(matches!(inh[0], Inh::Cover { .. }));
    }

    #[test]
    fn zoom_round_trip_returns_home() {
        // In 500 levels, out past the root (which grows the tree upwards), and back.
        let (mut doc, mut cam) = Doc::new();
        let start = cam;
        for (steps, factor) in [(500, 2.0), (520, 0.5), (20, 2.0)] {
            for _ in 0..steps {
                cam.zoom *= factor;
                doc.normalize(&mut cam);
            }
        }
        assert_eq!(cam.cell, start.cell);
        assert!((cam.center - start.center).length() < 1e-9);
    }

    #[test]
    fn panning_far_grows_the_tree() {
        let (mut doc, mut cam) = Doc::new();
        let start = cam;
        for step in [-0.3, 0.7, -0.9] {
            for _ in 0..200 {
                cam.center += DVec2::new(step, -step * 0.5);
                doc.normalize(&mut cam);
                assert!(cam.center.cmpge(DVec2::ZERO).all() && cam.center.cmplt(DVec2::ONE).all());
            }
        }
        // Walk straight back.
        let back = DVec2::new(-0.3 + 0.7 - 0.9, 0.15 - 0.35 + 0.45) * -200.0;
        cam.center += back;
        doc.normalize(&mut cam);
        assert_eq!(cam.cell, start.cell);
        assert!((cam.center - start.center).length() < 1e-9);
    }
}
