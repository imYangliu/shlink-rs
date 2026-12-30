use sha2::{Digest, Sha256};

use crate::short_url::ShortUrlMode;

pub const MIN_SHORT_CODE_LENGTH: usize = 4;
pub const DEFAULT_SHORT_CODE_LENGTH: usize = 5;

const STRICT_ALPHABET: &[char] = &[
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i',
    'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z', 'A', 'B',
    'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U',
    'V', 'W', 'X', 'Y', 'Z',
];

const LOOSE_ALPHABET: &[char] = &[
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i',
    'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's', 't', 'u', 'v', 'w', 'x', 'y', 'z',
];

/// Generate a random short code using `nanoid`, clamping length to at least `MIN_SHORT_CODE_LENGTH` (4).
#[must_use]
pub fn generate_random_short_code(length: usize, mode: ShortUrlMode) -> String {
    let clamped = length.clamp(MIN_SHORT_CODE_LENGTH, 255);
    let alphabet = match mode {
        ShortUrlMode::Strict => STRICT_ALPHABET,
        ShortUrlMode::Loose => LOOSE_ALPHABET,
    };
    nanoid::nanoid!(clamped, alphabet)
}

/// Compute raw 32-byte SHA-256 digest of a long URL (matches `short_urls.long_url_hash`).
#[must_use]
pub fn long_url_hash(long_url: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(long_url.as_bytes());
    hasher.finalize().into()
}

/// Compute lowercase hex-encoded SHA-256 digest of a raw API key (matches `api_keys.key`).
#[must_use]
pub fn hash_api_key(raw_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_key.as_bytes());
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_nanoid_respecting_mode_and_min_length() {
        let short = generate_random_short_code(2, ShortUrlMode::Strict);
        assert_eq!(short.len(), 4);
        assert!(short.chars().all(|c| c.is_ascii_alphanumeric()));

        let loose = generate_random_short_code(12, ShortUrlMode::Loose);
        assert_eq!(loose.len(), 12);
        assert!(loose.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    }

    #[test]
    fn sha256_helpers_produce_expected_digests() {
        let url_digest = long_url_hash("https://shlink.io");
        assert_eq!(url_digest.len(), 32);

        let key_hash = hash_api_key("my-secret-key");
        assert_eq!(key_hash.len(), 64);
        assert_eq!(key_hash, key_hash.to_ascii_lowercase());
        assert_eq!(
            hash_api_key(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
