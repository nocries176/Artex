//! String literal protection.
//!
//! Runtime string literals are encoded with a per-string key and strategy and
//! replaced with a call to a small decoder generated for the target dialect.
//! All decoding uses only portable Lua arithmetic and standard library
//! functions (`string.byte`, `string.char`, `table.concat`), so the result
//! works on Lua 5.1 and Luau without bitwise operators.
//!
//! Strategies:
//!
//! * `add` — `encoded[i] = (byte[i] + key[i]) mod 256`.
//! * `xor` — bitwise XOR via an arithmetic bit-by-bit helper.
//! * `affine` — `encoded[i] = (byte[i] * a + key[i]) mod 256` with odd `a`
//!   and a precomputed modular inverse passed to the decoder.
//!
//! `Auto` selects a strategy per string using the deterministic per-pass RNG,
//! so different build seeds produce different encodings. Strings are byte
//! strings: arbitrary binary bytes (NUL, 0xFF), escape sequences, UTF-8 and
//! long strings all round-trip exactly. Empty strings and strings shorter
//! than the configured minimum are left untouched. Strings inside Luau type
//! annotations (including `typeof(...)`) are never modified.
//!
//! Encoder, decoder templates and AST rewriting are kept separate.

use std::collections::HashSet;

use artex_ast::*;
use artex_diagnostics::is_clean;

use crate::astutil::{fresh_identifier, renumber_spans_block};
use crate::framework::{
    PassContext, PassIntensity, PassMetadata, PassOutcome, PerformanceImpact, Program,
    TransformError, TransformPass, LUA_AND_LUAU,
};
use crate::preset::{StringProtectionConfig, StringStrategy};
use crate::rename::collect_ast_names;

/// Stable identifier of the string protection pass.
pub const PASS_ID: &str = "string_protection";

const ADD_TEMPLATE: &str = r#"
local function __DEC_ADD__(s,k)
  local t={}
  local n=#k
  local b,c=string.byte,string.char
  for i=1,#s do
    t[i]=c((b(s,i)-b(k,(i-1)%n+1))%256)
  end
  return table.concat(t)
end
"#;

const XOR_TEMPLATE: &str = r#"
local function __XOR_BYTE__(a,b)
  local r,p=0,1
  while a>0 or b>0 do
    local x,y=a%2,b%2
    if x~=y then r=r+p end
    a=(a-x)/2
    b=(b-y)/2
    p=p*2
  end
  return r
end
local function __DEC_XOR__(s,k)
  local t={}
  local n=#k
  local b,c=string.byte,string.char
  for i=1,#s do
    t[i]=c(__XOR_BYTE__(b(s,i),b(k,(i-1)%n+1)))
  end
  return table.concat(t)
end
"#;

const AFFINE_TEMPLATE: &str = r#"
local function __DEC_AFFINE__(s,k,m)
  local t={}
  local n=#k
  local b,c=string.byte,string.char
  for i=1,#s do
    t[i]=c(((b(s,i)-b(k,(i-1)%n+1))*m)%256)
  end
  return table.concat(t)
end
"#;

/// Encode `bytes` with the given strategy and key material.
///
/// For `Affine`, returns the encoded bytes and the odd multiplier used (whose
/// modular inverse the decoder needs). For the other strategies the returned
/// multiplier is `0`.
fn encode_bytes(strategy: StringStrategy, bytes: &[u8], key: &[u8]) -> (Vec<u8>, u32) {
    debug_assert!(!key.is_empty());
    match strategy {
        StringStrategy::Add => {
            let encoded = bytes
                .iter()
                .enumerate()
                .map(|(i, &b)| {
                    let k = u32::from(key[i % key.len()]);
                    ((u32::from(b) + k) % 256) as u8
                })
                .collect();
            (encoded, 0)
        }
        StringStrategy::Xor => {
            let encoded = bytes
                .iter()
                .enumerate()
                .map(|(i, &b)| b ^ key[i % key.len()])
                .collect();
            (encoded, 0)
        }
        StringStrategy::Affine => {
            // Deterministic odd multiplier derived from key + bytes; pass
            // generation may override via `encode_affine`.
            let a = 3u32;
            let encoded = bytes
                .iter()
                .enumerate()
                .map(|(i, &b)| {
                    let k = u32::from(key[i % key.len()]);
                    (((u32::from(b) * a) + k) % 256) as u8
                })
                .collect();
            (encoded, a)
        }
        StringStrategy::Auto => unreachable!("Auto is resolved before encoding"),
    }
}

