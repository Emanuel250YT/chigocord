//! Syntax colors for code blocks: a small tokenizer (comments, strings, numbers, keywords, calls)
//! that covers the languages people paste most, instead of a full grammar engine.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId};

use crate::theme;

const KEYWORD: Color32 = Color32::from_rgb(0xff, 0x7b, 0x72);
const STRING: Color32 = Color32::from_rgb(0xa5, 0xd6, 0xff);
const NUMBER: Color32 = Color32::from_rgb(0x79, 0xc0, 0xff);
const COMMENT: Color32 = Color32::from_rgb(0x8b, 0x94, 0x9e);
const CALL: Color32 = Color32::from_rgb(0xd2, 0xa8, 0xff);
const TYPE: Color32 = Color32::from_rgb(0xff, 0xa6, 0x57);

struct Language {
    keywords: &'static [&'static str],
    /// Line comments start with these.
    line_comments: &'static [&'static str],
    block_comments: bool,
}

const C_LIKE: &[&str] = &[
    "if", "else", "for", "while", "do", "return", "break", "continue", "switch", "case", "default", "new", "class", "struct", "enum",
    "public", "private", "protected", "static", "const", "void", "true", "false", "null", "this", "import", "package", "try", "catch",
    "finally", "throw", "throws", "extends", "implements", "interface", "int", "long", "float", "double", "char", "bool", "boolean",
    "using", "namespace", "var", "let", "function", "async", "await", "export", "from", "typeof", "instanceof", "in", "of", "undefined",
    "super", "yield", "readonly", "type", "abstract", "override", "virtual", "unsigned", "auto", "sizeof", "func", "go", "defer", "map",
    "chan", "select", "range", "nil", "val", "fun", "when", "is", "as", "string",
];

fn language(name: Option<&str>) -> Option<Language> {
    let name = name?;
    Some(match name {
        "rust" | "rs" => Language {
            keywords: &[
                "fn", "let", "mut", "pub", "use", "mod", "struct", "enum", "impl", "trait", "for", "while", "loop", "if", "else", "match",
                "return", "break", "continue", "as", "in", "ref", "move", "async", "await", "dyn", "where", "type", "const", "static",
                "unsafe", "crate", "self", "Self", "super", "true", "false", "Some", "None", "Ok", "Err",
            ],
            line_comments: &["//"],
            block_comments: true,
        },
        "py" | "python" => Language {
            keywords: &[
                "def", "class", "return", "if", "elif", "else", "for", "while", "in", "not", "and", "or", "is", "import", "from", "as",
                "with", "try", "except", "finally", "raise", "lambda", "yield", "pass", "break", "continue", "None", "True", "False",
                "async", "await", "global", "nonlocal", "self", "print",
            ],
            line_comments: &["#"],
            block_comments: false,
        },
        "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" | "java" | "c" | "cpp" | "c++" | "cs" | "csharp" | "go" | "kotlin"
        | "kt" | "swift" | "php" | "dart" | "scala" => Language { keywords: C_LIKE, line_comments: &["//"], block_comments: true },
        "sh" | "bash" | "shell" | "zsh" | "ps" | "ps1" | "powershell" => Language {
            keywords: &["if", "then", "else", "elif", "fi", "for", "do", "done", "while", "case", "esac", "function", "return", "in", "echo", "export", "local"],
            line_comments: &["#"],
            block_comments: false,
        },
        "sql" => Language {
            keywords: &[
                "select", "from", "where", "insert", "into", "values", "update", "set", "delete", "create", "table", "drop", "alter", "join",
                "left", "right", "inner", "outer", "on", "group", "by", "order", "having", "limit", "and", "or", "not", "null", "as", "distinct",
                "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE", "TABLE", "DROP", "JOIN", "ON",
                "GROUP", "BY", "ORDER", "AND", "OR", "NOT", "NULL", "AS", "LIMIT",
            ],
            line_comments: &["--"],
            block_comments: true,
        },
        "lua" => Language {
            keywords: &["local", "function", "end", "if", "then", "else", "elseif", "for", "do", "while", "repeat", "until", "return", "nil", "true", "false", "and", "or", "not", "in"],
            line_comments: &["--"],
            block_comments: false,
        },
        "json" | "toml" | "yaml" | "yml" | "ini" => Language { keywords: &["true", "false", "null"], line_comments: &["#"], block_comments: false },
        _ => return None,
    })
}

