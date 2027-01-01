//! Incremental token records for the Python 3.14 readline interface.
//!
//! Ruff supplies lexical boundaries. A reader owns the indentation and
//! delimiter stacks between physical lines. Only a continued literal needs
//! to keep text from a previous read. Byte boundaries become character
//! positions before crossing the native runtime boundary.

use crate::indentation::{columns, next_depth};
use flat_python_ast::token::{TokenFlags, TokenKind as K};
use flat_python_parser::{Mode, lexer::lex};
use std::collections::VecDeque;
use std::rc::Rc;

pub type Position = (i64, i64);

#[derive(Debug)]
pub struct Token {
    pub code: i64,
    pub text: String,
    pub start: Position,
    pub end: Position,
    pub line: Rc<str>,
}

#[derive(Debug)]
pub struct Issue {
    pub kind: &'static str,
    pub message: String,
    pub line: i64,
    pub offset: i64,
    pub text: Option<String>,
}

struct Literal {
    start: Position,
    quote: u8,
    width: usize,
    value: String,
    lines: String,
}

impl Literal {
    fn close(&self, line: &str) -> Option<usize> {
        let mut n = 0;
        let b = line.as_bytes();
        while n < b.len() {
            if b[n] == b'\\' {
                n += 2;
            } else if b[n] == self.quote && b[n..].starts_with(&[self.quote; 3][..self.width]) {
                return Some(n + self.width);
            } else {
                n += 1;
            }
        }
        None
    }
}

pub struct Tokenizer {
    extra: bool,
    number: i64,
    levels: Vec<(usize, usize)>,
    groups: Vec<(char, i64)>,
    joined: bool,
    literal: Option<Literal>,
    last: Rc<str>,
    pending: VecDeque<Result<Token, Issue>>,
    done: bool,
}

fn width(text: &str) -> i64 {
    text.chars().count() as i64
}

fn operator(text: &str) -> i64 {
    // The precise codes in token.h are distinct from the generic OP token.
    match text {
        "(" => 7,
        ")" => 8,
        "[" => 9,
        "]" => 10,
        ":" => 11,
        "," => 12,
        ";" => 13,
        "+" => 14,
        "-" => 15,
        "*" => 16,
        "/" => 17,
        "|" => 18,
        "&" => 19,
        "<" => 20,
        ">" => 21,
        "=" => 22,
        "." => 23,
        "%" => 24,
        "{" => 25,
        "}" => 26,
        "==" => 27,
        "!=" => 28,
        "<=" => 29,
        ">=" => 30,
        "~" => 31,
        "^" => 32,
        "<<" => 33,
        ">>" => 34,
        "**" => 35,
        "+=" => 36,
        "-=" => 37,
        "*=" => 38,
        "/=" => 39,
        "%=" => 40,
        "&=" => 41,
        "|=" => 42,
        "^=" => 43,
        "<<=" => 44,
        ">>=" => 45,
        "**=" => 46,
        "//" => 47,
        "//=" => 48,
        "@" => 49,
        "@=" => 50,
        "->" => 51,
        "..." => 52,
        ":=" => 53,
        "!" => 54,
        _ => 55,
    }
}

impl Tokenizer {
    pub fn new(extra: bool) -> Self {
        Self {
            extra,
            number: 0,
            levels: Vec::new(),
            groups: Vec::new(),
            joined: false,
            literal: None,
            last: Rc::from(""),
            pending: VecDeque::new(),
            done: false,
        }
    }

    pub fn pop(&mut self) -> Option<Result<Token, Issue>> {
        self.pending.pop_front()
    }

    pub fn finished(&self) -> bool {
        self.done && self.pending.is_empty()
    }

    fn emit(&mut self, code: i64, text: &str, a: i64, b: i64, line: &Rc<str>) {
        self.pending.push_back(Ok(Token {
            code,
            text: text.to_owned(),
            start: (self.number, a),
            end: (self.number, b),
            line: line.clone(),
        }));
    }

    fn issue(&self, kind: &'static str, message: impl Into<String>, offset: i64) -> Issue {
        Issue {
            kind,
            message: message.into(),
            line: self.number,
            offset,
            text: None,
        }
    }

