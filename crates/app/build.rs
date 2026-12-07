//! Deploy the WebView2 loader next to the executable.
//!
//! `webview2-com-sys` links the loader's import library but does not copy the
//! DLL, and Windows resolves `WebView2Loader.dll` from the application
//! directory. Copy the vendored x64 loader into the build output so that the
//! produced `flipa.exe` starts without extra setup.

use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let src = manifest.join("vendor").join("WebView2Loader.dll");
    println!("cargo:rerun-if-changed={}", src.display());

    if !cfg!(windows) || !src.exists() {
        return;
    }

    let Ok(out_dir) = std::env::var("OUT_DIR") else {
        return;
    };
    let out = PathBuf::from(out_dir);

    // OUT_DIR is `<target>/<profile>/build/<pkg>-<hash>/out`, so the profile
    // directory (where the executable is placed) is the parent of the ancestor
    // named `build`. Locating it by name avoids counting levels.
    let profile_dir = out
        .ancestors()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("build"))
        .and_then(|p| p.parent());

    let Some(profile_dir) = profile_dir else {
        println!("cargo:warning=не удалось определить папку сборки для WebView2Loader.dll");
        return;
    };

    let dst = profile_dir.join("WebView2Loader.dll");
    if let Err(error) = std::fs::copy(&src, &dst) {
        println!("cargo:warning=не удалось скопировать WebView2Loader.dll: {error}");
    }
}
