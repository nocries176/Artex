//! Automatic dialect detection.
//!
//! Detection is deliberately conservative:
//!
//! 1. A fast token scan looks for Luau-only constructs (compound assignment,
//!    floor division, type annotations, `::`, `->`, `?`, interpolated strings,
//!    `continue`, type aliases). Any hit means Luau.
//! 2. Otherwise the source is parsed as Lua 5.1. If it parses cleanly the file
//!    is Lua 5.1.
//! 3. If Lua 5.1 parsing reports errors the source is also tried as Luau, and
//!    Luau wins when it produces strictly fewer errors (this catches Luau
//!    if-expressions and similar constructs that the token scan cannot see
//!    without parsing).

use artex_diagnostics::{is_clean, Dialect};
use artex_lexer::{lex, Keyword, SymbolToken, TokenKind};

/// Guess the dialect of `src`. Defaults to Lua 5.1 when no Luau feature is
/// detected, matching the historically broader Lua ecosystem.
pub fn detect_dialect(src: &str) -> Dialect {
    if has_luau_markers(src) {
        return Dialect::Luau;
    }
    let lua51 = super::parser::parse(src, Dialect::Lua51);
    if is_clean(&lua51.diagnostics) {
        return Dialect::Lua51;
    }
    let luau = super::parser::parse(src, Dialect::Luau);
    let lua51_errors = error_count(&lua51.diagnostics);
    let luau_errors = error_count(&luau.diagnostics);
    if luau_errors < lua51_errors {
        Dialect::Luau
    } else {
        Dialect::Lua51
    }
}

fn error_count(diagnostics: &[artex_diagnostics::Diagnostic]) -> usize {
    diagnostics.iter().filter(|d| d.is_error()).count()
}

/// Token-level scan for constructs that only exist in Luau.
pub fn has_luau_markers(src: &str) -> bool {
    let lexed = lex(src, Dialect::Luau);
    let tokens = &lexed.tokens;
    for (index, token) in tokens.iter().enumerate() {
        match &token.kind {
            TokenKind::InterpolatedString(_) => return true,
            TokenKind::Symbol(symbol) => {
                let luau_symbol = symbol.is_compound_assign()
                    || matches!(
                        symbol,
                        SymbolToken::FloorDiv
                            | SymbolToken::ColonColon
                            | SymbolToken::Arrow
                            | SymbolToken::Question
                    );
                if luau_symbol {
                    return true;
                }
            }
            TokenKind::Name => {
                let next = tokens.get(index + 1);
                let next2 = tokens.get(index + 2);
                // `continue` used as a statement.
                if token.text == "continue" {
                    if let Some(next) = next {
                        let ends_statement = matches!(
                            &next.kind,
                            TokenKind::Eof
                                | TokenKind::Name
                                | TokenKind::Keyword(
                                    Keyword::End
                                        | Keyword::Else
                                        | Keyword::Elseif
                                        | Keyword::Until
                                        | Keyword::Local
                                        | Keyword::Return
                                        | Keyword::Break
                                        | Keyword::If
                                        | Keyword::For
                                        | Keyword::While
                                        | Keyword::Repeat
                                        | Keyword::Do
                                )
                        );
                        if ends_statement {
                            return true;
                        }
                    }
                }
                // `type Foo = ...` / `type Foo<...> = ...`
                if token.text == "type" {
                    if let (Some(next), Some(next2)) = (next, next2) {
                        if next.kind == TokenKind::Name
                            && (next2.is_symbol(SymbolToken::Eq)
                                || next2.is_symbol(SymbolToken::Lt))
                        {
                            return true;
                        }
                    }
                }
                // `export type Foo ...`
                if token.text == "export"
                    && next.map(|t| t.is_name("type")).unwrap_or(false)
                    && next2.map(|t| t.kind == TokenKind::Name).unwrap_or(false)
                {
                    return true;
                }
                // Type annotation: `name: Type` where the token after the type
                // name cannot continue a method call (`obj:method(...)`).
                if let (Some(next), Some(next2), Some(next3)) = (next, next2, tokens.get(index + 3))
                {
                    if next.is_symbol(SymbolToken::Colon) && next2.kind == TokenKind::Name {
                        let continues_method_call = matches!(
                            &next3.kind,
                            TokenKind::Symbol(
                                SymbolToken::LParen
                                    | SymbolToken::LBrace
                                    | SymbolToken::Dot
                                    | SymbolToken::Colon
                                    | SymbolToken::Lt
                            ) | TokenKind::String(_)
                                | TokenKind::InterpolatedString(_)
                        );
                        if !continues_method_call {
                            return true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    false
}
