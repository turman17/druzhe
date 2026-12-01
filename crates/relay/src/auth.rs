//! Pairing secrets: the token file, token, nonce and code generation, challenge proofs,
//! constant-time compare.

use std::fmt;
use std::io::Write;
use std::path::Path;

use bagent_core::{Error, Result};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Pairing {
    pub token: String,
    pub extension_id: String,
}

impl fmt::Debug for Pairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pairing")
            .field("token", &"<redacted>")
            .field("extension_id", &self.extension_id)
            .finish()
    }
}

/// Who is proving: the label keeps one side's proof from being replayed as the other's.
pub const DAEMON: &str = "daemon";
pub const EXTENSION: &str = "extension";

/// Hex HMAC-SHA256 under `token` of `"bagent-relay <role>\n<theirs>\n<mine>"`: the prover
/// MACs the peer's fresh nonce (`theirs`) and its own. Mirrored in extension/src/auth.ts.
pub fn proof(token: &str, role: &str, theirs: &str, mine: &str) -> Result<String> {
    // HMAC takes keys of any length; this cannot fail in practice.
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(token.as_bytes())
        .map_err(|e| Error::Other(format!("hmac: {e}")))?;
    mac.update(format!("bagent-relay {role}\n{theirs}\n{mine}").as_bytes());
    Ok(mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// A nonce the peer chose: short and plain, so it cannot smuggle separators into a proof.
pub fn nonce_ok(n: &str) -> bool {
    (1..=128).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| Error::Other(format!("random: {e}")))?;
    Ok(buf)
}

/// 32 random bytes, hex encoded.
pub fn new_token() -> Result<String> {
    Ok(random::<32>()?.iter().map(|b| format!("{b:02x}")).collect())
}

/// 32 random bytes, hex encoded, for the challenge.
pub fn new_nonce() -> Result<String> {
    new_token()
}

/// Six digits; the modulo bias over a u64 is negligible.
pub fn pairing_code() -> Result<String> {
    Ok(format!("{:06}", u64::from_le_bytes(random()?) % 1_000_000))
}

/// Compares secrets without an early exit on the first differing byte.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn load(path: &Path) -> Result<Option<Pairing>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Writes a 0600 temp file and renames it over `path`, so the token is never world-readable
/// and a crash never leaves a half-written file.
pub fn save(path: &Path, pairing: &Pairing) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(&tmp)?;
    f.write_all(&serde_json::to_vec(pairing)?)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ct_eq_matches_only_equal() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }

    #[test]
    fn debug_redacts_the_token() {
        let p = Pairing {
            token: "s3cr3t".into(),
            extension_id: "abc".into(),
        };
        let d = format!("{p:?}");
        assert!(!d.contains("s3cr3t") && d.contains("abc"), "{d}");
    }

    #[test]
    fn proofs_depend_on_role_token_and_order() {
        let p = |t, r, a, b| proof(t, r, a, b).unwrap();
        let d = p("tok", DAEMON, "a", "b");
        assert_eq!(d.len(), 64);
        assert_ne!(d, p("tok", EXTENSION, "a", "b"));
        assert_ne!(d, p("tok", DAEMON, "b", "a"));
        assert_ne!(d, p("tok2", DAEMON, "a", "b"));
    }

    #[test]
    fn tokens_and_codes_have_expected_shape() {
        let t = new_token().unwrap();
        assert_eq!(t.len(), 64);
        assert_ne!(t, new_token().unwrap());
        let c = pairing_code().unwrap();
        assert_eq!(c.len(), 6);
        assert!(c.bytes().all(|b| b.is_ascii_digit()));
    }
}
