//! API keys in Windows Credential Manager: encrypted by Windows for this user,
//! never in tray.json or a log.

use crate::account::Vendor;
use crate::shell::wide;
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::*;
use windows::core::{PCWSTR, PWSTR};

/// The name shown in Credential Manager.
fn target(vendor: Vendor) -> String {
    format!("LookPa/{}", vendor.env())
}

pub fn save(vendor: Vendor, key: &str) -> Result<(), String> {
    write(&target(vendor), key)
}

pub fn load(vendor: Vendor) -> Option<String> {
    read(&target(vendor))
}

pub fn remove(vendor: Vendor) -> Result<(), String> {
    delete(&target(vendor))
}

/// A key is saved, or the user's own environment has one.
pub fn available(vendor: Vendor) -> bool {
    load(vendor).is_some() || std::env::var_os(vendor.env()).is_some_and(|v| !v.is_empty())
}

fn write(target: &str, key: &str) -> Result<(), String> {
    let (mut name, mut user) = (wide(target), wide("LookPa"));
    let mut blob = key.as_bytes().to_vec();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(name.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        // This PC only: it does not roam with a work account.
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    // SAFETY: every pointer in `credential` outlives the call, which copies them.
    unsafe { CredWriteW(&credential, 0) }.map_err(|e| format!("Windows could not store the key: {e}"))
}

fn read(target: &str) -> Option<String> {
    let name = wide(target);
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: on success `found` is a credential Windows allocated: read once, then freed.
    unsafe {
        CredReadW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None, &mut found).ok()?;
        let c = &*found;
        let key = (!c.CredentialBlob.is_null() && c.CredentialBlobSize > 0)
            .then(|| std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec())
            .and_then(|b| String::from_utf8(b).ok());
        CredFree(found as *const _);
        key
    }
}

/// Removing what is not there is fine.
fn delete(target: &str) -> Result<(), String> {
    let name = wide(target);
    // SAFETY: the name outlives the call.
    match unsafe { CredDeleteW(PCWSTR(name.as_ptr()), CRED_TYPE_GENERIC, None) } {
        Err(e) if e.code() != ERROR_NOT_FOUND.to_hresult() => Err(format!("Windows could not remove the key: {e}")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Under a name of its own, so a real saved key is never touched.
    #[test]
    fn a_key_is_kept_replaced_and_removed() {
        let name = format!("LookPa-test/{}", std::process::id());
        assert_eq!(read(&name), None);
        write(&name, "first-test-value").unwrap();
        write(&name, "second-test-value").unwrap();
        assert_eq!(read(&name).as_deref(), Some("second-test-value"));
        delete(&name).unwrap();
        assert_eq!(read(&name), None);
        assert_eq!(delete(&name), Ok(()), "already gone");
    }
}
