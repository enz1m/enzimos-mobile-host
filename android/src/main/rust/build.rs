fn main() {
    // On Android, we provide libxkbcommon.so in jniLibs
    if std::env::var("CARGO_CFG_TARGET_OS").unwrap() == "android" {
        let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
        let jni_libs_subdir = match target_arch.as_str() {
            "aarch64" => "arm64-v8a",
            "x86_64" => "x86_64",
            _ => "arm64-v8a",
        };

        let jni_libs = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("../jniLibs")
            .join(jni_libs_subdir);

        if jni_libs.exists() {
            println!("cargo:rustc-link-search=native={}", jni_libs.display());
            println!(
                "cargo:warning=Added link search path: {}",
                jni_libs.display()
            );
        } else {
            println!(
                "cargo:warning=jniLibs directory not found at: {}",
                jni_libs.display()
            );
        }

        println!("cargo:rustc-link-lib=dylib=xkbcommon");

        // Force export of NativeActivity JNI symbols from android-activity crate
        println!("cargo:rustc-link-arg=-Wl,--no-gc-sections");
        println!("cargo:rustc-link-arg=-Wl,--undefined=ANativeActivity_onCreate");
    }
}
