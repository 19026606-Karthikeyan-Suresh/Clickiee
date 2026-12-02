use std::path::PathBuf;

fn main() {
    updater();
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new().app_manifest(include_str!("app.manifest")),
    ))
    .expect("could not prepare Clickiee's Windows resources");
}

/// Bakes the updater's public key and default release source into the build.
/// The key comes from `CLICKIEE_UPDATE_PUBKEY` or, on the release PC, from
/// `%USERPROFILE%\.clickiee\updater.key.pub` (created by `npm run release`).
/// Without a key the updater stays off in that build.
fn updater() {
    println!("cargo:rerun-if-env-changed=CLICKIEE_UPDATE_PUBKEY");
    println!("cargo:rerun-if-env-changed=CLICKIEE_UPDATE_DIR");
    println!("cargo:rerun-if-env-changed=CLICKIEE_UPDATE_REPO");
    let key_file = std::env::var_os("USERPROFILE").map(|home| {
        PathBuf::from(home)
            .join(".clickiee")
            .join("updater.key.pub")
    });
    if let Some(path) = &key_file {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let key = std::env::var("CLICKIEE_UPDATE_PUBKEY").ok().or_else(|| {
        key_file
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
    });
    if let Some(key) = key
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
    {
        println!("cargo:rustc-env=CLICKIEE_UPDATE_PUBKEY={key}");
    }
    let folder = std::env::var("CLICKIEE_UPDATE_DIR")
        .ok()
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
                .parent()
                .unwrap()
                .join("releases")
                .display()
                .to_string()
        });
    println!("cargo:rustc-env=CLICKIEE_UPDATE_DIR={folder}");
    if let Ok(repository) = std::env::var("CLICKIEE_UPDATE_REPO") {
        println!("cargo:rustc-env=CLICKIEE_UPDATE_REPO={repository}");
    }
}
