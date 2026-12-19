fn main() {
    println!("cargo:rerun-if-changed=src/mac.m");
    cc::Build::new()
        .file("src/mac.m")
        .flag("-fobjc-arc")
        .compile("mac");
    println!("cargo:rustc-link-lib=framework=AppKit");
}
