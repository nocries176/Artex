//! Recursive-descent parser with Pratt expression parsing for Lua 5.1 and Luau.
//!
//! Design notes:
//!
//! * Statements are parsed by a straightforward recursive-descent routine.
//! * Expressions use precedence climbing with the exact precedence table of
//!   reference Lua (`^` and `..` are right associative, unary operators sit
//!   between `..` and `^`).
//! * Luau-only syntax (type annotations, type assertions, compound
//!   assignment, if-expressions, interpolated strings, `continue`, type
//!   aliases, generic parameters) is recognized contextually and rejected
//!   with a clear message when the dialect is Lua 5.1.
//! * `continue`, `type` and `export` stay ordinary identifiers at the lexer
//!   level and are only treated as keywords in the positions where Luau
//!   treats them as such, so `local type = 1` and `continue = 2` keep working.
//! * Errors are recorded with source spans; the parser synchronizes at
//!   statement boundaries so several errors can be reported in one pass.

use artex_ast::*;
use artex_diagnostics::{Diagnostic, Dialect, Span};
use artex_lexer::{lex, Keyword, SymbolToken, Token, TokenKind};

/// Maximum recursion depth for nested expressions, types and statements.
/// Guards the compiler against stack exhaustion on adversarial input.
const MAX_NESTING: usize = 100;

/// Opaque parse error; the diagnostic has already been recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError;

type PResult<T> = Result<T, ParseError>;

/// Output of a parse run.
#[derive(Clone, Debug)]
pub struct ParseOutput {
    pub chunk: Chunk,
    pub diagnostics: Vec<Diagnostic>,
}

/// A single operator token together with its precedence information.
const UNARY_PRECEDENCE: u8 = 12;

/// Parse `src` using `dialect` as both tokenization and syntax target.
pub fn parse(src: &str, dialect: Dialect) -> ParseOutput {
    let lexed = lex(src, dialect);
    let mut output = parse_tokens(lexed.tokens, dialect);
    // Lexical diagnostics come first: they occur earlier in the pipeline.
    let mut diagnostics = lexed.diagnostics;
    diagnostics.append(&mut output.diagnostics);
    ParseOutput {
        chunk: output.chunk,
        diagnostics,
    }
}

/// Parse a pre-tokenized token stream. The stream must end with an `Eof` token.
pub fn parse_tokens(tokens: Vec<Token>, dialect: Dialect) -> ParseOutput {
    let mut parser = Parser::new(tokens, dialect);
    let chunk = parser.parse_chunk();
    ParseOutput {
        chunk,
        diagnostics: parser.diagnostics,
    }
}

/// The parser state.
pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    dialect: Dialect,
    diagnostics: Vec<Diagnostic>,
    depth: usize,
    last_end: usize,
}

impl Parser {
    /// Create a parser over `tokens` (which must end in `Eof`).
    pub fn new(tokens: Vec<Token>, dialect: Dialect) -> Parser {
        debug_assert!(tokens.last().map(|t| t.is_eof()).unwrap_or(false));
        let last_end = tokens.last().map(|t| t.span.end_usize()).unwrap_or(0);
        Parser {
            tokens,
            pos: 0,
            dialect,
            diagnostics: Vec::new(),
            depth: 0,
            last_end,
        }
    }

    // ------------------------------------------------------------------
    // Token helpers
    // ------------------------------------------------------------------

    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_n(&self, n: usize) -> &Token {
        let idx = (self.pos + n).min(self.tokens.len() - 1);
        &self.tokens[idx]
    }

    fn bump(&mut self) -> Token {
        let idx = self.pos.min(self.tokens.len() - 1);
        let token = self.tokens[idx].clone();
        if idx + 1 < self.tokens.len() {
            self.pos = idx + 1;
        }
        if !token.is_eof() {
            self.last_end = token.span.end_usize();
        }
        token
    }

    fn check_symbol(&self, symbol: SymbolToken) -> bool {
        self.peek().is_symbol(symbol)
    }

    fn check_keyword(&self, keyword: Keyword) -> bool {
        self.peek().is_keyword(keyword)
    }

    fn eat_symbol(&mut self, symbol: SymbolToken) -> bool {
        if self.check_symbol(symbol) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_keyword(&mut self, keyword: Keyword) -> bool {
        if self.check_keyword(keyword) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_symbol(&mut self, symbol: SymbolToken) -> PResult<Span> {
        if self.check_symbol(symbol) {
            Ok(self.bump().span)
        } else {
            Err(self.expected(symbol.as_str()))
        }
    }

    fn expect_keyword(&mut self, keyword: Keyword) -> PResult<Span> {
        if self.check_keyword(keyword) {
            Ok(self.bump().span)
        } else {
            Err(self.expected(keyword.as_str()))
        }
    }

    fn expect_name(&mut self, what: &str) -> PResult<Token> {
        if self.peek().kind == TokenKind::Name {
            Ok(self.bump())
        } else {
            let tok = self.peek().clone();
            Err(self.error_at(
                format!("{} expected near {}", what, tok.describe()),
                tok.span,
            ))
        }
    }

    // ------------------------------------------------------------------
    // Diagnostics helpers
    // ------------------------------------------------------------------

    fn error_at(&mut self, message: impl Into<String>, span: Span) -> ParseError {
        self.diagnostics.push(Diagnostic::error(message, span));
        ParseError
    }

    fn error_at_current(&mut self, message: impl Into<String>) -> ParseError {
        let span = self.peek().span;
        self.error_at(message, span)
    }

    fn expected(&mut self, what: &str) -> ParseError {
        let tok = self.peek().clone();
        self.error_at(
            format!("'{}' expected near {}", what, tok.describe()),
            tok.span,
        )
    }

    fn unsupported_operator(&mut self, op: &str, tok: &Token) -> ParseError {
        let dialect = self.dialect.display_name();
        self.error_at(
            format!("operator '{}' is not supported in {}", op, dialect),
            tok.span,
        )
    }

    fn enter_nesting(&mut self) -> PResult<()> {
        if self.depth >= MAX_NESTING {
            let span = self.peek().span;
            return Err(self.error_at(
                format!("nesting is too deep (maximum {} levels)", MAX_NESTING),
                span,
            ));
        }
        self.depth += 1;
        Ok(())
    }

    fn leave_nesting(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // ------------------------------------------------------------------
    // Blocks and statements
    // ------------------------------------------------------------------

    fn at_block_end(&self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::Eof
                | TokenKind::Keyword(Keyword::End)
                | TokenKind::Keyword(Keyword::Else)
                | TokenKind::Keyword(Keyword::Elseif)
                | TokenKind::Keyword(Keyword::Until)
        )
    }

    fn is_statement_boundary(&self) -> bool {
        matches!(
            &self.peek().kind,
            TokenKind::Eof
                | TokenKind::Symbol(SymbolToken::Semi)
                | TokenKind::Keyword(
                    Keyword::End
                        | Keyword::Else
                        | Keyword::Elseif
                        | Keyword::Until
                        | Keyword::Local
                        | Keyword::Function
                        | Keyword::If
                        | Keyword::For
                        | Keyword::While
                        | Keyword::Repeat
                        | Keyword::Do
                        | Keyword::Return
                        | Keyword::Break,
                )
        )
    }

    fn synchronize_statement(&mut self) {
        // Guarantee progress even when the error occurred at a boundary token.
        if !self.peek().is_eof() {
            self.bump();
        }
        while !self.peek().is_eof() && !self.is_statement_boundary() {
            self.bump();
        }
    }

    fn synchronize_until_block_end(&mut self) {
        while !self.peek().is_eof() && !self.at_block_end() {
            self.bump();
        }
    }

    fn parse_chunk(&mut self) -> Chunk {
        let block = self.parse_block();
        // Any leftover token here means an enclosing construct was never
        // closed (e.g. a stray `end` or a missing statement terminator).
        if !self.peek().is_eof() {
            let tok = self.peek().clone();
            let _ = self.error_at(
                format!("unexpected {} at top level", tok.describe()),
                tok.span,
            );
        }
        let end = self.tokens.last().map(|t| t.span.end_usize()).unwrap_or(0);
        Chunk {
            block,
            span: Span::new(0, end),
        }
    }

    fn parse_block(&mut self) -> Block {
        let start = self.peek().span.start_usize();
        let mut stmts: Vec<Stmt> = Vec::new();
        loop {
            while self.check_symbol(SymbolToken::Semi) {
                self.bump();
            }
            if self.at_block_end() {
                break;
            }
            match self.parse_statement() {
                Ok(stmt) => {
                    let kind = stmt.kind.clone();
                    stmts.push(stmt);
                    // `return` must be the last statement of a block in both
                    // dialects; `break` has the same rule in Lua 5.1. Luau is
                    // permissive about statements after `break`/`continue`.
                    let must_be_last = match &kind {
                        StmtKind::Return { .. } => true,
                        StmtKind::Break => self.dialect == Dialect::Lua51,
                        _ => false,
                    };
                    if must_be_last {
                        while self.check_symbol(SymbolToken::Semi) {
                            self.bump();
                        }
                        if !self.at_block_end() {
                            let tok = self.peek().clone();
                            let what = if matches!(kind, StmtKind::Return { .. }) {
                                "return"
                            } else {
                                "break"
                            };
                            let _ = self.error_at(
                                format!(
                                    "unexpected {} after '{}'; it must be the last statement in a block",
                                    tok.describe(),
                                    what
                                ),
                                tok.span,
                            );
                            self.synchronize_until_block_end();
                        }
                    }
                }
                Err(_) => self.synchronize_statement(),
            }
        }
        let end = self.last_end.max(start);
        Block {
            stmts,
            span: Span::new(start, end),
        }
    }

    fn parse_statement(&mut self) -> PResult<Stmt> {
        self.enter_nesting()?;
        let result = self.parse_statement_inner();
        self.leave_nesting();
        result
    }

    fn parse_statement_inner(&mut self) -> PResult<Stmt> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Keyword(Keyword::Local) => self.parse_local_statement(),
            TokenKind::Keyword(Keyword::Function) => {
                let start = self.bump().span;
                self.parse_function_decl(start)
            }
            TokenKind::Keyword(Keyword::If) => self.parse_if_statement(),
            TokenKind::Keyword(Keyword::While) => self.parse_while_statement(),
            TokenKind::Keyword(Keyword::Do) => {
                let start = self.bump().span;
                let block = self.parse_block();
                let end = self.expect_keyword(Keyword::End)?;
                Ok(Stmt {
                    kind: StmtKind::Do(block),
                    span: start.merge(end),
                })
            }
            TokenKind::Keyword(Keyword::For) => self.parse_for_statement(),
            TokenKind::Keyword(Keyword::Repeat) => self.parse_repeat_statement(),
            TokenKind::Keyword(Keyword::Return) => self.parse_return_statement(),
            TokenKind::Keyword(Keyword::Break) => {
                let span = self.bump().span;
                Ok(Stmt {
                    kind: StmtKind::Break,
                    span,
                })
            }
            TokenKind::Name => self.parse_name_led_statement(),
            TokenKind::Symbol(SymbolToken::LParen) => self.parse_call_statement(),
            _ => Err(self.error_at_current(format!(
                "unexpected {}; expected a statement",
                tok.describe()
            ))),
        }
    }

