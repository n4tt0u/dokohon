pub fn cleanup_ocr_text(raw: &str) -> String {
    raw.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether an OCR block's text is meaningful English worth
/// translating, or a fragment that must be left untouched: digit /
/// symbol-only chunks (resource counters like "24675", ratios like
/// "58/100", signed values like "+4"), tier labels that are only a
/// roman numeral ("I", "II", "III"), and text that already contains
/// Japanese characters.
///
/// The test is deliberately conservative: a block counts as
/// translatable as soon as ONE of its whitespace-separated tokens
/// contains a real word — a run of at least two letters that is not
/// a roman-numeral label ("Cost:", "Academy of War" and
/// "sow1-hold-the-line-dlc" all qualify). Translating a harmless
/// fragment is a smaller failure than silently dropping real text,
/// so ambiguous shapes resolve to KEEP; only the clear cases above
/// are filtered out.
pub fn is_translatable_text(text: &str) -> bool {
    if text.chars().any(is_cjk_char) {
        return false;
    }
    text.split_whitespace().any(token_is_word)
}

/// Japanese ranges whose presence means the text is not English
/// source: hiragana, katakana (including the halfwidth forms) and
/// the ideograph blocks. CJK symbols and punctuation (U+3000..=
/// U+303F) are deliberately NOT included: a stray full-width
/// bracket from OCR noise must not discard an English block.
fn is_cjk_char(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30FF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FF66}'..='\u{FF9D}')
}

/// A token is a real word when one of its letter runs (a maximal run
/// of alphabetic characters) has at least two letters and is not a
/// roman-numeral label. Digits and punctuation split runs but count
/// for nothing either way: "Cost:" qualifies through "Cost",
/// "58/100" fails for having no letters at all, and "II/III" fails
/// because both of its runs are numerals.
///
/// One exception: a dotted numeric string — at least two dots and a
/// digit, the shape of a version number — needs a run of three
/// letters. OCR garbles such strings' letters freely (a real
/// "v1.2.0" was read as "vl.2.o" and its "vl" run posed as a
/// word). Real words inside dotted names are longer
/// ("file.name2.txt" still qualifies through "file" and "name").
fn token_is_word(token: &str) -> bool {
    let dotted_numeric =
        token.matches('.').count() >= 2 && token.chars().any(|c| c.is_ascii_digit());
    fn run_is_word(run: &str, min_len: usize) -> bool {
        run.chars().count() >= min_len && !is_roman_numeral(run)
    }
    let min_len = if dotted_numeric { 3 } else { 2 };
    let mut start: Option<usize> = None;
    for (i, c) in token.char_indices() {
        if c.is_alphabetic() {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            if run_is_word(&token[s..i], min_len) {
                return true;
            }
        }
    }
    match start {
        Some(s) => run_is_word(&token[s..], min_len),
        None => false,
    }
}

/// Whether `run` (one maximal letter run) is a tier-style roman
/// numeral label and nothing else, e.g. "III" or "XIV". Only the
/// letters I, V and X are considered — tiers and ranks are written
/// with them (I..XXXIX) — so words and abbreviations that need L, C,
/// D or M ("Lv", "CD", "Civ", "MIX") never qualify, and neither do
/// strings that merely use the letters without being canonical
/// numerals ("IIII", "VIX"). Validity is canonical: the value
/// parsed with the subtractive rule must re-encode to exactly the
/// same string. Case-insensitive: OCR's case for a small label is
/// not reliable enough to stake the decision on.
fn is_roman_numeral(run: &str) -> bool {
    let upper: String = run.chars().map(|c| c.to_ascii_uppercase()).collect();
    if upper.is_empty() || !upper.chars().all(|c| "IVX".contains(c)) {
        return false;
    }
    match roman_value(&upper) {
        Some(value) if value > 0 => to_roman(value) == upper,
        _ => false,
    }
}

fn roman_digit(c: char) -> Option<i32> {
    match c {
        'I' => Some(1),
        'V' => Some(5),
        'X' => Some(10),
        'L' => Some(50),
        'C' => Some(100),
        'D' => Some(500),
        'M' => Some(1000),
        _ => None,
    }
}

