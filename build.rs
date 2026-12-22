//! Compiles the macOS-only KVO helper that watches the universal-access
//! preferences (Reduce motion, Increase contrast) for src/ui/appearance.rs,
//! and bundles the app icon as a GResource.

fn main() {
    println!("cargo:rerun-if-changed=src/macos_accessibility.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/macos_accessibility.m")
            .flag("-fobjc-arc")
            .compile("rappel_macos_accessibility");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }

    println!("cargo:rerun-if-changed=data/rappel.gresource.xml");
    println!("cargo:rerun-if-changed=assets/logo.svg");
    println!(
        "cargo:rerun-if-changed=data/icons/hicolor/scalable/actions/sidebar-show-symbolic.svg"
    );
    println!(
        "cargo:rerun-if-changed=data/icons/hicolor/scalable/actions/view-options-symbolic.svg"
    );
    println!("cargo:rerun-if-changed=data/icons/hicolor/scalable/actions/emblem-ok-symbolic.svg");
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let target = format!("{out_dir}/rappel.gresource");
    let status = std::process::Command::new("glib-compile-resources")
        .args([
            "--sourcedir=data",
            "--target",
            &target,
            "data/rappel.gresource.xml",
        ])
        .status()
        .expect("glib-compile-resources not found (install the glib development tools)");
    assert!(status.success(), "glib-compile-resources failed");
}
