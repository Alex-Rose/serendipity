//! Small string helpers.

/// Trims `text` and cuts it to at most `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_then_cuts_on_character_boundaries() {
        assert_eq!(clip("  hello ", 10), "hello");
        assert_eq!(clip("🍳🎬📺", 2), "🍳🎬");
    }
}