    fn parse_local_statement(&mut self) -> PResult<Stmt> {
        let start = self.bump().span; // `local`
        if self.eat_keyword(Keyword::Function) {
            let name_tok = self.expect_name("function name")?;
            let name = LocalName {
                name: name_tok.text.clone(),
                span: name_tok.span,
                type_annotation: None,
            };
            let body = self.parse_function_body(name_tok.span)?;
            let span = start.merge(body.span);
            return Ok(Stmt {
                kind: StmtKind::LocalFunction { name, body },
                span,
            });
        }
        let names = self.parse_local_name_list()?;
        let values = if self.eat_symbol(SymbolToken::Eq) {
            self.parse_expr_list()?
        } else {
            Vec::new()
        };
        let end = self.last_end;
        Ok(Stmt {
            kind: StmtKind::Local { names, values },
            span: Span::new(start.start_usize(), end),
        })
    }

    fn parse_local_name_list(&mut self) -> PResult<Vec<LocalName>> {
        let mut names = Vec::new();
        loop {
            let name_tok = self.expect_name("variable name")?;
            let type_annotation = self.parse_optional_type_annotation()?;
            names.push(LocalName {
                name: name_tok.text,
                span: name_tok.span,
                type_annotation,
            });
            if !self.eat_symbol(SymbolToken::Comma) {
                break;
            }
        }
        Ok(names)
    }

    fn parse_optional_type_annotation(&mut self) -> PResult<Option<TypeExpr>> {
        if !self.check_symbol(SymbolToken::Colon) {
            return Ok(None);
        }
        if self.dialect != Dialect::Luau {
            return Err(self.error_at_current("type annotations are only supported in Luau"));
        }
        self.bump();
        Ok(Some(self.parse_type()?))
    }

    fn parse_while_statement(&mut self) -> PResult<Stmt> {
        let start = self.bump().span; // `while`
        let cond = self.parse_expr()?;
        self.expect_keyword(Keyword::Do)?;
        let body = self.parse_block();
        let end = self.expect_keyword(Keyword::End)?;
        Ok(Stmt {
            kind: StmtKind::While { cond, body },
            span: start.merge(end),
        })
    }

    fn parse_repeat_statement(&mut self) -> PResult<Stmt> {
        let start = self.bump().span; // `repeat`
        let body = self.parse_block();
        self.expect_keyword(Keyword::Until)?;
        let cond = self.parse_expr()?;
        let span = start.merge(cond.span);
        Ok(Stmt {
            kind: StmtKind::Repeat { body, cond },
            span,
        })
    }

    fn parse_if_statement(&mut self) -> PResult<Stmt> {
        let start = self.bump().span; // `if`
        let cond = self.parse_expr()?;
        self.expect_keyword(Keyword::Then)?;
        let block = self.parse_block();
        let mut branches = vec![(cond, block)];
        let mut else_branch = None;
        loop {
            if self.eat_keyword(Keyword::Elseif) {
                let cond = self.parse_expr()?;
                self.expect_keyword(Keyword::Then)?;
                let block = self.parse_block();
                branches.push((cond, block));
            } else if self.eat_keyword(Keyword::Else) {
                else_branch = Some(self.parse_block());
                break;
            } else {
                break;
            }
        }
        let end = self.expect_keyword(Keyword::End)?;
        Ok(Stmt {
            kind: StmtKind::If {
                branches,
                else_branch,
            },
            span: start.merge(end),
        })
    }

