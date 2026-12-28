//! Core's independent port of umbrella `core/personal.py`. The gateway
//! cannot override this decision. Keep contract fixtures in sync rather than
//! sharing implementation, so one bug cannot bypass both gates.

use regex::RegexSet;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// Python's Unicode-aware \w covers alphanumeric characters and underscore;
/// Rust's regex \w additionally covers marks and join controls. Explicit
/// boundaries retain the Python behaviour without unsupported lookaround.
const WORD: &str = r"\p{L}\p{N}_";

static RULES: LazyLock<RegexSet> = LazyLock::new(|| {
    let patterns = [
        r"my|mine|myself|our|ours|ourselves|i'm|i've|i'll|i'd|im|ive",
        r"i (?:am|was|own|owe|earn|paid|pay|receive|received|lost|bought|sold|saved|spent|uploaded)",
        r"i (?:have|had|get|got|make|made|need) [^.?!]{0,20}?(?:\$|\d)",
        r"i get paid|i work (?:at|for|as)",
        r"(?:about|for|to|on|with|from) me",
        r"payslips?|bank statements?|medical records?",
        r"(?:w|y|dz|ch|zv|r|v|kw|p|rw|tw|bw|sw)angu|ini",
        r"ndiri|ndine|nda[ck]a[\p{L}\p{N}_]*|ndichi[\p{L}\p{N}_]*|ndino[\p{L}\p{N}_]*|ndiku[\p{L}\p{N}_]*",
        r"(?:w|y|l|z|s|b|kw)ami|mina",
        r"ngine|ngikhokhile|ngisebenza|ngihlala|ngiyakhokha",
    ];
    RegexSet::new(patterns.map(|body| format!(r"(?:^|[^{WORD}])(?:{body})(?:$|[^{WORD}])")))
        .expect("static personal-information classifier patterns")
});

/// NFKC, strip zero-width evasions, fold apostrophes and case, collapse
/// Python's whitespace set. Keep leading and trailing spaces as Python does.
fn normalise(text: &str) -> String {
    let folded: String = text
        .nfkc()
        .filter_map(|c| match c {
            '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' => None,
            '‘' | '’' | 'ʼ' | '`' => Some('\''),
            _ => Some(c),
        })
        .collect::<String>()
        .to_lowercase();
    let mut output = String::with_capacity(folded.len());
    let mut in_space = false;
    for c in folded.chars() {
        if c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}') {
            if !in_space {
                output.push(' ');
            }
            in_space = true;
        } else {
            output.push(c);
            in_space = false;
        }
    }
    output
}

/// True when answering a question requires the person's own information.
pub fn needs_own_information(text: &str) -> bool {
    RULES.is_match(&normalise(text))
}
