//! The Whisper speech model: where it lives, how it is downloaded and how it
//! is verified. Only models with a pinned revision, size and SHA-256 are
//! accepted; anything else is deleted. The download is the only network call
//! voice control makes.

use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{AppHandle, Manager};

/// A Whisper model Clickiee knows how to fetch and check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelFile {
    /// The name used in settings (`base.en`).
    pub name: &'static str,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// The `ggerganov/whisper.cpp` Hugging Face revision the hashes were taken from.
const REVISION: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";

pub const MODELS: [ModelFile; 2] = [
    ModelFile {
        name: "base.en",
        file: "ggml-base.en.bin",
        size: 147_964_211,
        sha256: "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002",
    },
    ModelFile {
        name: "tiny.en",
        file: "ggml-tiny.en.bin",
        size: 77_704_715,
        sha256: "921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f",
    },
];

const DOWNLOAD_FAILED: &str = "Could not download the voice model. Check your connection and try again.";
const CORRUPT: &str = "The voice model failed its integrity check, so it was removed.";

pub fn model(name: &str) -> Result<ModelFile, String> {
    MODELS
        .into_iter()
        .find(|model| model.name == name)
        .ok_or_else(|| "Unknown voice model.".to_owned())
}

pub fn url(model: ModelFile) -> String {
    format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/{REVISION}/{}", model.file)
}

/// `%LOCALAPPDATA%\<app>\models`: large and machine-specific, so not roaming.
pub fn models_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_local_data_dir()
        .map_err(|_| "The app data folder is unavailable.")?
        .join("models"))
}

pub fn path(dir: &Path, model: ModelFile) -> PathBuf {
    dir.join(model.file)
}

/// What Settings shows: installed means present with the expected size.
/// The full hash is checked after downloading and before each load.
pub fn installed(dir: &Path, model: ModelFile) -> bool {
    fs::metadata(path(dir, model)).is_ok_and(|meta| meta.is_file() && meta.len() == model.size)
}

/// Checks size and SHA-256. A file that fails is deleted.
pub fn verify(file: &Path, model: ModelFile) -> Result<(), String> {
    let missing = || "The voice model isn\u{2019}t installed. Download it in Settings \u{203A} Voice.".to_owned();
    let meta = fs::metadata(file).map_err(|_| missing())?;
    if meta.len() != model.size || hash_file(file).map_err(|_| missing())? != model.sha256 {
        let _ = fs::remove_file(file);
        return Err(CORRUPT.into());
    }
    Ok(())
}

fn hash_file(file: &Path) -> std::io::Result<String> {
    let mut reader = fs::File::open(file)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Hugging Face serves model files from its CDN after a redirect. Only HTTPS
/// hops to Hugging Face hosts are followed.
fn allowed_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    ["huggingface.co", "hf.co"]
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

fn client() -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        let url = attempt.url();
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else if url.scheme() == "https" && url.host_str().is_some_and(allowed_host) {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    reqwest::Client::builder()
        .https_only(true)
        .redirect(policy)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|_| DOWNLOAD_FAILED.to_owned())
}

/// Downloads `model` into `dir`, reporting `(received, total)` as it goes.
/// The file is written to a `.part` file, checked, then renamed into place.
pub async fn download(dir: &Path, model: ModelFile, progress: impl Fn(u64, u64)) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|_| "Could not create the models folder.")?;
    let target = path(dir, model);
    let partial = target.with_extension("part");
    let result = fetch(&partial, model, &progress).await;
    if let Err(error) = result {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    fs::rename(&partial, &target).map_err(|_| {
        let _ = fs::remove_file(&partial);
        "Could not save the voice model.".to_owned()
    })?;
    Ok(target)
}

