//! SFTP secrets (passwords, key passphrases) in the login Keychain (NW-92, R3). Secrets are
//! never logged: `Secret` prints `***`, and errors carry only the OSStatus and Apple's message.

use security_framework::passwords::{PasswordOptions, delete_generic_password, generic_password, set_generic_password};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use zeroize::Zeroize as _;

const SERVICE: &str = "dev.wayfold.Wayfold.sftp";
/// `errSecItemNotFound`.
const ITEM_NOT_FOUND: i32 = -25300;

static TEST_KEYCHAIN: AtomicBool = AtomicBool::new(false);
static FAKE_STORE: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

/// A password or passphrase. `Debug` never shows it and the bytes are zeroized on drop; read it
/// with `expose` (or `into_string`) at the last moment.
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// The caller owns the returned copy and its clean-up; prefer `expose`.
    pub fn into_string(mut self) -> String {
        std::mem::take(&mut self.0)
    }
}

impl From<String> for Secret {
    fn from(secret: String) -> Self {
        Self(secret)
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug)]
pub enum KeychainError {
    /// The Keychain refused the call.
    Os { code: i32, message: String },
    /// The stored item is not UTF-8 text.
    NotText,
}

impl fmt::Display for KeychainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Os { code, message } => write!(f, "Keychain error {code}: {message}"),
            Self::NotText => f.write_str("The Keychain item is not text"),
        }
    }
}

impl std::error::Error for KeychainError {}

impl From<security_framework::base::Error> for KeychainError {
    fn from(e: security_framework::base::Error) -> Self {
        Self::Os { code: e.code(), message: e.message().unwrap_or_default() }
    }
}

/// Tests (and the app's UI tests) use an in-memory store instead of the real Keychain; core
/// tests always do. Switching it on empties the store. The UI tests never switch it off again,
/// so a pool worker that outlives its test cannot reach the real Keychain.
pub fn use_test_keychain(on: bool) {
    if on {
        fake_store().clear();
    }
    TEST_KEYCHAIN.store(on, Ordering::Relaxed);
}

fn faked() -> bool {
    cfg!(test) || TEST_KEYCHAIN.load(Ordering::Relaxed)
}

fn fake_store() -> std::sync::MutexGuard<'static, HashMap<String, String>> {
    FAKE_STORE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stores `secret` for `account` (`user@host:port`), replacing an earlier one.
pub fn set_secret(account: &str, secret: &str) -> Result<(), KeychainError> {
    if faked() {
        fake_store().insert(account.to_owned(), secret.to_owned());
        return Ok(());
    }
    keychain_set(account, secret)
}

/// The secret stored for `account`; `None` when there is none.
pub fn get_secret(account: &str) -> Result<Option<Secret>, KeychainError> {
    if faked() {
        return Ok(fake_store().get(account).cloned().map(Secret));
    }
    keychain_get(account)
}

/// Removes the secret for `account`; a missing one is not an error.
pub fn delete_secret(account: &str) -> Result<(), KeychainError> {
    if faked() {
        fake_store().remove(account);
        return Ok(());
    }
    keychain_delete(account)
}

fn keychain_set(account: &str, secret: &str) -> Result<(), KeychainError> {
    Ok(set_generic_password(SERVICE, account, secret.as_bytes())?)
}

fn keychain_get(account: &str) -> Result<Option<Secret>, KeychainError> {
    match generic_password(PasswordOptions::new_generic_password(SERVICE, account)) {
        Ok(bytes) => String::from_utf8(bytes).map(|s| Some(Secret(s))).map_err(|e| {
            e.into_bytes().zeroize();
            KeychainError::NotText
        }),
        Err(e) if e.code() == ITEM_NOT_FOUND => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn keychain_delete(account: &str) -> Result<(), KeychainError> {
    match delete_generic_password(SERVICE, account) {
        Err(e) if e.code() != ITEM_NOT_FOUND => Err(e.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(account: &str) -> Option<String> {
        get_secret(account).unwrap().map(Secret::into_string)
    }

    #[test]
    fn fake_store_round_trips_set_overwrite_and_delete() {
        let account = "round-trip@fake.invalid:22";
        assert_eq!(read(account), None);
        set_secret(account, "first").unwrap();
        assert_eq!(read(account).as_deref(), Some("first"));
        set_secret(account, "second").unwrap();
        assert_eq!(read(account).as_deref(), Some("second"));
        delete_secret(account).unwrap();
        assert_eq!(read(account), None);
        delete_secret(account).unwrap();
    }

    #[test]
    fn debug_output_never_shows_the_secret() {
        let account = "debug@fake.invalid:22";
        set_secret(account, "hunter2-secret").unwrap();
        let shown = format!("{:?}", get_secret(account));
        delete_secret(account).unwrap();
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("***"), "{shown}");
    }

    /// Manual run only: `cargo test -p wayfold-core keychain -- --ignored`. Creates and deletes its
    /// own item under a test-only account.
    #[test]
    #[ignore = "uses the real login Keychain"]
    fn real_keychain_round_trip() {
        struct Cleanup(&'static str);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = keychain_delete(self.0);
            }
        }
        let account = "wayfold-test-only@keychain-test.invalid:0";
        let _cleanup = Cleanup(account);
        let real = |a| keychain_get(a).unwrap().map(Secret::into_string);
        keychain_set(account, "first").unwrap();
        keychain_set(account, "second").unwrap();
        assert_eq!(real(account).as_deref(), Some("second"));
        keychain_delete(account).unwrap();
        assert_eq!(real(account), None);
        keychain_delete(account).unwrap();
    }
}
