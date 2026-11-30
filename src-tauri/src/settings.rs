use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use tauri::{AppHandle, Manager};
use windows_sys::Win32::{Foundation::GetLastError, Security::Credentials::*};

#[derive(Clone, Serialize, Deserialize)]
pub struct Skill {
    pub executable: String,
    pub keyword: String,
    pub instructions: String,
    #[serde(default)]
    pub calendar_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub gui: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub scheduley_url: String,
    pub text_model: String,
    pub vision_model: String,
    pub time_zone: String,
    pub selection_hotkey: String,
    pub snip_hotkey: String,
    pub blocklist: Vec<String>,
    pub skills: Vec<Skill>,
    pub servers: Vec<Server>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            scheduley_url: String::new(),
            text_model: "qwen2.5:7b".into(),
            vision_model: "qwen2.5vl:7b".into(),
            time_zone: iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()),
            selection_hotkey: "Alt+Shift+Space".into(),
            snip_hotkey: "Alt+Shift+S".into(),
            blocklist: vec![],
            skills: vec![],
            servers: vec![],
        }
    }
}

fn path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|_| "Settings directory is unavailable.")?
        .join("settings.json"))
}

pub fn load(app: &AppHandle) -> Result<Settings, String> {
    match fs::read(path(app)?) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|_| "Clickiee settings are invalid.".into())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(_) => Err("Clickiee settings could not be read.".into()),
    }
}

pub fn save(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let path = path(app)?;
    fs::create_dir_all(path.parent().unwrap())
        .map_err(|_| "Could not create the settings directory.")?;
    let bytes = serde_json::to_vec_pretty(settings).map_err(|_| "Could not encode settings.")?;
    let staging = path.with_extension("tmp");
    fs::write(&staging, bytes)
        .and_then(|_| fs::rename(&staging, &path))
        .map_err(|_| "Could not save settings.".into())
}

fn credential_target(url: &str) -> Vec<u16> {
    format!("Clickiee/Scheduley/{url}")
        .encode_utf16()
        .chain([0])
        .collect()
}

pub fn credential(url: &str) -> Result<String, String> {
    let target = credential_target(url);
    let mut value = std::ptr::null_mut();
    unsafe {
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut value) == 0 {
            return Err("Enter a Scheduley app credential in Settings.".into());
        }
        let data = std::slice::from_raw_parts(
            (*value).CredentialBlob,
            (*value).CredentialBlobSize as usize,
        );
        let token = String::from_utf8(data.to_vec())
            .map_err(|_| "The stored Scheduley credential is invalid.".into());
        CredFree(value.cast());
        token
    }
}

pub fn store_credential(url: &str, token: &str) -> Result<(), String> {
    let mut target = credential_target(url);
    let mut user: Vec<u16> = "Clickiee".encode_utf16().chain([0]).collect();
    let value = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        UserName: user.as_mut_ptr(),
        CredentialBlobSize: token.len() as u32,
        CredentialBlob: token.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    if unsafe { CredWriteW(&value, 0) } == 0 {
        return Err("Windows Credential Manager could not save the credential.".into());
    }
    Ok(())
}

pub fn forget_credential(url: &str) -> Result<(), String> {
    let target = credential_target(url);
    unsafe {
        if CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) == 0 && GetLastError() != 1168 {
            return Err("Windows Credential Manager could not remove the credential.".into());
        }
    }
    Ok(())
}