    fn parse_for_statement(&mut self) -> PResult<Stmt> {
        let start = self.bump().span; // `for`
        let first_tok = self.expect_name("loop variable")?;
        let first_ty = self.parse_optional_type_annotation()?;
        let first = LocalName {
            name: first_tok.text,
            span: first_tok.span,
            type_annotation: first_ty,
        };
        if self.eat_symbol(SymbolToken::Eq) {
            let start_expr = self.parse_expr()?;
            self.expect_symbol(SymbolToken::Comma)?;
            let end_expr = self.parse_expr()?;
            let step = if self.eat_symbol(SymbolToken::Comma) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect_keyword(Keyword::Do)?;
            let body = self.parse_block();
            let end = self.expect_keyword(Keyword::End)?;
            Ok(Stmt {
                kind: StmtKind::NumericFor {
                    var: first,
                    start: start_expr,
                    end: end_expr,
                    step,
                    body,
                },
                span: start.merge(end),
            })
        } else {
            let mut vars = vec![first];
            while self.eat_symbol(SymbolToken::Comma) {
                let tok = self.expect_name("loop variable")?;
                let ty = self.parse_optional_type_annotation()?;
                vars.push(LocalName {
                    name: tok.text,
                    span: tok.span,
                    type_annotation: ty,
                });
            }
            self.expect_keyword(Keyword::In)?;
            let iter = self.parse_expr_list()?;
            self.expect_keyword(Keyword::Do)?;
            let body = self.parse_block();
            let end = self.expect_keyword(Keyword::End)?;
            Ok(Stmt {
                kind: StmtKind::GenericFor { vars, iter, body },
                span: start.merge(end),
            })
        }
    }

    fn parse_return_statement(&mut self) -> PResult<Stmt> {
        let start = self.bump().span; // `return`
        let values = if self.starts_expression() {
            self.parse_expr_list()?
        } else {
            Vec::new()
        };
        let end = values.last().map(|e| e.span).unwrap_or(start);
        let end = Span::new(end.start_usize(), end.end_usize().max(self.last_end));
        Ok(Stmt {
            kind: StmtKind::Return { values },
            span: start.merge(end),
        })
    }

    fn starts_expression(&self) -> bool {
        match &self.peek().kind {
            TokenKind::Name
            | TokenKind::Number(_)
            | TokenKind::String(_)
            | TokenKind::InterpolatedString(_) => true,
            TokenKind::Keyword(
                Keyword::Nil | Keyword::True | Keyword::False | Keyword::Function | Keyword::Not,
            ) => true,
            TokenKind::Keyword(Keyword::If) => self.dialect == Dialect::Luau,
            TokenKind::Symbol(
                SymbolToken::DotDotDot
                | SymbolToken::LParen
                | SymbolToken::LBrace
                | SymbolToken::Minus
                | SymbolToken::Hash,
            ) => true,
            _ => false,
        }
    }

    fn parse_function_decl(&mut self, start: Span) -> PResult<Stmt> {
        let base_tok = self.expect_name("function name")?;
        let mut fields = Vec::new();
        while self.eat_symbol(SymbolToken::Dot) {
            let field = self.expect_name("field name")?;
            fields.push((field.text, field.span));
        }
        let mut method = None;
        if self.eat_symbol(SymbolToken::Colon) {
            let name = self.expect_name("method name")?;
            method = Some((name.text, name.span));
        }
        let name = FunctionName {
            base: base_tok.text,
            base_span: base_tok.span,
            fields,
            method,
        };
        let body = self.parse_function_body(start)?;
        let span = start.merge(body.span);
        Ok(Stmt {
            kind: StmtKind::FunctionDecl { name, body },
            span,
        })
    }

    /// Parse a function body starting at the optional generics / `(` and
    /// ending at the closing `end`.
    fn parse_function_body(&mut self, start: Span) -> PResult<FunctionBody> {
        let mut generics = Vec::new();
        if self.dialect == Dialect::Luau && self.check_symbol(SymbolToken::Lt) {
            generics = self.parse_generic_params()?;
        }
        self.expect_symbol(SymbolToken::LParen)?;
        let mut params = Vec::new();
        let mut is_vararg = false;
        let mut vararg_span = None;
        let mut vararg_type = None;
        if !self.check_symbol(SymbolToken::RParen) {
            loop {
                if self.check_symbol(SymbolToken::DotDotDot) {
                    let span = self.bump().span;
                    is_vararg = true;
                    vararg_span = Some(span);
                    if self.dialect == Dialect::Luau && self.check_symbol(SymbolToken::Colon) {
                        self.bump();
                        vararg_type = Some(self.parse_type()?);
                    }
                    if self.check_symbol(SymbolToken::Comma) {
                        let comma = self.bump().span;
                        let _ = self.error_at("vararg '...' must be the last parameter", comma);
                        // Skip remaining parameters up to ')'.
                        let mut depth = 1usize;
                        while !self.peek().is_eof() && depth > 0 {
                            match &self.peek().kind {
                                TokenKind::Symbol(SymbolToken::LParen) => {
                                    depth += 1;
                                    self.bump();
                                }
                                TokenKind::Symbol(SymbolToken::RParen) => {
                                    depth -= 1;
                                    if depth > 0 {
                                        self.bump();
                                    }
                                }
                                _ => {
                                    self.bump();
                                }
                            }
                        }
                    }
                    break;
                }
                let name_tok = self.expect_name("parameter name")?;
                let type_annotation = self.parse_optional_type_annotation()?;
                params.push(LocalName {
                    name: name_tok.text,
                    span: name_tok.span,
                    type_annotation,
                });
                if !self.eat_symbol(SymbolToken::Comma) {
                    break;
                }
            }
        }
        self.expect_symbol(SymbolToken::RParen)?;
        let mut return_type = None;
        if self.check_symbol(SymbolToken::Colon) {
            if self.dialect != Dialect::Luau {
                return Err(
                    self.error_at_current("return type annotations are only supported in Luau")
                );
            }
            self.bump();
            return_type = Some(self.parse_type()?);
        }
        let body = self.parse_block();
        let end = self.expect_keyword(Keyword::End)?;
        let span = start.merge(end);
        Ok(FunctionBody {
            generics,
            params,
            is_vararg,
            vararg_span,
            vararg_type,
            return_type,
            body,
            span,
        })
    }

    fn parse_name_led_statement(&mut self) -> PResult<Stmt> {
        if self.dialect == Dialect::Luau {
            // Contextual `continue` statement.
            if self.peek().is_name("continue") && self.is_continue_statement() {
                let span = self.bump().span;
                return Ok(Stmt {
                    kind: StmtKind::Continue,
                    span,
                });
            }
            // Contextual `type X = ...` alias.
            if self.peek().is_name("type") && self.is_type_alias_start() {
                let start = self.peek().span;
                return self.parse_type_alias(false, start);
            }
            // Contextual `export type X = ...` alias.
            if self.peek().is_name("export")
                && self.peek_n(1).is_name("type")
                && self.is_type_alias_start_at(1)
            {
                let start = self.bump().span; // `export`
                return self.parse_type_alias(true, start);
            }
        }

        let first = self.parse_suffixed_expr()?;

        if self.check_symbol(SymbolToken::Comma) || self.check_symbol(SymbolToken::Eq) {
            // Assignment statement.
            let mut targets = vec![first];
            while self.eat_symbol(SymbolToken::Comma) {
                targets.push(self.parse_suffixed_expr()?);
            }
            for target in &targets {
                if !target.is_assignable() {
                    return Err(self.error_at(
                        "cannot assign to this expression; expected a variable, field or index",
                        target.span,
                    ));
                }
            }
            self.expect_symbol(SymbolToken::Eq)?;
            let values = self.parse_expr_list()?;
            let end = self.last_end;
            let start = targets[0].span;
            return Ok(Stmt {
                kind: StmtKind::Assign {
                    targets,
                    values,
                    op: None,
                },
                span: Span::new(start.start_usize(), end),
            });
        }

        // Compound assignment (Luau).
        if let TokenKind::Symbol(symbol) = self.peek().kind {
            if symbol.is_compound_assign() {
                if self.dialect != Dialect::Luau {
                    let tok = self.peek().clone();
                    return Err(self.error_at(
                        format!(
                            "compound assignment '{}' is only supported in Luau",
                            symbol.as_str()
                        ),
                        tok.span,
                    ));
                }
                let op_tok = self.bump();
                let op = compound_op_from_symbol(symbol).expect("checked compound operator");
                if !first.is_assignable() {
                    return Err(self.error_at(
                        "cannot assign to this expression; expected a variable, field or index",
                        first.span,
                    ));
                }
                let value = self.parse_expr()?;
                if self.check_symbol(SymbolToken::Comma) {
                    return Err(self.error_at_current(
                        "compound assignment cannot be used in a multiple assignment",
                    ));
                }
                let span = first.span.merge(op_tok.span).merge(value.span);
                return Ok(Stmt {
                    kind: StmtKind::Assign {
                        targets: vec![first],
                        values: vec![value],
                        op: Some(op),
                    },
                    span,
                });
            }
        }

        if first.is_call() {
            let span = first.span;
            return Ok(Stmt {
                kind: StmtKind::Call(first),
                span,
            });
        }

        Err(self.error_at(
            "unexpected expression: only function calls and assignments may be used as statements",
            first.span,
        ))
    }

