#![allow(unsafe_code)]

use std::{ptr, slice};

use windows::{
    Win32::{
        Foundation::{ERROR_NOT_FOUND, HLOCAL, LocalFree},
        Security::{
            Credentials::{
                CRED_MAX_ATTRIBUTES, CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_MAX_VALUE_SIZE,
                CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIAL_ATTRIBUTEW, CREDENTIALW,
                CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
            },
            Cryptography::{
                CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
            },
        },
    },
    core::{PCWSTR, PWSTR},
};

use super::BrainError;

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

const PREFIX: &str = "HowlPC/Brain/";

fn target(name: &str) -> Vec<u16> {
    wide(&format!("{PREFIX}{name}"))
}

struct Credential(*mut CREDENTIALW);

impl Drop for Credential {
    fn drop(&mut self) {
        unsafe { CredFree(self.0.cast()) };
    }
}

pub(super) fn get(name: &str) -> Result<Option<Vec<u8>>, BrainError> {
    read(&target(name))
}

fn read(target: &[u16]) -> Result<Option<Vec<u8>>, BrainError> {
    let mut raw = ptr::null_mut();
    match unsafe { CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut raw) } {
        Ok(()) if !raw.is_null() => {}
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(None),
        _ => return Err(BrainError::CredentialStore),
    }
    let credential = Credential(raw);
    let entry = unsafe { &*credential.0 };
    if entry.AttributeCount == 0 {
        if entry.CredentialBlobSize == 0 || entry.CredentialBlob.is_null() {
            return Err(BrainError::CredentialStore);
        }
        return Ok(Some(unsafe {
            slice::from_raw_parts(entry.CredentialBlob, entry.CredentialBlobSize as usize).to_vec()
        }));
    }
    if entry.AttributeCount > CRED_MAX_ATTRIBUTES || entry.Attributes.is_null() {
        return Err(BrainError::CredentialStore);
    }
    let attributes =
        unsafe { slice::from_raw_parts(entry.Attributes, entry.AttributeCount as usize) };
    let mut chunks = vec![None; attributes.len()];
    for attr in attributes {
        if attr.Keyword.is_null() || attr.Value.is_null() || attr.ValueSize > CRED_MAX_VALUE_SIZE {
            return Err(BrainError::CredentialStore);
        }
        let keyword =
            unsafe { attr.Keyword.to_string() }.map_err(|_| BrainError::CredentialStore)?;
        let index = keyword
            .strip_prefix("chunk-")
            .and_then(|i| i.parse::<usize>().ok())
            .and_then(|i| chunks.get_mut(i))
            .ok_or(BrainError::CredentialStore)?;
        let bytes = unsafe { slice::from_raw_parts(attr.Value, attr.ValueSize as usize) };
        if index.replace(bytes).is_some() {
            return Err(BrainError::CredentialStore);
        }
    }
    let mut encrypted = Vec::new();
    for chunk in chunks {
        encrypted.extend_from_slice(chunk.ok_or(BrainError::CredentialStore)?);
    }
    transform(&encrypted, false).map(Some)
}

pub(super) fn put(name: &str, data: &[u8]) -> Result<(), BrainError> {
    let mut target = target(name);
    let mut entry = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..CREDENTIALW::default()
    };
    if data.len() <= CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
        entry.CredentialBlobSize = data.len() as u32;
        entry.CredentialBlob = data.as_ptr().cast_mut();
        return unsafe { CredWriteW(&entry, 0) }.map_err(|_| BrainError::CredentialStore);
    }

    // A single write replaces the whole OAuth session, including its rotating refresh token.
    let mut encrypted = transform(data, true)?;
    let count = encrypted.len().div_ceil(CRED_MAX_VALUE_SIZE as usize);
    if count > CRED_MAX_ATTRIBUTES as usize {
        return Err(BrainError::CredentialStore);
    }
    let mut keywords: Vec<_> = (0..count).map(|i| wide(&format!("chunk-{i}"))).collect();
    let mut attributes: Vec<_> = encrypted
        .chunks_mut(CRED_MAX_VALUE_SIZE as usize)
        .zip(&mut keywords)
        .map(|(bytes, keyword)| CREDENTIAL_ATTRIBUTEW {
            Keyword: PWSTR(keyword.as_mut_ptr()),
            Flags: 0,
            ValueSize: bytes.len() as u32,
            Value: bytes.as_mut_ptr(),
        })
        .collect();
    entry.AttributeCount = attributes.len() as u32;
    entry.Attributes = attributes.as_mut_ptr();
    unsafe { CredWriteW(&entry, 0) }.map_err(|_| BrainError::CredentialStore)
}