/// The code laid out in the monospace font, colored when its language is known.
pub fn job(code: &str, language_name: Option<&str>) -> LayoutJob {
    let font = FontId::monospace(13.5);
    let mut job = LayoutJob::default();
    let mut push = |text: &str, color: Color32, italics: bool| {
        if !text.is_empty() {
            job.append(text, 0.0, TextFormat { font_id: font.clone(), color, italics, ..Default::default() });
        }
    };
    let Some(language) = language(language_name) else {
        push(code, theme::TEXT, false);
        return job;
    };
    let bytes = code.as_bytes();
    let mut i = 0;
    let mut plain_start = 0;
    macro_rules! plain {
        () => {
            push(&code[plain_start..i], theme::TEXT, false);
        };
    }
    while i < bytes.len() {
        let rest = &code[i..];
        if language.line_comments.iter().any(|m| rest.starts_with(m)) {
            plain!();
            let end = rest.find('\n').map_or(code.len(), |n| i + n);
            push(&code[i..end], COMMENT, true);
            i = end;
            plain_start = i;
            continue;
        }
        if language.block_comments && rest.starts_with("/*") {
            plain!();
            let end = rest[2..].find("*/").map_or(code.len(), |n| i + 2 + n + 2);
            push(&code[i..end], COMMENT, true);
            i = end;
            plain_start = i;
            continue;
        }
        let c = bytes[i];
        if c == b'"' || c == b'\'' || c == b'`' {
            plain!();
            let mut end = i + 1;
            while end < bytes.len() && bytes[end] != c && bytes[end] != b'\n' {
                end += if bytes[end] == b'\\' { 2 } else { 1 };
            }
            let end = (end + 1).min(bytes.len());
            // Byte positions from ASCII quotes are always on character boundaries, but an
            // escape can step past one; fall back to the next boundary.
            let end = (end..=bytes.len()).find(|&e| code.is_char_boundary(e)).unwrap_or(bytes.len());
            push(&code[i..end], STRING, false);
            i = end;
            plain_start = i;
            continue;
        }
        if c.is_ascii_digit() && (i == 0 || !is_word(bytes[i - 1])) {
            plain!();
            let end = rest.find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.' || ch == '_')).map_or(code.len(), |n| i + n);
            push(&code[i..end], NUMBER, false);
            i = end;
            plain_start = i;
            continue;
        }
        if is_word(c) && (i == 0 || !is_word(bytes[i - 1])) {
            let end = rest.find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')).map_or(code.len(), |n| i + n);
            let word = &code[i..end];
            let color = if language.keywords.contains(&word) {
                Some(KEYWORD)
            } else if code[end..].starts_with('(') || code[end..].starts_with("!(") {
                Some(CALL)
            } else if word.starts_with(|ch: char| ch.is_ascii_uppercase()) && word.len() > 1 {
                Some(TYPE)
            } else {
                None
            };
            if let Some(color) = color {
                plain!();
                push(word, color, false);
                plain_start = end;
            }
            i = end;
            continue;
        }
        i += code[i..].chars().next().map_or(1, char::len_utf8);
    }
    plain!();
    job
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

#[cfg(test)]
mod tests {
    use crate::highlight::*;

    fn colors(code: &str, language: &str) -> Vec<(String, Color32)> {
        let job = job(code, Some(language));
        job.sections.iter().map(|s| (job.text[s.byte_range.start.0..s.byte_range.end.0].to_owned(), s.format.color)).collect()
    }

    #[test]
    fn colors_rust() {
        let parts = colors("fn main() { let x = \"hi\"; // done\n}", "rust");
        assert!(parts.contains(&("fn".into(), KEYWORD)));
        assert!(parts.contains(&("main".into(), CALL)));
        assert!(parts.contains(&("\"hi\"".into(), STRING)));
        assert!(parts.contains(&("// done".into(), COMMENT)));
        // Every byte is kept, in order.
        assert_eq!(parts.iter().map(|(t, _)| t.as_str()).collect::<String>(), "fn main() { let x = \"hi\"; // done\n}");
    }

    #[test]
    fn unknown_languages_stay_plain() {
        assert_eq!(colors("anything at all", "brainfun"), vec![("anything at all".into(), theme::TEXT)]);
    }

    #[test]
    fn survives_unicode_and_open_strings() {
        let code = "print('ñandú\nx = 1  # ünïcode";
        let parts = colors(code, "python");
        assert_eq!(parts.iter().map(|(t, _)| t.as_str()).collect::<String>(), code);
    }
}
