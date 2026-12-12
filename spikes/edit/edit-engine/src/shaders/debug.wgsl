// The debug target: twelve panels in a 4 × 3 grid, scene-linear, each built
// to expose one way local tone and clarity fail. Values above 1.0 are
// brighter than SDR white.
//
//  0 edges        1 HDR sky + sun    2 zone plate       3 grey wedge
//  4 texture      5 star + lines     6 skin + freckles  7 colour patches
//  8 silhouette   9 fog             10 noise           11 RGB ramps

@group(0) @binding(0) var out_tex: texture_storage_2d<rgba16float, write>;
@group(0) @binding(1) var<uniform> dims: vec4<f32>;

const PI: f32 = 3.14159265;

fn hash2(p: vec2<i32>) -> f32 {
    var h = u32(p.x) * 374761393u + u32(p.y) * 668265263u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    h = h ^ (h >> 16u);
    return f32(h & 0xFFFFFFu) / 16777215.0;
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = hash2(i);
    let b = hash2(i + vec2<i32>(1, 0));
    let c = hash2(i + vec2<i32>(0, 1));
    let d = hash2(i + vec2<i32>(1, 1));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn hsv(h: f32, s: f32, v: f32) -> vec3<f32> {
    let k = vec3<f32>(1.0, 2.0 / 3.0, 1.0 / 3.0);
    let p = abs(fract(vec3<f32>(h) + k) * 6.0 - vec3<f32>(3.0));
    return v * mix(vec3<f32>(1.0), clamp(p - vec3<f32>(1.0), vec3<f32>(0.0), vec3<f32>(1.0)), s);
}

fn seg_dist(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h);
}

fn panel_edges(l: vec2<f32>, u: f32, v: f32) -> vec3<f32> {
    var c = vec3<f32>(0.02);
    // A bright window in a dark room, with a dark cross bar.
    if (u > 0.12 && u < 0.58 && v > 0.12 && v < 0.6) {
        c = vec3<f32>(4.0, 3.9, 3.7);
        if (abs(u - 0.35) < 0.007 || abs(v - 0.36) < 0.007) {
            c = vec3<f32>(0.01);
        }
    }
    // A mid-grey card beside it.
    if (u > 0.76 && u < 0.95 && v > 0.2 && v < 0.5) {
        c = vec3<f32>(0.18);
    }
    // Bars from 4 to 256 px.
    if (v > 0.68 && v < 0.96) {
        let band = u32((v - 0.68) / 0.04);
        let width = f32(4u << min(band, 6u));
        let on = (u32(floor(l.x / width)) & 1u) == 1u;
        c = select(vec3<f32>(0.005), vec3<f32>(1.0), on);
    }
    return c;
}

fn panel_sky(u: f32, v: f32) -> vec3<f32> {
    var c = mix(vec3<f32>(0.55, 0.8, 1.7), vec3<f32>(0.04, 0.09, 0.3), v / 0.8);
    let d = length(vec2<f32>(u - 0.7, v - 0.25));
    c += vec3<f32>(6.0, 5.0, 3.5) * exp(-d * d / 0.004);
    if (d < 0.035) {
        c = vec3<f32>(16.0, 15.0, 13.0);
    }
    let hill = 0.8 + 0.04 * sin(u * 9.0) + 0.02 * sin(u * 23.0 + 1.0);
    if (v > hill) {
        c = vec3<f32>(0.03, 0.035, 0.02);
    }
    return c;
}

fn panel_zone(l: vec2<f32>, size: f32) -> vec3<f32> {
    let r = l - vec2<f32>(size * 0.5);
    let phase = PI * dot(r, r) / size;
    return vec3<f32>(0.18 * (1.0 + 0.9 * cos(phase)));
}

fn panel_wedge(u: f32, v: f32) -> vec3<f32> {
    // Top: 15 flat steps from -10 to +4 stops. Bottom: the same range, smooth.
    var stops = -10.0 + 14.0 * u;
    if (v < 0.5) {
        stops = -10.0 + floor(u * 15.0);
    }
    return vec3<f32>(exp2(stops));
}

fn panel_texture(l: vec2<f32>) -> vec3<f32> {
    let n = 0.25 * vnoise(l / 2.0) + 0.45 * vnoise(l / 8.0) + 0.7 * vnoise(l / 32.0) + 0.9 * vnoise(l / 256.0);
    return vec3<f32>(0.24, 0.18, 0.12) * exp2(1.6 * (n - 1.15));
}

fn panel_star(l: vec2<f32>, size: f32) -> vec3<f32> {
    let r = l - vec2<f32>(size * 0.5);
    let d = length(r);
    if (d < size * 0.4) {
        let a = atan2(r.y, r.x);
        let on = sin(a * 72.0) > 0.0;
        return select(vec3<f32>(0.02), vec3<f32>(0.8), on);
    }
    // One-pixel lines every 16 px, and one-pixel dots between them.
    let gx = i32(l.x) % 16;
    let gy = i32(l.y) % 16;
    if (gx == 0 || gy == 0) {
        return vec3<f32>(0.9);
    }
    if (gx == 8 && gy == 8) {
        return vec3<f32>(0.9);
    }
    return vec3<f32>(0.05);
}