    fn unclosed(&self, start: Position, triple: bool) -> Issue {
        let kind = if triple { "triple-quoted " } else { "" };
        Issue {
            kind: "SyntaxError",
            message: format!(
                "unterminated {kind}string literal (detected at line {})",
                self.number
            ),
            line: start.0,
            offset: start.1 + 1,
            text: None,
        }
    }

    fn eof(&mut self) -> Result<(), Issue> {
        self.done = true;
        if let Some(literal) = self.literal.take() {
            let mut issue = self.unclosed(literal.start, literal.width == 3);
            issue.text = literal.lines.lines().next().map(str::to_owned);
            return Err(issue);
        }
        if self.joined || !self.groups.is_empty() {
            let offset = if self.joined { width(&self.last) } else { 0 };
            return Err(self.issue(
                "SyntaxError",
                "unexpected EOF in multi-line statement",
                offset,
            ));
        }
        let col = if self.extra {
            self.number += 1;
            self.last = Rc::from("");
            0
        } else if self.number == 0 {
            return Ok(());
        } else {
            -1
        };
        let line = self.last.clone();
        while self.levels.pop().is_some() {
            self.emit(6, "", col, col, &line);
        }
        self.emit(0, "", col, col, &line);
        Ok(())
    }

    fn indent(&mut self, prefix: &str, line: &Rc<str>) -> Result<(), Issue> {
        let level = columns(prefix);
        let next = next_depth(&self.levels, level, |&x| x).map_err(|m| {
            let (kind, message) = m.diagnostic();
            self.issue(
                kind,
                message,
                width(line.trim_end_matches(['\n', '\r'])) + 1,
            )
        })?;
        if next >= 100 {
            return Err(self.issue("IndentationError", "too many levels of indentation", 1));
        }
        let end = if self.extra { width(prefix) } else { -1 };
        if next > self.levels.len() {
            self.levels.push(level);
            let (text, start) = if self.extra { (prefix, 0) } else { ("", -1) };
            self.emit(5, text, start, end, line);
        }
        while self.levels.len() > next {
            self.levels.pop();
            self.emit(6, "", end, end, line);
        }
        Ok(())
    }

