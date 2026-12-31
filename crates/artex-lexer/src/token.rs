//! Token definitions shared by the lexer and parser.

use artex_diagnostics::Span;

/// Reserved words recognized by the lexer.
///
/// Luau's soft keywords (`continue`, `type`, `export`) are intentionally not
/// listed here: they remain ordinary identifiers at the token level and are
/// recognized contextually by the parser, which keeps them usable as variable
/// names in positions where they are not keywords.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Keyword {
    And,
    Break,
    Do,
    Else,
    Elseif,
    End,
    False,
    For,
    Function,
    If,
    In,
    Local,
    Nil,
    Not,
    Or,
    Repeat,
    Return,
    Then,
    True,
    Until,
    While,
}

impl Keyword {
    pub fn from_ident(ident: &str) -> Option<Keyword> {
        Some(match ident {
            "and" => Keyword::And,
            "break" => Keyword::Break,
            "do" => Keyword::Do,
            "else" => Keyword::Else,
            "elseif" => Keyword::Elseif,
            "end" => Keyword::End,
            "false" => Keyword::False,
            "for" => Keyword::For,
            "function" => Keyword::Function,
            "if" => Keyword::If,
            "in" => Keyword::In,
            "local" => Keyword::Local,
            "nil" => Keyword::Nil,
            "not" => Keyword::Not,
            "or" => Keyword::Or,
            "repeat" => Keyword::Repeat,
            "return" => Keyword::Return,
            "then" => Keyword::Then,
            "true" => Keyword::True,
            "until" => Keyword::Until,
            "while" => Keyword::While,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Keyword::And => "and",
            Keyword::Break => "break",
            Keyword::Do => "do",
            Keyword::Else => "else",
            Keyword::Elseif => "elseif",
            Keyword::End => "end",
            Keyword::False => "false",
            Keyword::For => "for",
            Keyword::Function => "function",
            Keyword::If => "if",
            Keyword::In => "in",
            Keyword::Local => "local",
            Keyword::Nil => "nil",
            Keyword::Not => "not",
            Keyword::Or => "or",
            Keyword::Repeat => "repeat",
            Keyword::Return => "return",
            Keyword::Then => "then",
            Keyword::True => "true",
            Keyword::Until => "until",
            Keyword::While => "while",
        }
    }
}

/// Punctuation and operator tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolToken {
    Plus,
    Minus,
    Star,
    Slash,
    /// `//` (floor division, Luau only)
    FloorDiv,
    Percent,
    Caret,
    Hash,
    Amp,
    Tilde,
    Pipe,
    Shl,
    Shr,
    Eq,
    EqEq,
    NotEq,
    Le,
    Ge,
    Lt,
    Gt,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Colon,
    ColonColon,
    Comma,
    Dot,
    DotDot,
    DotDotDot,
    Arrow,
    Question,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    FloorDivEq,
    PercentEq,
    CaretEq,
    DotDotEq,
}

impl SymbolToken {
    pub fn as_str(self) -> &'static str {
        match self {
            SymbolToken::Plus => "+",
            SymbolToken::Minus => "-",
            SymbolToken::Star => "*",
            SymbolToken::Slash => "/",
            SymbolToken::FloorDiv => "//",
            SymbolToken::Percent => "%",
            SymbolToken::Caret => "^",
            SymbolToken::Hash => "#",
            SymbolToken::Amp => "&",
            SymbolToken::Tilde => "~",
            SymbolToken::Pipe => "|",
            SymbolToken::Shl => "<<",
            SymbolToken::Shr => ">>",
            SymbolToken::Eq => "=",
            SymbolToken::EqEq => "==",
            SymbolToken::NotEq => "~=",
            SymbolToken::Le => "<=",
            SymbolToken::Ge => ">=",
            SymbolToken::Lt => "<",
            SymbolToken::Gt => ">",
            SymbolToken::LParen => "(",
            SymbolToken::RParen => ")",
            SymbolToken::LBrace => "{",
            SymbolToken::RBrace => "}",
            SymbolToken::LBracket => "[",
            SymbolToken::RBracket => "]",
            SymbolToken::Semi => ";",
            SymbolToken::Colon => ":",
            SymbolToken::ColonColon => "::",
            SymbolToken::Comma => ",",
            SymbolToken::Dot => ".",
            SymbolToken::DotDot => "..",
            SymbolToken::DotDotDot => "...",
            SymbolToken::Arrow => "->",
            SymbolToken::Question => "?",
            SymbolToken::PlusEq => "+=",
            SymbolToken::MinusEq => "-=",
            SymbolToken::StarEq => "*=",
            SymbolToken::SlashEq => "/=",
            SymbolToken::FloorDivEq => "//=",
            SymbolToken::PercentEq => "%=",
            SymbolToken::CaretEq => "^=",
            SymbolToken::DotDotEq => "..=",
        }
    }

    /// True for `+=`, `-=`, `*=`, `/=`, `//=`, `%=`, `^=` and `..=`.
    pub fn is_compound_assign(self) -> bool {
        matches!(
            self,
            SymbolToken::PlusEq
                | SymbolToken::MinusEq
                | SymbolToken::StarEq
                | SymbolToken::SlashEq
                | SymbolToken::FloorDivEq
                | SymbolToken::PercentEq
                | SymbolToken::CaretEq
                | SymbolToken::DotDotEq
        )
    }
}

/// The kind of a token together with any decoded payload.
#[derive(Clone, Debug, PartialEq)]
pub enum TokenKind {
    /// An identifier (including Luau soft keywords).
    Name,
    /// A numeric literal. The raw lexeme is stored in [`Token::text`] and the
    /// parsed value here.
    Number(f64),
    /// A string literal with its decoded (binary-safe) contents.
    String(Vec<u8>),
    /// A Luau interpolated string; holds the raw text between the backticks.
    InterpolatedString(String),
    Keyword(Keyword),
    Symbol(SymbolToken),
    /// End of input marker, always the last token.
    Eof,
}

/// A single token with its source span and raw lexeme.
#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// The exact source text of this token.
    pub text: String,
}

impl Token {
    pub fn is_symbol(&self, symbol: SymbolToken) -> bool {
        self.kind == TokenKind::Symbol(symbol)
    }

    pub fn is_keyword(&self, keyword: Keyword) -> bool {
        self.kind == TokenKind::Keyword(keyword)
    }

    /// True when this token is an identifier with exactly the given spelling.
    pub fn is_name(&self, name: &str) -> bool {
        self.kind == TokenKind::Name && self.text == name
    }

    pub fn is_eof(&self) -> bool {
        self.kind == TokenKind::Eof
    }

    /// A short human readable description used in parser error messages.
    pub fn describe(&self) -> String {
        match &self.kind {
            TokenKind::Eof => "<eof>".to_string(),
            TokenKind::Name => format!("'{}'", self.text),
            TokenKind::Number(_) => format!("'{}'", self.text),
            TokenKind::String(_) => "string".to_string(),
            TokenKind::InterpolatedString(_) => "interpolated string".to_string(),
            TokenKind::Keyword(kw) => format!("'{}'", kw.as_str()),
            TokenKind::Symbol(sym) => format!("'{}'", sym.as_str()),
        }
    }
}
