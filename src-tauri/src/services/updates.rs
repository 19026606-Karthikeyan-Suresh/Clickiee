//! Local auto-update. `npm run release` drops a signed installer and a
//! `latest.json` manifest into a folder on this PC; Clickiee accepts an update
//! only when the version is newer, the SHA-256 matches and the minisign
//! signature verifies against the public key baked in at build time. The
//! verified bytes are copied to Clickiee's own data folder before they run,
//! so the file in the release folder cannot be swapped after the check.

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// The updater public key (base64 of the minisign key file), set by build.rs.
pub const PUBKEY: Option<&str> = option_env!("CLICKIEE_UPDATE_PUBKEY");
/// The release folder this build looks in when Settings leave it empty.
pub const DEFAULT_DIR: Option<&str> = option_env!("CLICKIEE_UPDATE_DIR");

const MANIFEST: &str = "latest.json";
const MANIFEST_LIMIT: u64 = 64 * 1024;
const SIGNATURE_LIMIT: u64 = 16 * 1024;
const INSTALLER_LIMIT: u64 = 400 * 1024 * 1024;

#[derive(Deserialize)]
pub struct Manifest {
    pub version: String,
    /// Installer file name inside the release folder.
    pub installer: String,
    /// Lowercase hex SHA-256 of the installer.
    pub sha256: String,
    #[serde(default)]
    pub notes: String,
}

/// An installer that passed every check, held in memory.
pub struct Verified {
    pub version: Version,
    pub notes: String,
    pub installer: Vec<u8>,
}

/// What Settings and the tray show.
#[derive(Clone, Default, Serialize)]
pub struct Status {
    pub current: String,
    /// A verified newer version waiting to be installed.
    pub available: Option<String>,
    pub notes: String,
    pub folder: String,
    /// The last problem, in plain words ("" when fine).
    pub message: String,
    /// False when this build has no update key (plain `tauri build`).
    pub enabled: bool,
}

/// The release folder to watch.
pub fn folder(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if configured.is_empty() {
        DEFAULT_DIR.map(PathBuf::from)
    } else {
        Some(PathBuf::from(configured))
    }
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|_| format!("Could not read {}.", name(path)))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("Could not read {}.", name(path)))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} is too large.", name(path)));
    }
    Ok(bytes)
}

fn name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

fn base64_text(encoded: &str, what: &str) -> Result<String, String> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    STANDARD
        .decode(encoded.trim())
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(|| format!("The update {what} is malformed."))
}

/// The newer version in `manifest`, if any.
pub fn newer(manifest: &str, current: &str) -> Result<Option<Version>, String> {
    let offered = Version::parse(manifest.trim()).map_err(|_| "The update version is invalid.")?;
    let current = Version::parse(current).map_err(|_| "This build's version is invalid.")?;
    Ok((offered > current).then_some(offered))
}

/// Checks an installer against its manifest entry and signature.
pub fn verify(
    manifest: &Manifest,
    installer: &[u8],
    signature: &str,
    pubkey: &str,
) -> Result<(), String> {
    let digest = Sha256::digest(installer);
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    if !hex.eq_ignore_ascii_case(manifest.sha256.trim()) {
        return Err("The update installer does not match its checksum.".into());
    }
    let key = minisign_verify::PublicKey::decode(&base64_text(pubkey, "key")?)
        .map_err(|_| "This build's update key is malformed.")?;
    let signature = minisign_verify::Signature::decode(&base64_text(signature, "signature")?)
        .map_err(|_| "The update signature is malformed.")?;
    key.verify(installer, &signature, false)
        .map_err(|_| "The update signature is not valid.".into())
}

