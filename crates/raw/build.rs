#[cfg(feature = "libraw")]
fn main() {
    // pkg-config's libraw_r.pc asks for -lstdc++, which macOS lacks; emit link
    // lines manually and let cc link libc++ cleanly.
    let lib = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("libraw_r")
        .expect("libraw_r via pkg-config (install libraw, e.g. `brew install libraw`)");

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .file("src/libraw_shim.cpp")
        .flag_if_supported("-std=c++17")
        .flag_if_supported("-O2");
    for inc in &lib.include_paths {
        build.include(inc);
    }
    build.compile("mirume_libraw_shim");

    for path in &lib.link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    println!("cargo:rustc-link-lib=dylib=raw_r");
    println!("cargo:rerun-if-changed=src/libraw_shim.cpp");
}

#[cfg(not(feature = "libraw"))]
fn main() {}
