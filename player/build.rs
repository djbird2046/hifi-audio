fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        println!("cargo:rerun-if-changed=src/ios/queue.m");
        cc::Build::new()
            .file("src/ios/queue.m")
            .flag("-fobjc-arc")
            .flag("-std=gnu11")
            .compile("hifi_queue");
        for framework in ["Foundation", "AudioToolbox", "AVFoundation"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
