// Self-guided filter on log2 luminance (He, Sun & Tang 2013), at one
// resolution. The result is the pair (mean a, mean b) per pixel: the base at
// any resolution is then a·I + b, with I that resolution's log luminance
// ("fast guided filter", He & Sun 2015).
//
// prep:  src (rgba16float)  -> (I, I², 0, 0)
// box_h, box_v: box mean of radius g.x, edges renormalised
// coef:  (mean I, mean I²)  -> (a, b, 0, 0)

struct G {
    wb: vec4<f32>,
    // radius in this resolution's pixels, eps (stops²), kind (0 guided, 1 plain blur), unused
    g: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: G;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var dst: texture_storage_2d<rgba32float, write>;

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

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

// Moments from full resolution: the mean of I and of I² over this pixel's
// block of source pixels (block = source width / this width). Unlike a mip,
// this keeps the variance of detail smaller than one pixel at this resolution.
@compute @workgroup_size(16, 16)
fn prep_full(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let block = i32(textureDimensions(src).x / size.x);
    let hi = vec2<i32>(textureDimensions(src)) - vec2<i32>(1);
    let origin = vec2<i32>(id.xy) * block;
    var s = 0.0;
    var s2 = 0.0;
    for (var dy = 0; dy < block; dy = dy + 1) {
        for (var dx = 0; dx < block; dx = dx + 1) {
            let rgb = textureLoad(src, min(origin + vec2<i32>(dx, dy), hi), 0).rgb * g.wb.rgb;
            let i = log2(max(dot(rgb, LUMA), 1e-6));
            s += i;
            s2 += i * i;
        }
    }
    let n = f32(block * block);
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(s / n, s2 / n, 0.0, 0.0));
}

// Box mean along a row (box_h) or a column (box_v). One workgroup of 256
// threads covers 256 outputs: it loads the 256 + 2r inputs once into
// workgroup memory and each thread sums its window from there, so the texture
// is read about once instead of 2r + 1 times. Out-of-range taps are left out
// and the mean renormalised. The radius is clamped to RMAX.
const SPAN: u32 = 256u;
const RMAX: i32 = 128;
var<workgroup> line: array<vec4<f32>, 512>; // SPAN + 2·RMAX

// Second stage of the moments: averages blocks of (mean I, mean I²) from a
// finer moments texture (block = its width / this width). The blocks are
// equal, so the mean of means is the mean.
@compute @workgroup_size(16, 16)
fn reduce(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let block = i32(textureDimensions(src).x / size.x);
    let origin = vec2<i32>(id.xy) * block;
    var m = vec2<f32>(0.0);
    for (var dy = 0; dy < block; dy = dy + 1) {
        for (var dx = 0; dx < block; dx = dx + 1) {
            m += textureLoad(src, origin + vec2<i32>(dx, dy), 0).xy;
        }
    }
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(m / f32(block * block), 0.0, 0.0));
}

fn box_line(lid: u32, start: i32, lane: i32, length: i32, horizontal: bool) -> vec4<f32> {
    let r = min(i32(g.g.x), RMAX);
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

// Dispatch (ceil(width / 256), height).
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

// Dispatch (ceil(height / 256), width).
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
    if (g.g.z < 0.5) {
        let variance = max(m.y - m.x * m.x, 0.0);
        a = variance / (variance + g.g.y);
    }
    let b = m.x - a * m.x;
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(a, b, 0.0, 0.0));
}
