// Self-guided filter on log2 luminance (He, Sun & Tang 2013 / He & Sun 2015).
// Supports both full-resolution moments (settled / export) and mip-level-1
// moments (fast white-balance drag preview) via two-stage reduction.

struct GuidedUniforms {
    wb: vec4<f32>,
    // radius (proxy px), eps (stops²), plain_blur (0/1), scale
    cfg: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: GuidedUniforms;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var dst: texture_storage_2d<rgba32float, write>;

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
// Mirrors `TONE_BASE_EPS` and `tone_base_weight` in `cpu.rs`.
const TONE_BASE_EPS: f32 = 2.0;

@compute @workgroup_size(16, 16)
fn prep(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let rgb = textureLoad(src, vec2<i32>(id.xy), 0).rgb * g.wb.rgb;
    let i = log2(max(dot(rgb, LUMA), 1e-6));
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(i, i * i, 0.0, 0.0));
}

// Moments reduction from higher-resolution source (level 0 for settled, level 1 for WB drag).
@compute @workgroup_size(16, 16)
fn prep_full(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let src_size = textureDimensions(src);
    let bx = max(1, i32(src_size.x / size.x));
    let by = max(1, i32(src_size.y / size.y));
    let hi = vec2<i32>(src_size) - vec2<i32>(1);
    let origin = vec2<i32>(i32(id.x) * bx, i32(id.y) * by);
    var s = 0.0;
    var s2 = 0.0;
    for (var dy = 0; dy < by; dy = dy + 1) {
        for (var dx = 0; dx < bx; dx = dx + 1) {
            let rgb = textureLoad(src, min(origin + vec2<i32>(dx, dy), hi), 0).rgb * g.wb.rgb;
            let i = log2(max(dot(rgb, LUMA), 1e-6));
            s += i;
            s2 += i * i;
        }
    }
    let n = f32(bx * by);
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(s / n, s2 / n, 0.0, 0.0));
}

// Second-stage moments reduction (level 2 -> proxy level).
@compute @workgroup_size(16, 16)
fn reduce(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let src_size = textureDimensions(src);
    let bx = max(1, i32(src_size.x / size.x));
    let by = max(1, i32(src_size.y / size.y));
    let hi = vec2<i32>(src_size) - vec2<i32>(1);
    let origin = vec2<i32>(i32(id.x) * bx, i32(id.y) * by);
    var m = vec2<f32>(0.0);
    for (var dy = 0; dy < by; dy = dy + 1) {
        for (var dx = 0; dx < bx; dx = dx + 1) {
            m += textureLoad(src, min(origin + vec2<i32>(dx, dy), hi), 0).xy;
        }
    }
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(m / f32(bx * by), 0.0, 0.0));
}

const SPAN: u32 = 256u;
const RMAX: i32 = 128;
var<workgroup> line: array<vec4<f32>, 512>;

fn box_line(lid: u32, start: i32, lane: i32, length: i32, horizontal: bool) -> vec4<f32> {
    let r = clamp(i32(g.cfg.x), 1, RMAX);
    let count = i32(SPAN) + 2 * r;
    for (var j = i32(lid); j < count; j = j + i32(SPAN)) {
        let q = start - r + j;
        var v = vec4<f32>(0.0);
        if (q >= 0 && q < length) {
            if (horizontal) {
                v = textureLoad(src, vec2<i32>(q, lane), 0);
            } else {
                v = textureLoad(src, vec2<i32>(lane, q), 0);
            }
        }
        line[j] = v;
    }
    workgroupBarrier();
    var sum = vec4<f32>(0.0);
    for (var k = 0; k <= 2 * r; k = k + 1) {
        sum += line[i32(lid) + k];
    }
    let x = start + i32(lid);
    let n = f32(min(x + r, length - 1) - max(x - r, 0) + 1);
    return sum / n;
}

@compute @workgroup_size(256, 1)
fn box_h(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let size = vec2<i32>(textureDimensions(dst));
    let start = i32(wg.x * SPAN);
    let y = i32(wg.y);
    let v = box_line(lid, start, y, size.x, true);
    let x = start + i32(lid);
    if (x < size.x) {
        textureStore(dst, vec2<i32>(x, y), v);
    }
}

@compute @workgroup_size(256, 1)
fn box_v(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let size = vec2<i32>(textureDimensions(dst));
    let start = i32(wg.x * SPAN);
    let x = i32(wg.y);
    let v = box_line(lid, start, x, size.y, false);
    let y = start + i32(lid);
    if (y < size.y) {
        textureStore(dst, vec2<i32>(x, y), v);
    }
}

@compute @workgroup_size(16, 16)
fn coef(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let m = textureLoad(src, vec2<i32>(id.xy), 0);
    var a = 0.0;
    var ta = 0.0;
    if (g.cfg.z < 0.5) {
        let variance = max(m.y - m.x * m.x, 0.0);
        a = variance / (variance + g.cfg.y);
        ta = variance * variance / (variance * variance + TONE_BASE_EPS * TONE_BASE_EPS);
    }
    // xy: the clarity base. zw: the tone base Highlights and Shadows pick
    // their zone from, smooth across texture so a lift keeps it.
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(a, m.x - a * m.x, ta, m.x - ta * m.x));
}