fn roman_value(s: &str) -> Option<i32> {
    let digits: Vec<i32> = s.chars().map(roman_digit).collect::<Option<Vec<_>>>()?;
    let mut total = 0;
    for (i, &d) in digits.iter().enumerate() {
        if digits.get(i + 1).is_some_and(|&next| next > d) {
            total -= d;
        } else {
            total += d;
        }
    }
    Some(total)
}

fn to_roman(mut value: i32) -> String {
    const TABLE: &[(i32, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for &(v, s) in TABLE {
        while value >= v {
            out.push_str(s);
            value -= v;
        }
    }
    out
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

    #[test]
    fn digit_and_symbol_only_blocks_are_not_translatable() {
        for text in [
            "24675",
            "0",
            "58/100",
            "1,000",
            "+4",
            "-1",
            "3.14",
            // A whole resource bar grouped into one block.
            "24675 0 0 4 0 9 4 12 58/100",
            "...",
            "©",
        ] {
            assert!(!is_translatable_text(text), "should skip: {text:?}");
        }
    }

    #[test]
    fn roman_numeral_only_labels_are_not_translatable() {
        for text in ["I", "II", "III", "IV", "IX", "VIII", "xiv", "II/III"] {
            assert!(!is_translatable_text(text), "should skip: {text:?}");
        }
    }

    #[test]
    fn japanese_blocks_are_not_translatable() {
        for text in [
            "日本語",
            "これはテストです",
            "カタカナ",
            // One Japanese line in a block discards the whole block:
            // it is not English source text.
            "設定 Settings",
        ] {
            assert!(!is_translatable_text(text), "should skip: {text:?}");
        }
    }

    #[test]
    fn empty_and_single_letter_blocks_are_not_translatable() {
        for text in ["", "   ", "A", "v1.1.0", "A1"] {
            assert!(!is_translatable_text(text), "should skip: {text:?}");
        }
    }

    #[test]
    fn real_words_and_labels_are_translatable() {
        for text in [
            "Academy of War",
            "Tactics and Command",
            "Cost:",
            "Industrial Furnace",
            "-1 Iron and Obsidian costs for all units.",
            "We are now able to maintain high-energy blast furnaces",
            "sow1-hold-the-line-dlc",
            "Level 5",
            "OK",
            "HP",
            // A roman numeral next to a real word keeps the block:
            // the filter drops whole blocks, never parts of one.
            "III Academy",
        ] {
            assert!(is_translatable_text(text), "should keep: {text:?}");
        }
    }

    #[test]
    fn roman_letter_words_that_are_not_numerals_are_translatable() {
        // Abbreviations and words that need L, C, D or M are never
        // tier numerals (the numeral rule only uses I, V and X),
        // and non-canonical I/V/X strings are not numerals either.
        for text in [
            "DLC", "CIVIL", "DIM", "IL", "Lv", "Lv.5", "Lv 10", "CD", "Civ", "MIX", "XL", "CI-V",
            "CD-1", "VIX", "IIII",
        ] {
            assert!(is_translatable_text(text), "should keep: {text:?}");
        }
    }

    #[test]
    fn dotted_numeric_strings_are_not_translatable() {
        // Version numbers and measurements whose letters are short
        // fragments — real ones and the shapes OCR garbles them
        // into — carry no word worth translating.
        for text in ["vl.2.o", "10.0.0.1", "v2.0b", "1.2.3b"] {
            assert!(!is_translatable_text(text), "should skip: {text:?}");
        }
        // Dotted names with real words in them still qualify.
        for text in ["file.name2.txt", "dokohon.1.1.rs"] {
            assert!(is_translatable_text(text), "should keep: {text:?}");
        }
    }

    #[test]
    fn non_ascii_latin_words_are_translatable() {
        // Accented letters are alphabetic, so the letter run is not
        // cut by them.
        for text in ["Mêlée", "Déjà vu"] {
            assert!(is_translatable_text(text), "should keep: {text:?}");
        }
    }
}
