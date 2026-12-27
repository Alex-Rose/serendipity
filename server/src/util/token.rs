//! Random secret tokens, as URL-safe text.

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD as BASE64};
use sha2::{Digest, Sha256};

/// A new token of `BYTES` random bytes.
pub fn generate<const BYTES: usize>() -> String {
    let mut bytes = [0u8; BYTES];
    // Backed by a cryptographically secure generator, seeded from the OS.
    rand::fill(&mut bytes);
    BASE64.encode(bytes)
}

/// SHA-256 of a token: what's stored, so a database leak doesn't leak the
/// token. A fast hash is fine here, unlike for passwords, because tokens are
/// too random to guess.
pub fn digest(token: &str) -> String {
    BASE64.encode(Sha256::digest(token))
}

/// Whether `value` looks like a token of `bytes` bytes.
pub fn has_shape(value: &str, bytes: usize) -> bool {
    value.len() == (bytes * 8).div_ceil(6) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_well_formed() {
        let token = generate::<24>();
        assert_eq!(token.len(), 32);
        assert!(has_shape(&token, 24));
        assert_ne!(token, generate::<24>());
        assert!(!has_shape(&token[1..], 24));
        assert!(!has_shape(&"$".repeat(32), 24));
    }

    #[test]
    fn digest_matches_the_known_sha256() {
        assert_eq!(digest("abc"), "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0");
    }
}