    fn parse_call_statement(&mut self) -> PResult<Stmt> {
        let expr = self.parse_suffixed_expr()?;
        if expr.is_call() {
            let span = expr.span;
            Ok(Stmt {
                kind: StmtKind::Call(expr),
                span,
            })
        } else {
            Err(self.error_at(
                "unexpected expression: only function calls and assignments may be used as statements",
                expr.span,
            ))
        }
    }

    fn is_continue_statement(&self) -> bool {
        // `continue` is a statement unless the next token continues it as an
        // expression, assignment or call: `continue = 1`, `continue()`,
        // `continue.x = 1`, `continue[1] = 2`, `continue{...}`, `continue "s"`,
        // `continue:method()`.
        let next = self.peek_n(1);
        !matches!(
            &next.kind,
            TokenKind::Symbol(
                SymbolToken::Dot
                    | SymbolToken::LBracket
                    | SymbolToken::LParen
                    | SymbolToken::LBrace
                    | SymbolToken::Eq
                    | SymbolToken::Colon
                    | SymbolToken::ColonColon
                    | SymbolToken::Comma
            ) | TokenKind::String(_)
                | TokenKind::InterpolatedString(_)
        ) && !matches!(&next.kind, TokenKind::Symbol(s) if s.is_compound_assign())
    }

    fn is_type_alias_start(&self) -> bool {
        self.is_type_alias_start_at(0)
    }

    /// Checks whether the token at `offset` is `type X (=|<)` where the
    /// following tokens describe a type alias.
    fn is_type_alias_start_at(&self, offset: usize) -> bool {
        let at = |n: usize| self.peek_n(offset + n);
        at(0).is_name("type")
            && at(1).kind == TokenKind::Name
            && (at(2).is_symbol(SymbolToken::Eq) || at(2).is_symbol(SymbolToken::Lt))
    }

    fn parse_type_alias(&mut self, export: bool, start: Span) -> PResult<Stmt> {
        let kw = self.bump(); // `type`
        if !kw.is_name("type") {
            return Err(self.error_at("internal parser error: expected 'type'", kw.span));
        }
        let name_tok = self.expect_name("type name")?;
        let generics = if self.check_symbol(SymbolToken::Lt) {
            self.parse_generic_params()?
        } else {
            Vec::new()
        };
        self.expect_symbol(SymbolToken::Eq)?;
        let value = self.parse_type()?;
        let span = start.merge(value.span);
        Ok(Stmt {
            kind: StmtKind::TypeAlias {
                export,
                name: name_tok.text,
                name_span: name_tok.span,
                generics,
                value,
            },
            span,
        })
    }

    fn parse_generic_params(&mut self) -> PResult<Vec<GenericParam>> {
        self.expect_symbol(SymbolToken::Lt)?;
        let mut params = Vec::new();
        loop {
            let name = self.expect_name("generic type parameter")?;
            let is_pack = self.eat_symbol(SymbolToken::DotDotDot);
            params.push(GenericParam {
                name: name.text,
                span: name.span,
                is_pack,
            });
            if !self.eat_symbol(SymbolToken::Comma) {
                break;
            }
            if self.check_type_list_end() {
                break;
            }
        }
        self.expect_type_gt()?;
        Ok(params)
    }

    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    fn parse_expr_list(&mut self) -> PResult<Vec<Expr>> {
        let mut list = vec![self.parse_expr()?];
        while self.eat_symbol(SymbolToken::Comma) {
            list.push(self.parse_expr()?);
        }
        Ok(list)
    }

    fn parse_expr(&mut self) -> PResult<Expr> {
        self.enter_nesting()?;
        let result = self.parse_expr_inner();
        self.leave_nesting();
        result
    }

    fn parse_expr_inner(&mut self) -> PResult<Expr> {
        self.parse_sub_expr(0)
    }

    /// Luau if-expression: `if cond then then_expr else else_expr`.
    ///
    /// The condition and both branches are full expressions; `then` and
    /// `else` are keywords and therefore terminate the preceding expression.
    /// This is the syntax accepted by the real Luau compiler (the previous
    /// postfix form `then_expr if cond else else_expr` is not valid Luau).
    fn parse_if_expression(&mut self) -> PResult<Expr> {
        let start = self.bump().span; // `if`
        let cond = self.parse_expr()?;
        self.expect_keyword(Keyword::Then)?;
        let then_expr = self.parse_expr()?;
        self.expect_keyword(Keyword::Else)?;
        let else_expr = self.parse_expr()?;
        let span = start.merge(else_expr.span);
        Ok(Expr {
            kind: ExprKind::IfExpr {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            },
            span,
        })
    }

