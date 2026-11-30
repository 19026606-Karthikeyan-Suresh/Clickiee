//! Windows Credential Manager (generic credentials, local machine persistence).

use windows_sys::Win32::{Foundation::GetLastError, Security::Credentials::*};

const ERROR_NOT_FOUND: u32 = 1168;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn read(key: &str) -> Result<String, String> {
    let target = wide(key);
    let mut value = std::ptr::null_mut();
    unsafe {
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut value) == 0 {
            return Err("Enter a Scheduley app credential in Settings.".into());
        }
        let data = std::slice::from_raw_parts(
            (*value).CredentialBlob,
            (*value).CredentialBlobSize as usize,
        );
        let secret = String::from_utf8(data.to_vec())
            .map_err(|_| "The stored Scheduley credential is invalid.".into());
        CredFree(value.cast());
        secret
    }
}

pub fn write(key: &str, secret: &str) -> Result<(), String> {
    let mut target = wide(key);
    let mut user = wide("Clickiee");
    let value = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        UserName: user.as_mut_ptr(),
        CredentialBlobSize: secret.len() as u32,
        CredentialBlob: secret.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    if unsafe { CredWriteW(&value, 0) } == 0 {
        return Err("Windows Credential Manager could not save the credential.".into());
    }
    Ok(())
}

pub fn delete(key: &str) -> Result<(), String> {
    let target = wide(key);
    unsafe {
        if CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) == 0
            && GetLastError() != ERROR_NOT_FOUND
        {
            return Err("Windows Credential Manager could not remove the credential.".into());
        }
    }
    Ok(())
}
