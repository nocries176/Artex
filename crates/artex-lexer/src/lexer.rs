//! The Artex tokenizer.
//!
//! The lexer is byte-oriented (Lua source strings are byte strings) while
//! keeping every span on UTF-8 character boundaries. It never confuses content
//! inside comments or strings with code, and it collects multiple diagnostics
//! instead of aborting on the first malformed token.

use artex_diagnostics::{Diagnostic, Dialect, Span};

use crate::token::{Keyword, SymbolToken, Token, TokenKind};

/// Result of lexing a source string.
#[derive(Clone, Debug)]
pub struct LexOutput {
    /// Tokens in source order; always terminated by an `Eof` token.
    pub tokens: Vec<Token>,
    /// Lexical diagnostics (malformed numbers, unterminated strings, ...).
    pub diagnostics: Vec<Diagnostic>,
}

/// Tokenize `src` according to the rules of `dialect`.
pub fn lex(src: &str, dialect: Dialect) -> LexOutput {
    let mut lexer = Lexer::new(src, dialect);
    lexer.run();
    LexOutput {
        tokens: lexer.tokens,
        diagnostics: lexer.diagnostics,
    }
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    dialect: Dialect,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

fn is_ident_start(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphabetic()
}

fn is_ident_continue(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphanumeric()
}

fn hex_value(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as u32),
        b'a'..=b'f' => Some((byte - b'a' + 10) as u32),
        b'A'..=b'F' => Some((byte - b'A' + 10) as u32),
        _ => None,
    }
}

