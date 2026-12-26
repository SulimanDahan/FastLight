//! Build script for locale copying and Windows resource embedding.

fn main() {
    copy_locales();

    #[cfg(windows)]
    embed_windows_manifest();
}

fn copy_locales() {
    use std::{env, fs, path::PathBuf};

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory"));
    let target_dir = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("target"));
    let profile = env::var("PROFILE").unwrap_or_else(|_| "debug".to_owned());
    let target = env::var("TARGET").unwrap_or_default();
    let output_directory = if target.contains("pc-windows") {
        target_dir.join(&target).join(&profile)
    } else {
        target_dir.join(&profile)
    };
    let locale_output = output_directory.join("locales");
    if let Err(error) = fs::create_dir_all(&locale_output) {
        panic!("could not create locale output directory: {error}");
    }

    for locale in [
        "ar", "de", "en", "es", "fa", "fr", "hi", "ja", "ko", "ru", "tr", "ur", "zh", "zh-TW",
    ] {
        let source = manifest_dir.join("locales").join(format!("{locale}.json"));
        let destination = locale_output.join(format!("{locale}.json"));
        fs::copy(&source, &destination)
            .unwrap_or_else(|error| panic!("could not copy {}: {error}", source.display()));
    }

    println!("cargo:rerun-if-changed=locales");
}

#[cfg(windows)]
fn embed_windows_manifest() {
    use std::{env, path::PathBuf, process::Command};

    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=app.rc");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let resource = out_dir.join("app.res");
    let status = Command::new("rc.exe")
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg("app.rc")
        .status()
        .expect("Windows SDK rc.exe must be available to build FastLight");
    assert!(status.success(), "resource compiler failed");
    println!("cargo:rustc-link-arg={}", resource.display());
}
