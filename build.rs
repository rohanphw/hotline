//! Links TDLib statically so the app is a single self-contained binary: no
//! helper process and no runtime dependency on Homebrew.
//!
//! Build requirement: `brew install tdlib` (pulls in OpenSSL).

use std::path::Path;

/// Telegram app key (api_id / api_hash from https://my.telegram.org/apps),
/// compiled into the binary so users go straight to the normal login.
/// Read from the environment, or from an untracked `.env.local` file:
///
/// ```text
/// HOTLINE_API_ID=123456
/// HOTLINE_API_HASH=0123456789abcdef0123456789abcdef
/// ```
fn embed_app_key() {
    println!("cargo:rerun-if-env-changed=HOTLINE_API_ID");
    println!("cargo:rerun-if-env-changed=HOTLINE_API_HASH");
    println!("cargo:rerun-if-changed=.env.local");

    let file = std::fs::read_to_string(".env.local").unwrap_or_default();
    let lookup = |name: &str| {
        std::env::var(name).ok().or_else(|| {
            file.lines().find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == name).then(|| value.trim().trim_matches('"').to_string())
            })
        })
    };
    let id = lookup("HOTLINE_API_ID").filter(|id| id.parse::<u32>().is_ok_and(|id| id > 0));
    let hash = lookup("HOTLINE_API_HASH").filter(|hash| !hash.is_empty());
    match (id, hash) {
        (Some(id), Some(hash)) => {
            println!("cargo:rustc-env=HOTLINE_EMBEDDED_API_ID={id}");
            println!("cargo:rustc-env=HOTLINE_EMBEDDED_API_HASH={hash}");
        }
        _ => println!(
            "cargo:warning=No Telegram app key found (HOTLINE_API_ID / HOTLINE_API_HASH). \
             This build will ask for one on first launch."
        ),
    }
}

// Custom prefixes can have broadcast support without the install script's marker.
fn has_broadcast_codecs(lib: &Path) -> bool {
    if lib.join(".broadcast-codecs").is_file() {
        return true;
    }
    let Ok(output) = std::process::Command::new("nm")
        .arg("-gU")
        .arg(lib.join("libavcodec.a"))
        .arg(lib.join("libavformat.a"))
        .output()
    else {
        return false;
    };
    let symbols = String::from_utf8_lossy(&output.stdout);
    output.status.success()
        && ["_ff_aac_decoder", "_ff_hevc_decoder", "_ff_mov_demuxer", "_ff_matroska_demuxer", "_ff_mpegts_demuxer"]
            .iter()
            .all(|name| symbols.split_whitespace().any(|symbol| symbol == *name))
}

