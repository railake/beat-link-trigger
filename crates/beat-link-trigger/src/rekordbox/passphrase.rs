//! Finding the passphrase that unlocks `master.db`, the way rekordbox itself does.
//!
//! rekordbox never asks for this key: its agent keeps it in
//! `rekordboxAgent/storage/options.json`, wrapped, under `dp`. The value is
//! base64 of the passphrase encrypted with Blowfish (ECB, big-endian) under a
//! fixed key, with the last block padded by NULs rather than PKCS padding, so
//! the plaintext is trimmed rather than unpadded (assuming PKCS5, as some
//! published recipes do, corrupts the last block).
//!
//! The wrapped value is the same on every installation rbxport has looked at
//! (macOS 7.2.11, Windows 7.2.14 and a library rekordbox 7.2.14 made afresh),
//! so a library found without an `options.json` (on a drive, or on a computer
//! without rekordbox) is opened with that value, [`REKORDBOX_DP`].
//!
//! Ported from rbxport (`crates/rbl-db/src/key.rs` and `lib.rs`,
//! github.com/chrisle/rbxport), which reads the collection the same way.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use blowfish::cipher::{BlockDecrypt, KeyInit};
use blowfish::Blowfish;
use std::path::{Path, PathBuf};

/// The fixed Blowfish key rekordbox wraps the passphrase with.
const MAGIC: &[u8] = b"ZOwUlUZYqe9Rdm6j";

const BLOCK: usize = 8;

/// rekordbox's wrapped passphrase, as its agent writes it into `options.json`
/// under `dp` (byte for byte the same across installations, see the module docs).
pub const REKORDBOX_DP: &str =
    "FJ9s0iA+hiPZgURNVQNg+Aj/UQ41IlitwloFsPnU3sISVHn5EVNQwthYGuUdAryEcCzJZHnZ5Q7JoupTY9FDRw==";

/// Where a key came from, for logging and the setup panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// Entered on the Collection page, or set in [`super::KEY_ENV`].
    Entered,
    /// Unwrapped from rekordbox's agent `options.json` on this computer.
    Agent,
    /// Unwrapped from [`REKORDBOX_DP`].
    BuiltIn,
}

impl KeySource {
    pub fn describe(self) -> &'static str {
        match self {
            KeySource::Entered => "the key you entered",
            KeySource::Agent => "the key rekordbox stored on this computer",
            KeySource::BuiltIn => "rekordbox's standard key",
        }
    }
}

/// Unwrap a `dp` value into the SQLCipher passphrase.
pub fn derive_password(dp_base64: &str) -> Result<String, String> {
    let mut plaintext = STANDARD
        .decode(dp_base64.trim())
        .map_err(|e| format!("dp is not valid base64: {e}"))?;
    if plaintext.is_empty() || plaintext.len() % BLOCK != 0 {
        return Err(format!(
            "dp decodes to {} bytes, which is not a whole number of Blowfish blocks",
            plaintext.len()
        ));
    }
    // `Blowfish` defaults to big-endian blocks, as rekordbox uses.
    let cipher: Blowfish =
        Blowfish::new_from_slice(MAGIC).map_err(|e| format!("bad Blowfish key: {e}"))?;
    for block in plaintext.chunks_exact_mut(BLOCK) {
        cipher.decrypt_block(block.into());
    }
    // The padding is whitespace or NULs, not PKCS.
    let end = plaintext
        .iter()
        .rposition(|b| !b.is_ascii_whitespace() && *b != 0)
        .map_or(0, |i| i + 1);
    plaintext.truncate(end);
    String::from_utf8(plaintext).map_err(|e| format!("the passphrase is not UTF-8: {e}"))
}

/// Where rekordbox's agent keeps `options.json` (it writes it on every launch; we
/// only read it).
pub fn agent_options_path() -> Option<PathBuf> {
    if !cfg!(any(target_os = "macos", windows)) {
        return None;
    }
    // ~/Library/Application Support/Pioneer on macOS, %APPDATA%\Pioneer on Windows.
    let base = directories::BaseDirs::new()?;
    Some(
        base.data_dir()
            .join("Pioneer")
            .join("rekordboxAgent")
            .join("storage")
            .join("options.json"),
    )
}

/// The wrapped passphrase (`dp`) in an agent `options.json`, whose `options` is an
/// array of `[name, value]` pairs.
pub fn read_agent_dp(options_json: &Path) -> Option<String> {
    let text = std::fs::read_to_string(options_json).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&text).ok()?;
    parsed.get("options")?.as_array()?.iter().find_map(|entry| {
        let pair = entry.as_array()?;
        (pair.first()?.as_str()? == "dp").then(|| {
            pair.get(1)?
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })?
    })
}

