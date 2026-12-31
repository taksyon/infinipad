//! Capsule geometry: every stroke segment is a capsule (a thick line with round ends).
//!
//! A capsule has two forms:
//! - `Capsule`: plain end points and a radius. Fine while the numbers are moderate.
//! - `Far`: the same shape described relative to a nearby reference point, as distances
//!   to its boundary. This stays accurate when the capsule is astronomically larger
//!   than the view, which is what a stroke looks like after zooming into it.

use glam::DVec2;
use num_bigint::{BigInt, Sign};

/// Lengths are clamped to this so nothing ever turns into inf or NaN.
pub const BIG: f64 = 1e300;

fn clamp_big(x: f64) -> f64 {
    if x.is_nan() { BIG } else { x.clamp(-BIG, BIG) }
}

/// Exact 2^e (0 below the normal range, inf above it).
pub fn pow2(e: i64) -> f64 {
    if e > 1023 {
        f64::INFINITY
    } else if e < -1022 {
        0.0
    } else {
        f64::from_bits(((e + 1023) as u64) << 52)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Capsule {
    pub a: DVec2,
    pub b: DVec2,
    pub r: f64,
}

impl Capsule {
    /// Signed distance from `p` to the capsule's boundary (negative inside).
    pub fn sdf(&self, p: DVec2) -> f64 {
        let pa = p - self.a;
        let ba = self.b - self.a;
        let l2 = ba.length_squared();
        let h = if l2 > 0.0 { (pa.dot(ba) / l2).clamp(0.0, 1.0) } else { 0.0 };
        (pa - ba * h).length() - self.r
    }
}

/// A capsule relative to a reference point `o`. Lengths are in the caller's units.
///
/// The capsule is split by its axis into three regions: before end `a`, after end `b`,
/// and alongside the segment. Each region stores how far `o` is from that part of the
/// boundary, so evaluating near `o` never subtracts two huge numbers.
#[derive(Clone, Copy, Debug)]
pub struct Far {
    /// Unit direction of the axis, a to b.
    pub e: DVec2,
    /// Position of `o` along the axis, measured from a and from b.
    pub ta: f64,
    pub tb: f64,
    /// Distance of `o` outside the side line, and the unit normal pointing to `o`'s side.
    pub side: f64,
    pub sn: DVec2,
    /// Distance of `o` outside the disc at a, and the unit vector from a towards `o`.
    pub da: f64,
    pub va: DVec2,
    pub db: f64,
    pub vb: DVec2,
    /// 1 / radius.
    pub k: f64,
}

/// Distance from `o + w` to a disc of radius 1/k, where `o` is `d` outside it in direction `v`.
/// With k = 0 this is the half-plane `d + v.w`.
fn disc(d: f64, v: DVec2, k: f64, w: DVec2) -> f64 {
    let g = 1.0 + k * d;
    let num = d * (1.0 + g) + 2.0 * g * v.dot(w) + k * w.length_squared();
    let den = (v * g + w * k).length() + 1.0;
    num / den
}

fn unit(v: DVec2) -> DVec2 {
    let l = v.length();
    if l > 0.0 { v / l } else { DVec2::X }
}

impl Far {
    /// Far form of `c` relative to `o`, computed in plain f64.
    pub fn from_capsule(c: &Capsule, o: DVec2) -> Far {
        let e = unit(c.b - c.a);
        let n = DVec2::new(-e.y, e.x);
        let va = o - c.a;
        let vb = o - c.b;
        let s = va.dot(n);
        Far {
            e,
            ta: va.dot(e),
            tb: vb.dot(e),
            side: s.abs() - c.r,
            sn: if s < 0.0 { -n } else { n },
            da: va.length() - c.r,
            va: unit(va),
            db: vb.length() - c.r,
            vb: unit(vb),
            k: 1.0 / c.r,
        }
    }

    /// Far form computed exactly from the stroke's original coordinates.
    ///
    /// `c` is in the coordinates of the stroke's home cell. The reference point is the
    /// centre of a cell `n` levels deeper whose origin sits at integer position
    /// (`cx`, `cy`), counted in its own cell size from the home cell's origin.
    /// The result is in that deeper cell's units.
    ///
    /// Because it only depends on the stroke and the cell's address, two neighbouring
    /// cells always agree on where the edge is, however deep they are.
    pub fn exact(c: &Capsule, n: u64, cx: &BigInt, cy: &BigInt) -> Far {
        // Fixed point: one unit is 2^-q of the home cell.
        let q = n + 192;
        let fx = |x: f64| to_fixed(x, q);
        let (ax, ay, bx, by, r) = (fx(c.a.x), fx(c.a.y), fx(c.b.x), fx(c.b.y), fx(c.r));
        let sh = q - n - 1;
        let ox: BigInt = ((cx << 1u32) + 1) << sh;
        let oy: BigInt = ((cy << 1u32) + 1) << sh;
        let out = |x: &BigInt| fixed_to_f64(x, n as i64 - q as i64);

        let (vx, vy) = (&ox - &ax, &oy - &ay);
        let (wx, wy) = (&ox - &bx, &oy - &by);
        let (dx, dy) = (&bx - &ax, &by - &ay);
        let len = (&dx * &dx + &dy * &dy).sqrt();

        let end = |x: &BigInt, y: &BigInt| {
            let l = (x * x + y * y).sqrt();
            let v = if l.sign() == Sign::NoSign {
                DVec2::X
            } else {
                DVec2::new(ratio(x, &l), ratio(y, &l))
            };
            (out(&(l - &r)), v)
        };
        let (da, va) = end(&vx, &vy);
        let (db, vb) = end(&wx, &wy);

        let (e, ta, tb, s) = if len.bits() + 100 < q {
            // A dot: no usable axis.
            (DVec2::X, vx.clone(), wx.clone(), vy.clone())
        } else {
            let ta = (&vx * &dx + &vy * &dy) / &len;
            let tb = &ta - &len;
            let s = (&vy * &dx - &vx * &dy) / &len;
            (DVec2::new(ratio(&dx, &len), ratio(&dy, &len)), ta, tb, s)
        };
        let n_vec = DVec2::new(-e.y, e.x);
        let neg = s.sign() == Sign::Minus;
        let s_abs = if neg { -s } else { s };
        Far {
            e,
            ta: out(&ta),
            tb: out(&tb),
            side: out(&(s_abs - &r)),
            sn: if neg { -n_vec } else { n_vec },
            da,
            va,
            db,
            vb,
            k: (1.0 / c.r) * pow2(-(n as i64)),
        }
    }

    /// Signed distance at `o + w`.
    pub fn sdf(&self, w: DVec2) -> f64 {
        let along = self.e.dot(w);
        if self.ta + along <= 0.0 {
            disc(self.da, self.va, self.k, w)
        } else if self.tb + along >= 0.0 {
            disc(self.db, self.vb, self.k, w)
        } else {
            let x = self.side + self.sn.dot(w);
            if self.k * x >= -1.0 { x } else { -2.0 / self.k - x }
        }
    }

    /// The same capsule relative to `o + w`.
    pub fn recenter(&self, w: DVec2) -> Far {
        let k = self.k;
        let end = |d: f64, v: DVec2| {
            let u = v * (1.0 + k * d) + w * k;
            let l = u.length();
            (clamp_big(disc(d, v, k, w)), if l > 1e-300 { u / l } else { v })
        };
        let (da, va) = end(self.da, self.va);
        let (db, vb) = end(self.db, self.vb);
        let x = self.side + self.sn.dot(w);
        let (side, sn) = if k * x >= -1.0 { (x, self.sn) } else { (-2.0 / k - x, -self.sn) };
        let along = self.e.dot(w);
        Far {
            e: self.e,
            ta: clamp_big(self.ta + along),
            tb: clamp_big(self.tb + along),
            side: clamp_big(side),
            sn,
            da,
            va,
            db,
            vb,
            k,
        }
    }

    /// Change units: every length is multiplied by `s`.
    pub fn scaled(&self, s: f64) -> Far {
        let m = |x: f64| clamp_big(x * s);
        Far {
            ta: m(self.ta),
            tb: m(self.tb),
            side: m(self.side),
            da: m(self.da),
            db: m(self.db),
            k: self.k / s,
            ..*self
        }
    }
}

/// `x` as a fixed-point integer with `q` fractional bits (floored).
fn to_fixed(x: f64, q: u64) -> BigInt {
    let bits = x.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i64;
    let frac = bits & ((1u64 << 52) - 1);
    let (m, e) = if exp == 0 { (frac, -1074) } else { (frac | (1 << 52), exp - 1075) };
    let mut v = BigInt::from(m);
    let sh = e + q as i64;
    if sh >= 0 {
        v <<= sh as u64;
    } else {
        v >>= (-sh) as u64;
    }
    if bits >> 63 != 0 { -v } else { v }
}

/// The top 64 bits of `x` after dropping `drop` low bits, with sign.
fn top(x: &BigInt, drop: u64) -> f64 {
    let m = (x.magnitude() >> drop).iter_u64_digits().next().unwrap_or(0) as f64;
    if x.sign() == Sign::Minus { -m } else { m }
}

/// `x * 2^e` as an f64, clamped to +-BIG.
pub fn fixed_to_f64(x: &BigInt, e: i64) -> f64 {
    let drop = x.bits().saturating_sub(64);
    let m = top(x, drop);
    let e = e + drop as i64;
    if m == 0.0 {
        return 0.0;
    }
    if e > 900 {
        return BIG.copysign(m);
    }
    let h = e / 2;
    clamp_big(m * pow2(h) * pow2(e - h))
}

/// `n / d` as an f64.
fn ratio(n: &BigInt, d: &BigInt) -> f64 {
    let drop = n.bits().max(d.bits()).saturating_sub(62);
    top(n, drop) / top(d, drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 53) as f64
    }

    #[test]
    fn far_matches_plain() {
        let mut s = 0x1234_5678_9abc_def1u64;
        for i in 0..20000 {
            let p = |s: &mut u64| DVec2::new(rng(s) * 20.0 - 10.0, rng(s) * 20.0 - 10.0);
            let a = p(&mut s);
            let b = if i % 7 == 0 { a } else { p(&mut s) };
            let c = Capsule { a, b, r: rng(&mut s) * 5.0 + 0.01 };
            let o = p(&mut s);
            let far = Far::from_capsule(&c, o);
            let w = p(&mut s);
            let want = c.sdf(o + w);
            assert!((far.sdf(w) - want).abs() < 1e-9, "sdf {} vs {}", far.sdf(w), want);
            // Recentering and rescaling keep the same shape.
            let w2 = p(&mut s);
            let moved = far.recenter(w).scaled(3.0);
            let want2 = c.sdf(o + w + w2) * 3.0;
            assert!((moved.sdf(w2 * 3.0) - want2).abs() < 1e-8);
        }
    }

    #[test]
    fn exact_matches_plain() {
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for i in 0..3000 {
            let p = |s: &mut u64| DVec2::new(rng(s) * 2.0 - 0.5, rng(s) * 2.0 - 0.5);
            let a = p(&mut s);
            let b = if i % 5 == 0 { a } else { p(&mut s) };
            let c = Capsule { a, b, r: rng(&mut s) * 0.2 + 0.001 };
            let n = (i % 12) as u64;
            let size = pow2(n as i64);
            let cx = (rng(&mut s) * size * 2.0 - size * 0.5).floor();
            let cy = (rng(&mut s) * size * 2.0 - size * 0.5).floor();
            let far = Far::exact(&c, n, &BigInt::from(cx as i64), &BigInt::from(cy as i64));
            // The same capsule in the deep cell's own coordinates.
            let o = DVec2::new(cx, cy);
            let local = Capsule { a: c.a * size - o, b: c.b * size - o, r: c.r * size };
            for _ in 0..4 {
                let w = DVec2::new(rng(&mut s) * 4.0 - 2.0, rng(&mut s) * 4.0 - 2.0);
                let want = local.sdf(DVec2::splat(0.5) + w);
                let got = far.sdf(w);
                assert!((got - want).abs() < 1e-7 * (1.0 + want.abs()), "{got} vs {want} at n={n}");
            }
        }
    }
}
