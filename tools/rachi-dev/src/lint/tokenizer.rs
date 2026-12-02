//! Finds the string literals of a Rust source file.
//!
//! A full parser is not needed to answer "which literals exist and on which
//! line". The tokenizer only has to know what can hide a quote: comments, char
//! literals, raw strings and escapes.

/// A string literal as written: the text between the quotes, escapes untouched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StringLiteral {
    /// 1-based line where the literal starts.
    pub line: usize,
    pub text: String,
}

pub fn string_literals(source: &str) -> Vec<StringLiteral> {
    let mut scanner = Scanner {
        chars: source.chars().collect(),
        position: 0,
        line: 1,
        found: Vec::new(),
    };
    scanner.run();
    scanner.found
}

struct Scanner {
    chars: Vec<char>,
    position: usize,
    line: usize,
    found: Vec<StringLiteral>,
}

impl Scanner {
    fn run(&mut self) {
        while let Some(current) = self.peek(0) {
            match current {
                '/' if self.peek(1) == Some('/') => self.skip_line_comment(),
                '/' if self.peek(1) == Some('*') => self.skip_block_comment(),
                '"' => self.read_string(),
                '\'' => self.skip_char_or_lifetime(),
                'r' if self.raw_string_hashes().is_some() && !self.continues_identifier() => {
                    self.read_raw_string();
                }
                _ => self.advance(),
            }
        }
    }

    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.position + offset).copied()
    }

    fn advance(&mut self) {
        if self.peek(0) == Some('\n') {
            self.line += 1;
        }
        self.position += 1;
    }

    /// True when the `r` at the cursor is the tail of an identifier such as
    /// `bar"`; a `b`/`c` byte or C string prefix does not count.
    fn continues_identifier(&self) -> bool {
        let Some(before) = self.position.checked_sub(1).map(|index| self.chars[index]) else {
            return false;
        };
        if !is_identifier_char(before) {
            return false;
        }
        let prefix = matches!(before, 'b' | 'c');
        let earlier = self.position.checked_sub(2).map(|index| self.chars[index]);
        !(prefix && earlier.is_none_or(|symbol| !is_identifier_char(symbol)))
    }

    /// For `r#*"` at the cursor, the number of `#`.
    fn raw_string_hashes(&self) -> Option<usize> {
        let mut hashes = 0;
        while self.peek(1 + hashes) == Some('#') {
            hashes += 1;
        }
        (self.peek(1 + hashes) == Some('"')).then_some(hashes)
    }

    fn skip_line_comment(&mut self) {
        while self.peek(0).is_some_and(|symbol| symbol != '\n') {
            self.advance();
        }
    }

    fn skip_block_comment(&mut self) {
        let mut depth = 0;
        while let Some(current) = self.peek(0) {
            if current == '/' && self.peek(1) == Some('*') {
                depth += 1;
                self.advance();
            } else if current == '*' && self.peek(1) == Some('/') {
                depth -= 1;
                self.advance();
                if depth == 0 {
                    self.advance();
                    return;
                }
                continue;
            }
            self.advance();
        }
    }

    fn read_string(&mut self) {
        let line = self.line;
        self.advance();
        let mut text = String::new();
        while let Some(current) = self.peek(0) {
            if current == '"' {
                self.advance();
                break;
            }
            if current == '\\' {
                text.push(current);
                self.advance();
                if let Some(escaped) = self.peek(0) {
                    text.push(escaped);
                    self.advance();
                }
                continue;
            }
            text.push(current);
            self.advance();
        }
        self.found.push(StringLiteral { line, text });
    }

    fn read_raw_string(&mut self) {
        let line = self.line;
        let hashes = self.raw_string_hashes().unwrap_or(0);
        for _ in 0..hashes + 2 {
            self.advance();
        }
        let mut text = String::new();
        while let Some(current) = self.peek(0) {
            if current == '"' && (1..=hashes).all(|offset| self.peek(offset) == Some('#')) {
                for _ in 0..=hashes {
                    self.advance();
                }
                break;
            }
            text.push(current);
            self.advance();
        }
        self.found.push(StringLiteral { line, text });
    }

    /// `'x'`, `'\n'`, `'"'` are chars; `'a` is a lifetime and has no closing quote.
    fn skip_char_or_lifetime(&mut self) {
        self.advance();
        if self.peek(0) == Some('\\') {
            self.advance();
            self.advance();
            while self.peek(0).is_some_and(|symbol| symbol != '\'') {
                self.advance();
            }
            self.advance();
        } else if self.peek(1) == Some('\'') {
            self.advance();
            self.advance();
        }
    }
}

fn is_identifier_char(symbol: char) -> bool {
    symbol.is_alphanumeric() || symbol == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str) -> Vec<String> {
        string_literals(source)
            .into_iter()
            .map(|literal| literal.text)
            .collect()
    }

    #[test]
    fn plain_literal_and_its_line() {
        let found = string_literals("fn f() {\n    let a = \"one\";\n}\n");
        assert_eq!(
            found,
            [StringLiteral {
                line: 2,
                text: "one".into()
            }]
        );
    }

    #[test]
    fn escaped_quote_does_not_end_the_literal() {
        assert_eq!(
            texts(r#"let a = "say \"hi\" now"; let b = "next";"#),
            [r#"say \"hi\" now"#, "next"]
        );
    }

    #[test]
    fn escaped_backslash_before_the_closing_quote() {
        assert_eq!(texts(r#"let a = "tail\\"; let b = "x";"#), [r"tail\\", "x"]);
    }

    #[test]
    fn raw_strings_with_and_without_hashes() {
        assert_eq!(
            texts(r###"let a = r"raw \ text"; let b = r#"has "quote""#;"###),
            [r"raw \ text", r#"has "quote""#]
        );
    }

    #[test]
    fn byte_raw_string_is_a_literal() {
        assert_eq!(texts(r##"let a = br#"bytes"#;"##), ["bytes"]);
    }

    #[test]
    fn identifier_ending_in_r_is_not_a_raw_string() {
        assert_eq!(texts(r#"let bar = foo_r"x";"#), ["x"]);
    }

    #[test]
    fn comments_hide_literals() {
        let source = "// \"line\"\n/* \"block\" /* \"nested\" */ \"still\" */\nlet a = \"real\";";
        assert_eq!(texts(source), ["real"]);
    }

    #[test]
    fn char_literal_with_a_quote_does_not_open_a_string() {
        assert_eq!(texts(r#"let q = '"'; let s = "after";"#), ["after"]);
    }

    #[test]
    fn escaped_char_literals_and_lifetimes() {
        let source = r#"fn f<'a>(x: &'a str) { let a = '\''; let b = '\\'; let c = "ok"; }"#;
        assert_eq!(texts(source), ["ok"]);
    }

    #[test]
    fn multiline_literal_counts_lines() {
        let found = string_literals("let a = \"x\ny\";\nlet b = \"z\";");
        assert_eq!(found[1].line, 3);
    }
}
