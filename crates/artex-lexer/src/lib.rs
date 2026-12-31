//! Tokenizer for Lua 5.1 and Luau source code.
//!
//! ```no_run
//! use artex_diagnostics::Dialect;
//! let out = artex_lexer::lex("local x = 1", Dialect::Lua51);
//! assert!(out.diagnostics.is_empty());
//! ```

pub mod lexer;
pub mod token;

pub use lexer::{lex, LexOutput};
pub use token::{Keyword, SymbolToken, Token, TokenKind};

#[cfg(test)]
mod tests {
    use super::*;
    use artex_diagnostics::{Dialect, Severity};

    fn kinds(src: &str, dialect: Dialect) -> Vec<TokenKind> {
        let out = lex(src, dialect);
        assert!(
            out.diagnostics.is_empty(),
            "unexpected diagnostics for {src:?}: {:?}",
            out.diagnostics
        );
        out.tokens.into_iter().map(|t| t.kind).collect()
    }

    fn errors(src: &str, dialect: Dialect) -> Vec<String> {
        lex(src, dialect)
            .diagnostics
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.message)
            .collect()
    }

    #[test]
    fn tokenizes_keywords_names_and_symbols() {
        let tokens = kinds("local x_1 = 42 + -a.b[1]:call() ...", Dialect::Lua51);
        assert_eq!(tokens[0], TokenKind::Keyword(Keyword::Local));
        assert_eq!(tokens[1], TokenKind::Name);
        assert_eq!(tokens[2], TokenKind::Symbol(SymbolToken::Eq));
        assert_eq!(tokens[3], TokenKind::Number(42.0));
        assert_eq!(tokens[4], TokenKind::Symbol(SymbolToken::Plus));
        assert_eq!(tokens[5], TokenKind::Symbol(SymbolToken::Minus));
        assert_eq!(tokens[6], TokenKind::Name);
        assert_eq!(tokens[7], TokenKind::Symbol(SymbolToken::Dot));
        assert_eq!(tokens[8], TokenKind::Name);
        assert_eq!(tokens[9], TokenKind::Symbol(SymbolToken::LBracket));
        assert_eq!(tokens[10], TokenKind::Number(1.0));
        assert_eq!(tokens[11], TokenKind::Symbol(SymbolToken::RBracket));
        assert_eq!(tokens[12], TokenKind::Symbol(SymbolToken::Colon));
        assert_eq!(tokens[13], TokenKind::Name);
        assert_eq!(tokens[14], TokenKind::Symbol(SymbolToken::LParen));
        assert_eq!(tokens[15], TokenKind::Symbol(SymbolToken::RParen));
        assert_eq!(tokens[16], TokenKind::Symbol(SymbolToken::DotDotDot));
        assert_eq!(tokens[17], TokenKind::Eof);
    }

    #[test]
    fn tokenizes_all_multi_character_symbols() {
        let tokens = kinds(
            "== ~= <= >= .. ... :: -> // //= += -= *= /= %= ^= ..= << >> ? & | ~",
            Dialect::Luau,
        );
        let symbols: Vec<_> = tokens
            .iter()
            .filter_map(|k| match k {
                TokenKind::Symbol(s) => Some(*s),
                _ => None,
            })
            .collect();
        use SymbolToken::*;
        assert_eq!(
            symbols,
            vec![
                EqEq, NotEq, Le, Ge, DotDot, DotDotDot, ColonColon, Arrow, FloorDiv, FloorDivEq,
                PlusEq, MinusEq, StarEq, SlashEq, PercentEq, CaretEq, DotDotEq, Shl, Shr, Question,
                Amp, Pipe, Tilde
            ]
        );
    }

    #[test]
    fn numbers_decimal_hex_binary_underscore() {
        let tokens = kinds("0 12 3.5 .5 1e10 1.5e-3 0xFF 0X10", Dialect::Lua51);
        let numbers: Vec<f64> = tokens
            .iter()
            .filter_map(|k| match k {
                TokenKind::Number(v) => Some(*v),
                _ => None,
            })
            .collect();
        assert_eq!(
            numbers,
            vec![0.0, 12.0, 3.5, 0.5, 1e10, 1.5e-3, 255.0, 16.0]
        );

        let luau = kinds("0b1010 1_000_000 0xFF_FF", Dialect::Luau);
        let numbers: Vec<f64> = luau
            .iter()
            .filter_map(|k| match k {
                TokenKind::Number(v) => Some(*v),
                _ => None,
            })
            .collect();
        assert_eq!(numbers, vec![10.0, 1_000_000.0, 65535.0]);
    }

    #[test]
    fn malformed_numbers_are_reported() {
        assert!(errors("local x = 1..2", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("malformed number")));
        assert!(errors("local x = 123abc", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("malformed number")));
        assert!(errors("local x = 0x", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("malformed number")));
        assert!(errors("local x = 0b102", Dialect::Luau)
            .iter()
            .any(|m| m.contains("malformed number")));
        // In Lua 5.1 the binary literal is not valid either.
        assert!(!errors("local x = 0b10", Dialect::Lua51).is_empty());
    }

    #[test]
    fn strings_decode_escapes() {
        let out = lex(r#""a\nb\t\"\\\65\x41\u{41}\z   c""#, Dialect::Luau);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let value = match &out.tokens[0].kind {
            TokenKind::String(v) => v.clone(),
            other => panic!("expected string, got {other:?}"),
        };
        assert_eq!(value, b"a\nb\t\"\\AAAc");
    }

    #[test]
    fn lua51_rejects_luau_escapes() {
        let errs = errors(r#""\x41""#, Dialect::Lua51);
        assert!(errs.iter().any(|m| m.contains("Lua 5.1")));
        let errs = errors(r#""\z  a""#, Dialect::Lua51);
        assert!(errs.iter().any(|m| m.contains("Lua 5.1")));
        let errs = errors(r#""\u{41}""#, Dialect::Lua51);
        assert!(errs.iter().any(|m| m.contains("Lua 5.1")));
    }

    #[test]
    fn string_binary_safe() {
        let out = lex(r#""\255\0\1""#, Dialect::Lua51);
        assert!(out.diagnostics.is_empty());
        match &out.tokens[0].kind {
            TokenKind::String(v) => assert_eq!(v, &vec![255u8, 0, 1]),
            other => panic!("expected string, got {other:?}"),
        }
    }

    #[test]
    fn long_strings_and_comments() {
        let src = "-- simple comment\n--[==[ long\ncomment ]==]\nlocal s = [[hello\nworld]]\nlocal t = [=[a]]b]=]";
        let out = lex(src, Dialect::Lua51);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let string_values: Vec<Vec<u8>> = out
            .tokens
            .iter()
            .filter_map(|t| match &t.kind {
                TokenKind::String(v) => Some(v.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            string_values,
            vec![b"hello\nworld".to_vec(), b"a]]b".to_vec()]
        );
    }

    #[test]
    fn comments_do_not_hide_code_or_leak() {
        let tokens = kinds(
            "local a --[[ x = 'y' ]] = 1 -- trailing \" \" \n return a",
            Dialect::Lua51,
        );
        assert_eq!(tokens[0], TokenKind::Keyword(Keyword::Local));
        assert_eq!(tokens[1], TokenKind::Name);
        assert_eq!(tokens[2], TokenKind::Symbol(SymbolToken::Eq));
        assert_eq!(tokens[3], TokenKind::Number(1.0));
        assert_eq!(tokens[4], TokenKind::Keyword(Keyword::Return));
        assert_eq!(tokens[5], TokenKind::Name);
    }

    #[test]
    fn strings_do_not_leak_code() {
        let tokens = kinds(r#"local s = "-- not a comment" return"#, Dialect::Lua51);
        assert_eq!(tokens[0], TokenKind::Keyword(Keyword::Local));
        assert_eq!(tokens[1], TokenKind::Name);
        assert_eq!(tokens[2], TokenKind::Symbol(SymbolToken::Eq));
        assert_eq!(tokens[3], TokenKind::String(b"-- not a comment".to_vec()));
        assert_eq!(tokens[4], TokenKind::Keyword(Keyword::Return));
    }

    #[test]
    fn unterminated_strings_and_comments() {
        assert!(errors("\"abc", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("unfinished string")));
        assert!(errors("\"abc\ndef\"", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("unfinished string")));
        assert!(errors("--[[ never closed", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("unfinished long comment")));
        assert!(errors("[[ never closed", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("unfinished long string")));
    }

    #[test]
    fn invalid_escapes_and_chars() {
        assert!(errors(r#""\q""#, Dialect::Lua51)
            .iter()
            .any(|m| m.contains("invalid escape")));
        assert!(errors(r#""\300""#, Dialect::Lua51)
            .iter()
            .any(|m| m.contains("too large")));
        assert!(errors(r#""\x4""#, Dialect::Luau)
            .iter()
            .any(|m| m.contains("hexadecimal")));
        let errs = errors("local x = 1 ! 2", Dialect::Lua51);
        assert!(errs.iter().any(|m| m.contains("unexpected character '!'")));
    }

    #[test]
    fn shebang_line_is_ignored() {
        let tokens = kinds("#!/usr/bin/env lua\nreturn 1", Dialect::Lua51);
        assert_eq!(tokens[0], TokenKind::Keyword(Keyword::Return));
        assert_eq!(tokens[1], TokenKind::Number(1.0));
    }

    #[test]
    fn interpolated_strings() {
        let out = lex("local s = `hello {name}!`", Dialect::Luau);
        assert!(out.diagnostics.is_empty());
        let interp = out
            .tokens
            .iter()
            .find_map(|t| match &t.kind {
                TokenKind::InterpolatedString(inner) => Some(inner.clone()),
                _ => None,
            })
            .expect("interpolated token");
        assert_eq!(interp, "hello {name}!");
    }

    #[test]
    fn spans_are_correct() {
        let out = lex("local abc = 1", Dialect::Lua51);
        assert_eq!(out.tokens[1].text, "abc");
        let span = out.tokens[1].span;
        assert_eq!(
            &"local abc = 1"[span.start_usize()..span.end_usize()],
            "abc"
        );
    }
}