/// The keys to try, in order and without repeats: the one entered (if any), the
/// one rekordbox's agent stored on this computer, then rekordbox's standard one.
pub fn candidates(entered: Option<&str>, agent_options: Option<&Path>) -> Vec<(KeySource, String)> {
    let mut keys: Vec<(KeySource, String)> = Vec::new();
    let mut push = |source, key: String| {
        if !key.is_empty() && !keys.iter().any(|(_, k)| *k == key) {
            keys.push((source, key));
        }
    };
    if let Some(key) = entered.map(str::trim).filter(|k| !k.is_empty()) {
        push(KeySource::Entered, key.to_string());
    }
    if let Some(dp) = agent_options.and_then(read_agent_dp) {
        match derive_password(&dp) {
            Ok(key) => push(KeySource::Agent, key),
            Err(e) => {
                log::warn!("Unable to unwrap the database key in rekordbox's options.json: {e}")
            }
        }
    }
    match derive_password(REKORDBOX_DP) {
        Ok(key) => push(KeySource::BuiltIn, key),
        Err(e) => log::error!("Unable to unwrap rekordbox's standard database key: {e}"),
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use blowfish::cipher::BlockEncrypt;

    /// Wrap a passphrase the way rekordbox's agent does (NUL-padded to whole blocks).
    fn wrap(passphrase: &str) -> String {
        let cipher: Blowfish = Blowfish::new_from_slice(MAGIC).unwrap();
        let mut bytes = passphrase.as_bytes().to_vec();
        let short = bytes.len() % BLOCK;
        if short != 0 || bytes.is_empty() {
            bytes.resize(bytes.len() + BLOCK - short, 0);
        }
        for block in bytes.chunks_exact_mut(BLOCK) {
            cipher.encrypt_block(block.into());
        }
        STANDARD.encode(&bytes)
    }

    fn options_json(dir: &Path, dp: &str) -> PathBuf {
        let path = dir.join("options.json");
        let json = serde_json::json!({ "options": [["db-path", "/x/master.db"], ["dp", dp]] });
        std::fs::write(&path, json.to_string()).unwrap();
        path
    }

    #[test]
    fn unwraps_whatever_the_length() {
        for secret in [
            "a",
            "blt-fixture",
            "exactly eight bytes!!!!!",
            "correct horse battery staple!!!!",
        ] {
            assert_eq!(
                derive_password(&wrap(secret)).unwrap(),
                secret,
                "{secret:?}"
            );
        }
    }

    #[test]
    fn the_standard_value_unwraps_to_a_passphrase() {
        let key = derive_password(REKORDBOX_DP).unwrap();
        assert_eq!(key.len(), 64, "rekordbox's passphrase is 64 hex digits");
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(derive_password(&STANDARD.encode([1, 2, 3])).is_err());
        assert!(derive_password("not base64!!").is_err());
        assert!(derive_password("").is_err());
    }

    #[test]
    fn reads_dp_from_the_agent_options() {
        let dir = tempfile::tempdir().unwrap();
        let path = options_json(dir.path(), "abc=");
        assert_eq!(read_agent_dp(&path).as_deref(), Some("abc="));
        assert_eq!(read_agent_dp(&dir.path().join("missing.json")), None);
        std::fs::write(&path, r#"{"options": [["db-path", "/x"]]}"#).unwrap();
        assert_eq!(read_agent_dp(&path), None);
    }

    #[test]
    fn candidates_come_entered_then_agent_then_built_in_without_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let standard = derive_password(REKORDBOX_DP).unwrap();

        let agent = options_json(dir.path(), &wrap("agent-key"));
        let keys = candidates(Some(" typed "), Some(&agent));
        assert_eq!(
            keys,
            vec![
                (KeySource::Entered, "typed".into()),
                (KeySource::Agent, "agent-key".into()),
                (KeySource::BuiltIn, standard.clone())
            ]
        );

        // The agent usually holds the standard value: it is tried once.
        let agent = options_json(dir.path(), REKORDBOX_DP);
        assert_eq!(
            candidates(None, Some(&agent)),
            vec![(KeySource::Agent, standard.clone())]
        );

        // Without rekordbox installed, the standard value still unlocks.
        assert_eq!(
            candidates(Some("  "), None),
            vec![(KeySource::BuiltIn, standard)]
        );
    }
}