    /// Precedence-climbing loop for binary operators.
    fn parse_sub_expr(&mut self, min_prec: u8) -> PResult<Expr> {
        let mut lhs = self.parse_unary()?;
        while let Some((op, left_prec, right_prec)) = self.binary_op_info()? {
            if left_prec < min_prec {
                break;
            }
            self.bump();
            let rhs = self.parse_sub_expr(right_prec)?;
            let span = lhs.span.merge(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(lhs),
                    right: Box::new(rhs),
                },
                span,
            };
        }
        Ok(lhs)
    }

    /// Returns `(operator, left_prec, right_prec)` for the current token when
    /// it is a binary operator. Returns an error for operators that are not
    /// available in the active dialect.
    fn binary_op_info(&mut self) -> PResult<Option<(BinOp, u8, u8)>> {
        use SymbolToken::*;
        let tok = self.peek().clone();
        let info = match &tok.kind {
            // Left-associative operators use `right_prec = left_prec + 1` so
            // an equal-precedence operator ends the right-hand expression and
            // stays available for the outer loop (a - b - c == (a - b) - c).
            TokenKind::Keyword(Keyword::Or) => (BinOp::Or, 1, 2),
            TokenKind::Keyword(Keyword::And) => (BinOp::And, 2, 3),
            TokenKind::Symbol(Lt) => (BinOp::Lt, 3, 4),
            TokenKind::Symbol(Gt) => (BinOp::Gt, 3, 4),
            TokenKind::Symbol(Le) => (BinOp::Le, 3, 4),
            TokenKind::Symbol(Ge) => (BinOp::Ge, 3, 4),
            TokenKind::Symbol(NotEq) => (BinOp::Ne, 3, 4),
            TokenKind::Symbol(EqEq) => (BinOp::Eq, 3, 4),
            // `..` and `^` are right-associative.
            TokenKind::Symbol(DotDot) => (BinOp::Concat, 9, 8),
            TokenKind::Symbol(Plus) => (BinOp::Add, 10, 11),
            TokenKind::Symbol(Minus) => (BinOp::Sub, 10, 11),
            TokenKind::Symbol(Star) => (BinOp::Mul, 11, 12),
            TokenKind::Symbol(Slash) => (BinOp::Div, 11, 12),
            TokenKind::Symbol(Percent) => (BinOp::Mod, 11, 12),
            TokenKind::Symbol(Caret) => (BinOp::Pow, 14, 13),
            TokenKind::Symbol(FloorDiv) => {
                if self.dialect != Dialect::Luau {
                    return Err(self.unsupported_operator("//", &tok));
                }
                (BinOp::FloorDiv, 11, 12)
            }
            TokenKind::Symbol(Pipe) => return Err(self.unsupported_operator("|", &tok)),
            TokenKind::Symbol(Amp) => return Err(self.unsupported_operator("&", &tok)),
            TokenKind::Symbol(Tilde) => return Err(self.unsupported_operator("~", &tok)),
            TokenKind::Symbol(Shl) => return Err(self.unsupported_operator("<<", &tok)),
            TokenKind::Symbol(Shr) => return Err(self.unsupported_operator(">>", &tok)),
            _ => return Ok(None),
        };
        Ok(Some((info.0, info.1, info.2)))
    }

    fn parse_unary(&mut self) -> PResult<Expr> {
        let tok = self.peek().clone();
        if self.dialect == Dialect::Luau && self.check_keyword(Keyword::If) {
            return self.parse_if_expression();
        }
        let op = match &tok.kind {
            TokenKind::Keyword(Keyword::Not) => Some(UnOp::Not),
            TokenKind::Symbol(SymbolToken::Minus) => Some(UnOp::Neg),
            TokenKind::Symbol(SymbolToken::Hash) => Some(UnOp::Len),
            TokenKind::Symbol(SymbolToken::Tilde) => {
                return Err(self.unsupported_operator("~", &tok));
            }
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            let operand = self.parse_sub_expr(UNARY_PRECEDENCE)?;
            let span = tok.span.merge(operand.span);
            return Ok(Expr {
                kind: ExprKind::Unary {
                    op,
                    operand: Box::new(operand),
                },
                span,
            });
        }
        self.parse_assertion_expr()
    }

    /// Luau type assertion `expr :: Type`, which is part of the suffixed
    /// expression and binds tighter than binary operators.
    fn parse_assertion_expr(&mut self) -> PResult<Expr> {
        let mut expr = self.parse_suffixed_expr()?;
        if self.dialect == Dialect::Luau {
            while self.check_symbol(SymbolToken::ColonColon) {
                self.bump();
                let ty = self.parse_type()?;
                let span = expr.span.merge(ty.span);
                expr = Expr {
                    kind: ExprKind::TypeAssertion {
                        expr: Box::new(expr),
                        ty,
                    },
                    span,
                };
            }
        }
        Ok(expr)
    }

    fn parse_suffixed_expr(&mut self) -> PResult<Expr> {
        let mut expr = self.parse_primary_expr()?;
        loop {
            let tok = self.peek().clone();
            match &tok.kind {
                TokenKind::Symbol(SymbolToken::Dot) => {
                    self.bump();
                    let name = self.expect_name("field name")?;
                    let span = expr.span.merge(name.span);
                    expr = Expr {
                        kind: ExprKind::Field {
                            object: Box::new(expr),
                            name: name.text.clone(),
                            name_span: name.span,
                        },
                        span,
                    };
                }
                TokenKind::Symbol(SymbolToken::LBracket) => {
                    self.bump();
                    let index = self.parse_expr()?;
                    let close = self.expect_symbol(SymbolToken::RBracket)?;
                    let span = expr.span.merge(close);
                    expr = Expr {
                        kind: ExprKind::Index {
                            object: Box::new(expr),
                            index: Box::new(index),
                        },
                        span,
                    };
                }
                TokenKind::Symbol(SymbolToken::Colon) => {
                    self.bump();
                    let name = self.expect_name("method name")?;
                    let (args, args_span) = self.parse_call_args()?;
                    let span = expr.span.merge(args_span);
                    expr = Expr {
                        kind: ExprKind::MethodCall {
                            object: Box::new(expr),
                            method: name.text.clone(),
                            method_span: name.span,
                            args,
                            args_span,
                        },
                        span,
                    };
                }
                TokenKind::Symbol(SymbolToken::LParen)
                | TokenKind::Symbol(SymbolToken::LBrace)
                | TokenKind::String(_)
                | TokenKind::InterpolatedString(_) => {
                    let (args, args_span) = self.parse_call_args()?;
                    let span = expr.span.merge(args_span);
                    expr = Expr {
                        kind: ExprKind::Call {
                            func: Box::new(expr),
                            args,
                            args_span,
                        },
                        span,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    /// Parse function call arguments: `(exprlist)`, a table constructor or a
    /// string literal. Returns the argument expressions and the span of the
    /// argument list.
    fn parse_call_args(&mut self) -> PResult<(Vec<Expr>, Span)> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Symbol(SymbolToken::LParen) => {
                let open = self.bump().span;
                let args = if self.check_symbol(SymbolToken::RParen) {
                    Vec::new()
                } else {
                    self.parse_expr_list()?
                };
                let close = self.expect_symbol(SymbolToken::RParen)?;
                Ok((args, open.merge(close)))
            }
            TokenKind::Symbol(SymbolToken::LBrace) => {
                let table = self.parse_table_constructor()?;
                let span = table.span;
                Ok((vec![table], span))
            }
            TokenKind::String(_) | TokenKind::InterpolatedString(_) => {
                let arg = self.parse_primary_expr()?;
                let span = arg.span;
                Ok((vec![arg], span))
            }
            _ => Err(self.expected_arg_list(&tok)),
        }
    }

    fn expected_arg_list(&mut self, tok: &Token) -> ParseError {
        self.error_at(
            format!(
                "function arguments expected near {} (use '(' for a call without arguments)",
                tok.describe()
            ),
            tok.span,
        )
    }

    fn parse_primary_expr(&mut self) -> PResult<Expr> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Keyword(Keyword::Nil) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Nil,
                    span: tok.span,
                })
            }
            TokenKind::Keyword(Keyword::True) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Bool(true),
                    span: tok.span,
                })
            }
            TokenKind::Keyword(Keyword::False) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Bool(false),
                    span: tok.span,
                })
            }
            TokenKind::Number(value) => {
                let value = *value;
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Number {
                        raw: tok.text.clone(),
                        value,
                    },
                    span: tok.span,
                })
            }
            TokenKind::String(bytes) => {
                let bytes = bytes.clone();
                self.bump();
                Ok(Expr {
                    kind: ExprKind::String(bytes),
                    span: tok.span,
                })
            }
            TokenKind::InterpolatedString(raw) => {
                if self.dialect != Dialect::Luau {
                    return Err(
                        self.error_at("interpolated strings are only supported in Luau", tok.span)
                    );
                }
                self.bump();
                let segments = self.parse_interpolation(raw, tok.span.start_usize() + 1)?;
                Ok(Expr {
                    kind: ExprKind::InterpolatedString(segments),
                    span: tok.span,
                })
            }
            TokenKind::Symbol(SymbolToken::DotDotDot) => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Vararg,
                    span: tok.span,
                })
            }
            TokenKind::Name => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Name(tok.text.clone()),
                    span: tok.span,
                })
            }
            TokenKind::Symbol(SymbolToken::LParen) => {
                let open = self.bump().span;
                let inner = self.parse_expr()?;
                let close = self.expect_symbol(SymbolToken::RParen)?;
                Ok(Expr {
                    kind: ExprKind::Paren(Box::new(inner)),
                    span: open.merge(close),
                })
            }
            TokenKind::Symbol(SymbolToken::LBrace) => self.parse_table_constructor(),
            TokenKind::Keyword(Keyword::Function) => {
                let start = self.bump().span;
                let body = self.parse_function_body(start)?;
                let span = start.merge(body.span);
                Ok(Expr {
                    kind: ExprKind::Function(Box::new(body)),
                    span,
                })
            }
            _ => Err(self.error_at_current(format!(
                "unexpected {}; expected an expression",
                tok.describe()
            ))),
        }
    }

    fn parse_table_constructor(&mut self) -> PResult<Expr> {
        let open = self.expect_symbol(SymbolToken::LBrace)?;
        let mut fields = Vec::new();
        loop {
            if self.check_symbol(SymbolToken::RBrace) {
                break;
            }
            if self.check_symbol(SymbolToken::LBracket) {
                self.bump();
                let key = self.parse_expr()?;
                self.expect_symbol(SymbolToken::RBracket)?;
                self.expect_symbol(SymbolToken::Eq)?;
                let value = self.parse_expr()?;
                fields.push(TableField::Indexed { key, value });
            } else if self.peek().kind == TokenKind::Name
                && self.peek_n(1).is_symbol(SymbolToken::Eq)
            {
                let name = self.bump();
                self.bump(); // '='
                let value = self.parse_expr()?;
                fields.push(TableField::Named {
                    name: name.text,
                    name_span: name.span,
                    value,
                });
            } else {
                fields.push(TableField::Array(self.parse_expr()?));
            }
            if self.eat_symbol(SymbolToken::Comma) || self.eat_symbol(SymbolToken::Semi) {
                continue;
            }
            break;
        }
        let close = self.expect_symbol(SymbolToken::RBrace)?;
        Ok(Expr {
            kind: ExprKind::Table(fields),
            span: open.merge(close),
        })
    }

    // ------------------------------------------------------------------
    // Luau interpolated strings
    // ------------------------------------------------------------------

    /// Split the raw inner text of a backtick string into literal segments and
    /// embedded expressions, parsing each expression with a sub-parser.
    /// `inner_abs_start` is the absolute byte offset of `raw` in the source.
    fn parse_interpolation(
        &mut self,
        raw: &str,
        inner_abs_start: usize,
    ) -> PResult<Vec<InterpSegment>> {
        let bytes = raw.as_bytes();
        let mut segments = Vec::new();
        let mut literal: Vec<u8> = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' {
                let consumed = decode_escape_sequence(
                    &bytes[i..],
                    self.dialect,
                    inner_abs_start + i,
                    &mut literal,
                    &mut self.diagnostics,
                );
                i += consumed.max(1);
                continue;
            }
            if b == b'{' {
                if !literal.is_empty() {
                    segments.push(InterpSegment::Text(std::mem::take(&mut literal)));
                }
                let expr_start = i + 1;
                let mut depth = 1usize;
                let mut j = expr_start;
                while j < bytes.len() && depth > 0 {
                    match bytes[j] {
                        b'\\' => {
                            j = (j + 2).min(bytes.len());
                        }
                        q @ (b'"' | b'\'') => {
                            j += 1;
                            while j < bytes.len() {
                                if bytes[j] == b'\\' {
                                    j = (j + 2).min(bytes.len());
                                    continue;
                                }
                                if bytes[j] == q {
                                    j += 1;
                                    break;
                                }
                                j += 1;
                            }
                        }
                        b'{' => {
                            depth += 1;
                            j += 1;
                        }
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            j += 1;
                        }
                        _ => j += 1,
                    }
                }
                if depth != 0 {
                    let span = Span::new(inner_abs_start, inner_abs_start + bytes.len());
                    return Err(
                        self.error_at("unclosed '{' in interpolated string expression", span)
                    );
                }
                let expr_src = &raw[expr_start..j];
                let abs_base = inner_abs_start + expr_start;
                let expr = self.parse_sub_expression(expr_src, abs_base)?;
                segments.push(InterpSegment::Expr(expr));
                i = j + 1;
                continue;
            }
            // Copy the raw bytes of one UTF-8 character.
            let len = utf8_len(b);
            let end = (i + len).min(bytes.len());
            literal.extend_from_slice(&bytes[i..end]);
            i = end;
        }
        if !literal.is_empty() {
            segments.push(InterpSegment::Text(literal));
        }
        Ok(segments)
    }

    /// Lex and parse an embedded expression from an interpolated string. All
    /// tokens and diagnostics are shifted so their spans are absolute.
    fn parse_sub_expression(&mut self, src: &str, abs_base: usize) -> PResult<Expr> {
        let lexed = lex(src, Dialect::Luau);
        let mut tokens = lexed.tokens;
        for token in tokens.iter_mut() {
            token.span = Span::new(
                token.span.start_usize() + abs_base,
                token.span.end_usize() + abs_base,
            );
        }
        let mut diagnostics = lexed.diagnostics;
        for diag in diagnostics.iter_mut() {
            diag.span = Span::new(
                diag.span.start_usize() + abs_base,
                diag.span.end_usize() + abs_base,
            );
        }
        let mut sub = Parser::new(tokens, Dialect::Luau);
        let result = sub.parse_expr();
        let mut ok = result.is_ok();
        if ok && !sub.peek().is_eof() {
            let tok = sub.peek().clone();
            let _ = sub.error_at(
                format!(
                    "unexpected {} in interpolated string expression",
                    tok.describe()
                ),
                tok.span,
            );
            ok = false;
        }
        let mut sub_diags = std::mem::take(&mut sub.diagnostics);
        self.diagnostics.append(&mut diagnostics);
        self.diagnostics.append(&mut sub_diags);
        match result {
            Ok(expr) if ok => Ok(expr),
            _ => Err(ParseError),
        }
    }

    // ------------------------------------------------------------------
    // Luau type expressions
    // ------------------------------------------------------------------

    fn parse_type(&mut self) -> PResult<TypeExpr> {
        self.enter_nesting()?;
        let result = self.parse_union_type();
        self.leave_nesting();
        result
    }

    fn parse_union_type(&mut self) -> PResult<TypeExpr> {
        let first = self.parse_intersection_type()?;
        if !self.check_symbol(SymbolToken::Pipe) {
            return Ok(first);
        }
        let start = first.span;
        let mut variants = vec![first];
        while self.eat_symbol(SymbolToken::Pipe) {
            variants.push(self.parse_intersection_type()?);
        }
        Ok(TypeExpr {
            kind: TypeKind::Union(variants),
            span: start.merge(self.last_end_span()),
        })
    }

    fn parse_intersection_type(&mut self) -> PResult<TypeExpr> {
        let first = self.parse_postfix_type()?;
        if !self.check_symbol(SymbolToken::Amp) {
            return Ok(first);
        }
        let start = first.span;
        let mut variants = vec![first];
        while self.eat_symbol(SymbolToken::Amp) {
            variants.push(self.parse_postfix_type()?);
        }
        Ok(TypeExpr {
            kind: TypeKind::Intersection(variants),
            span: start.merge(self.last_end_span()),
        })
    }

    fn last_end_span(&self) -> Span {
        Span::new(self.last_end, self.last_end)
    }

    fn parse_postfix_type(&mut self) -> PResult<TypeExpr> {
        let mut ty = self.parse_simple_type()?;
        loop {
            if self.check_symbol(SymbolToken::Question) {
                let q = self.bump().span;
                let span = ty.span.merge(q);
                ty = TypeExpr {
                    kind: TypeKind::Optional(Box::new(ty)),
                    span,
                };
                continue;
            }
            // Luau postfix generic type pack: `T...` in parameter and return tuples.
            if self.check_symbol(SymbolToken::DotDotDot) {
                let dots = self.bump().span;
                let span = ty.span.merge(dots);
                ty = TypeExpr {
                    kind: TypeKind::GenericPack(Box::new(ty)),
                    span,
                };
                continue;
            }
            break;
        }
        Ok(ty)
    }

    fn parse_simple_type(&mut self) -> PResult<TypeExpr> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Keyword(Keyword::Nil) => {
                self.bump();
                Ok(TypeExpr {
                    kind: TypeKind::Nil,
                    span: tok.span,
                })
            }
            TokenKind::Keyword(Keyword::True) => {
                self.bump();
                Ok(TypeExpr {
                    kind: TypeKind::BoolLit(true),
                    span: tok.span,
                })
            }
            TokenKind::Keyword(Keyword::False) => {
                self.bump();
                Ok(TypeExpr {
                    kind: TypeKind::BoolLit(false),
                    span: tok.span,
                })
            }
            TokenKind::String(bytes) => {
                let value = bytes.clone();
                self.bump();
                Ok(TypeExpr {
                    kind: TypeKind::StringLit(value),
                    span: tok.span,
                })
            }
            TokenKind::Symbol(SymbolToken::DotDotDot) => {
                let start = self.bump().span;
                let inner = self.parse_postfix_type()?;
                let span = start.merge(inner.span);
                Ok(TypeExpr {
                    kind: TypeKind::Variadic(Box::new(inner)),
                    span,
                })
            }
            TokenKind::Symbol(SymbolToken::LBrace) => self.parse_table_type(),
            TokenKind::Symbol(SymbolToken::LParen) => self.parse_paren_or_function_type(),
            TokenKind::Symbol(SymbolToken::Lt) => {
                let generics = self.parse_generic_params()?;
                if !self.check_symbol(SymbolToken::LParen) {
                    return Err(self.expected("("));
                }
                self.parse_function_type(generics)
            }
            TokenKind::Name => {
                if tok.text == "typeof" && self.peek_n(1).is_symbol(SymbolToken::LParen) {
                    self.bump(); // typeof
                    self.bump(); // (
                    let inner = self.parse_expr()?;
                    let close = self.expect_symbol(SymbolToken::RParen)?;
                    Ok(TypeExpr {
                        kind: TypeKind::Typeof(Box::new(inner)),
                        span: tok.span.merge(close),
                    })
                } else {
                    self.parse_named_type()
                }
            }
            _ => Err(self.error_at_current(format!("type expected near {}", tok.describe()))),
        }
    }

    fn parse_named_type(&mut self) -> PResult<TypeExpr> {
        let first = self.expect_name("type name")?;
        let mut path = vec![first.text.clone()];
        let mut end = first.span;
        while self.eat_symbol(SymbolToken::Dot) {
            let part = self.expect_name("type name")?;
            end = part.span;
            path.push(part.text);
        }
        let mut generics = Vec::new();
        if self.check_symbol(SymbolToken::Lt) {
            generics = self.parse_type_arg_list()?;
            end = self.last_end_span();
        }
        Ok(TypeExpr {
            kind: TypeKind::Named(NamedType { path, generics }),
            span: first.span.merge(end),
        })
    }

    fn parse_type_arg_list(&mut self) -> PResult<Vec<TypeExpr>> {
        self.expect_symbol(SymbolToken::Lt)?;
        let mut args = Vec::new();
        if self.check_type_list_end() {
            return Err(self.expected("type argument"));
        }
        loop {
            let mut arg = self.parse_type()?;
            if self.check_symbol(SymbolToken::DotDotDot) {
                let dots = self.bump().span;
                let span = arg.span.merge(dots);
                arg = TypeExpr {
                    kind: TypeKind::GenericPack(Box::new(arg)),
                    span,
                };
            }
            args.push(arg);
            if !self.eat_symbol(SymbolToken::Comma) {
                break;
            }
            if self.check_type_list_end() {
                break;
            }
        }
        self.expect_type_gt()?;
        Ok(args)
    }

    fn check_type_list_end(&self) -> bool {
        matches!(
            self.peek().kind,
            TokenKind::Symbol(SymbolToken::Gt | SymbolToken::Shr | SymbolToken::Ge)
        )
    }

    /// Consume a `>` closing a generic argument/parameter list. Because the
    /// lexer greedily tokenizes `>>` and `>=`, those tokens are split in
    /// place so nested generics like `Foo<Bar<T>>` and `local x: Foo<T>= 1`
    /// parse correctly.
    fn expect_type_gt(&mut self) -> PResult<Span> {
        match self.peek().kind {
            TokenKind::Symbol(SymbolToken::Gt) => Ok(self.bump().span),
            TokenKind::Symbol(SymbolToken::Shr) => {
                let tok = self.peek().clone();
                let first = Span::new(tok.span.start_usize(), tok.span.start_usize() + 1);
                let second = Span::new(tok.span.start_usize() + 1, tok.span.end_usize());
                self.tokens[self.pos] = Token {
                    kind: TokenKind::Symbol(SymbolToken::Gt),
                    span: first,
                    text: ">".to_string(),
                };
                self.tokens.insert(
                    self.pos + 1,
                    Token {
                        kind: TokenKind::Symbol(SymbolToken::Gt),
                        span: second,
                        text: ">".to_string(),
                    },
                );
                Ok(self.bump().span)
            }
            TokenKind::Symbol(SymbolToken::Ge) => {
                let tok = self.peek().clone();
                let first = Span::new(tok.span.start_usize(), tok.span.start_usize() + 1);
                let second = Span::new(tok.span.start_usize() + 1, tok.span.end_usize());
                self.tokens[self.pos] = Token {
                    kind: TokenKind::Symbol(SymbolToken::Gt),
                    span: first,
                    text: ">".to_string(),
                };
                self.tokens.insert(
                    self.pos + 1,
                    Token {
                        kind: TokenKind::Symbol(SymbolToken::Eq),
                        span: second,
                        text: "=".to_string(),
                    },
                );
                Ok(self.bump().span)
            }
            _ => Err(self.expected(">")),
        }
    }

    fn parse_table_type(&mut self) -> PResult<TypeExpr> {
        let open = self.expect_symbol(SymbolToken::LBrace)?;
        let mut fields = Vec::new();
        loop {
            if self.check_symbol(SymbolToken::RBrace) {
                break;
            }
            if self.check_symbol(SymbolToken::LBracket) {
                self.bump();
                let key = self.parse_type()?;
                self.expect_symbol(SymbolToken::RBracket)?;
                self.expect_symbol(SymbolToken::Colon)?;
                let value = self.parse_type()?;
                fields.push(TypeField::Indexer { key, value });
            } else if self.peek().kind == TokenKind::Name
                && self.peek_n(1).is_symbol(SymbolToken::Colon)
            {
                let name = self.bump();
                self.bump(); // ':'
                let ty = self.parse_type()?;
                fields.push(TypeField::Named {
                    name: name.text,
                    name_span: name.span,
                    ty,
                });
            } else {
                let ty = self.parse_type()?;
                fields.push(TypeField::Array(ty));
            }
            if self.eat_symbol(SymbolToken::Comma) || self.eat_symbol(SymbolToken::Semi) {
                continue;
            }
            break;
        }
        let close = self.expect_symbol(SymbolToken::RBrace)?;
        Ok(TypeExpr {
            kind: TypeKind::Table(fields),
            span: open.merge(close),
        })
    }

    fn parse_paren_or_function_type(&mut self) -> PResult<TypeExpr> {
        let open = self.expect_symbol(SymbolToken::LParen)?;
        let mut entries: Vec<TypeExpr> = Vec::new();
        let mut named_any = false;
        let mut trailing_comma = false;
        if !self.check_symbol(SymbolToken::RParen) {
            loop {
                if self.peek().kind == TokenKind::Name
                    && self.peek_n(1).is_symbol(SymbolToken::Colon)
                {
                    // Named parameter type: `name: T`.
                    self.bump();
                    self.bump();
                    let ty = self.parse_type()?;
                    entries.push(ty);
                    named_any = true;
                } else {
                    entries.push(self.parse_type()?);
                }
                if self.eat_symbol(SymbolToken::Comma) {
                    if self.check_symbol(SymbolToken::RParen) {
                        trailing_comma = true;
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        let close = self.expect_symbol(SymbolToken::RParen)?;
        if self.check_symbol(SymbolToken::Arrow) {
            // Function type: parameters were already parsed above.
            return self.finish_function_type(Vec::new(), entries, open);
        }
        if entries.len() == 1 && !named_any && !trailing_comma {
            let mut inner = entries.pop().expect("length checked");
            inner.span = open.merge(close);
            Ok(inner)
        } else {
            Ok(TypeExpr {
                kind: TypeKind::Tuple(entries),
                span: open.merge(close),
            })
        }
    }

    fn parse_function_type(&mut self, generics: Vec<GenericParam>) -> PResult<TypeExpr> {
        let open = self.expect_symbol(SymbolToken::LParen)?;
        let mut params: Vec<TypeExpr> = Vec::new();
        if !self.check_symbol(SymbolToken::RParen) {
            loop {
                if self.peek().kind == TokenKind::Name
                    && self.peek_n(1).is_symbol(SymbolToken::Colon)
                {
                    self.bump();
                    self.bump();
                    params.push(self.parse_type()?);
                } else {
                    params.push(self.parse_type()?);
                }
                if self.eat_symbol(SymbolToken::Comma) {
                    if self.check_symbol(SymbolToken::RParen) {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        self.expect_symbol(SymbolToken::RParen)?;
        self.finish_function_type(generics, params, open)
    }

    fn finish_function_type(
        &mut self,
        generics: Vec<GenericParam>,
        params: Vec<TypeExpr>,
        open: Span,
    ) -> PResult<TypeExpr> {
        self.expect_symbol(SymbolToken::Arrow)?;
        let returns = self.parse_type()?;
        let span = open.merge(returns.span);
        Ok(TypeExpr {
            kind: TypeKind::Function {
                generics,
                params,
                returns: Box::new(returns),
            },
            span,
        })
    }
}

fn compound_op_from_symbol(symbol: SymbolToken) -> Option<CompoundOp> {
    Some(match symbol {
        SymbolToken::PlusEq => CompoundOp::Add,
        SymbolToken::MinusEq => CompoundOp::Sub,
        SymbolToken::StarEq => CompoundOp::Mul,
        SymbolToken::SlashEq => CompoundOp::Div,
        SymbolToken::FloorDivEq => CompoundOp::FloorDiv,
        SymbolToken::PercentEq => CompoundOp::Mod,
        SymbolToken::CaretEq => CompoundOp::Pow,
        SymbolToken::DotDotEq => CompoundOp::Concat,
        _ => return None,
    })
}

fn hex_value(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as u32),
        b'a'..=b'f' => Some((byte - b'a' + 10) as u32),
        b'A'..=b'F' => Some((byte - b'A' + 10) as u32),
        _ => None,
    }
}

fn utf8_len(lead: u8) -> usize {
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

/// Decode one escape sequence inside an interpolated string literal segment.
/// `bytes` starts at the backslash; returns the number of bytes consumed.
fn decode_escape_sequence(
    bytes: &[u8],
    dialect: Dialect,
    abs_offset: usize,
    out: &mut Vec<u8>,
    diagnostics: &mut Vec<Diagnostic>,
) -> usize {
    fn push_error(diagnostics: &mut Vec<Diagnostic>, message: &str, start: usize, end: usize) {
        diagnostics.push(Diagnostic::error(message, Span::new(start, end)));
    }
    if bytes.len() < 2 {
        push_error(
            diagnostics,
            "unfinished escape sequence",
            abs_offset,
            abs_offset + 1,
        );
        return 1;
    }
    let c = bytes[1];
    let simple = match c {
        b'a' => Some(0x07),
        b'b' => Some(0x08),
        b'f' => Some(0x0c),
        b'n' => Some(b'\n'),
        b'r' => Some(b'\r'),
        b't' => Some(b'\t'),
        b'v' => Some(0x0b),
        b'\\' => Some(b'\\'),
        b'"' => Some(b'"'),
        b'\'' => Some(b'\''),
        b'`' => Some(b'`'),
        b'{' => Some(b'{'),
        b'}' => Some(b'}'),
        _ => None,
    };
    if let Some(byte) = simple {
        out.push(byte);
        return 2;
    }
    match c {
        b'\n' | b'\r' => {
            if bytes.len() >= 3 && (bytes[2] == b'\n' || bytes[2] == b'\r') && bytes[2] != c {
                out.push(b'\n');
                return 3;
            }
            out.push(b'\n');
            2
        }
        b'0'..=b'9' => {
            let mut value: u32 = 0;
            let mut i = 1;
            while i < bytes.len() && i <= 3 && bytes[i].is_ascii_digit() {
                value = value * 10 + (bytes[i] - b'0') as u32;
                i += 1;
            }
            if value > 255 {
                push_error(
                    diagnostics,
                    "decimal escape too large (maximum is 255)",
                    abs_offset,
                    abs_offset + i,
                );
            } else {
                out.push(value as u8);
            }
            i
        }
        b'x' => {
            if dialect == Dialect::Lua51 {
                push_error(
                    diagnostics,
                    "hexadecimal escape sequences ('\\x') are not supported in Lua 5.1",
                    abs_offset,
                    abs_offset + 2,
                );
            }
            let mut value: u32 = 0;
            let mut digits = 0;
            let mut i = 2;
            while digits < 2 && i < bytes.len() {
                if let Some(v) = hex_value(bytes[i]) {
                    value = value * 16 + v;
                    digits += 1;
                    i += 1;
                } else {
                    break;
                }
            }
            if digits != 2 {
                push_error(
                    diagnostics,
                    "hexadecimal escape '\\x' requires exactly two hexadecimal digits",
                    abs_offset,
                    abs_offset + i,
                );
            }
            out.push((value & 0xff) as u8);
            i
        }
        b'z' => {
            if dialect == Dialect::Lua51 {
                push_error(
                    diagnostics,
                    "escape sequence '\\z' is not supported in Lua 5.1",
                    abs_offset,
                    abs_offset + 2,
                );
            }
            let mut i = 2;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c)
            {
                i += 1;
            }
            i
        }
        b'u' => {
            if dialect == Dialect::Lua51 {
                push_error(
                    diagnostics,
                    "unicode escape sequences ('\\u') are not supported in Lua 5.1",
                    abs_offset,
                    abs_offset + 2,
                );
                return 2;
            }
            let mut i = 2;
            if bytes.get(i) != Some(&b'{') {
                push_error(
                    diagnostics,
                    "missing '{' in unicode escape sequence '\\u{...}'",
                    abs_offset,
                    abs_offset + i,
                );
                return i;
            }
            i += 1;
            let digits_start = i;
            let mut value: u32 = 0;
            while i < bytes.len() && bytes[i] != b'}' {
                if let Some(v) = hex_value(bytes[i]) {
                    value = value.saturating_mul(16).saturating_add(v);
                    i += 1;
                } else {
                    break;
                }
            }
            if i == digits_start {
                push_error(
                    diagnostics,
                    "empty unicode escape sequence",
                    abs_offset,
                    abs_offset + i,
                );
            }
            if bytes.get(i) == Some(&b'}') {
                i += 1;
            } else {
                push_error(
                    diagnostics,
                    "missing '}' in unicode escape sequence",
                    abs_offset,
                    abs_offset + i,
                );
            }
            match char::from_u32(value) {
                Some(ch) if value <= 0x10_FFFF => {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                _ => push_error(
                    diagnostics,
                    "unicode escape value is out of range",
                    abs_offset,
                    abs_offset + i,
                ),
            }
            i
        }
        other => {
            let shown = if other.is_ascii_graphic() {
                (other as char).to_string()
            } else {
                format!("\\{}", other)
            };
            push_error(
                diagnostics,
                &format!("invalid escape sequence '\\{}'", shown),
                abs_offset,
                abs_offset + 2,
            );
            out.push(other);
            2
        }
    }
}
