pub fn cleanup_ocr_text(raw: &str) -> String {
    raw.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_input_collapses_to_single_spaces() {
        let raw = "  Hello   world  \n\n  this is   a test\tline  \n   third  \n";
        assert_eq!(
            cleanup_ocr_text(raw),
            "Hello world this is a test line third"
        );
    }

    #[test]
    fn whitespace_only_input_is_empty() {
        assert_eq!(cleanup_ocr_text("   \n\t  \r\n "), "");
    }

    #[test]
    fn empty_input_is_empty() {
        assert_eq!(cleanup_ocr_text(""), "");
    }

    #[test]
    fn crlf_line_endings_are_handled() {
        assert_eq!(cleanup_ocr_text("foo\r\nbar\r\n"), "foo bar");
    }
}
