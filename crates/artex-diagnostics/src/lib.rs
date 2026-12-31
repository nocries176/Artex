//! Shared diagnostics infrastructure for the Artex obfuscator.
//!
//! Every compiler stage (lexer, parser, semantic analysis, ...) reports
//! problems through the [`Diagnostic`] type defined here, using byte-offset
//! [`Span`]s into the original source text. [`SourceFile`] maps byte offsets
//! back to human readable line/column positions.

use std::fmt;
use std::path::Path;

/// A supported Lua dialect.
///
/// Each dialect has its own syntax and semantic rules; the lexer and parser
/// consult this value to accept or reject dialect-specific constructs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dialect {
    /// Lua 5.1: the language implemented by the reference PUC-Rio interpreter.
    Lua51,
    /// Luau: the Roblox-maintained dialect with type annotations, compound
    /// assignment, if-expressions, generalized iteration and `continue`.
    Luau,
}

impl Dialect {
    /// Human readable display name, e.g. `Lua 5.1` or `Luau`.
    pub fn display_name(self) -> &'static str {
        match self {
            Dialect::Lua51 => "Lua 5.1",
            Dialect::Luau => "Luau",
        }
    }

    /// Stable identifier used in configuration files and JSON output.
    pub fn id(self) -> &'static str {
        match self {
            Dialect::Lua51 => "lua51",
            Dialect::Luau => "luau",
        }
    }

    /// Parse a dialect identifier (`lua51`, `lua5.1`, `luau`).
    pub fn from_id(value: &str) -> Option<Dialect> {
        match value.trim().to_ascii_lowercase().as_str() {
            "lua51" | "lua5.1" | "lua-5.1" | "lua 5.1" => Some(Dialect::Lua51),
            "luau" => Some(Dialect::Luau),
            _ => None,
        }
    }
}

impl fmt::Display for Dialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// A half-open byte range `[start, end)` into a source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    /// Create a span, clamping offsets to `u32` and normalising so that
    /// `start <= end` (an inverted range is swapped).
    pub fn new(start: usize, end: usize) -> Span {
        let start = start.min(u32::MAX as usize) as u32;
        let end = end.min(u32::MAX as usize) as u32;
        if end < start {
            Span {
                start: end,
                end: start,
            }
        } else {
            Span { start, end }
        }
    }

    /// An empty span positioned at `offset`.
    pub fn point(offset: usize) -> Span {
        Span::new(offset, offset)
    }

    /// Smallest span covering both `self` and `other`.
    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    pub fn len(self) -> usize {
        (self.end - self.start) as usize
    }

    pub fn start_usize(self) -> usize {
        self.start as usize
    }

    pub fn end_usize(self) -> usize {
        self.end as usize
    }
}

/// Severity of a diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// A compiler message tied to a source location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    pub span: Span,
}

impl Diagnostic {
    pub fn error(message: impl Into<String>, span: Span) -> Diagnostic {
        Diagnostic {
            severity: Severity::Error,
            message: message.into(),
            span,
        }
    }

    pub fn warning(message: impl Into<String>, span: Span) -> Diagnostic {
        Diagnostic {
            severity: Severity::Warning,
            message: message.into(),
            span,
        }
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.severity.as_str(), self.message)
    }
}

/// Returns true when the slice contains at least one error diagnostic.
pub fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(Diagnostic::is_error)
}

/// Returns true when the slice contains no error diagnostics.
pub fn is_clean(diagnostics: &[Diagnostic]) -> bool {
    !has_errors(diagnostics)
}

/// A source file with a precomputed line index for position lookup.
#[derive(Clone, Debug)]
pub struct SourceFile {
    pub name: String,
    pub text: String,
    line_starts: Vec<u32>,
}

/// A 1-based line and column position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineCol {
    pub line: usize,
    pub column: usize,
}

