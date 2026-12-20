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
    println!("cargo:rustc-link-lib=dylib=z");
    println!("cargo:rustc-link-lib=dylib=c++");
}
