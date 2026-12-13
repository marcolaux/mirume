// Synthetic scene-linear test target generator on the GPU (up to 100 MP).
// Mirrors `cpu::generate_synthetic_target` for benchmarks and halo testing.

@group(0) @binding(0) var dst: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(16, 16)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(dst);
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let u = (f32(id.x) + 0.5) / f32(size.x);
    let v = (f32(id.y) + 0.5) / f32(size.y);
    var rgb = vec3<f32>(0.0);
    if (u < 0.5 && v < 0.5) {
        let in_win = u > 0.12 && u < 0.38 && v > 0.10 && v < 0.40;
        let on_bar = abs(u - 0.25) < 0.015 || abs(v - 0.25) < 0.015;
        if (in_win && !on_bar) {
            rgb = vec3<f32>(3.5, 3.3, 3.0);
        } else {
            rgb = vec3<f32>(0.04, 0.042, 0.045);
        }
    } else if (u >= 0.5 && v < 0.5) {
        let stop = -6.0 + (u - 0.5) * 2.0 * 9.0;
        let base = 0.18 * exp2(stop);
        var tex = 1.0;
        if (v > 0.25) {
            let s = sin(u * 90.0) * sin(v * 90.0) * 0.25;
            tex = max(1.0 + s, 0.1);
        }
        rgb = vec3<f32>(base * tex);
    } else if (u < 0.5 && v >= 0.5) {
        let col = min(u32(floor(u * 2.0 * 6.0)), 5u);
        let row = select(0.14, 0.45, v < 0.75);
        var p = vec3<f32>(0.85, 0.15, 0.80);
        if (col == 0u) { p = vec3<f32>(0.95, 0.12, 0.10); }
        else if (col == 1u) { p = vec3<f32>(0.90, 0.80, 0.10); }
        else if (col == 2u) { p = vec3<f32>(0.12, 0.85, 0.16); }
        else if (col == 3u) { p = vec3<f32>(0.10, 0.75, 0.88); }
        else if (col == 4u) { p = vec3<f32>(0.14, 0.20, 0.92); }
        rgb = p * row;
    } else {
        let dx = (u - 0.75) * 4.0;
        let dy = (v - 0.75) * 4.0;
        let r2 = dx * dx + dy * dy;
        if (r2 < 0.7) {
            let shade = max(1.0 - r2 * 0.75, 0.08);
            rgb = vec3<f32>(0.42, 0.26, 0.18) * shade;
        } else {
            rgb = vec3<f32>(0.10, 0.22, 0.48);
        }
    }
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(rgb, 1.0));
}
