use std::fs;
use std::io;

use crate::git::Diff;

const PROD_PREFIXES: &[&str] = &["// SQL: ", "// PostgreSQL: "];
const TEST_PREFIXES: &[&str] = &["// SQL: ", "// PostgreSQL: ", "// DuckDB: "];
const BANNED_WORDS: &[&str] = &["todo", "fixme", "hack", "xxx"];
const BANNED_BANNERS: &[&str] = &["===", "---", "***", "###"];

pub(crate) fn check(diff: &Diff, violations: &mut Vec<String>) -> io::Result<()> {
    for path in diff.files.iter().filter(|path| is_rust_source(path)) {
        let text =
            fs::read_to_string(path).map_err(|e| io::Error::other(format!("{path}: {e}")))?;
        check_file(path, &text, violations);
    }
    Ok(())
}

fn is_rust_source(path: &str) -> bool {
    (path.starts_with("crates/") || path.starts_with("tools/"))
        && path.strip_suffix(".rs").is_some()
}

fn check_file(path: &str, text: &str, violations: &mut Vec<String>) {
    let mut lexer = Lexer::new(text);
    let comments = lexer.scan(path, violations);
    let prefixes = if path.contains("/tests/") { TEST_PREFIXES } else { PROD_PREFIXES };
    for block in group_blocks(&comments) {
        check_block(path, block, prefixes, violations);
    }
}

struct LineComment<'a> {
    line: usize,
    indent: usize,
    text: &'a str,
}