fn encode_affine(bytes: &[u8], key: &[u8], a: u32) -> Vec<u8> {
    debug_assert!(!key.is_empty());
    debug_assert!(a % 2 == 1);
    bytes
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            let k = u32::from(key[i % key.len()]);
            (((u32::from(b) * a) + k) % 256) as u8
        })
        .collect()
}

/// Reference decoder used by unit tests; mirrors the generated Lua decoder.
#[cfg(test)]
fn decode_bytes(strategy: StringStrategy, encoded: &[u8], key: &[u8], param: u32) -> Vec<u8> {
    encoded
        .iter()
        .enumerate()
        .map(|(i, &e)| {
            let k = u32::from(key[i % key.len()]);
            match strategy {
                StringStrategy::Add => ((u32::from(e) + 256 - k) % 256) as u8,
                StringStrategy::Xor => {
                    let e = u32::from(e);
                    let k = u32::from(key[i % key.len()]);
                    let mut r = 0u32;
                    let mut p = 1u32;
                    let (mut a, mut b) = (e, k);
                    while a > 0 || b > 0 {
                        let (x, y) = (a % 2, b % 2);
                        if x != y {
                            r += p;
                        }
                        a = (a - x) / 2;
                        b = (b - y) / 2;
                        p *= 2;
                    }
                    r as u8
                }
                StringStrategy::Affine => {
                    let e = u32::from(e);
                    let diff = (e + 256 - k) % 256;
                    ((diff * param) % 256) as u8
                }
                StringStrategy::Auto => unreachable!(),
            }
        })
        .collect()
}

fn mod_inverse(a: u32) -> u32 {
    for i in 1u32..256 {
        if (a * i) % 256 == 1 {
            return i;
        }
    }
    unreachable!("odd numbers are invertible modulo 256")
}

/// Pipeline pass protecting runtime string literals.
pub struct StringProtectionPass {
    config: StringProtectionConfig,
}

impl StringProtectionPass {
    pub fn new(config: StringProtectionConfig) -> StringProtectionPass {
        StringProtectionPass { config }
    }
}

impl TransformPass for StringProtectionPass {
    fn metadata(&self) -> PassMetadata {
        PassMetadata {
            id: PASS_ID,
            description: "Encode runtime string literals with a seeded decoder",
            dialects: LUA_AND_LUAU,
            requires: &[],
            after: &[crate::constants::PASS_ID, crate::control_flow::PASS_ID],
            intensity: PassIntensity::Moderate,
            performance: PerformanceImpact::Medium,
        }
    }

    fn run(
        &mut self,
        program: &mut Program,
        ctx: &mut PassContext,
    ) -> Result<PassOutcome, TransformError> {
        if !self.config.enabled {
            return Ok(PassOutcome::unchanged());
        }

        // Reserve all identifiers used in the program so generated decoder
        // names cannot capture or shadow user code.
        let mut reserved: HashSet<String> = HashSet::new();
        for keyword in [
            "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in",
            "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
            "continue", "type", "export", "self",
        ] {
            reserved.insert(keyword.to_string());
        }
        for symbol in &program.model.symbols {
            reserved.insert(symbol.name.clone());
        }
        for name in program.model.global_names() {
            reserved.insert(name);
        }
        collect_ast_names(&program.chunk, &mut reserved);

        let names = DecoderNames {
            add: fresh_identifier(&mut reserved, "_a"),
            xor: fresh_identifier(&mut reserved, "_x"),
            xor_byte: fresh_identifier(&mut reserved, "_b"),
            affine: fresh_identifier(&mut reserved, "_f"),
        };

        let config = &self.config;
        let mut rewriter = StringRewriter {
            config,
            ctx,
            names: &names,
            used: [false; 3],
            protected: 0,
            add_count: 0,
            xor_count: 0,
            affine_count: 0,
            encoded_bytes: 0,
        };
        rewriter.visit_block(&mut program.chunk.block);
        let protected = rewriter.protected;
        let add_count = rewriter.add_count;
        let xor_count = rewriter.xor_count;
        let affine_count = rewriter.affine_count;
        let encoded_bytes = rewriter.encoded_bytes;
        let used = rewriter.used;

        if protected == 0 {
            return Ok(PassOutcome::unchanged());
        }

        let mut decoder_stmts: Vec<Stmt> = Vec::new();
        let dialect = ctx.dialect;
        if used[0] {
            let snippet = ADD_TEMPLATE.replace("__DEC_ADD__", &names.add);
            append_template(&snippet, dialect, ctx, &mut decoder_stmts)?;
        }
        if used[1] {
            let snippet = XOR_TEMPLATE
                .replace("__XOR_BYTE__", &names.xor_byte)
                .replace("__DEC_XOR__", &names.xor);
            append_template(&snippet, dialect, ctx, &mut decoder_stmts)?;
        }
        if used[2] {
            let snippet = AFFINE_TEMPLATE.replace("__DEC_AFFINE__", &names.affine);
            append_template(&snippet, dialect, ctx, &mut decoder_stmts)?;
        }
        let mut combined = decoder_stmts;
        combined.append(&mut program.chunk.block.stmts);
        program.chunk.block.stmts = combined;

        let mut outcome = PassOutcome::changed();
        outcome.set_metric("strings_protected", protected as u64);
        outcome.set_metric("encoded_bytes", encoded_bytes as u64);
        outcome.set_metric("strategy_add", add_count as u64);
        outcome.set_metric("strategy_xor", xor_count as u64);
        outcome.set_metric("strategy_affine", affine_count as u64);
        Ok(outcome)
    }
}

