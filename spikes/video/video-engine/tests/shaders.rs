//! Validate WGSL shaders with naga before runtime.

#[test]
fn video_shader_validates() {
    let source = include_str!("../src/video.wgsl");
    let module = match naga::front::wgsl::parse_str(source) {
        Ok(m) => m,
        Err(e) => panic!("video.wgsl parse error:\n{}", e.emit_to_string(source)),
    };
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    if let Err(e) = validator.validate(&module) {
        panic!("video.wgsl validation error:\n{}", e.emit_to_string(source));
    }
}