fn utf8_char_len(lead: u8) -> usize {
    if lead < 0x80 {
        1
    } else if lead >> 5 == 0b110 {
        2
    } else if lead >> 4 == 0b1110 {
        3
    } else if lead >> 3 == 0b11110 {
        4
    } else {
        1
    }
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str, dialect: Dialect) -> Lexer<'a> {
        let mut pos = 0;
        // A leading `#` line (shebang or other first line) is ignored by Lua.
        if src.as_bytes().first() == Some(&b'#') {
            while pos < src.len() && src.as_bytes()[pos] != b'\n' {
                pos += 1;
            }
        }
        Lexer {
            src,
            bytes: src.as_bytes(),
            pos,
            dialect,
            tokens: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn error(&mut self, message: impl Into<String>, span: Span) {
        self.diagnostics.push(Diagnostic::error(message, span));
    }

    fn push(&mut self, kind: TokenKind, start: usize, end: usize) {
        let span = Span::new(start, end);
        let text = self.src[start..end].to_string();
        self.tokens.push(Token { kind, span, text });
    }

    fn push_symbol(&mut self, symbol: SymbolToken, start: usize, end: usize) {
        self.push(TokenKind::Symbol(symbol), start, end);
    }

    fn run(&mut self) {
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c => self.pos += 1,
                b'-' if self.peek_at(1) == Some(b'-') => self.lex_comment(),
                b'[' if matches!(self.peek_at(1), Some(b'[') | Some(b'=')) => {
                    self.lex_long_string_or_bracket()
                }
                b'"' | b'\'' => self.lex_quoted_string(byte),
                b'`' => self.lex_interpolated_string(),
                b'0'..=b'9' => self.lex_number(),
                b'.' if matches!(self.peek_at(1), Some(b'0'..=b'9')) => self.lex_number(),
                b if is_ident_start(b) => self.lex_name(),
                _ => self.lex_symbol_or_unknown(),
            }
        }
        let end = self.bytes.len();
        self.push(TokenKind::Eof, end, end);
    }

    // ------------------------------------------------------------------
    // Identifiers and keywords
    // ------------------------------------------------------------------

    fn lex_name(&mut self) {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_ident_continue(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
        let text = &self.src[start..self.pos];
        let kind = match Keyword::from_ident(text) {
            Some(keyword) => TokenKind::Keyword(keyword),
            None => TokenKind::Name,
        };
        self.push(kind, start, self.pos);
    }

    // ------------------------------------------------------------------
    // Comments and long brackets
    // ------------------------------------------------------------------

    /// If `pos` points at the start of a long bracket opener `[=*[`, returns
    /// `(level, content_start)`.
    fn long_bracket_open(&self, pos: usize) -> Option<(usize, usize)> {
        if self.bytes.get(pos) != Some(&b'[') {
            return None;
        }
        let mut cursor = pos + 1;
        let mut level = 0;
        while self.bytes.get(cursor) == Some(&b'=') {
            level += 1;
            cursor += 1;
        }
        if self.bytes.get(cursor) == Some(&b'[') {
            Some((level, cursor + 1))
        } else {
            None
        }
    }

    /// Search for the closing bracket `]=*]` of a long bracket opened at
    /// `content_start` with the given `level`. Returns `(close_start, close_end)`.
    fn find_long_close(&self, content_start: usize, level: usize) -> Option<(usize, usize)> {
        let mut cursor = content_start;
        while cursor < self.bytes.len() {
            if self.bytes[cursor] == b']' {
                let mut matches = true;
                for offset in 0..level {
                    if self.bytes.get(cursor + 1 + offset) != Some(&b'=') {
                        matches = false;
                        break;
                    }
                }
                if matches && self.bytes.get(cursor + 1 + level) == Some(&b']') {
                    return Some((cursor, cursor + 2 + level));
                }
            }
            cursor += 1;
        }
        None
    }

    fn lex_comment(&mut self) {
        let start = self.pos;
        self.pos += 2; // consume `--`
        if self.peek() == Some(b'[') {
            if let Some((level, content_start)) = self.long_bracket_open(self.pos) {
                match self.find_long_close(content_start, level) {
                    Some((_, close_end)) => {
                        self.pos = close_end;
                    }
                    None => {
                        self.pos = self.bytes.len();
                        self.error("unfinished long comment", Span::new(start, self.pos));
                    }
                }
                return;
            }
        }
        while let Some(b) = self.peek() {
            if b == b'\n' {
                break;
            }
            self.pos += 1;
        }
    }

    fn lex_long_string_or_bracket(&mut self) {
        if let Some(level) = self.long_bracket_open(self.pos).map(|(l, _)| l) {
            self.lex_long_string(level);
            return;
        }
        // `[=` without a second `[` is not valid Lua.
        if self.peek() == Some(b'[') && self.peek_at(1) == Some(b'=') {
            let start = self.pos;
            let mut cursor = self.pos + 1;
            while self.bytes.get(cursor) == Some(&b'=') {
                cursor += 1;
            }
            self.pos = cursor;
            self.error(
                "invalid long string delimiter: '[' must be followed by '='* '['",
                Span::new(start, cursor),
            );
            return;
        }
        let start = self.pos;
        self.pos += 1;
        self.push_symbol(SymbolToken::LBracket, start, self.pos);
    }

    fn lex_long_string(&mut self, level: usize) {
        let start = self.pos;
        let (_, content_start) = self
            .long_bracket_open(self.pos)
            .expect("long bracket opener already validated");
        match self.find_long_close(content_start, level) {
            Some((close_start, close_end)) => {
                self.pos = close_end;
                let mut content = &self.bytes[content_start..close_start];
                // A newline immediately after the opening bracket is skipped.
                if content.starts_with(b"\r\n") || content.starts_with(b"\n\r") {
                    content = &content[2..];
                } else if content.starts_with(b"\n") || content.starts_with(b"\r") {
                    content = &content[1..];
                }
                let value = content.to_vec();
                self.push(TokenKind::String(value), start, self.pos);
            }
            None => {
                self.pos = self.bytes.len();
                self.error("unfinished long string", Span::new(start, self.pos));
                let value = self.bytes[content_start..].to_vec();
                self.push(TokenKind::String(value), start, self.pos);
            }
        }
    }

    // ------------------------------------------------------------------
    // Quoted and interpolated strings
    // ------------------------------------------------------------------

    fn lex_quoted_string(&mut self, quote: u8) {
        let start = self.pos;
        self.pos += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            if self.pos >= self.bytes.len() {
                self.error("unfinished string", Span::new(start, self.pos));
                break;
            }
            let byte = self.bytes[self.pos];
            if byte == quote {
                self.pos += 1;
                break;
            }
            if byte == b'\n' || byte == b'\r' {
                self.error(
                    "unfinished string: newline inside string literal",
                    Span::new(start, self.pos),
                );
                break;
            }
            if byte == b'\\' {
                self.lex_escape(&mut out);
            } else {
                let len = utf8_char_len(byte);
                let end = (self.pos + len).min(self.bytes.len());
                out.extend_from_slice(&self.bytes[self.pos..end]);
                self.pos = end;
            }
        }
        let end = self.pos;
        self.push(TokenKind::String(out), start, end);
    }

    /// Consume one escape sequence (the cursor is on the backslash) and append
    /// the decoded bytes to `out`.
    fn lex_escape(&mut self, out: &mut Vec<u8>) {
        let start = self.pos;
        self.pos += 1;
        let Some(byte) = self.peek() else {
            self.error("unfinished string", Span::new(start, self.pos));
            return;
        };
        match byte {
            b'a' => {
                out.push(0x07);
                self.pos += 1;
            }
            b'b' => {
                out.push(0x08);
                self.pos += 1;
            }
            b'f' => {
                out.push(0x0c);
                self.pos += 1;
            }
            b'n' => {
                out.push(b'\n');
                self.pos += 1;
            }
            b'r' => {
                out.push(b'\r');
                self.pos += 1;
            }
            b't' => {
                out.push(b'\t');
                self.pos += 1;
            }
            b'v' => {
                out.push(0x0b);
                self.pos += 1;
            }
            b'\\' => {
                out.push(b'\\');
                self.pos += 1;
            }
            b'"' => {
                out.push(b'"');
                self.pos += 1;
            }
            b'\'' => {
                out.push(b'\'');
                self.pos += 1;
            }
            b'\n' | b'\r' => {
                let first = byte;
                self.pos += 1;
                if let Some(second) = self.peek() {
                    if (second == b'\n' || second == b'\r') && second != first {
                        self.pos += 1;
                    }
                }
                out.push(b'\n');
            }
            b'x' => {
                self.pos += 1;
                if self.dialect == Dialect::Lua51 {
                    self.error(
                        "hexadecimal escape sequences ('\\x') are not supported in Lua 5.1",
                        Span::new(start, self.pos),
                    );
                }
                let mut value = 0u32;
                let mut digits = 0;
                while digits < 2 {
                    match self.peek().and_then(hex_value) {
                        Some(v) => {
                            value = value * 16 + v;
                            self.pos += 1;
                            digits += 1;
                        }
                        None => break,
                    }
                }
                if digits != 2 {
                    self.error(
                        "hexadecimal escape '\\x' requires exactly two hexadecimal digits",
                        Span::new(start, self.pos),
                    );
                }
                out.push((value & 0xff) as u8);
            }
            b'z' => {
                self.pos += 1;
                if self.dialect == Dialect::Lua51 {
                    self.error(
                        "escape sequence '\\z' is not supported in Lua 5.1",
                        Span::new(start, self.pos),
                    );
                }
                while let Some(b) = self.peek() {
                    if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c) {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
            }
            b'u' => {
                self.pos += 1;
                if self.dialect == Dialect::Lua51 {
                    self.error(
                        "unicode escape sequences ('\\u') are not supported in Lua 5.1",
                        Span::new(start, self.pos),
                    );
                    return;
                }
                if self.peek() != Some(b'{') {
                    self.error(
                        "missing '{' in unicode escape sequence '\\u{...}'",
                        Span::new(start, self.pos),
                    );
                    return;
                }
                self.pos += 1;
                let digits_start = self.pos;
                let mut value: u32 = 0;
                let mut overflow = false;
                while let Some(b) = self.peek() {
                    if b == b'}' {
                        break;
                    }
                    match hex_value(b) {
                        Some(v) => {
                            value = value.saturating_mul(16).saturating_add(v);
                            if value > 0x10_FFFF {
                                overflow = true;
                            }
                            self.pos += 1;
                        }
                        None => {
                            self.error(
                                "invalid hexadecimal digit in unicode escape sequence",
                                Span::new(digits_start, self.pos + 1),
                            );
                            break;
                        }
                    }
                }
                if self.pos == digits_start {
                    self.error("empty unicode escape sequence", Span::new(start, self.pos));
                    return;
                }
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                } else {
                    self.error(
                        "missing '}' in unicode escape sequence",
                        Span::new(start, self.pos),
                    );
                }
                match char::from_u32(value) {
                    Some(ch) if !overflow => {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                    _ => self.error(
                        "unicode escape value is out of range",
                        Span::new(start, self.pos),
                    ),
                }
            }
            b'0'..=b'9' => {
                let mut value: u32 = 0;
                let mut digits = 0;
                while digits < 3 {
                    match self.peek() {
                        Some(d @ b'0'..=b'9') => {
                            value = value * 10 + (d - b'0') as u32;
                            self.pos += 1;
                            digits += 1;
                        }
                        _ => break,
                    }
                }
                if value > 255 {
                    self.error(
                        "decimal escape too large (maximum is 255)",
                        Span::new(start, self.pos),
                    );
                } else {
                    out.push(value as u8);
                }
            }
            other => {
                self.pos += 1;
                let shown = if other.is_ascii_graphic() {
                    (other as char).to_string()
                } else {
                    format!("\\{}", other)
                };
                self.error(
                    format!("invalid escape sequence '\\{}'", shown),
                    Span::new(start, self.pos),
                );
                out.push(other);
            }
        }
    }

    fn lex_interpolated_string(&mut self) {
        let start = self.pos;
        let inner_start = self.pos + 1;
        self.pos += 1; // opening backtick
        let mut closed = false;
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            if byte == b'\\' {
                self.pos += 1;
                // Skip the escaped byte (escapes are decoded by the parser);
                // never let `\` escape the closing backtick.
                if self.pos < self.bytes.len() {
                    self.pos += 1;
                }
                continue;
            }
            if byte == b'`' {
                let inner_end = self.pos;
                self.pos += 1;
                closed = true;
                let inner = self.src[inner_start..inner_end].to_string();
                self.push(TokenKind::InterpolatedString(inner), start, self.pos);
                break;
            }
            self.pos += 1;
        }
        if !closed {
            self.error("unfinished interpolated string", Span::new(start, self.pos));
            let inner = self.src[inner_start..self.pos].to_string();
            self.push(TokenKind::InterpolatedString(inner), start, self.pos);
        }
    }

    // ------------------------------------------------------------------
    // Numbers
    // ------------------------------------------------------------------

    fn lex_number(&mut self) {
        let start = self.pos;
        let allow_underscores = self.dialect == Dialect::Luau;

        // Hexadecimal literal
        if self.peek() == Some(b'0') && matches!(self.peek_at(1), Some(b'x') | Some(b'X')) {
            self.pos += 2;
            let digits_start = self.pos;
            let mut value: f64 = 0.0;
            let mut digits = 0;
            while let Some(b) = self.peek() {
                if let Some(v) = hex_value(b) {
                    value = value * 16.0 + v as f64;
                    self.pos += 1;
                    digits += 1;
                } else if b == b'_' && allow_underscores {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if digits == 0 {
                self.consume_number_tail();
                let span = Span::new(start, self.pos);
                self.error("malformed number: hexadecimal literal has no digits", span);
                self.push(TokenKind::Number(0.0), start, self.pos);
                return;
            }
            if let Some(b) = self.peek() {
                if is_ident_continue(b) || b == b'.' {
                    self.consume_number_tail();
                    let span = Span::new(start, self.pos);
                    self.error("malformed number", span);
                    self.push(TokenKind::Number(value), start, self.pos);
                    return;
                }
            }
            let _ = digits_start;
            self.push(TokenKind::Number(value), start, self.pos);
            return;
        }

        // Binary literal (Luau only). In Lua 5.1 `0b101` is a malformed
        // decimal number and is handled by the trailing-identifier check.
        if allow_underscores
            && self.peek() == Some(b'0')
            && matches!(self.peek_at(1), Some(b'b') | Some(b'B'))
        {
            self.pos += 2;
            let mut value: f64 = 0.0;
            let mut digits = 0;
            while let Some(b) = self.peek() {
                match b {
                    b'0' | b'1' => {
                        value = value * 2.0 + (b - b'0') as f64;
                        self.pos += 1;
                        digits += 1;
                    }
                    b'_' => self.pos += 1,
                    _ => break,
                }
            }
            if digits == 0 {
                self.consume_number_tail();
                let span = Span::new(start, self.pos);
                self.error("malformed number: binary literal has no digits", span);
                self.push(TokenKind::Number(0.0), start, self.pos);
                return;
            }
            if let Some(b) = self.peek() {
                if is_ident_continue(b) || b == b'.' {
                    self.consume_number_tail();
                    let span = Span::new(start, self.pos);
                    self.error("malformed number", span);
                    self.push(TokenKind::Number(value), start, self.pos);
                    return;
                }
            }
            self.push(TokenKind::Number(value), start, self.pos);
            return;
        }

        // Decimal literal: digits/dots, then optional exponent.
        let mut seen_dot = false;
        if self.peek() == Some(b'.') {
            seen_dot = true;
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            match b {
                b'0'..=b'9' => self.pos += 1,
                b'.' if !seen_dot => {
                    seen_dot = true;
                    self.pos += 1;
                }
                b'_' if allow_underscores => self.pos += 1,
                _ => break,
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            while let Some(b) = self.peek() {
                match b {
                    b'0'..=b'9' => self.pos += 1,
                    b'_' if allow_underscores => self.pos += 1,
                    _ => break,
                }
            }
        }
        // A number immediately followed by an identifier character or another
        // dot (e.g. `123abc`, `1..2`) is malformed, matching reference Lua.
        if let Some(b) = self.peek() {
            if is_ident_continue(b) || b == b'.' {
                self.consume_number_tail();
                let span = Span::new(start, self.pos);
                self.error("malformed number", span);
                self.push(TokenKind::Number(0.0), start, self.pos);
                return;
            }
        }
        let raw = &self.src[start..self.pos];
        let cleaned: String = raw.chars().filter(|c| *c != '_').collect();
        match cleaned.parse::<f64>() {
            Ok(value) => self.push(TokenKind::Number(value), start, self.pos),
            Err(_) => {
                let span = Span::new(start, self.pos);
                self.error("malformed number", span);
                self.push(TokenKind::Number(0.0), start, self.pos);
            }
        }
    }

    /// Consume the remainder of a malformed numeric literal so the parser does
    /// not report follow-up errors for its pieces.
    fn consume_number_tail(&mut self) {
        while let Some(b) = self.peek() {
            if is_ident_continue(b) || b == b'.' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    // ------------------------------------------------------------------
    // Operators and punctuation
    // ------------------------------------------------------------------

    fn lex_symbol_or_unknown(&mut self) {
        let start = self.pos;
        let byte = self.bytes[self.pos];
        let next = self.peek_at(1);
        let third = self.peek_at(2);
        let (symbol, len) = match byte {
            b'+' if next == Some(b'=') => (Some(SymbolToken::PlusEq), 2),
            b'+' => (Some(SymbolToken::Plus), 1),
            b'-' if next == Some(b'=') => (Some(SymbolToken::MinusEq), 2),
            b'-' if next == Some(b'>') => (Some(SymbolToken::Arrow), 2),
            b'-' => (Some(SymbolToken::Minus), 1),
            b'*' if next == Some(b'=') => (Some(SymbolToken::StarEq), 2),
            b'*' => (Some(SymbolToken::Star), 1),
            b'/' if next == Some(b'/') && third == Some(b'=') => (Some(SymbolToken::FloorDivEq), 3),
            b'/' if next == Some(b'/') => (Some(SymbolToken::FloorDiv), 2),
            b'/' if next == Some(b'=') => (Some(SymbolToken::SlashEq), 2),
            b'/' => (Some(SymbolToken::Slash), 1),
            b'%' if next == Some(b'=') => (Some(SymbolToken::PercentEq), 2),
            b'%' => (Some(SymbolToken::Percent), 1),
            b'^' if next == Some(b'=') => (Some(SymbolToken::CaretEq), 2),
            b'^' => (Some(SymbolToken::Caret), 1),
            b'#' => (Some(SymbolToken::Hash), 1),
            b'&' => (Some(SymbolToken::Amp), 1),
            b'~' if next == Some(b'=') => (Some(SymbolToken::NotEq), 2),
            b'~' => (Some(SymbolToken::Tilde), 1),
            b'|' => (Some(SymbolToken::Pipe), 1),
            b'<' if next == Some(b'<') => (Some(SymbolToken::Shl), 2),
            b'<' if next == Some(b'=') => (Some(SymbolToken::Le), 2),
            b'<' => (Some(SymbolToken::Lt), 1),
            b'>' if next == Some(b'>') => (Some(SymbolToken::Shr), 2),
            b'>' if next == Some(b'=') => (Some(SymbolToken::Ge), 2),
            b'>' => (Some(SymbolToken::Gt), 1),
            b'=' if next == Some(b'=') => (Some(SymbolToken::EqEq), 2),
            b'=' => (Some(SymbolToken::Eq), 1),
            b'(' => (Some(SymbolToken::LParen), 1),
            b')' => (Some(SymbolToken::RParen), 1),
            b'{' => (Some(SymbolToken::LBrace), 1),
            b'}' => (Some(SymbolToken::RBrace), 1),
            b'[' => (Some(SymbolToken::LBracket), 1),
            b']' => (Some(SymbolToken::RBracket), 1),
            b';' => (Some(SymbolToken::Semi), 1),
            b',' => (Some(SymbolToken::Comma), 1),
            b':' if next == Some(b':') => (Some(SymbolToken::ColonColon), 2),
            b':' => (Some(SymbolToken::Colon), 1),
            b'.' if next == Some(b'.') && third == Some(b'.') => (Some(SymbolToken::DotDotDot), 3),
            b'.' if next == Some(b'.') && third == Some(b'=') => (Some(SymbolToken::DotDotEq), 3),
            b'.' if next == Some(b'.') => (Some(SymbolToken::DotDot), 2),
            b'.' => (Some(SymbolToken::Dot), 1),
            b'?' => (Some(SymbolToken::Question), 1),
            _ => (None, 0),
        };
        if let Some(symbol) = symbol {
            let end = start + len;
            self.pos = end;
            self.push_symbol(symbol, start, end);
            return;
        }
        if byte == b'!' && next == Some(b'=') {
            self.pos += 2;
            let span = Span::new(start, self.pos);
            self.error("unexpected '!='; Lua uses '~=' for inequality", span);
            return;
        }
        // Unknown character: consume one full UTF-8 character for recovery.
        let len = utf8_char_len(byte);
        let end = (self.pos + len).min(self.bytes.len());
        self.pos = end;
        let shown = &self.src[start..end];
        let message = if shown.chars().all(|c| c.is_ascii_graphic()) {
            format!("unexpected character '{}'", shown)
        } else {
            format!("unexpected character {:?}", shown)
        };
        self.error(message, Span::new(start, end));
    }
}