/// Reads the release folder. `Ok(None)` means no newer version is there.
pub fn check(folder: &Path, current: &str, pubkey: &str) -> Result<Option<Verified>, String> {
    let manifest_path = folder.join(MANIFEST);
    if !manifest_path.is_file() {
        return Ok(None);
    }
    let manifest: Manifest = serde_json::from_slice(&read_limited(&manifest_path, MANIFEST_LIMIT)?)
        .map_err(|_| "latest.json is not a valid update manifest.")?;
    let Some(version) = newer(&manifest.version, current)? else {
        return Ok(None);
    };
    let file = Path::new(&manifest.installer);
    let plain_name = file.components().count() == 1
        && file
            .file_name()
            .is_some_and(|name| name == file.as_os_str())
        && manifest.installer.to_ascii_lowercase().ends_with(".exe");
    if !plain_name {
        return Err("The update manifest names an invalid installer.".into());
    }
    let installer = read_limited(&folder.join(file), INSTALLER_LIMIT)?;
    let signature = String::from_utf8(read_limited(
        &folder.join(format!("{}.sig", manifest.installer)),
        SIGNATURE_LIMIT,
    )?)
    .map_err(|_| "The update signature is malformed.")?;
    verify(&manifest, &installer, &signature, pubkey)?;
    Ok(Some(Verified {
        version,
        notes: manifest.notes.chars().take(2000).collect(),
        installer,
    }))
}