    fn delimiter(&mut self, text: &str, column: i64) -> Result<(), Issue> {
        let offset = column + 1;
        let open = match text {
            "(" | "[" | "{" => {
                if self.groups.len() >= 200 {
                    return Err(self.issue("SyntaxError", "too many nested parentheses", offset));
                }
                self.groups.push((text.as_bytes()[0] as char, self.number));
                return Ok(());
            }
            ")" => '(',
            "]" => '[',
            "}" => '{',
            _ => return Ok(()),
        };
        let found = self.groups.pop();
        if !self.extra {
            match found {
                None => {
                    return Err(self.issue("SyntaxError", format!("unmatched '{text}'"), offset));
                }
                Some((actual, line)) if actual != open => {
                    let mut msg = format!(
                        "closing parenthesis '{text}' does not match opening parenthesis '{actual}'"
                    );
                    if line != self.number {
                        msg.push_str(&format!(" on line {line}"));
                    }
                    return Err(self.issue("SyntaxError", msg, offset));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn middle(&mut self, code: i64, text: &str, mut col: i64, line: &Rc<str>) {
        // Each escaped brace terminates a literal part in the tokenizer.
        let mut begin = 0;
        let mut i = 0;
        let bytes = text.as_bytes();
        while i + 1 < bytes.len() {
            if matches!(bytes[i], b'{' | b'}') && bytes[i] == bytes[i + 1] {
                let part = &text[begin..i + 1];
                let end = col + width(part);
                self.emit(code, part, col, end, line);
                col = end + 1;
                i += 2;
                begin = i;
            } else {
                i += 1;
            }
        }
        if begin < bytes.len() {
            let part = &text[begin..];
            self.emit(code, part, col, col + width(part), line);
        }
    }

    /// Supply one physical line after draining outstanding rows. The empty
    /// string represents either EOF or an exhausted readline iterator.
    pub fn feed(&mut self, text: &str) {
        if self.done {
            return;
        }
        let result = if text.is_empty() {
            self.eof()
        } else {
            self.scan(text)
        };
        if let Err(mut issue) = result {
            if issue.text.is_none() && !text.is_empty() && issue.kind != "OverflowError" {
                issue.text = Some(
                    text.split(['\0', '\n', '\r'])
                        .next()
                        .unwrap_or("")
                        .to_owned(),
                );
            }
            self.pending.push_back(Err(issue));
            self.done = true;
        }
    }

    fn scan(&mut self, raw: &str) -> Result<(), Issue> {
        self.number += 1;
        if raw.len() >= u32::MAX as usize {
            return Err(self.issue("OverflowError", "source line is too long", 0));
        }
        if raw.contains('\0') {
            return Err(self.issue("SyntaxError", "source code cannot contain null bytes", 0));
        }
        let line: Rc<str> = Rc::from(raw);
        let body = raw.strip_suffix('\n').unwrap_or(raw);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let ending = &raw[body.len()..];
        let joined = std::mem::take(&mut self.joined);
        let resumed = self.literal.is_some();
        let mut base = 0;
        if let Some(mut literal) = self.literal.take() {
            literal.lines.push_str(raw);
            if let Some(end) = literal.close(body) {
                literal.value.push_str(&body[..end]);
                self.pending.push_back(Ok(Token {
                    code: 3,
                    text: literal.value,
                    start: literal.start,
                    end: (self.number, width(&body[..end])),
                    line: Rc::from(literal.lines),
                }));
                base = end;
            } else {
                if literal.width == 1 && !body.ends_with('\\') {
                    let mut issue = self.unclosed(literal.start, false);
                    issue.text = literal.lines.lines().next().map(str::to_owned);
                    return Err(issue);
                }
                literal.value.push_str(raw);
                self.literal = Some(literal);
                return Ok(());
            }
        }
        let tail = &body[base..];
        let code = tail.trim_start_matches([' ', '\t', '\x0c']);
        let blank = !resumed && !joined && (code.is_empty() || code.starts_with('#'));
        if !blank && !joined && !resumed && self.groups.is_empty() {
            self.indent(&tail[..tail.len() - code.len()], &line)?;
        }
        self.last = if blank { Rc::from("") } else { line.clone() };
        // A physical read need not include a newline. Keep its original
        // spelling for display while still counting the implicit newline.
        let mut lexer = lex(&raw[base..], Mode::Module);
        let mut prev = base;
        let mut col = width(&body[..base]);
        let mut comment = None;
        let mut interpolated = 0usize;
        loop {
            let kind = lexer.next_token();
            let range = lexer.current_range();
            let mut start = base + range.start().to_usize();
            let end = base + range.end().to_usize();
            if matches!(kind, K::EndOfFile | K::Newline | K::NonLogicalNewline) {
                break;
            }
            if matches!(kind, K::Indent | K::Dedent) {
                continue;
            }
            if kind == K::Unknown && start == end {
                break;
            }
            if start == 3 && prev == 0 && raw.starts_with('\u{feff}') {
                start = 0;
            }
            if start < prev || end < start || end > raw.len() {
                return Err(self.issue("SyntaxError", "invalid token range", col + 1));
            }
            let text = &raw[start..end];
            let a = col + width(&raw[prev..start]);
            col = a + width(text);
            prev = end;
            let number = match kind {
                K::Comment => {
                    comment = Some((a, text));
                    if !self.extra {
                        continue;
                    }
                    65
                }
                K::Identifier => 1,
                k if k.is_keyword() => 1,
                K::Int | K::Float | K::Complex => 2,
                K::String => {
                    if lexer.current_flags().contains(TokenFlags::UNCLOSED_STRING) {
                        let triple = lexer
                            .current_flags()
                            .contains(TokenFlags::TRIPLE_QUOTED_STRING);
                        let position = (self.number, a);
                        if !triple && !text.ends_with('\n') {
                            return Err(self.unclosed(position, false));
                        }
                        let quote = text.bytes().find(|b| matches!(b, b'\'' | b'"')).unwrap();
                        self.literal = Some(Literal {
                            start: position,
                            quote,
                            width: if triple { 3 } else { 1 },
                            value: raw[start..].to_owned(),
                            lines: raw.to_owned(),
                        });
                        return Ok(());
                    }
                    3
                }
                K::FStringStart | K::TStringStart => {
                    interpolated += 1;
                    if kind == K::FStringStart { 59 } else { 62 }
                }
                K::FStringMiddle | K::TStringMiddle => {
                    self.middle(
                        if kind == K::FStringMiddle { 60 } else { 63 },
                        text,
                        a,
                        &line,
                    );
                    continue;
                }
                K::FStringEnd | K::TStringEnd => {
                    interpolated = interpolated.saturating_sub(1);
                    if kind == K::FStringEnd { 61 } else { 64 }
                }
                K::Unknown if body.ends_with('\\') && end >= body.len() => {
                    self.joined = true;
                    return Ok(());
                }
                K::Unknown
                    if text.as_bytes().first() == Some(&b'0')
                        && text.bytes().all(|b| b.is_ascii_digit() || b == b'_') =>
                {
                    if !self.extra {
                        return Err(self.issue("SyntaxError", "leading zeros in decimal integer literals are not permitted; use an 0o prefix for octal integers", a + 1));
                    }
                    2
                }
                K::Unknown if text.len() != 1 || !text.as_bytes()[0].is_ascii_punctuation() => {
                    return Err(self.issue("SyntaxError", "invalid token", a + 1));
                }
                _ => {
                    self.delimiter(text, a)?;
                    if self.extra { 55 } else { operator(text) }
                }
            };
            self.emit(number, text, a, col, &line);
        }
        if interpolated > 0 {
            return Err(self.issue("SyntaxError", "unterminated interpolated string", col + 1));
        }
        let n = width(body);
        let logical = !blank && self.groups.is_empty();
        if self.extra {
            let code = if logical { 4 } else { 66 };
            self.emit(
                code,
                ending,
                n,
                n + 1 + i64::from(ending.starts_with('\r')),
                &line,
            );
        } else if logical {
            let (start, text) = comment.unwrap_or((n, ""));
            let mut text = text.to_string();
            if ending.starts_with('\r') {
                text.push('\r');
            }
            self.emit(4, &text, start, start + width(&text), &line);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(tokens: &mut Tokenizer) -> Token {
        tokens.pop().unwrap().unwrap()
    }

    #[test]
    fn reader_boundaries_and_character_offsets() {
        let mut tokens = Tokenizer::new(true);
        tokens.feed("π=(\r\n");
        let name = take(&mut tokens);
        assert_eq!((name.code, name.start, name.end), (1, (1, 0), (1, 1)));
        assert_eq!(take(&mut tokens).text, "=");
        assert_eq!(take(&mut tokens).text, "(");
        let nl = take(&mut tokens);
        assert_eq!((nl.code, nl.start, nl.end), (66, (1, 3), (1, 5)));
        assert!(tokens.pop().is_none());
        assert!(!tokens.finished());
        tokens.feed(" 1)");
        assert_eq!(take(&mut tokens).start, (2, 1));
        assert_eq!(take(&mut tokens).text, ")");
        let end = take(&mut tokens);
        assert_eq!((end.code, end.text.as_str(), end.end), (4, "", (2, 4)));
        tokens.feed("");
        assert_eq!(take(&mut tokens).start, (3, 0));
        assert!(tokens.finished());
    }

    #[test]
    fn continued_literal_and_indentation() {
        let mut tokens = Tokenizer::new(true);
        tokens.feed("  v = '''ab\n");
        for n in [5, 1, 55] {
            assert_eq!(take(&mut tokens).code, n);
        }
        assert!(tokens.pop().is_none());
        tokens.feed("γ'''\n");
        let value = take(&mut tokens);
        assert_eq!(value.text, "'''ab\nγ'''");
        assert_eq!(value.line.as_ref(), "  v = '''ab\nγ'''\n");
        assert_eq!((value.start, value.end), ((1, 6), (2, 4)));
        assert_eq!(take(&mut tokens).code, 4);
        tokens.feed("");
        assert_eq!(take(&mut tokens).code, 6);
        assert_eq!(take(&mut tokens).code, 0);
        assert!(tokens.finished());
    }

    #[test]
    fn nested_input_reports_error_only_after_last_visible_row() {
        let mut tokens = Tokenizer::new(false);
        tokens.feed("a+=(\n");
        for n in [1, 36, 7] {
            assert_eq!(take(&mut tokens).code, n);
        }
        assert!(tokens.pop().is_none());
        tokens.feed("");
        let e = tokens.pop().unwrap().unwrap_err();
        assert_eq!(
            (e.kind, e.message.as_str(), e.line, e.offset),
            (
                "SyntaxError",
                "unexpected EOF in multi-line statement",
                1,
                0
            )
        );
        assert!(tokens.finished());
    }
}