fn panel_skin(l: vec2<f32>, u: f32, v: f32) -> vec3<f32> {
    let p = vec2<f32>(u - 0.5, v - 0.5);
    let d = length(p) / 0.42;
    var shade = 0.12;
    if (d < 1.0) {
        shade = 0.25 + 0.75 * sqrt(1.0 - d * d) * (0.6 + 0.4 * (0.5 - p.x - p.y));
    }
    var c = vec3<f32>(0.62, 0.38, 0.27) * shade;
    // Freckles: one in a few 24 px cells, 2–6 px across.
    let cell = vec2<i32>(floor(l / 24.0));
    if (hash2(cell) > 0.82 && d < 1.0) {
        let centre = (vec2<f32>(cell) + vec2<f32>(hash2(cell + vec2<i32>(7, 3)), hash2(cell + vec2<i32>(1, 9)))) * 24.0;
        let rad = 1.0 + 2.0 * hash2(cell + vec2<i32>(5, 5));
        if (length(l - centre) < rad) {
            c *= 0.55;
        }
    }
    return c;
}

fn panel_patches(u: f32, v: f32) -> vec3<f32> {
    let cx = u * 6.0;
    let cy = v * 4.0;
    if (fract(cx) < 0.06 || fract(cy) < 0.06) {
        return vec3<f32>(0.0);
    }
    let levels = array<f32, 4>(0.04, 0.18, 0.5, 1.5);
    let hue = floor(cx) / 6.0 + 0.04;
    return hsv(hue, 0.75, levels[u32(cy)]);
}

fn panel_silhouette(l: vec2<f32>, u: f32, v: f32, size: f32) -> vec3<f32> {
    var c = mix(vec3<f32>(8.0, 7.0, 5.0), vec3<f32>(1.5, 1.6, 2.0), v);
    let trunk = vec2<f32>(0.5 * size, size);
    var d = seg_dist(l, trunk, vec2<f32>(0.5 * size, 0.35 * size)) - 18.0;
    for (var k = 0u; k < 14u; k = k + 1u) {
        let fk = f32(k);
        let y0 = (0.4 + 0.035 * fk) * size;
        let side = select(-1.0, 1.0, (k & 1u) == 1u);
        let len = (0.12 + 0.02 * f32(k % 5u)) * size;
        let tip = vec2<f32>(0.5 * size + side * len, y0 - 0.15 * len);
        let width = 1.0 + f32(k % 6u) * 2.0;
        d = min(d, seg_dist(l, vec2<f32>(0.5 * size, y0), tip) - width);
    }
    if (d < 0.0) {
        c = vec3<f32>(0.01);
    }
    return c;
}

fn panel_fog(l: vec2<f32>, u: f32, v: f32) -> vec3<f32> {
    var y = 0.36;
    for (var k = 0u; k < 6u; k = k + 1u) {
        let fk = f32(k);
        let centre = vec2<f32>(0.15 + 0.14 * fk, 0.35 + 0.1 * sin(fk * 2.1));
        if (length(vec2<f32>(u, v) - centre) < 0.08 + 0.01 * fk) {
            y = y + 0.035;
        }
    }
    if (v > 0.7) {
        y = y - 0.03;
    }
    return vec3<f32>(y, y * 1.01, y * 1.04);
}

fn panel_noise(p: vec2<i32>, u: f32) -> vec3<f32> {
    let n = (hash2(p) + hash2(p + vec2<i32>(91, 17)) + hash2(p + vec2<i32>(33, 71)) - 1.5) * 0.04;
    let y = select(0.18, 0.05, u > 0.5);
    return vec3<f32>(max(y + n * select(1.0, 0.4, u > 0.5), 0.0));
}

fn panel_ramps(u: f32, v: f32) -> vec3<f32> {
    let band = u32(v * 4.0);
    switch band {
        case 0u: { return vec3<f32>(u, 0.0, 0.0); }
        case 1u: { return vec3<f32>(0.0, u, 0.0); }
        case 2u: { return vec3<f32>(0.0, 0.0, u); }
        default: { return vec3<f32>(u); }
    }
}

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = u32(dims.x);
    let h = u32(dims.y);
    if (id.x >= w || id.y >= h) {
        return;
    }
    let pw = dims.x / 4.0;
    let ph = dims.y / 3.0;
    let col = min(u32(f32(id.x) / pw), 3u);
    let row = min(u32(f32(id.y) / ph), 2u);
    let l = vec2<f32>(f32(id.x) - f32(col) * pw, f32(id.y) - f32(row) * ph);
    let u = l.x / pw;
    let v = l.y / ph;
    let size = min(pw, ph);
    var c = vec3<f32>(0.18);
    switch row * 4u + col {
        case 0u: { c = panel_edges(l, u, v); }
        case 1u: { c = panel_sky(u, v); }
        case 2u: { c = panel_zone(l, size); }
        case 3u: { c = panel_wedge(u, v); }
        case 4u: { c = panel_texture(l); }
        case 5u: { c = panel_star(l, size); }
        case 6u: { c = panel_skin(l, u, v); }
        case 7u: { c = panel_patches(u, v); }
        case 8u: { c = panel_silhouette(l, u, v, size); }
        case 9u: { c = panel_fog(l, u, v); }
        case 10u: { c = panel_noise(vec2<i32>(id.xy), u); }
        default: { c = panel_ramps(u, v); }
    }
    // Panel borders.
    if (l.x < 6.0 || l.y < 6.0) {
        c = vec3<f32>(0.0);
    }
    textureStore(out_tex, vec2<i32>(id.xy), vec4<f32>(c, 1.0));
}
