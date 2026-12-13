// Workgroup-privatised 256-bin R/G/B/Luma GPU histogram over the proxy level.
// Stays on GPU (Design Rule 2); optional 4 KiB readback when UI draws histogram.

@group(0) @binding(1) var src_proxy: texture_2d<f32>;
@group(0) @binding(2) var ab: texture_2d<f32>;
@group(0) @binding(3) var llap: texture_2d<f32>;
@group(0) @binding(4) var<storage, read_write> bins: array<atomic<u32>, 1024>;
// [stride, sample_w, sample_h, 0] for `histogram_from_linear` over `ext.texture`.
@group(0) @binding(5) var<uniform> hist_linear_cfg: vec4<u32>;

var<workgroup> local_bins: array<atomic<u32>, 1024>;

fn to_bin(v: f32) -> u32 {
    let s = linear_to_srgb_scalar(clamp(v, 0.0, 1.0));
    return min(u32(s * 255.0 + 0.5), 255u);
}

@compute @workgroup_size(16, 16)
fn main(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    // Each of the 256 threads zeroes 4 local bins.
    for (var k = 0u; k < 4u; k = k + 1u) {
        atomicStore(&local_bins[lid + k * 256u], 0u);
    }
    workgroupBarrier();

    let psize = textureDimensions(src_proxy);
    if (gid.x < psize.x && gid.y < psize.y) {
        let rgb = textureLoad(src_proxy, vec2<i32>(gid.xy), 0).rgb;
        let uv = (vec2<f32>(gid.xy) + vec2<f32>(0.5)) / vec2<f32>(psize);
        let src_px = uv * u.sizes.xy;
        let ab_v = coefficients(ab, src_px);
        let llap_v = select(0.0, sample_llap(llap, src_px), abs(u.tone1.z) > 1e-5);
        let c = develop(rgb, ab_v, llap_v, src_px);
        let y = dot(c, LUMA3);

        atomicAdd(&local_bins[to_bin(c.r)], 1u);
        atomicAdd(&local_bins[256u + to_bin(c.g)], 1u);
        atomicAdd(&local_bins[512u + to_bin(c.b)], 1u);
        atomicAdd(&local_bins[768u + to_bin(y)], 1u);
    }
    workgroupBarrier();

    for (var k = 0u; k < 4u; k = k + 1u) {
        let idx = lid + k * 256u;
        let v = atomicLoad(&local_bins[idx]);
        if (v > 0u) {
            atomicAdd(&bins[idx], v);
        }
    }
}

// Bins an already-developed linear RGB texture (`ext.texture` post-Stage-1..7)
// into 256 sRGB R/G/B/Luma bins without re-applying M4 `develop()`.
@compute @workgroup_size(16, 16)
fn histogram_from_linear(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    for (var k = 0u; k < 4u; k = k + 1u) {
        atomicStore(&local_bins[lid + k * 256u], 0u);
    }
    workgroupBarrier();

    let tex_size = textureDimensions(src_proxy);
    let stride = max(hist_linear_cfg.x, 1u);
    let sx = gid.x * stride;
    let sy = gid.y * stride;
    if (gid.x < hist_linear_cfg.y && gid.y < hist_linear_cfg.z && sx < tex_size.x && sy < tex_size.y) {
        let c = max(textureLoad(src_proxy, vec2<i32>(i32(sx), i32(sy)), 0).rgb, vec3<f32>(0.0));
        let y = dot(c, LUMA3);

        atomicAdd(&local_bins[to_bin(c.r)], 1u);
        atomicAdd(&local_bins[256u + to_bin(c.g)], 1u);
        atomicAdd(&local_bins[512u + to_bin(c.b)], 1u);
        atomicAdd(&local_bins[768u + to_bin(y)], 1u);
    }
    workgroupBarrier();

    for (var k = 0u; k < 4u; k = k + 1u) {
        let idx = lid + k * 256u;
        let v = atomicLoad(&local_bins[idx]);
        if (v > 0u) {
            atomicAdd(&bins[idx], v);
        }
    }
}