async fn fetch(partial: &Path, model: ModelFile, progress: &impl Fn(u64, u64)) -> Result<(), String> {
    let mut response = client()?
        .get(url(model))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| DOWNLOAD_FAILED.to_owned())?;
    if response.content_length().is_some_and(|length| length != model.size) {
        return Err(CORRUPT.into());
    }
    let mut file = fs::File::create(partial).map_err(|_| "Could not save the voice model.")?;
    let mut hasher = Sha256::new();
    let mut received = 0u64;
    progress(0, model.size);
    while let Some(chunk) = response.chunk().await.map_err(|_| DOWNLOAD_FAILED.to_owned())? {
        received += chunk.len() as u64;
        if received > model.size {
            return Err(CORRUPT.into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(|_| "Could not save the voice model.")?;
        progress(received, model.size);
    }
    file.sync_all().map_err(|_| "Could not save the voice model.")?;
    if received != model.size || hex(&hasher.finalize()) != model.sha256 {
        return Err(CORRUPT.into());
    }
    Ok(())
}

/// Copies a model file the person already has into `dir`, after checking it
/// against the pinned hash.
pub fn import(dir: &Path, source: &Path, model: ModelFile) -> Result<PathBuf, String> {
    let meta = fs::metadata(source).map_err(|_| "That file can\u{2019}t be read.")?;
    if meta.len() != model.size || hash_file(source).map_err(|_| "That file can\u{2019}t be read.")? != model.sha256 {
        return Err(format!("That file isn\u{2019}t the {} voice model.", model.name));
    }
    fs::create_dir_all(dir).map_err(|_| "Could not create the models folder.")?;
    let target = path(dir, model);
    let partial = target.with_extension("part");
    fs::copy(source, &partial)
        .and_then(|_| fs::rename(&partial, &target))
        .map_err(|_| {
            let _ = fs::remove_file(&partial);
            "Could not save the voice model.".to_owned()
        })?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::settings::VOICE_MODELS;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("clickiee-voice-model-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn every_setting_name_has_a_pinned_model() {
        for name in VOICE_MODELS {
            let model = model(name).unwrap();
            assert_eq!(model.sha256.len(), 64);
            assert!(model.size > 1_000_000);
        }
        assert!(model("large-v3").is_err());
    }

    #[test]
    fn urls_are_pinned_to_a_revision() {
        let url = url(model("base.en").unwrap());
        assert_eq!(url, format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/{REVISION}/ggml-base.en.bin"));
    }

    #[test]
    fn only_hugging_face_hosts_are_followed() {
        assert!(allowed_host("huggingface.co"));
        assert!(allowed_host("cdn-lfs.huggingface.co"));
        assert!(allowed_host("us.aws.cdn.hf.co"));
        assert!(!allowed_host("evilhuggingface.co"));
        assert!(!allowed_host("hf.co.evil.test"));
        assert!(!allowed_host("example.com"));
    }

    #[test]
    fn a_wrong_file_is_rejected_and_removed() {
        let dir = temp_dir("verify");
        let model = model("tiny.en").unwrap();
        let file = path(&dir, model);
        fs::write(&file, b"not a model").unwrap();
        assert!(!installed(&dir, model));
        assert_eq!(verify(&file, model), Err(CORRUPT.into()));
        assert!(!file.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_file_says_how_to_get_it() {
        let dir = temp_dir("missing");
        let model = model("base.en").unwrap();
        assert!(verify(&path(&dir, model), model).unwrap_err().contains("Settings"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn importing_the_wrong_file_is_refused() {
        let dir = temp_dir("import");
        let source = dir.join("random.bin");
        fs::write(&source, b"nope").unwrap();
        let model = model("base.en").unwrap();
        assert!(import(&dir, &source, model).is_err());
        assert!(!path(&dir, model).exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn hashes_are_lowercase_hex() {
        let dir = temp_dir("hash");
        let file = dir.join("abc");
        fs::write(&file, b"abc").unwrap();
        assert_eq!(hash_file(&file).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let _ = fs::remove_dir_all(dir);
    }

    /// Downloads tiny.en (~78 MB) into `CLICKIEE_VOICE_MODEL_DIR` or a temp folder.
    #[tokio::test]
    #[ignore = "downloads ~78 MB from Hugging Face"]
    async fn voice_model_download_live() {
        let dir = std::env::var("CLICKIEE_VOICE_MODEL_DIR").map(PathBuf::from).unwrap_or_else(|_| temp_dir("download"));
        let model = model("tiny.en").unwrap();
        let file = download(&dir, model, |_, _| {}).await.expect("download");
        assert!(installed(&dir, model));
        verify(&file, model).expect("verify");
    }
}
