//! Text from other people (request descriptions, comments, names) is
//! printed without terminal control characters, which could hide or rewrite
//! what is on screen.

/// `text` without control characters; line breaks and tabs become spaces.
pub fn safe(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !is_invisible(*c))
        .collect()
}

/// Bidirectional overrides and zero-width characters, which reorder or hide
/// text.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escape_sequences_and_hidden_characters() {
        assert_eq!(safe("Pay\u{1b}[2K\u{1b}[1A rent"), "Pay [2K [1A rent");
        assert_eq!(safe("a\nb\tc"), "a b c");
        assert_eq!(safe("evil\u{202E}gnp.exe"), "evilgnp.exe");
        assert_eq!(safe("Підтвердження ✓"), "Підтвердження ✓");
    }
}