impl SourceFile {
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> SourceFile {
        let text = text.into();
        let mut line_starts = vec![0u32];
        for (idx, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push((idx + 1) as u32);
            }
        }
        SourceFile {
            name: name.into(),
            text,
            line_starts,
        }
    }

    pub fn from_path(path: &Path, text: impl Into<String>) -> SourceFile {
        SourceFile::new(path.display().to_string(), text)
    }

    /// Number of lines in the file (always at least 1).
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Convert a byte offset into a 1-based line/column pair.
    ///
    /// Columns count Unicode scalar values, so multi-byte characters advance
    /// the column by one.
    pub fn line_col(&self, offset: usize) -> LineCol {
        let offset = offset.min(self.text.len()) as u32;
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(idx) => idx,
            Err(idx) => idx.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx] as usize;
        // Ensure we slice on a character boundary.
        let mut start = line_start.min(self.text.len());
        while start < self.text.len() && !self.text.is_char_boundary(start) {
            start += 1;
        }
        let mut end = offset as usize;
        while end > start && !self.text.is_char_boundary(end) {
            end -= 1;
        }
        let column = self.text[start..end].chars().count() + 1;
        LineCol {
            line: line_idx + 1,
            column,
        }
    }

    /// Text of a 1-based line without its trailing newline.
    pub fn line_text(&self, line: usize) -> &str {
        if line == 0 || line > self.line_starts.len() {
            return "";
        }
        let start = self.line_starts[line - 1] as usize;
        let end = if line < self.line_starts.len() {
            self.line_starts[line] as usize
        } else {
            self.text.len()
        };
        self.text[start..end]
            .trim_end_matches('\n')
            .trim_end_matches('\r')
    }

    /// Format a diagnostic as `name:line:column: error: message`.
    pub fn format_diagnostic(&self, diagnostic: &Diagnostic) -> String {
        let pos = self.line_col(diagnostic.span.start_usize());
        format!(
            "{}:{}:{}: {}: {}",
            self.name,
            pos.line,
            pos.column,
            diagnostic.severity.as_str(),
            diagnostic.message
        )
    }

    /// Format a diagnostic together with the offending source line and a caret
    /// marker, similar to classic compiler output.
    pub fn render_diagnostic(&self, diagnostic: &Diagnostic) -> String {
        let pos = self.line_col(diagnostic.span.start_usize());
        let line_text = self.line_text(pos.line);
        let mut caret_pad = String::new();
        // Align the caret under the reported column using the same character
        // width; tabs are replaced with a single space in the padding.
        for _ in line_text.chars().take(pos.column.saturating_sub(1)) {
            caret_pad.push(' ');
        }
        let width = {
            let line_start = self.line_starts[pos.line - 1] as usize;
            let end = (diagnostic.span.end_usize()).min(self.text.len());
            let start = diagnostic.span.start_usize().max(line_start);
            let mut s = start;
            let mut e = end.max(start);
            while s < self.text.len() && !self.text.is_char_boundary(s) {
                s += 1;
            }
            while e > s && !self.text.is_char_boundary(e) {
                e -= 1;
            }
            self.text[s..e].chars().count().max(1)
        };
        format!(
            "{}\n  {} | {}\n  {} | {}{}",
            self.format_diagnostic(diagnostic),
            pos.line,
            line_text,
            " ".repeat(pos.line.to_string().len()),
            caret_pad,
            "^".repeat(width)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_merge_and_point() {
        let a = Span::new(3, 5);
        let b = Span::new(7, 9);
        assert_eq!(a.merge(b), Span::new(3, 9));
        assert_eq!(Span::point(4), Span::new(4, 4));
        assert_eq!(Span::new(9, 2), Span::new(2, 9));
    }

    #[test]
    fn line_col_lookup() {
        let file = SourceFile::new("test.lua", "local x = 1\nprint(x)\n");
        assert_eq!(file.line_count(), 3);
        assert_eq!(file.line_col(0), LineCol { line: 1, column: 1 });
        assert_eq!(file.line_col(6), LineCol { line: 1, column: 7 });
        assert_eq!(file.line_col(12), LineCol { line: 2, column: 1 });
        assert_eq!(file.line_col(16), LineCol { line: 2, column: 5 });
        assert_eq!(file.line_text(1), "local x = 1");
        assert_eq!(file.line_text(2), "print(x)");
        assert_eq!(file.line_text(3), "");
    }

    #[test]
    fn line_col_counts_chars_not_bytes() {
        let file = SourceFile::new("u.lua", "local s = \"ñ\"\nprint(1)");
        // "local s = \"" is 11 bytes, 'ñ' is 2 bytes.
        let offset = file.text.find("ñ").unwrap();
        assert_eq!(file.line_col(offset).column, 12);
        // Position right after 'ñ' is column 13.
        assert_eq!(file.line_col(offset + "ñ".len()).column, 13);
    }

    #[test]
    fn render_diagnostic_contains_caret() {
        let file = SourceFile::new("a.lua", "local = 1\n");
        let diag = Diagnostic::error("unexpected '='", Span::new(6, 7));
        let rendered = file.render_diagnostic(&diag);
        assert!(rendered.contains("a.lua:1:7: error: unexpected '='"));
        assert!(rendered.contains("^"));
    }

    #[test]
    fn dialect_roundtrip() {
        for dialect in [Dialect::Lua51, Dialect::Luau] {
            assert_eq!(Dialect::from_id(dialect.id()), Some(dialect));
        }
        assert_eq!(Dialect::from_id("lua 5.1"), Some(Dialect::Lua51));
        assert_eq!(Dialect::from_id("python"), None);
    }
}
