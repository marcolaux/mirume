// Shared by the view, the tiled full-resolution apply and the quality pass.

struct Params {
    wb: vec4<f32>,
    // exposure (stops), clarity, compress, saturation
    a: vec4<f32>,
    // contrast, unused ×3
    b: vec4<f32>,
    // source w, h, coefficient field w, h
    sizes: vec4<f32>,
    // origin x, y (source px), source px per target px, mip level
    view: vec4<f32>,
    // target (dest) w, h, mode (0 fit, 1 actual pixels), unused
    dest: vec4<f32>,
};

const LUMA3: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const PIVOT: f32 = -2.4739; // log2(0.18)

// Bilinear (a, b) at a source pixel position. The field is read with
// textureLoad so it needs no filterable 32-bit float textures.
fn coefficients(ab: texture_2d<f32>, src_px: vec2<f32>, p: Params) -> vec2<f32> {
    let f = src_px * p.sizes.zw / p.sizes.xy - vec2<f32>(0.5);
    let i = vec2<i32>(floor(f));
    let t = f - floor(f);
    let hi = vec2<i32>(p.sizes.zw) - vec2<i32>(1);
    let c00 = textureLoad(ab, clamp(i, vec2<i32>(0), hi), 0).xy;
    let c10 = textureLoad(ab, clamp(i + vec2<i32>(1, 0), vec2<i32>(0), hi), 0).xy;
    let c01 = textureLoad(ab, clamp(i + vec2<i32>(0, 1), vec2<i32>(0), hi), 0).xy;
    let c11 = textureLoad(ab, clamp(i + vec2<i32>(1, 1), vec2<i32>(0), hi), 0).xy;
    return mix(mix(c00, c10, t.x), mix(c01, c11, t.x), t.y);
}

// White balance, local tone (base compression + clarity), contrast around
// mid-grey, exposure, saturation. Scene-linear in, scene-linear out.
fn develop(rgb_in: vec3<f32>, ab: vec2<f32>, p: Params) -> vec3<f32> {
    let rgb = rgb_in * p.wb.rgb;
    let i = log2(max(dot(rgb, LUMA3), 1e-6));
    let base = ab.x * i + ab.y;
    let compressed = mix(base, PIVOT, p.a.z);
    var o = compressed + (1.0 + p.a.y) * (i - base);
    o = PIVOT + (o - PIVOT) * p.b.x;
    var c = rgb * exp2(o - i + p.a.x);
    let y = dot(c, LUMA3);
    c = max(mix(vec3<f32>(y), c, p.a.w), vec3<f32>(0.0));
    return c;
}
