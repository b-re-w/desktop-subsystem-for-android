// What WebGPU's samplers and WGSL's own functions leave out.

// The words a sampler is told in: 3 bits for each axis' address mode, 3 for the border's
// colour, then the filters, the comparison and what the hardware sampler cannot do.
const dsx_min_linear = 0x1000u;
const dsx_mag_linear = 0x2000u;
const dsx_mip_linear = 0x4000u;
const dsx_unnormalized = 0x40000u;
const dsx_by_hand = 0x80000u;

// The texel an address mode turns `i` into, or -1 for the border.
fn dsx_wrap(i: i32, n: i32, mode: u32) -> i32 {
    switch mode {
        case 0u: { return ((i % n) + n) % n; }
        case 1u: {
            let m = ((i % (2 * n)) + 2 * n) % (2 * n);
            return select(m, 2 * n - 1 - m, m >= n);
        }
        case 3u: { return select(i, -1, i < 0 || i >= n); }
        case 4u: { return clamp(select(i, -1 - i, i < 0), 0, n - 1); }
        default: { return clamp(i, 0, n - 1); }
    }
}

// 0 transparent black, 1 opaque black, 2 opaque white.
fn dsx_border(f: u32) -> vec4<f32> {
    let which = (f >> 9u) & 7u;
    let c = select(0.0, 1.0, which == 2u);
    return vec4<f32>(c, c, c, select(1.0, 0.0, which == 0u));
}

fn dsx_compare(f: u32, r: f32, d: f32) -> f32 {
    var passes = false;
    switch (f >> 15u) & 7u {
        case 0u: { passes = false; }
        case 1u: { passes = r < d; }
        case 2u: { passes = r == d; }
        case 3u: { passes = r <= d; }
        case 4u: { passes = r > d; }
        case 5u: { passes = r != d; }
        case 6u: { passes = r >= d; }
        default: { passes = true; }
    }
    return select(0.0, 1.0, passes);
}

fn dsx_pick_f(v: vec4<f32>, s: u32) -> f32 {
    if s < 4u { return v[s]; }
    return select(0.0, 1.0, s == 5u);
}
fn dsx_pick_i(v: vec4<i32>, s: u32) -> i32 {
    if s < 4u { return v[s]; }
    return select(0, 1, s == 5u);
}
fn dsx_pick_u(v: vec4<u32>, s: u32) -> u32 {
    if s < 4u { return v[s]; }
    return select(0u, 1u, s == 5u);
}
fn dsx_swizzle_f(v: vec4<f32>, s: u32) -> vec4<f32> {
    return vec4<f32>(dsx_pick_f(v, s & 7u), dsx_pick_f(v, (s >> 3u) & 7u),
        dsx_pick_f(v, (s >> 6u) & 7u), dsx_pick_f(v, (s >> 9u) & 7u));
}
fn dsx_swizzle_i(v: vec4<i32>, s: u32) -> vec4<i32> {
    return vec4<i32>(dsx_pick_i(v, s & 7u), dsx_pick_i(v, (s >> 3u) & 7u),
        dsx_pick_i(v, (s >> 6u) & 7u), dsx_pick_i(v, (s >> 9u) & 7u));
}
fn dsx_swizzle_u(v: vec4<u32>, s: u32) -> vec4<u32> {
    return vec4<u32>(dsx_pick_u(v, s & 7u), dsx_pick_u(v, (s >> 3u) & 7u),
        dsx_pick_u(v, (s >> 6u) & 7u), dsx_pick_u(v, (s >> 9u) & 7u));
}

// The level of detail of a footprint that changes by `x` and `y` texels to its neighbours.
fn dsx_lod(x: vec3<f32>, y: vec3<f32>) -> f32 {
    return log2(max(max(length(x), length(y)), 1e-30));
}

