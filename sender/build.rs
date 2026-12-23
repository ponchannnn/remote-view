//! FFmpeg の DLL を実行ファイルの隣へコピーする。

use std::{env, fs, path::Path};

const DLLS: [&str; 4] = [
    "avcodec-63.dll",
    "avformat-63.dll",
    "avutil-61.dll",
    "swresample-7.dll",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");

    let ffmpeg = env::var("FFMPEG_DIR").expect("FFMPEG_DIR is set in .cargo/config.toml");
    let bin = Path::new(&ffmpeg).join("bin");
    // OUT_DIR は target/<profile>/build/ の下にある。
    let out_dir = env::var("OUT_DIR").unwrap();
    let profile_dir = Path::new(&out_dir)
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "build"))
        .and_then(Path::parent)
        .expect("OUT_DIR is inside target/<profile>/build");

    for dll in DLLS {
        let source = bin.join(dll);
        println!("cargo:rerun-if-changed={}", source.display());
        if let Err(e) = fs::copy(&source, profile_dir.join(dll)) {
            panic!(
                "{}: {e}\nscripts/setup-ffmpeg.ps1 を実行してください",
                source.display()
            );
        }
    }
}