/// Link the call engine (WebRTC, tgcalls and the shim in `engine/`) when it
/// has been built with `scripts/calls-engine.sh`. Without it the app builds
/// with calling switched off.
fn link_calls_engine(brew: &str) {
    println!("cargo::rustc-check-cfg=cfg(calls_engine)");
    println!("cargo:rerun-if-env-changed=HOTLINE_CALLS_PREFIX");
    println!("cargo:rerun-if-changed=engine");
    let prefix = std::env::var("HOTLINE_CALLS_PREFIX").unwrap_or_else(|_| {
        format!("{}/Library/Caches/hotline-calls", std::env::var("HOME").unwrap_or_default())
    });
    let engine = format!("{prefix}/engine");
    println!("cargo:rerun-if-changed={engine}/build.ninja");
    println!("cargo:rerun-if-changed={engine}/CMakeCache.txt");
    if !Path::new(&format!("{engine}/build.ninja")).exists() {
        println!("cargo:warning=Call engine not built; calls are disabled. Run scripts/calls-engine.sh to enable them.");
        return;
    }
    let cache = std::fs::read_to_string(format!("{engine}/CMakeCache.txt")).unwrap_or_default();
    let source = cache.lines()
        .find_map(|line| line.strip_prefix("CMAKE_HOME_DIRECTORY:INTERNAL="))
        .and_then(|dir| Path::new(dir).canonicalize().ok());
    if source.is_none() || source != Path::new("engine").canonicalize().ok() {
        println!("cargo:warning=Call engine cache at {engine} does not match this checkout. Calls are disabled. Run scripts/calls-engine.sh with a fresh HOTLINE_CALLS_PREFIX and use it for Cargo too.");
        return;
    }
    println!("cargo:rerun-if-changed={prefix}/local/lib/libavcodec.a");
    println!("cargo:rerun-if-changed={prefix}/local/lib/libavformat.a");
    if !has_broadcast_codecs(&Path::new(&prefix).join("local/lib")) {
        println!("cargo:warning=Could not verify FFmpeg broadcast codecs. Calls are disabled. Run scripts/calls-engine.sh to rebuild them.");
        return;
    }
    // Pick up edits to the shim; a no-op when nothing changed.
    let built = std::process::Command::new("cmake").args(["--build", &engine]).status();
    if !built.is_ok_and(|status| status.success()) {
        panic!("Building the call engine in {engine} failed. Run scripts/calls-engine.sh to see why.");
    }
    println!("cargo:rerun-if-changed={engine}/libhotline_engine.a");
    println!("cargo:rustc-cfg=calls_engine");
    // Archives by full path, so a .dylib of the same name is never preferred.
    println!("cargo:rustc-link-arg={engine}/libhotline_engine.a");
    for lib in ["librnnoise.a", "libopenh264.a", "libdav1d.a", "libavformat.a", "libavcodec.a", "libswresample.a", "libavutil.a"] {
        println!("cargo:rustc-link-arg={prefix}/local/lib/{lib}");
    }
    for (formula, lib) in [("opus", "libopus.a"), ("libvpx", "libvpx.a"), ("jpeg-turbo", "libjpeg.a")] {
        println!("cargo:rustc-link-arg={brew}/opt/{formula}/lib/{lib}");
    }
    for framework in [
        "AppKit", "ApplicationServices", "AudioToolbox", "AVFoundation", "CoreAudio", "CoreFoundation",
        "CoreGraphics", "CoreMedia", "CoreMediaIO", "CoreServices", "CoreVideo", "Foundation", "IOKit",
        "IOSurface", "Metal", "MetalKit", "Network", "OpenGL", "QuartzCore", "Security",
        "SystemConfiguration", "VideoToolbox",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    // `@available` checks in Objective-C code call into clang's runtime library,
    // which the Rust linker driver does not add by itself.
    let runtime = std::process::Command::new("clang").arg("--print-file-name=libclang_rt.osx.a").output();
    match runtime.ok().map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()) {
        Some(path) if Path::new(&path).is_absolute() => println!("cargo:rustc-link-arg={path}"),
        _ => panic!("Could not locate clang's runtime library (libclang_rt.osx.a); is Xcode installed?"),
    }
    // Objective-C categories inside the archive must be kept by the linker.
    println!("cargo:rustc-link-arg=-ObjC");
}

fn main() {
    embed_app_key();
    println!("cargo:rerun-if-env-changed=TDLIB_PREFIX");
    println!("cargo:rerun-if-env-changed=OPENSSL_PREFIX");

    let brew = if Path::new("/opt/homebrew").exists() { "/opt/homebrew" } else { "/usr/local" };
    let tdlib = std::env::var("TDLIB_PREFIX").unwrap_or_else(|_| brew.to_string());
    let openssl = std::env::var("OPENSSL_PREFIX").unwrap_or_else(|_| {
        ["openssl@4", "openssl@3", "openssl"]
            .iter()
            .map(|name| format!("{brew}/opt/{name}"))
            .find(|dir| Path::new(&format!("{dir}/lib/libcrypto.a")).exists())
            .unwrap_or_else(|| format!("{brew}/opt/openssl"))
    });

    if !Path::new(&format!("{tdlib}/lib/libtdjson_static.a")).exists() {
        panic!("TDLib static libraries not found in {tdlib}/lib. Run `brew install tdlib` or set TDLIB_PREFIX.");
    }

    println!("cargo:rustc-link-search=native={tdlib}/lib");
    for lib in [
        "tdjson_static", "tdjson_private", "tdclient", "tdcore", "tdmtproto", "tde2e", "tdapi",
        "tddb", "tdsqlite", "tdnet", "tdactor", "tdutils",
    ] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    // Pass OpenSSL archives by full path: with `-lssl` the macOS linker would
    // pick the .dylib sitting next to them and reintroduce a runtime dependency.
    for lib in ["libssl.a", "libcrypto.a"] {
        println!("cargo:rustc-link-arg={openssl}/lib/{lib}");
    }
    link_calls_engine(brew);
    println!("cargo:rustc-link-lib=dylib=z");
    println!("cargo:rustc-link-lib=dylib=c++");
    // Mini Apps look up WKWebView at runtime; the class must be loaded.
    println!("cargo:rustc-link-lib=framework=WebKit");
}