// A direction's place on a cube: across and down the face from 0 to 1, and which face.
fn dsx_face(d: vec3<f32>) -> vec3<f32> {
    let a = abs(d);
    var s: vec3<f32>;
    var face: f32;
    if a.z >= a.x && a.z >= a.y {
        s = vec3<f32>(select(-d.x, d.x, d.z >= 0.0), -d.y, a.z);
        face = select(5.0, 4.0, d.z >= 0.0);
    } else if a.y >= a.x {
        s = vec3<f32>(d.x, select(-d.z, d.z, d.y >= 0.0), a.y);
        face = select(3.0, 2.0, d.y >= 0.0);
    } else {
        s = vec3<f32>(select(d.z, -d.z, d.x >= 0.0), -d.y, a.x);
        face = select(1.0, 0.0, d.x >= 0.0);
    }
    return vec3<f32>(s.xy / s.z * 0.5 + 0.5, face);
}

// The direction of a place on a face, which may lie past its edge.
fn dsx_direction(p: vec2<f32>, face: i32) -> vec3<f32> {
    let s = p * 2.0 - 1.0;
    switch face {
        case 0: { return vec3<f32>(1.0, -s.y, -s.x); }
        case 1: { return vec3<f32>(-1.0, -s.y, s.x); }
        case 2: { return vec3<f32>(s.x, 1.0, s.y); }
        case 3: { return vec3<f32>(s.x, -1.0, -s.y); }
        case 4: { return vec3<f32>(s.x, -s.y, 1.0); }
        default: { return vec3<f32>(-s.x, -s.y, -1.0); }
    }
}

// How a place on the face of `d` moves when the direction moves by `m`.
fn dsx_face_step(d: vec3<f32>, m: vec3<f32>) -> vec3<f32> {
    let a = abs(d);
    var s: vec2<f32>;
    var t: vec2<f32>;
    var depth: f32;
    var along: f32;
    if a.z >= a.x && a.z >= a.y {
        s = d.xy; t = m.xy; depth = a.z; along = m.z * sign(d.z);
    } else if a.y >= a.x {
        s = d.xz; t = m.xz; depth = a.y; along = m.y * sign(d.y);
    } else {
        s = d.zy; t = m.zy; depth = a.x; along = m.x * sign(d.x);
    }
    return vec3<f32>((t * depth - s * along) / (depth * depth) * 0.5, 0.0);
}

// Where the samples of a pixel lie, which WebGPU fixes for 1 and for 4.
fn dsx_sample_place(index: u32, count: u32) -> vec2<f32> {
    if count != 4u { return vec2<f32>(0.5); }
    switch index {
        case 0u: { return vec2<f32>(0.375, 0.125); }
        case 1u: { return vec2<f32>(0.875, 0.375); }
        case 2u: { return vec2<f32>(0.125, 0.625); }
        default: { return vec2<f32>(0.625, 0.875); }
    }
}

fn dsx_inverse_two(m: mat2x2<f32>) -> mat2x2<f32> {
    return (1.0 / determinant(m)) * mat2x2<f32>(m[1].y, -m[0].y, -m[1].x, m[0].x);
}
fn dsx_inverse_three(m: mat3x3<f32>) -> mat3x3<f32> {
    let a = cross(m[1], m[2]);
    let b = cross(m[2], m[0]);
    let c = cross(m[0], m[1]);
    return (1.0 / dot(m[0], a)) * transpose(mat3x3<f32>(a, b, c));
}
fn dsx_inverse_four(m: mat4x4<f32>) -> mat4x4<f32> {
    let a = m[0].xyz; let b = m[1].xyz; let c = m[2].xyz; let d = m[3].xyz;
    let x = m[0].w; let y = m[1].w; let z = m[2].w; let w = m[3].w;
    var s = cross(a, b);
    var t = cross(c, d);
    var u = a * y - b * x;
    var v = c * w - d * z;
    let k = 1.0 / (dot(s, v) + dot(t, u));
    s *= k; t *= k; u *= k; v *= k;
    let e = cross(b, v) + t * y;
    let f = cross(v, a) - t * x;
    let g = cross(d, u) + s * w;
    let h = cross(u, c) - s * z;
    return mat4x4<f32>(
        vec4<f32>(e.x, f.x, g.x, h.x),
        vec4<f32>(e.y, f.y, g.y, h.y),
        vec4<f32>(e.z, f.z, g.z, h.z),
        vec4<f32>(-dot(b, t), dot(a, t), -dot(d, s), dot(c, s)));
}
