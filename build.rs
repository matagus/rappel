//! Compiles the macOS-only KVO helper that watches the universal-access
//! preferences (Reduce motion, Increase contrast) for src/ui/appearance.rs.

fn main() {
    println!("cargo:rerun-if-changed=src/macos_accessibility.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/macos_accessibility.m")
            .flag("-fobjc-arc")
            .compile("rappel_macos_accessibility");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
}
