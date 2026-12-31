// Every stroke segment is one instanced quad whose fragment shader works out the
// distance to the capsule's edge. That gives smooth edges at any size for free.
//
// The instance layout matches `Instance` in scene.rs.

struct Globals {
    // Half the view size, in pixels.
    half: vec2<f32>,
    // 1 when the target stores linear colour and expects us to convert.
    linearize: u32,
    pad: u32,
};
@group(0) @binding(0) var<uniform> g: Globals;

struct Inst {
    @location(0) p0: vec4<f32>,
    @location(1) p1: vec4<f32>,
    @location(2) p2: vec4<f32>,
    @location(3) p3: vec4<f32>,
    @location(4) color: vec4<f32>,
    @location(5) flags: u32,
};

struct Varying {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) p0: vec4<f32>,
    @location(1) @interpolate(flat) p1: vec4<f32>,
    @location(2) @interpolate(flat) p2: vec4<f32>,
    @location(3) @interpolate(flat) p3: vec4<f32>,
    @location(4) @interpolate(flat) color: vec4<f32>,
    @location(5) @interpolate(flat) flags: u32,
};

const FAR: u32 = 1u;
const JOIN: u32 = 2u;

@vertex
fn vs(@builtin(vertex_index) vi: u32, i: Inst) -> Varying {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u)) * 2.0 - 1.0;
    var p: vec2<f32>;
    if (i.flags & FAR) != 0u {
        // Far capsules are bigger than the view: cover all of it.
        p = corner * g.half;
    } else {
        // A box around the capsule, aligned with it.
        let a = i.p0.xy;
        let b = i.p0.zw;
        let ext = i.p1.x + 1.0;
        let d = b - a;
        let len = length(d);
        var t = vec2<f32>(1.0, 0.0);
        if len > 1e-6 {
            t = d / len;
        }
        let n = vec2<f32>(-t.y, t.x);
        p = (a + b) * 0.5 + t * corner.x * (len * 0.5 + ext) + n * corner.y * ext;
    }
    var out: Varying;
    out.pos = vec4<f32>(p.x / g.half.x, -p.y / g.half.y, 0.0, 1.0);
    out.p0 = i.p0;
    out.p1 = i.p1;
    out.p2 = i.p2;
    out.p3 = i.p3;
    out.color = i.color;
    out.flags = i.flags;
    return out;
}

// Distance from w to a disc of radius 1/k, where the origin is d outside it in
// direction v. With k = 0 this is the half-plane d + v.w. See geom.rs.
fn disc(d: f32, v: vec2<f32>, k: f32, w: vec2<f32>) -> f32 {
    let gg = 1.0 + k * d;
    let num = d * (1.0 + gg) + 2.0 * gg * dot(v, w) + k * dot(w, w);
    let den = length(v * gg + w * k) + 1.0;
    return num / den;
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return pow(c, vec3<f32>(2.2));
}

@fragment
fn fs(v: Varying) -> @location(0) vec4<f32> {
    // Pixel position relative to the view centre.
    let p = v.pos.xy - g.half;
    var d: f32;   // distance to the capsule's edge
    var dj: f32;  // distance to the edge of the disc at its start
    if (v.flags & FAR) != 0u {
        let k = v.p1.w;
        let along = dot(v.p0.xy, p);
        dj = disc(v.p2.x, v.p2.yz, k, p);
        if v.p0.z + along <= 0.0 {
            d = dj;
        } else if v.p0.w + along >= 0.0 {
            d = disc(v.p3.x, v.p3.yz, k, p);
        } else {
            let x = v.p1.x + dot(v.p1.yz, p);
            if k * x >= -1.0 {
                d = x;
            } else {
                d = -2.0 / k - x;
            }
        }
    } else {
        let pa = p - v.p0.xy;
        let ba = v.p0.zw - v.p0.xy;
        let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-12), 0.0, 1.0);
        d = length(pa - ba * h) - v.p1.x;
        dj = length(pa) - v.p1.x;
    }

    let cov = clamp(0.5 - d, 0.0, 1.0);
    var alpha = v.color.a * cov;
    if (v.flags & JOIN) != 0u {
        // The previous segment already painted the disc at our start. Add only what is
        // needed on top of it, so joints are neither doubled up nor seamed.
        let cj = clamp(0.5 - dj, 0.0, 1.0);
        alpha = max(v.color.a * (cov - cj) / max(1.0 - v.color.a * cj, 1e-4), 0.0);
    }
    var rgb = v.color.rgb;
    if g.linearize != 0u {
        rgb = to_linear(rgb);
    }
    return vec4<f32>(rgb * alpha, alpha);
}