fn append_template(
    snippet: &str,
    dialect: artex_diagnostics::Dialect,
    ctx: &mut PassContext,
    out: &mut Vec<Stmt>,
) -> Result<(), TransformError> {
    let parsed = artex_parser::parse(snippet, dialect);
    if !is_clean(&parsed.diagnostics) {
        let message = parsed
            .diagnostics
            .iter()
            .map(|d| d.message.clone())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(TransformError::PassFailed {
            pass: PASS_ID.to_string(),
            message: format!("internal decoder template failed to parse: {}", message),
        });
    }
    let mut chunk = parsed.chunk;
    renumber_spans_block(&mut chunk.block, &mut ctx.spans);
    out.extend(chunk.block.stmts);
    Ok(())
}

struct DecoderNames {
    add: String,
    xor: String,
    xor_byte: String,
    affine: String,
}

struct StringRewriter<'a> {
    config: &'a StringProtectionConfig,
    ctx: &'a mut PassContext,
    names: &'a DecoderNames,
    /// Indexed by strategy: 0 = add, 1 = xor, 2 = affine.
    used: [bool; 3],
    protected: usize,
    add_count: usize,
    xor_count: usize,
    affine_count: usize,
    encoded_bytes: usize,
}

impl StringRewriter<'_> {
    fn rewrite_string(&mut self, expr: &mut Expr, bytes: &[u8]) {
        if bytes.is_empty() || bytes.len() < self.config.min_length {
            return;
        }
        let strategy = match self.config.strategy {
            StringStrategy::Auto => match self.ctx.rng().below(3) {
                0 => StringStrategy::Add,
                1 => StringStrategy::Xor,
                _ => StringStrategy::Affine,
            },
            fixed => fixed,
        };
        let key_len = self.config.key_length.max(1);
        let key = self.ctx.rng().bytes(key_len);
        let (encoded, extra) = match strategy {
            StringStrategy::Affine => {
                // Pick an odd multiplier in [3, 251].
                let a = 3 + 2 * self.ctx.rng().below(125) as u32;
                let encoded = encode_affine(bytes, &key, a);
                let inv = mod_inverse(a);
                debug_assert_eq!((a * inv) % 256, 1);
                (encoded, Some(inv))
            }
            other => {
                let (encoded, _) = encode_bytes(other, bytes, &key);
                (encoded, None)
            }
        };
        self.encoded_bytes += encoded.len();
        match strategy {
            StringStrategy::Add => {
                self.used[0] = true;
                self.add_count += 1;
            }
            StringStrategy::Xor => {
                self.used[1] = true;
                self.xor_count += 1;
            }
            StringStrategy::Affine => {
                self.used[2] = true;
                self.affine_count += 1;
            }
            StringStrategy::Auto => unreachable!(),
        }
        self.protected += 1;

        let func_name = match strategy {
            StringStrategy::Add => self.names.add.clone(),
            StringStrategy::Xor => self.names.xor.clone(),
            StringStrategy::Affine => self.names.affine.clone(),
            StringStrategy::Auto => unreachable!(),
        };

        let func_span = self.ctx.alloc_span();
        let encoded_span = self.ctx.alloc_span();
        let key_span = self.ctx.alloc_span();
        let args_span = self.ctx.alloc_span();
        let mut args = vec![
            Expr {
                kind: ExprKind::String(encoded),
                span: encoded_span,
            },
            Expr {
                kind: ExprKind::String(key),
                span: key_span,
            },
        ];
        if let Some(inv) = extra {
            let inv_span = self.ctx.alloc_span();
            args.push(Expr {
                kind: ExprKind::Number {
                    raw: inv.to_string(),
                    value: f64::from(inv),
                },
                span: inv_span,
            });
        }
        // Reuse the original string expression's span for the call node; it
        // is unique and structural spans do not collide with identifier spans.
        let old_span = expr.span;
        *expr = Expr {
            kind: ExprKind::Call {
                func: Box::new(Expr {
                    kind: ExprKind::Name(func_name),
                    span: func_span,
                }),
                args,
                args_span,
            },
            span: old_span,
        };
    }

    fn visit_block(&mut self, block: &mut Block) {
        for stmt in &mut block.stmts {
            self.visit_stmt(stmt);
        }
    }

    fn visit_stmt(&mut self, stmt: &mut Stmt) {
        match &mut stmt.kind {
            StmtKind::Local { names, values } => {
                for value in values {
                    self.visit_expr(value);
                }
                for name in names {
                    if let Some(ty) = &mut name.type_annotation {
                        self.visit_type(ty);
                    }
                }
            }
            StmtKind::Assign {
                targets, values, ..
            } => {
                for target in targets {
                    self.visit_expr(target);
                }
                for value in values {
                    self.visit_expr(value);
                }
            }
            StmtKind::Call(expr) => self.visit_expr(expr),
            StmtKind::Do(block) => self.visit_block(block),
            StmtKind::While { cond, body } => {
                self.visit_expr(cond);
                self.visit_block(body);
            }
            StmtKind::Repeat { body, cond } => {
                self.visit_block(body);
                self.visit_expr(cond);
            }
            StmtKind::NumericFor {
                var,
                start,
                end,
                step,
                body,
            } => {
                if let Some(ty) = &mut var.type_annotation {
                    self.visit_type(ty);
                }
                self.visit_expr(start);
                self.visit_expr(end);
                if let Some(step) = step {
                    self.visit_expr(step);
                }
                self.visit_block(body);
            }
            StmtKind::GenericFor { vars, iter, body } => {
                for var in vars {
                    if let Some(ty) = &mut var.type_annotation {
                        self.visit_type(ty);
                    }
                }
                for expr in iter {
                    self.visit_expr(expr);
                }
                self.visit_block(body);
            }
            StmtKind::If {
                branches,
                else_branch,
            } => {
                for (cond, block) in branches {
                    self.visit_expr(cond);
                    self.visit_block(block);
                }
                if let Some(block) = else_branch {
                    self.visit_block(block);
                }
            }
            StmtKind::FunctionDecl { body, .. } => self.visit_function_body(body),
            StmtKind::LocalFunction { name, body } => {
                if let Some(ty) = &mut name.type_annotation {
                    self.visit_type(ty);
                }
                self.visit_function_body(body);
            }
            StmtKind::Return { values } => {
                for value in values {
                    self.visit_expr(value);
                }
            }
            StmtKind::Break | StmtKind::Continue => {}
            StmtKind::TypeAlias { value, .. } => self.visit_type(value),
        }
    }

    fn visit_function_body(&mut self, body: &mut FunctionBody) {
        for param in &mut body.params {
            if let Some(ty) = &mut param.type_annotation {
                self.visit_type(ty);
            }
        }
        if let Some(ty) = &mut body.vararg_type {
            self.visit_type(ty);
        }
        if let Some(ty) = &mut body.return_type {
            self.visit_type(ty);
        }
        self.visit_block(&mut body.body);
    }

    fn visit_expr(&mut self, expr: &mut Expr) {
        // Extract string bytes first to avoid holding a borrow across the
        // rewrite of the whole expression.
        let string_bytes = match &expr.kind {
            ExprKind::String(bytes) => Some(bytes.clone()),
            _ => None,
        };
        if let Some(bytes) = string_bytes {
            self.rewrite_string(expr, &bytes);
            return;
        }
        match &mut expr.kind {
            ExprKind::Nil
            | ExprKind::Bool(_)
            | ExprKind::Number { .. }
            | ExprKind::String(_)
            | ExprKind::Vararg
            | ExprKind::Name(_) => {}
            ExprKind::InterpolatedString(segments) => {
                for segment in segments {
                    if let InterpSegment::Expr(inner) = segment {
                        self.visit_expr(inner);
                    }
                }
            }
            ExprKind::Function(body) => self.visit_function_body(body),
            ExprKind::Table(fields) => {
                for field in fields {
                    match field {
                        TableField::Array(value) => self.visit_expr(value),
                        TableField::Named { value, .. } => self.visit_expr(value),
                        TableField::Indexed { key, value } => {
                            self.visit_expr(key);
                            self.visit_expr(value);
                        }
                    }
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.visit_expr(left);
                self.visit_expr(right);
            }
            ExprKind::Unary { operand, .. } => self.visit_expr(operand),
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.visit_expr(cond);
                self.visit_expr(then_expr);
                self.visit_expr(else_expr);
            }
            ExprKind::Field { object, .. } => self.visit_expr(object),
            ExprKind::Index { object, index } => {
                self.visit_expr(object);
                self.visit_expr(index);
            }
            ExprKind::Call { func, args, .. } => {
                self.visit_expr(func);
                for arg in args {
                    self.visit_expr(arg);
                }
            }
            ExprKind::MethodCall { object, args, .. } => {
                self.visit_expr(object);
                for arg in args {
                    self.visit_expr(arg);
                }
            }
            ExprKind::Paren(inner) => self.visit_expr(inner),
            ExprKind::TypeAssertion { expr: inner, ty } => {
                self.visit_expr(inner);
                self.visit_type(ty);
            }
        }
    }

    /// Types are compile-time only. Literal strings inside `typeof(...)` are
    /// deliberately left untouched so type identity is preserved.
    fn visit_type(&mut self, ty: &mut TypeExpr) {
        match &mut ty.kind {
            TypeKind::Named(named) => {
                for generic in &mut named.generics {
                    self.visit_type(generic);
                }
            }
            TypeKind::StringLit(_) | TypeKind::BoolLit(_) | TypeKind::Nil => {}
            TypeKind::Typeof(_) => {}
            TypeKind::Optional(inner)
            | TypeKind::Variadic(inner)
            | TypeKind::GenericPack(inner) => self.visit_type(inner),
            TypeKind::Union(items) | TypeKind::Intersection(items) | TypeKind::Tuple(items) => {
                for item in items {
                    self.visit_type(item);
                }
            }
            TypeKind::Function {
                params, returns, ..
            } => {
                for param in params {
                    self.visit_type(param);
                }
                self.visit_type(returns);
            }
            TypeKind::Table(fields) => {
                for field in fields {
                    match field {
                        TypeField::Named { ty, .. } | TypeField::Array(ty) => self.visit_type(ty),
                        TypeField::Indexer { key, value } => {
                            self.visit_type(key);
                            self.visit_type(value);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::astutil::SpanAlloc;
    use crate::framework::{Intensity, PassContext};
    use crate::seed::Seed;
    use artex_diagnostics::Dialect;
    use artex_parser::parse;
    use artex_semantic::analyze;

    fn config(strategy: StringStrategy) -> StringProtectionConfig {
        StringProtectionConfig {
            enabled: true,
            strategy,
            key_length: 8,
            min_length: 1,
        }
    }

    #[test]
    fn encoder_decoder_roundtrip_all_strategies_and_edge_bytes() {
        let samples: Vec<Vec<u8>> = vec![
            b"hello".to_vec(),
            b"".to_vec(),
            b"quotes \"'\\ and newline \n\t\r".to_vec(),
            vec![0, 1, 2, 127, 128, 254, 255],
            "ñandú — 日本語 🚀".as_bytes().to_vec(),
            b"long string content with --[[ markers ]]".to_vec(),
        ];
        let key = [17u8, 0, 255, 42, 9, 128, 3, 77];
        for bytes in &samples {
            for strategy in [
                StringStrategy::Add,
                StringStrategy::Xor,
                StringStrategy::Affine,
            ] {
                let (encoded, a) = if strategy == StringStrategy::Affine {
                    let a = 137u32;
                    (encode_affine(bytes, &key, a), mod_inverse(a))
                } else {
                    encode_bytes(strategy, bytes, &key)
                };
                let decoded = decode_bytes(strategy, &encoded, &key, a);
                assert_eq!(&decoded, bytes, "strategy {strategy:?} failed");
            }
        }
    }

    #[test]
    fn affine_multiplier_is_odd_and_invertible() {
        for k in 0..128u32 {
            let a = 3 + 2 * k;
            let inv = mod_inverse(a);
            assert_eq!((a * inv) % 256, 1, "a={a}");
        }
    }

    #[test]
    fn protection_replaces_literals_and_preserves_empty_and_types() {
        let src = r#"local a = "secret"
local b = ""
local c = "\0\255\n"
type T = typeof("type-string")
local d: "lit" = "runtime"
print(a, b, c, d)
"#;
        let parsed = parse(src, Dialect::Luau);
        assert!(is_clean(&parsed.diagnostics));
        let mut program = Program::new(parsed.chunk, Dialect::Luau);
        let span_base = SpanAlloc::new(&program.chunk);
        let mut ctx = PassContext::new(
            Dialect::Luau,
            Seed::from_u64(99),
            Intensity::High,
            span_base,
        );
        let mut pass = StringProtectionPass::new(config(StringStrategy::Auto));
        let outcome = pass.run(&mut program, &mut ctx).unwrap();
        assert!(outcome.changed);
        assert_eq!(outcome.metrics.get("strings_protected"), Some(&3));
        // Decoder declarations were prepended.
        assert!(matches!(
            program.chunk.block.stmts[0].kind,
            StmtKind::LocalFunction { .. }
        ));
        // Generated AST must reanalyze cleanly.
        let model = analyze(&program.chunk, Dialect::Luau);
        assert!(is_clean(&model.diagnostics), "{:?}", model.diagnostics);
        // Literal runtime strings no longer appear; empty and type literals do.
        let output = artex_codegen::generate(&program.chunk, Dialect::Luau);
        assert!(!output.contains("\"secret\""), "{output}");
        assert!(!output.contains("\"runtime\""), "{output}");
        assert!(output.contains("\"type-string\""), "{output}");
        assert!(output.contains("\"lit\""), "{output}");
    }

    #[test]
    fn same_seed_is_deterministic_and_different_seed_differs() {
        let src = "local x = \"alpha\"\nlocal y = \"beta\"\nreturn x, y\n";
        let render = |seed: u64| {
            let parsed = parse(src, Dialect::Lua51);
            let mut program = Program::new(parsed.chunk, Dialect::Lua51);
            let alloc = SpanAlloc::new(&program.chunk);
            let mut ctx =
                PassContext::new(Dialect::Lua51, Seed::from_u64(seed), Intensity::High, alloc);
            let mut pass = StringProtectionPass::new(config(StringStrategy::Auto));
            pass.run(&mut program, &mut ctx).unwrap();
            artex_codegen::generate(&program.chunk, Dialect::Lua51)
        };
        assert_eq!(render(123), render(123));
        assert_ne!(render(123), render(124));
    }

    #[test]
    fn min_length_and_empty_strings_are_untouched() {
        let src = "local a = \"\"\nlocal b = \"x\"\nlocal c = \"long\"\n";
        let parsed = parse(src, Dialect::Lua51);
        let mut program = Program::new(parsed.chunk, Dialect::Lua51);
        let alloc = SpanAlloc::new(&program.chunk);
        let mut ctx = PassContext::new(Dialect::Lua51, Seed::from_u64(1), Intensity::High, alloc);
        let mut cfg = config(StringStrategy::Add);
        cfg.min_length = 3;
        let mut pass = StringProtectionPass::new(cfg);
        let outcome = pass.run(&mut program, &mut ctx).unwrap();
        assert_eq!(outcome.metrics.get("strings_protected"), Some(&1));
        let output = artex_codegen::generate(&program.chunk, Dialect::Lua51);
        assert!(output.contains("=\"\""), "{output}");
        assert!(output.contains("=\"x\""), "{output}");
        assert!(!output.contains("\"long\""), "{output}");
    }
}
