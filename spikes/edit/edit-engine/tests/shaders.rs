//! Every shader parses and validates with naga, with readable errors.

fn check(name: &str, source: &str) {
    let module = match naga::front::wgsl::parse_str(source) {
        Ok(m) => m,
        Err(e) => panic!("{name}:\n{}", e.emit_to_string(source)),
    };
    let mut validator =
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all());
    if let Err(e) = validator.validate(&module) {
        panic!("{name}:\n{}", e.emit_to_string(source));
    }
}

#[test]
fn shaders_validate() {
    let common = include_str!("../src/shaders/common.wgsl");
    check("debug", include_str!("../src/shaders/debug.wgsl"));
    check("mip", include_str!("../src/shaders/mip.wgsl"));
    check("guided", include_str!("../src/shaders/guided.wgsl"));
    for (name, s) in [
        ("view", include_str!("../src/shaders/view.wgsl")),
        ("export", include_str!("../src/shaders/export.wgsl")),
        ("quality", include_str!("../src/shaders/quality.wgsl")),
    ] {
        check(name, &format!("{common}\n{s}"));
    }
}
