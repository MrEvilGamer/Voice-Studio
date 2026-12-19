fn main() {
    // Ensure Tauri resource directory exists on fresh clones even before
    // building the optional bundled Python eye-tracker runtime or VST2 DLL.
    let _ = std::fs::create_dir_all("tracker-runtime/eye-worker");
    let vst_dll = std::path::Path::new("vst/target/release/voice_studio_vst.dll");
    if !vst_dll.exists() {
        if let Some(parent) = vst_dll.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(vst_dll, b"");
    }

    // Compile vendored xiph RNNoise (C) — no bindgen, plain cc.
    // Always optimize RNNoise with O2/O3 even in dev builds so real-time 10 ms
    // audio frames process in <0.1 ms without debug-build stalls.
    let mut build = cc::Build::new();
    build
        .include("vendor/rnnoise-master/src")
        .include("vendor/rnnoise-master/include")
        .file("vendor/rnnoise-master/src/denoise.c")
        .file("vendor/rnnoise-master/src/rnn.c")
        .file("vendor/rnnoise-master/src/rnn_data.c")
        .file("vendor/rnnoise-master/src/pitch.c")
        .file("vendor/rnnoise-master/src/celt_lpc.c")
        .file("vendor/rnnoise-master/src/kiss_fft.c")
        .define("RNNOISE_BUILD", None)
        .define("_USE_MATH_DEFINES", None);

    let probe = build.get_compiler();
    if probe.is_like_msvc() {
        build.std("c11");
        build.flag("/O2");
    } else {
        build.std("c99");
        build.opt_level(3);
    }
    build.warnings(false).compile("rnnoise");
    println!("cargo:rerun-if-changed=vendor/rnnoise-master");

    tauri_build::build();
}
