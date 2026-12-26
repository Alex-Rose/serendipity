//! Three-word page addresses, e.g. "amber-orbit-tulip", from the same EFF
//! wordlist the static site uses: 7,772 words, so ~4.7 × 10¹¹ possible
//! addresses (~39 bits). The address is the only thing keeping a page private,
//! so it must be unguessable.

use std::sync::LazyLock;

use rand::RngExt;

// Compiled into the binary, so there's no file to find at run time.
static WORDS: LazyLock<Vec<&str>> = LazyLock::new(|| {
    include_str!("../../../web/scripts/wordlist.txt").lines().filter(|word| !word.is_empty()).collect()
});

/// A new random address.
pub fn generate() -> String {
    // rand::rng() is cryptographically secure, and random_range is unbiased.
    let mut rng = rand::rng();
    let mut word = || WORDS[rng.random_range(0..WORDS.len())];
    format!("{}-{}-{}", word(), word(), word())
}

/// Whether `value` could be a page's address (three lowercase words).
pub fn is_valid(value: &str) -> bool {
    let mut words = 0;
    for word in value.split('-') {
        if word.is_empty() || !word.bytes().all(|b| b.is_ascii_lowercase()) {
            return false;
        }
        words += 1;
    }
    words == 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_distinct_slugs() {
        assert_eq!(WORDS.len(), 7772);
        assert!(WORDS.iter().all(|word| word.bytes().all(|b| b.is_ascii_lowercase())));
        let (a, b) = (generate(), generate());
        assert!(is_valid(&a) && is_valid(&b));
        assert_ne!(a, b);
    }

    #[test]
    fn rejects_other_paths() {
        for bad in ["", "manage", "a-b", "a-b-c-d", "a--b", "A-b-c", "a-b-c1", "a-b-"] {
            assert!(!is_valid(bad), "{bad}");
        }
    }
}
