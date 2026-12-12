fn main() {
    println!("cargo:rerun-if-changed=src/gamepad_native.m");
    println!("cargo:rerun-if-changed=src/login_input.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    cc::Build::new()
        .file("src/gamepad_native.m")
        .file("src/login_input.m")
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .compile("piulink_gamepad_bridge");
    for framework in ["Foundation", "CoreFoundation", "IOKit", "Security", "CoreGraphics"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