fn group_blocks<'a>(comments: &'a [LineComment<'a>]) -> Vec<&'a [LineComment<'a>]> {
    let mut blocks = Vec::new();
    let mut start = 0;
    for index in 1..comments.len() {
        let Some(prev) = comments.get(index - 1) else { continue };
        let Some(curr) = comments.get(index) else { continue };
        if curr.line != prev.line + 1 || curr.indent != prev.indent {
            if let Some(slice) = comments.get(start..index) {
                blocks.push(slice);
            }
            start = index;
        }
    }
    if let Some(slice) = comments.get(start..)
        && !slice.is_empty()
    {
        blocks.push(slice);
    }
    blocks
}

fn check_block(
    path: &str,
    block: &[LineComment<'_>],
    prefixes: &[&str],
    violations: &mut Vec<String>,
) {
    let Some(first) = block.first() else {
        return;
    };
    if !prefixes.iter().any(|prefix| first.text.starts_with(prefix)) {
        let expected = prefixes.join("` or `");
        violations.push(format!(
            "{path}:{}: comments are banned unless explaining non-obvious SQL semantics; start with `{expected}` or remove it",
            first.line
        ));
    }
    for comment in block {
        check_banned_markers(path, comment, violations);
    }
}

fn check_banned_markers(path: &str, comment: &LineComment<'_>, violations: &mut Vec<String>) {
    let body = comment.text.trim_start_matches('/');
    if BANNED_BANNERS.iter().any(|banner| body.contains(banner)) {
        violations.push(format!("{path}:{}: section banner comments are banned", comment.line));
        return;
    }
    if contains_banned_word(body) {
        violations
            .push(format!("{path}:{}: TODO/FIXME/HACK/XXX comments are banned", comment.line));
    }
}

fn contains_banned_word(text: &str) -> bool {
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|word| BANNED_WORDS.iter().any(|banned| word.eq_ignore_ascii_case(banned)))
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    column: usize,
    line_has_code: bool,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, bytes: src.as_bytes(), pos: 0, line: 1, column: 0, line_has_code: false }
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn advance(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        if byte == b'\n' {
            self.line += 1;
            self.column = 0;
            self.line_has_code = false;
        } else {
            self.column += 1;
        }
        Some(byte)
    }

    fn scan(&mut self, path: &str, violations: &mut Vec<String>) -> Vec<LineComment<'a>> {
        let mut comments = Vec::new();
        while let Some(byte) = self.peek(0) {
            if byte == b'/' && self.peek(1) == Some(b'/') {
                self.scan_line_comment(path, &mut comments, violations);
            } else if byte == b'/' && self.peek(1) == Some(b'*') {
                self.scan_block_comment(path, violations);
            } else if self.try_skip_raw_string() || self.try_skip_quoted_string() {
                self.line_has_code = true;
            } else if byte == b'\'' {
                self.skip_char_or_lifetime();
                self.line_has_code = true;
            } else {
                let is_space = matches!(byte, b' ' | b'\t' | b'\r' | b'\n');
                self.advance();
                self.line_has_code |= !is_space;
            }
        }
        comments
    }

    fn scan_line_comment(
        &mut self,
        path: &str,
        comments: &mut Vec<LineComment<'a>>,
        violations: &mut Vec<String>,
    ) {
        let start = self.pos;
        let line = self.line;
        let indent = self.column;
        let trailing = self.line_has_code;
        while let Some(byte) = self.peek(0) {
            if byte == b'\n' {
                break;
            }
            self.advance();
        }
        let text = self.src.get(start..self.pos).unwrap_or_default().trim_end_matches('\r');
        if is_doc_line_comment(text) {
            return;
        }
        if trailing {
            violations.push(format!(
                "{path}:{line}: trailing inline comments are banned; remove or move to a standalone // SQL: / // PostgreSQL: line"
            ));
            return;
        }
        comments.push(LineComment { line, indent, text });
    }

    fn scan_block_comment(&mut self, path: &str, violations: &mut Vec<String>) {
        let start_line = self.line;
        let third = self.peek(2);
        let fourth = self.peek(3);
        let is_doc =
            third == Some(b'!') || (third == Some(b'*') && !matches!(fourth, Some(b'*' | b'/')));
        self.advance();
        self.advance();
        let mut depth = 1usize;
        while depth > 0 {
            if self.peek(0) == Some(b'/') && self.peek(1) == Some(b'*') {
                self.advance();
                self.advance();
                depth += 1;
            } else if self.peek(0) == Some(b'*') && self.peek(1) == Some(b'/') {
                self.advance();
                self.advance();
                depth -= 1;
            } else if self.advance().is_none() {
                break;
            }
        }
        if !is_doc {
            violations.push(format!(
                "{path}:{start_line}: block comments (/* ... */) are banned; remove or explain non-obvious SQL semantics with // SQL: or // PostgreSQL:"
            ));
        }
    }

    fn try_skip_raw_string(&mut self) -> bool {
        let prefix_len = match (self.peek(0), self.peek(1)) {
            (Some(b'r'), _) => 1,
            (Some(b'b' | b'c'), Some(b'r')) => 2,
            _ => return false,
        };
        if self.pos > 0 && is_ident_continue(self.bytes.get(self.pos - 1).copied()) {
            return false;
        }
        let mut hashes = 0usize;
        while self.peek(prefix_len + hashes) == Some(b'#') {
            hashes += 1;
        }
        if self.peek(prefix_len + hashes) != Some(b'"') {
            return false;
        }
        for _ in 0..=(prefix_len + hashes) {
            self.advance();
        }
        self.skip_raw_body(hashes);
        true
    }

    fn skip_raw_body(&mut self, hashes: usize) {
        while let Some(byte) = self.advance() {
            if byte == b'"' && (0..hashes).all(|i| self.peek(i) == Some(b'#')) {
                self.advance_n(hashes);
                return;
            }
        }
    }

    fn advance_n(&mut self, count: usize) {
        for _ in 0..count {
            self.advance();
        }
    }

    fn try_skip_quoted_string(&mut self) -> bool {
        let quote_offset = match (self.peek(0), self.peek(1)) {
            (Some(b'"'), _) => 0,
            (Some(b'b' | b'c'), Some(b'"'))
                if self.pos == 0 || !is_ident_continue(self.bytes.get(self.pos - 1).copied()) =>
            {
                1
            }
            _ => return false,
        };
        for _ in 0..=quote_offset {
            self.advance();
        }
        while let Some(byte) = self.advance() {
            if byte == b'\\' {
                self.advance();
            } else if byte == b'"' {
                return true;
            }
        }
        true
    }

    fn skip_char_or_lifetime(&mut self) {
        self.advance();
        if self.peek(0) == Some(b'\\') {
            self.skip_escaped_char();
            return;
        }
        let rest = self.src.get(self.pos..).unwrap_or_default();
        let Some(ch) = rest.chars().next() else {
            return;
        };
        if rest.as_bytes().get(ch.len_utf8()) == Some(&b'\'') {
            self.advance_n(ch.len_utf8() + 1);
        }
    }

    fn skip_escaped_char(&mut self) {
        self.advance_n(2);
        while let Some(byte) = self.advance() {
            if byte == b'\'' || byte == b'\n' {
                return;
            }
        }
    }
}

fn is_doc_line_comment(text: &str) -> bool {
    if text.starts_with("//!") {
        return true;
    }
    text.starts_with("///") && !text.starts_with("////")
}

fn is_ident_continue(byte: Option<u8>) -> bool {
    byte.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
}
