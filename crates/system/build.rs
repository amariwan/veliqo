fn main() {
    println!("cargo:rerun-if-changed=src/macos_events.c");
    println!("cargo:rerun-if-changed=src/macos_resources.m");
    println!("cargo:rerun-if-changed=src/macos_metrics.c");
    println!("cargo:rerun-if-changed=src/macos_runtime.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/macos_events.c")
            .compile("veliqo_macos_events");
        println!("cargo:rustc-link-lib=framework=CoreServices");
        cc::Build::new()
            .file("src/macos_resources.m")
            .compile("veliqo_macos_resources");
        cc::Build::new()
            .file("src/macos_metrics.c")
            .compile("veliqo_macos_metrics");
        cc::Build::new()
            .file("src/macos_runtime.m")
            .compile("veliqo_macos_runtime");
        println!("cargo:rustc-link-lib=framework=IOKit");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=objc");
    }
}
