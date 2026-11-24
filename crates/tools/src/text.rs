//! Text helpers shared by the tools.

/// Truncate `s` to at most `max` characters by removing the middle, keeping the start and
/// the end (errors usually appear at the end of command output). A marker records how many
/// characters were removed. Counts Unicode scalar values, never splits a character.
pub fn truncate_middle(s: &str, max: usize) -> String {
    let total = s.chars().count();
    if total <= max {
        return s.to_string();
    }
    let head_chars = max / 2;
    let tail_chars = max - head_chars;
    let head_end = s.char_indices().nth(head_chars).map_or(s.len(), |(i, _)| i);
    let tail_start = s
        .char_indices()
        .nth(total - tail_chars)
        .map_or(s.len(), |(i, _)| i);
    let removed = total - max;
    format!(
        "{}\n...[{removed} characters truncated]...\n{}",
        &s[..head_end],
        &s[tail_start..]
    )
}

/// True if the first 8000 bytes contain a NUL byte (a reliable "binary file" hint).
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_untouched() {
        assert_eq!(truncate_middle("hello", 10), "hello");
        assert_eq!(truncate_middle("hello", 5), "hello");
    }

    #[test]
    fn long_text_keeps_head_and_tail() {
        let s = format!("{}{}{}", "A".repeat(100), "M".repeat(1000), "Z".repeat(100));
        let out = truncate_middle(&s, 200);
        assert!(out.starts_with(&"A".repeat(100)));
        assert!(out.ends_with(&"Z".repeat(100)));
        assert!(out.contains("[1000 characters truncated]"));
        assert!(!out.contains('M'));
    }

    #[test]
    fn never_splits_multibyte_characters() {
        let s = "é日本語🙂".repeat(50);
        let out = truncate_middle(&s, 33);
        assert!(out.contains("characters truncated"));
        // Valid UTF-8 by construction; also check the removed count is right.
        let total = s.chars().count();
        assert!(out.contains(&format!("[{} characters truncated]", total - 33)));
    }

    #[test]
    fn zero_limit_does_not_panic() {
        let out = truncate_middle("abc", 0);
        assert!(out.contains("[3 characters truncated]"));
    }

    #[test]
    fn binary_detection() {
        assert!(looks_binary(&[1, 2, 0, 3]));
        assert!(!looks_binary(b"plain text\n"));
    }
}