/// Remove staged installers whose version is now installed or superseded.
pub fn prune_installed(staging: &Path, current: &str) {
    let (Ok(entries), Ok(current)) = (fs::read_dir(staging), Version::parse(current)) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let version = name
            .to_str()
            .and_then(|name| name.strip_prefix("Clickiee_"))
            .and_then(|name| name.strip_suffix("_setup.exe"))
            .and_then(|version| Version::parse(version).ok());
        if version.is_some_and(|version| version <= current) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Writes the verified installer and a helper script into `staging`, then
/// starts the script hidden. The script waits for Clickiee to exit, runs the
/// installer silently and starts the new Clickiee. The caller exits next.
pub fn launch(update: &Verified, staging: &Path, relaunch: &Path) -> Result<(), String> {
    fs::create_dir_all(staging).map_err(|_| "Could not prepare the update folder.")?;
    let installer = staging.join(format!("Clickiee_{}_setup.exe", update.version));
    fs::write(&installer, &update.installer).map_err(|_| "Could not stage the update.")?;
    let script = staging.join("install.cmd");
    let quoted = |path: &Path| format!("\"{}\"", path.display());
    fs::write(
        &script,
        format!(
            "@echo off\r\nping -n 3 127.0.0.1 >nul\r\n{} /S\r\nstart \"\" {}\r\n",
            quoted(&installer),
            quoted(relaunch)
        ),
    )
    .map_err(|_| "Could not stage the update.")?;
    let mut command = std::process::Command::new("cmd.exe");
    command
        .arg("/d")
        .arg("/c")
        .arg(&script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        command.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|_| "Could not start the update.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A throwaway key pair made with `tauri signer generate`, used only here.
    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDBENUE1MzI1OEQxRUUyM0EKUldRNjRoNk5KVk5hRFo3Y2x6VFVvMkpwWjVDVVRudXJsMEVYcVYyRlMyS3ZrbElONkpVd3hMemwK";
    const PAYLOAD: &[u8] = b"clickiee test installer";
    const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRNjRoNk5KVk5hRFo4OENiZHJBQW9BVFFjL200d1dOY280VEhlNTF0TldzVkFZZ2hhcVM3YzdubExGb0E0dkZzZithaXNCUlNqWXFCeGlxNlJjRmZSeXREelVCTE1nNWdBPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2MDUyODA2CWZpbGU6cGF5bG9hZC5iaW4KaWwrTjFQbFYzdzgxd1pnSVE0cTJnNWN4Qm02d0ZWL2h3Q3pkK1I3bXZ1bWxyTThhL3Rud1k0RUVySzJPa2VFZm1hOE4wNmRKM25mRkNSbzNWNy9tQWc9PQo=";

    fn sha(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn manifest(sha256: String) -> Manifest {
        Manifest {
            version: "0.1.1".into(),
            installer: "Clickiee_0.1.1_x64-setup.exe".into(),
            sha256,
            notes: String::new(),
        }
    }

    #[test]
    fn only_newer_versions_are_offered() {
        assert_eq!(
            newer("0.1.1", "0.1.0").unwrap(),
            Some(Version::new(0, 1, 1))
        );
        assert_eq!(
            newer("0.2.0", "0.1.9").unwrap(),
            Some(Version::new(0, 2, 0))
        );
        assert_eq!(newer("0.1.0", "0.1.0").unwrap(), None);
        assert_eq!(newer("0.0.9", "0.1.0").unwrap(), None);
        assert!(newer("latest", "0.1.0").is_err());
    }

    #[test]
    fn signed_installers_with_matching_checksums_verify() {
        assert_eq!(
            verify(&manifest(sha(PAYLOAD)), PAYLOAD, SIGNATURE, KEY),
            Ok(())
        );
    }

    #[test]
    fn a_wrong_checksum_is_rejected() {
        let error = verify(&manifest("00".repeat(32)), PAYLOAD, SIGNATURE, KEY).unwrap_err();
        assert!(error.contains("checksum"));
    }

    #[test]
    fn a_tampered_installer_or_signature_is_rejected() {
        let tampered = b"clickiee test installeR";
        let error = verify(&manifest(sha(tampered)), tampered, SIGNATURE, KEY).unwrap_err();
        assert!(error.contains("signature"));
        assert!(verify(&manifest(sha(PAYLOAD)), PAYLOAD, "bm9wZQ==", KEY).is_err());
    }

    #[test]
    fn successful_updates_only_remove_installed_or_older_staged_installers() {
        let folder = std::env::temp_dir().join(format!("clickiee-prune-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        for name in [
            "Clickiee_0.1.0_setup.exe",
            "Clickiee_0.1.1_setup.exe",
            "Clickiee_0.1.2_setup.exe",
            "unrelated.exe",
        ] {
            fs::write(folder.join(name), b"").unwrap();
        }

        prune_installed(&folder, "0.1.1");

        assert!(!folder.join("Clickiee_0.1.0_setup.exe").exists());
        assert!(!folder.join("Clickiee_0.1.1_setup.exe").exists());
        assert!(folder.join("Clickiee_0.1.2_setup.exe").is_file());
        assert!(folder.join("unrelated.exe").is_file());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_release_folder_is_checked_end_to_end() {
        let folder = std::env::temp_dir().join(format!("clickiee-update-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let write_manifest = |version: &str, installer: &str| {
            fs::write(
                folder.join(MANIFEST),
                format!(
                    r#"{{"version":"{version}","installer":"{installer}","sha256":"{}","notes":"Faster answers"}}"#,
                    sha(PAYLOAD)
                ),
            )
            .unwrap();
        };
        fs::write(folder.join("setup.exe"), PAYLOAD).unwrap();
        fs::write(folder.join("setup.exe.sig"), SIGNATURE).unwrap();

        write_manifest("0.1.1", "setup.exe");
        let update = check(&folder, "0.1.0", KEY).unwrap().unwrap();
        assert_eq!(update.version, Version::new(0, 1, 1));
        assert_eq!(update.notes, "Faster answers");
        assert!(check(&folder, "0.1.1", KEY).unwrap().is_none());

        write_manifest("0.1.1", "..\\\\setup.exe");
        assert!(check(&folder, "0.1.0", KEY).is_err());

        fs::write(folder.join("setup.exe"), b"something else").unwrap();
        write_manifest("0.1.1", "setup.exe");
        assert!(check(&folder, "0.1.0", KEY).is_err());

        fs::remove_dir_all(&folder).unwrap();
        assert!(check(&folder, "0.1.0", KEY).unwrap().is_none());
    }
}
