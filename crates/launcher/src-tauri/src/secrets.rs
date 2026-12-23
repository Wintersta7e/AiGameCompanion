//! OS secret storage for the Gemini API key, so it no longer lives in plaintext
//! `config.toml`. Windows uses the Credential Manager (via `keyring`); other
//! hosts are no-op stubs (the launcher ships Windows-only, and its Linux test
//! build must not pull the secret-service/dbus backend).

#[cfg(windows)]
const SERVICE: &str = "AiGameCompanion";
#[cfg(windows)]
const GEMINI_USER: &str = "gemini-api-key";

/// Store the Gemini API key in OS secret storage. An empty key clears it.
#[cfg(windows)]
pub(crate) fn set_gemini_key(key: &str) -> Result<(), String> {
    let entry = keyring::Entry::new(SERVICE, GEMINI_USER)
        .map_err(|e| format!("secret store error: {e}"))?;
    store_in(&entry, key)
}

/// `set_gemini_key`, in `entry`: a test hands in a stand-in.
#[cfg(windows)]
fn store_in(entry: &keyring::Entry, key: &str) -> Result<(), String> {
    if key.is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("failed to clear key: {e}")),
        }
    } else {
        entry
            .set_password(key)
            .map_err(|e| format!("failed to store key: {e}"))
    }
}

/// Read the Gemini API key from OS secret storage, if one is stored.
#[cfg(windows)]
pub(crate) fn gemini_key() -> Option<String> {
    read_from(&keyring::Entry::new(SERVICE, GEMINI_USER).ok()?)
}

/// `gemini_key`, from `entry`.
#[cfg(windows)]
fn read_from(entry: &keyring::Entry) -> Option<String> {
    match entry.get_password() {
        // Return the TRIMMED key: a legacy credential stored with a trailing
        // newline otherwise passes the emptiness test and then produces an
        // invalid `x-goog-api-key` header, which surfaces as an opaque auth
        // failure rather than anything actionable.
        Ok(key) if !key.trim().is_empty() => Some(key.trim().to_owned()),
        Ok(_) | Err(keyring::Error::NoEntry) => None,
        Err(e) => {
            // Distinguish "no key" from "secret store unavailable" -- the
            // caller falls back to plaintext config.toml on None, and doing
            // that silently because the Credential Manager was locked is worth
            // a log line.
            tracing::warn!("Credential Manager read failed: {e}");
            None
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn set_gemini_key(_key: &str) -> Result<(), String> {
    Err("Secret storage is only available on Windows.".to_owned())
}

#[cfg(not(windows))]
pub(crate) const fn gemini_key() -> Option<String> {
    None
}

/// On a stand-in credential only, one per test: it keeps its data in the entry
/// itself, so no test reaches the user's stored key.
#[cfg(test)]
#[cfg(windows)]
mod tests {
    use super::{read_from, store_in};
    use keyring::Entry;
    use keyring::mock::MockCredential;

    fn stand_in() -> Entry {
        Entry::new_with_credential(Box::new(MockCredential::default()))
    }

    /// Make the next call on `entry` fail.
    fn fail_next(entry: &Entry) {
        entry
            .get_credential()
            .downcast_ref::<MockCredential>()
            .expect("the entry holds a stand-in")
            .set_error(keyring::Error::Invalid(
                "store".to_owned(),
                "is locked".to_owned(),
            ));
    }

    #[test]
    fn a_stored_key_is_read_back_until_it_is_cleared() {
        let entry = stand_in();
        assert_eq!(read_from(&entry), None, "nothing stored yet");
        store_in(&entry, "test-key").unwrap();
        assert_eq!(read_from(&entry).as_deref(), Some("test-key"));
        store_in(&entry, "other-key").unwrap();
        assert_eq!(read_from(&entry).as_deref(), Some("other-key"));

        assert_eq!(store_in(&entry, ""), Ok(()));
        let left = entry.get_password();
        assert!(matches!(left, Err(keyring::Error::NoEntry)), "{left:?}");
        assert_eq!(read_from(&entry), None);
        assert_eq!(store_in(&entry, ""), Ok(()), "clearing twice is no error");
    }

    /// An older build could store a key with its line break, which no request
    /// header takes; one of blanks only is no key.
    #[test]
    fn a_stored_key_is_read_without_its_blanks() {
        let entry = stand_in();
        for (stored, read) in [(" test-key\r\n", Some("test-key")), (" \n", None)] {
            entry.set_password(stored).unwrap();
            assert_eq!(read_from(&entry).as_deref(), read, "{stored:?}");
        }
    }

    /// A store that fails says so on a write, and reads as no key without
    /// losing the stored one.
    #[test]
    fn a_failing_store_is_reported_and_keeps_the_key() {
        let entry = stand_in();
        store_in(&entry, "test-key").unwrap();
        for (key, failure) in [
            ("other-key", "failed to store key: "),
            ("", "failed to clear key: "),
        ] {
            fail_next(&entry);
            let error = store_in(&entry, key).unwrap_err();
            println!("{error}");
            assert!(error.starts_with(failure), "{error}");
            assert!(!error.contains("other-key"), "the error holds the key");
            assert_eq!(read_from(&entry).as_deref(), Some("test-key"));
        }
        fail_next(&entry);
        assert_eq!(read_from(&entry), None, "an unreadable store has no key");
        assert_eq!(read_from(&entry).as_deref(), Some("test-key"));
    }
}
