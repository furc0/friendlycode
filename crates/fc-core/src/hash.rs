//! Content fingerprinting for incremental indexing.

use sha2::{Digest, Sha256};

/// Hex SHA-256 of file contents. Used as the file fingerprint
/// (indexing.md §4: content hash + adapter versions).
pub fn content_hash(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_hex64() {
        let a = content_hash(b"fn take_damage() {}");
        let b = content_hash(b"fn take_damage() {}");
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert_ne!(a, content_hash(b"other"));
    }
}
