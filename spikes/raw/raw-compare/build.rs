fn main() {
    // pkg-config's libraw_r.pc asks for -lstdc++, which macOS does not have;
    // emit the link lines ourselves and link libc++ through cc instead.
    let lib = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("libraw_r")
        .expect("libraw_r via pkg-config (brew install libraw)");
    let mut b = cc::Build::new();
    b.cpp(true).file("src/shim.cpp").flag("-std=c++17").flag("-O2");
    for p in &lib.include_paths {
        b.include(p);
    }
    b.compile("rawshim");
    for p in &lib.link_paths {
        println!("cargo:rustc-link-search=native={}", p.display());
    }
    println!("cargo:rustc-link-lib=dylib=raw_r");
    println!("cargo:rerun-if-changed=src/shim.cpp");
}