pub(super) fn remove(name: &str) -> Result<(), BrainError> {
    delete(&target(name))
}

fn delete(target: &[u16]) -> Result<(), BrainError> {
    match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(()),
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
        Err(_) => Err(BrainError::CredentialStore),
    }
}

/// Moves every entry saved under `legacy_prefix` to this app's prefix, keeping an entry
/// that already exists under the new name, and returns how many legacy entries it removed.
pub(super) fn adopt(legacy_prefix: &str) -> Result<usize, BrainError> {
    let names = names_under(legacy_prefix)?;
    for name in &names {
        let legacy = wide(&format!("{legacy_prefix}{name}"));
        if get(name)?.is_none()
            && let Some(data) = read(&legacy)?
        {
            put(name, &data)?;
        }
        delete(&legacy)?;
    }
    Ok(names.len())
}

fn names_under(prefix: &str) -> Result<Vec<String>, BrainError> {
    let filter = wide(&format!("{prefix}*"));
    let mut count = 0;
    let mut list = ptr::null_mut();
    match unsafe { CredEnumerateW(PCWSTR(filter.as_ptr()), None, &mut count, &mut list) } {
        Ok(()) if !list.is_null() => {}
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(Vec::new()),
        _ => return Err(BrainError::CredentialStore),
    }
    let entries = Credential(list.cast());
    let mut names = Vec::new();
    for &entry in
        unsafe { slice::from_raw_parts(entries.0.cast::<*mut CREDENTIALW>(), count as usize) }
    {
        let entry = unsafe { &*entry };
        if entry.Type != CRED_TYPE_GENERIC || entry.TargetName.is_null() {
            continue;
        }
        let target =
            unsafe { entry.TargetName.to_string() }.map_err(|_| BrainError::CredentialStore)?;
        if let Some(name) = target.get(prefix.len()..).filter(|_| {
            target.is_char_boundary(prefix.len())
                && target[..prefix.len()].eq_ignore_ascii_case(prefix)
        }) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

fn transform(data: &[u8], protect: bool) -> Result<Vec<u8>, BrainError> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).map_err(|_| BrainError::CredentialStore)?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if protect {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|_| BrainError::CredentialStore)?;
        if output.pbData.is_null() {
            return Err(BrainError::CredentialStore);
        }
        let result = slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_manager_round_trips_keys_and_atomically_replaces_large_records() {
        let name = format!("test/{}", super::super::super::siwc::random_id().unwrap());
        let result = (|| {
            assert_eq!(get(&name)?, None);
            put(&name, b"fake-key")?;
            assert_eq!(get(&name)?.as_deref(), Some(b"fake-key".as_slice()));
            let session = vec![b'a'; 5000];
            put(&name, &session)?;
            assert_eq!(get(&name)?, Some(session));
            put(&name, b"signed-out")?;
            assert_eq!(get(&name)?.as_deref(), Some(b"signed-out".as_slice()));
            Ok::<(), BrainError>(())
        })();
        remove(&name).unwrap();
        result.unwrap();
        assert_eq!(get(&name).unwrap(), None);
    }

    #[test]
    fn legacy_entries_move_to_the_current_prefix_without_replacing_newer_ones() {
        let id = super::super::super::siwc::random_id().unwrap();
        let legacy_prefix = format!("HowlPCTest/{id}/");
        let (moved, kept) = (format!("test/{id}/moved"), format!("test/{id}/kept"));
        let legacy = |name: &str| wide(&format!("{legacy_prefix}{name}"));
        let write_legacy = |name: &str, data: &[u8]| {
            let mut target = legacy(name);
            let entry = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: PWSTR(target.as_mut_ptr()),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                CredentialBlobSize: data.len() as u32,
                CredentialBlob: data.as_ptr().cast_mut(),
                ..CREDENTIALW::default()
            };
            unsafe { CredWriteW(&entry, 0) }.map_err(|_| BrainError::CredentialStore)
        };
        let result = (|| {
            write_legacy(&moved, b"old-key")?;
            write_legacy(&kept, b"old-session")?;
            put(&kept, b"new-session")?;
            assert_eq!(adopt(&legacy_prefix)?, 2);
            assert_eq!(get(&moved)?.as_deref(), Some(b"old-key".as_slice()));
            assert_eq!(get(&kept)?.as_deref(), Some(b"new-session".as_slice()));
            assert_eq!(read(&legacy(&moved))?, None);
            assert_eq!(read(&legacy(&kept))?, None);
            assert_eq!(adopt(&legacy_prefix)?, 0);
            Ok::<(), BrainError>(())
        })();
        for name in [&moved, &kept] {
            remove(name).unwrap();
            delete(&legacy(name)).unwrap();
        }
        result.unwrap();
    }
}
