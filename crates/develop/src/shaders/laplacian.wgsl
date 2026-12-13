// Fast Local Laplacian unit-strength detail delta (Aubry et al. 2014).
// Exact mirror of `cpu::compute_local_laplacian`.
//
// Operates on proxy log2 luminance (channel .x of the cached moments texture)
// using rgba32float textures (channel .x stores the scalar) so no optional
// storage-texture format extensions are needed.

struct LapUniforms {
    // [g_k, sigma_r, min_log, max_log]
    p0: vec4<f32>,
    // [sample_k, num_samples_K, 0.0, 0.0]
    p1: vec4<f32>,
};

@group(0) @binding(0) var<uniform> lp: LapUniforms;
@group(0) @binding(1) var tex_a: texture_2d<f32>;
@group(0) @binding(2) var tex_b: texture_2d<f32>;
@group(0) @binding(3) var tex_c: texture_2d<f32>;
@group(0) @binding(4) var dst: texture_storage_2d<rgba32float, write>;

fn sample_up(coarse: texture_2d<f32>, dst_px: vec2<f32>, dst_size: vec2<f32>) -> f32 {
    let cs = vec2<f32>(textureDimensions(coarse));
    let f = dst_px * cs / dst_size - vec2<f32>(0.5);
    let i = vec2<i32>(floor(f));
    let t = f - floor(f);
    let hi = vec2<i32>(textureDimensions(coarse)) - vec2<i32>(1);
    let c00 = textureLoad(coarse, clamp(i, vec2<i32>(0), hi), 0).x;
    let c10 = textureLoad(coarse, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), hi), 0).x;
    let c01 = textureLoad(coarse, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), hi), 0).x;
    let c11 = textureLoad(coarse, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), hi), 0).x;
    return mix(mix(c00, c10, t.x), mix(c01, c11, t.x), t.y);
}

// Clear a pyramid level to zero.
@compute @workgroup_size(16, 16)
fn clear_zero(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(0.0));
}

// 3×3 tent Gaussian downsample: tex_a (fine) -> dst (coarse).
@compute @workgroup_size(16, 16)
fn gauss_down(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let hi = vec2<i32>(textureDimensions(tex_a)) - vec2<i32>(1);
    let c = vec2<i32>(id.xy) * 2;
    var sum = 0.0;
    for (var dy = -1; dy <= 1; dy = dy + 1) {
        let wy = select(1.0, 2.0, dy == 0);
        let sy = clamp(c.y + dy, 0, hi.y);
        for (var dx = -1; dx <= 1; dx = dx + 1) {
            let wx = select(1.0, 2.0, dx == 0);
            let sx = clamp(c.x + dx, 0, hi.x);
            sum += textureLoad(tex_a, vec2<i32>(sx, sy), 0).x * (wx * wy);
        }
    }
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(sum * 0.0625, 0.0, 0.0, 0.0));
}

// Remaps proxy log2 luminance `tex_a.x` around reference intensity `lp.p0.x`:
// F_k(I) = (I - g_k) * exp(-0.5 * ((I - g_k) / sigma_r)^2).
@compute @workgroup_size(16, 16)
fn remap(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let i = textureLoad(tex_a, vec2<i32>(id.xy), 0).x;
    let d = i - lp.p0.x;
    let inv_2sig2 = 0.5 / max(lp.p0.y * lp.p0.y, 1e-4);
    let v = d * exp(-d * d * inv_2sig2);
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(v, 0.0, 0.0, 0.0));
}

// Accumulates weighted Laplacian band into ping-pong accumulator:
// tex_a = G[l], tex_b = R[l], tex_c = R[l+1], dst = acc_out
// Reads previous accumulator from tex_a.y? No — keep G[l] in tex_a.x and previous acc in tex_b.y?
// Even simpler: bind prev_acc at binding 5! Wait: let's add binding 5 cleanly.
@group(0) @binding(5) var prev_acc: texture_2d<f32>;

@compute @workgroup_size(16, 16)
fn accum_lap(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let p = vec2<i32>(id.xy);
    let prev = textureLoad(prev_acc, p, 0).x;
    let g_val = clamp(textureLoad(tex_a, p, 0).x, lp.p0.z, lp.p0.w);
    let step = (lp.p0.w - lp.p0.z) / max(lp.p1.y - 1.0, 1.0);
    let w = max(1.0 - abs(g_val - lp.p0.x) / step, 0.0);
    var out_v = prev;
    if (w > 0.0) {
        let r_cur = textureLoad(tex_b, p, 0).x;
        let up = sample_up(tex_c, vec2<f32>(id.xy) + vec2<f32>(0.5), vec2<f32>(size));
        out_v = prev + w * (r_cur - up);
    }
    textureStore(dst, p, vec4<f32>(out_v, 0.0, 0.0, 0.0));
}

// Collapses one pyramid level: dst = tex_a (detail[l]) + upsample(tex_b = collapsed[l+1]).
@compute @workgroup_size(16, 16)
fn collapse(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let p = vec2<i32>(id.xy);
    let detail = textureLoad(tex_a, p, 0).x;
    let up = sample_up(tex_b, vec2<f32>(id.xy) + vec2<f32>(0.5), vec2<f32>(size));
    textureStore(dst, p, vec4<f32>(detail + up, 0.0, 0.0, 0.0));
}
