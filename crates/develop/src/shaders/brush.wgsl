// Pure-WGSL compute brush dab rasterizer (Design Rule 5: exact mirror of `brush.rs` CPU).
//
// Evaluates a batch of dabs inside a scissored dirty rectangle `[x0, y0, x1, y1)`
// sequentially on top of `coverage_in` and writes the updated coverage into `coverage_out`.

struct BrushUniforms {
    // [x0, y0, x1, y1] exclusive pixel scissor rectangle
    dirty_rect: vec4<u32>,
    // [width, height, dab_count, 0]
    size_count: vec4<u32>,
};

struct GpuBrushDab {
    // [cx_px, cy_px, radius_px, inner_px]
    geom: vec4<f32>,
    // [flow (0..1), erase (0.0 or 1.0), inv_span (1 / max(r - inner, 1e-6)), 0.0]
    style: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: BrushUniforms;
@group(0) @binding(1) var<storage, read> dabs: array<GpuBrushDab>;
@group(0) @binding(2) var coverage_in: texture_2d<f32>;
@group(0) @binding(3) var coverage_out: texture_storage_2d<r32float, write>;

@compute @workgroup_size(16, 16)
fn stamp_dabs(@builtin(global_invocation_id) id: vec3<u32>) {
    let px = u.dirty_rect.x + id.x;
    let py = u.dirty_rect.y + id.y;
    if (px >= u.dirty_rect.z || py >= u.dirty_rect.w || px >= u.size_count.x || py >= u.size_count.y) {
        return;
    }

    let coord = vec2<i32>(i32(px), i32(py));
    var cov = textureLoad(coverage_in, coord, 0).r;
    let fx = f32(px) + 0.5;
    let fy = f32(py) + 0.5;
    let count = u.size_count.z;

    for (var i = 0u; i < count; i = i + 1u) {
        let dab = dabs[i];
        let dx = fx - dab.geom.x;
        let dy = fy - dab.geom.y;
        let r = dab.geom.z;
        let d2 = dx * dx + dy * dy;
        let r2 = r * r;
        if (d2 >= r2) {
            continue;
        }
        let inner = dab.geom.w;
        var a = 1.0;
        if (d2 > inner * inner) {
            let d = sqrt(d2);
            let t = clamp(1.0 - (d - inner) * dab.style.z, 0.0, 1.0);
            a = t * t * (3.0 - 2.0 * t);
        }
        let amount = a * dab.style.x;
        if (dab.style.y > 0.5) {
            cov = cov * (1.0 - amount);
        } else {
            cov = cov + (1.0 - cov) * amount;
        }
    }

    textureStore(coverage_out, coord, vec4<f32>(clamp(cov, 0.0, 1.0), 0.0, 0.0, 1.0));
}

@compute @workgroup_size(16, 16)
fn clear_mask(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= u.size_count.x || id.y >= u.size_count.y) {
        return;
    }
    textureStore(coverage_out, vec2<i32>(i32(id.x), i32(id.y)), vec4<f32>(0.0, 0.0, 0.0, 1.0));
}
