//! Minified source generator for Lua 5.1 and Luau.
//!
//! Comments are not represented in the AST, so regenerating source removes
//! every comment while leaving string literals intact (they are re-escaped
//! from their decoded, binary-safe bytes). Whitespace is reduced to the
//! minimum required to keep tokens separated and literals are normalized:
//! numbers are emitted in canonical decimal form and strings use a single
//! deterministic escape format.

use artex_ast::*;
use artex_diagnostics::Dialect;

/// Generate minified source for `chunk` targeting `dialect`.
pub fn generate(chunk: &Chunk, dialect: Dialect) -> String {
    let mut generator = Generator::new(dialect);
    generator.gen_block(&chunk.block);
    generator.out
}

/// Generate a complete artifact: the generated code followed by the Artex
/// footer banner on its own line.
pub fn generate_with_footer(chunk: &Chunk, dialect: Dialect, version: &str) -> String {
    let mut output = generate(chunk, dialect);
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str(&format!("--[[ Artex v{} ]]\n", version));
    output
}

struct Generator {
    out: String,
    #[allow(dead_code)]
    dialect: Dialect,
}

impl Generator {
    fn new(dialect: Dialect) -> Generator {
        Generator {
            out: String::new(),
            dialect,
        }
    }

    // ------------------------------------------------------------------
    // Token writer
    // ------------------------------------------------------------------

    /// True for bytes that continue an identifier or a number token.
    fn word_char(byte: u8) -> bool {
        byte.is_ascii_alphanumeric() || byte == b'_'
    }

    /// Insert a space before `text` only when concatenating it with the
    /// previous output would merge two tokens or create a comment.
    fn ensure_space(&mut self, text: &str) {
        let Some(last) = self.out.as_bytes().last().copied() else {
            return;
        };
        let Some(first) = text.as_bytes().first().copied() else {
            return;
        };
        let needs_space = (Self::word_char(last)
            && (Self::word_char(first) || first == b'"' || first == b'`'))
            || ((last == b'"' || last == b'`') && Self::word_char(first))
            || (last.is_ascii_digit() && first == b'.')
            || (last == b'.' && first == b'.')
            || (last == b'-' && first == b'-');
        if needs_space && !self.out.ends_with(' ') {
            self.out.push(' ');
        }
    }

    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.ensure_space(text);
        self.out.push_str(text);
    }

    fn raw(&mut self, text: &str) {
        self.out.push_str(text);
    }

    // ------------------------------------------------------------------
    // Blocks and statements
    // ------------------------------------------------------------------

    fn gen_block(&mut self, block: &Block) {
        for (index, stmt) in block.stmts.iter().enumerate() {
            if index > 0 {
                self.push(";");
            }
            self.gen_stmt(stmt);
        }
    }

    fn gen_stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Local { names, values } => {
                self.push("local");
                self.gen_local_name_list(names);
                if !values.is_empty() {
                    self.push("=");
                    self.gen_expr_list(values);
                }
            }
            StmtKind::Assign {
                targets,
                values,
                op,
            } => {
                for (index, target) in targets.iter().enumerate() {
                    if index > 0 {
                        self.push(",");
                    }
                    self.gen_expr_prec(target, 0);
                }
                match op {
                    Some(op) => {
                        self.push(op.as_str());
                        if let Some(value) = values.first() {
                            self.gen_expr_prec(value, 0);
                        }
                    }
                    None => {
                        self.push("=");
                        self.gen_expr_list(values);
                    }
                }
            }
            StmtKind::Call(expr) => self.gen_expr_prec(expr, 0),
            StmtKind::Do(block) => {
                self.push("do");
                self.gen_block(block);
                self.push("end");
            }
            StmtKind::While { cond, body } => {
                self.push("while");
                self.gen_expr_prec(cond, 0);
                self.push("do");
                self.gen_block(body);
                self.push("end");
            }
            StmtKind::Repeat { body, cond } => {
                self.push("repeat");
                self.gen_block(body);
                self.push("until");
                self.gen_expr_prec(cond, 0);
            }
            StmtKind::NumericFor {
                var,
                start,
                end,
                step,
                body,
            } => {
                self.push("for");
                self.gen_local_name(var);
                self.push("=");
                self.gen_expr_prec(start, 0);
                self.push(",");
                self.gen_expr_prec(end, 0);
                if let Some(step) = step {
                    self.push(",");
                    self.gen_expr_prec(step, 0);
                }
                self.push("do");
                self.gen_block(body);
                self.push("end");
            }
            StmtKind::GenericFor { vars, iter, body } => {
                self.push("for");
                self.gen_local_name_list(vars);
                self.push("in");
                self.gen_expr_list(iter);
                self.push("do");
                self.gen_block(body);
                self.push("end");
            }
            StmtKind::If {
                branches,
                else_branch,
            } => {
                for (index, (cond, block)) in branches.iter().enumerate() {
                    self.push(if index == 0 { "if" } else { "elseif" });
                    self.gen_expr_prec(cond, 0);
                    self.push("then");
                    self.gen_block(block);
                }
                if let Some(else_block) = else_branch {
                    self.push("else");
                    self.gen_block(else_block);
                }
                self.push("end");
            }
            StmtKind::FunctionDecl { name, body } => {
                self.push("function");
                self.push(&name.base);
                for (field, _) in &name.fields {
                    self.push(".");
                    self.push(field);
                }
                if let Some((method, _)) = &name.method {
                    self.push(":");
                    self.push(method);
                }
                self.gen_function_body(body);
            }
            StmtKind::LocalFunction { name, body } => {
                self.push("local");
                self.push("function");
                self.push(&name.name);
                self.gen_function_body(body);
            }
            StmtKind::Return { values } => {
                self.push("return");
                if !values.is_empty() {
                    self.gen_expr_list(values);
                }
            }
            StmtKind::Break => self.push("break"),
            StmtKind::Continue => self.push("continue"),
            StmtKind::TypeAlias {
                export,
                name,
                generics,
                value,
                ..
            } => {
                if *export {
                    self.push("export");
                }
                self.push("type");
                self.push(name);
                if !generics.is_empty() {
                    self.gen_generic_params(generics);
                }
                self.push("=");
                self.gen_type_prec(value, 0);
            }
        }
    }

    fn gen_local_name(&mut self, name: &LocalName) {
        self.push(&name.name);
        if let Some(ty) = &name.type_annotation {
            self.push(":");
            self.gen_type_prec(ty, 0);
        }
    }

    fn gen_local_name_list(&mut self, names: &[LocalName]) {
        for (index, name) in names.iter().enumerate() {
            if index > 0 {
                self.push(",");
            }
            self.gen_local_name(name);
        }
    }

    fn gen_function_body(&mut self, body: &FunctionBody) {
        if !body.generics.is_empty() {
            self.gen_generic_params(&body.generics);
        }
        self.push("(");
        let mut first_param = true;
        for param in &body.params {
            if !first_param {
                self.push(",");
            }
            first_param = false;
            self.gen_local_name(param);
        }
        if body.is_vararg {
            if !first_param {
                self.push(",");
            }
            self.push("...");
            if let Some(ty) = &body.vararg_type {
                self.push(":");
                self.gen_type_prec(ty, 0);
            }
        }
        self.push(")");
        if let Some(return_type) = &body.return_type {
            self.push(":");
            self.gen_type_prec(return_type, 0);
        }
        self.gen_block(&body.body);
        self.push("end");
    }

    fn gen_generic_params(&mut self, generics: &[GenericParam]) {
        self.push("<");
        for (index, generic) in generics.iter().enumerate() {
            if index > 0 {
                self.push(",");
            }
            self.push(&generic.name);
            if generic.is_pack {
                self.push("...");
            }
        }
        self.push(">");
    }

    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    fn gen_expr_list(&mut self, exprs: &[Expr]) {
        for (index, expr) in exprs.iter().enumerate() {
            if index > 0 {
                self.push(",");
            }
            self.gen_expr_prec(expr, 0);
        }
    }

    fn gen_expr(&mut self, expr: &Expr) {
        self.gen_expr_prec(expr, 0);
    }

    /// Binding-power table matching the parser (left_prec, right_prec).
    fn binary_prec(op: BinOp) -> (u8, u8) {
        match op {
            BinOp::Or => (1, 2),
            BinOp::And => (2, 3),
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::Eq | BinOp::Ne => (3, 4),
            BinOp::Concat => (9, 8),
            BinOp::Add | BinOp::Sub => (10, 11),
            BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod => (11, 12),
            BinOp::Pow => (14, 13),
        }
    }

    fn expr_precedence(expr: &Expr) -> u8 {
        match &expr.kind {
            ExprKind::IfExpr { .. } => 0,
            ExprKind::Binary { op, .. } => Self::binary_prec(*op).0,
            ExprKind::Unary { .. } => 12,
            ExprKind::TypeAssertion { .. } => 15,
            ExprKind::Field { .. }
            | ExprKind::Index { .. }
            | ExprKind::Call { .. }
            | ExprKind::MethodCall { .. } => 16,
            ExprKind::Paren(_) => 18,
            _ => 17,
        }
    }

    fn gen_expr_prec(&mut self, expr: &Expr, min_prec: u8) {
        let precedence = Self::expr_precedence(expr);
        if precedence < min_prec {
            self.push("(");
            self.gen_expr_inner(expr);
            self.push(")");
        } else {
            self.gen_expr_inner(expr);
        }
    }

    fn gen_expr_inner(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Nil => self.push("nil"),
            ExprKind::Bool(true) => self.push("true"),
            ExprKind::Bool(false) => self.push("false"),
            ExprKind::Number { raw, value } => {
                let text = normalize_number(raw, *value);
                self.push(&text);
            }
            ExprKind::String(bytes) => {
                let text = quote_string(bytes);
                self.push(&text);
            }
            ExprKind::Vararg => self.push("..."),
            ExprKind::InterpolatedString(segments) => self.gen_interpolated_string(segments),
            ExprKind::Name(name) => self.push(name),
            ExprKind::Function(body) => {
                self.push("function");
                self.gen_function_body(body);
            }
            ExprKind::Table(fields) => {
                self.push("{");
                for (index, field) in fields.iter().enumerate() {
                    if index > 0 {
                        self.push(",");
                    }
                    match field {
                        TableField::Array(value) => self.gen_expr_prec(value, 0),
                        TableField::Named { name, value, .. } => {
                            self.push(name);
                            self.push("=");
                            self.gen_expr_prec(value, 0);
                        }
                        TableField::Indexed { key, value } => {
                            self.push("[");
                            self.gen_expr_prec(key, 0);
                            self.push("]=");
                            self.gen_expr_prec(value, 0);
                        }
                    }
                }
                self.push("}");
            }
            ExprKind::Binary { op, left, right } => {
                let (left_prec, right_prec) = Self::binary_prec(*op);
                // For right-associative operators a left child with the same
                // precedence needs parentheses to preserve the grouping.
                let left_min = if left_prec > right_prec {
                    left_prec + 1
                } else {
                    left_prec
                };
                self.gen_expr_prec(left, left_min);
                self.push(op.as_str());
                self.gen_expr_prec(right, right_prec);
            }
            ExprKind::Unary { op, operand } => {
                match op {
                    UnOp::Neg => self.push("-"),
                    UnOp::Not => self.push("not"),
                    UnOp::Len => self.push("#"),
                }
                self.gen_expr_prec(operand, 12);
            }
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.push("if");
                self.gen_expr_prec(cond, 1);
                self.push("then");
                self.gen_expr_prec(then_expr, 1);
                self.push("else");
                self.gen_expr_prec(else_expr, 0);
            }
            ExprKind::Field { object, name, .. } => {
                self.gen_prefix_base(object);
                self.push(".");
                self.push(name);
            }
            ExprKind::Index { object, index } => {
                self.gen_prefix_base(object);
                self.push("[");
                self.gen_expr_prec(index, 0);
                self.push("]");
            }
            ExprKind::Call { func, args, .. } => {
                self.gen_prefix_base(func);
                self.gen_call_args(args);
            }
            ExprKind::MethodCall {
                object,
                method,
                args,
                ..
            } => {
                self.gen_prefix_base(object);
                self.push(":");
                self.push(method);
                self.gen_call_args(args);
            }
            ExprKind::Paren(inner) => {
                self.push("(");
                self.gen_expr_prec(inner, 0);
                self.push(")");
            }
            ExprKind::TypeAssertion { expr, ty } => {
                self.gen_expr_prec(expr, 15);
                self.push("::");
                self.gen_type_prec(ty, 0);
            }
        }
    }

    /// Emit the base of a suffix expression (`a.b`, `a[b]`, `a()`, `a:b()`),
    /// parenthesizing bases that are not valid Lua prefix expressions.
    fn gen_prefix_base(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Name(_)
            | ExprKind::Field { .. }
            | ExprKind::Index { .. }
            | ExprKind::Call { .. }
            | ExprKind::MethodCall { .. }
            | ExprKind::Paren(_) => self.gen_expr_prec(expr, 0),
            _ => {
                self.push("(");
                self.gen_expr_inner(expr);
                self.push(")");
            }
        }
    }

    fn gen_call_args(&mut self, args: &[Expr]) {
        self.push("(");
        self.gen_expr_list(args);
        self.push(")");
    }

    fn gen_interpolated_string(&mut self, segments: &[InterpSegment]) {
        // The whole interpolated string is one token; whitespace must never
        // be inserted inside it, so it is written directly after ensuring a
        // separator before the opening backtick.
        self.ensure_space("`");
        self.raw("`");
        for segment in segments {
            match segment {
                InterpSegment::Text(bytes) => {
                    let escaped = escape_interpolated_text(bytes);
                    self.raw(&escaped);
                }
                InterpSegment::Expr(expr) => {
                    self.raw("{");
                    self.gen_expr(expr);
                    self.raw("}");
                }
            }
        }
        self.raw("`");
    }

    // ------------------------------------------------------------------
    // Luau type expressions
    // ------------------------------------------------------------------

    /// Type precedence: Function 0, Union 1, Intersection 2, postfix
    /// optional/packs 3, atoms 4.
    fn type_precedence(ty: &TypeExpr) -> u8 {
        match &ty.kind {
            TypeKind::Function { .. } => 0,
            TypeKind::Union(_) => 1,
            TypeKind::Intersection(_) => 2,
            TypeKind::Optional(_) | TypeKind::Variadic(_) | TypeKind::GenericPack(_) => 3,
            _ => 4,
        }
    }

    fn gen_type_prec(&mut self, ty: &TypeExpr, min_prec: u8) {
        if Self::type_precedence(ty) < min_prec {
            self.push("(");
            self.gen_type_inner(ty);
            self.push(")");
        } else {
            self.gen_type_inner(ty);
        }
    }

    fn gen_type_inner(&mut self, ty: &TypeExpr) {
        match &ty.kind {
            TypeKind::Named(named) => {
                self.push(&named.path.join("."));
                if !named.generics.is_empty() {
                    self.push("<");
                    for (index, arg) in named.generics.iter().enumerate() {
                        if index > 0 {
                            self.push(",");
                        }
                        self.gen_type_prec(arg, 0);
                    }
                    self.push(">");
                }
            }
            TypeKind::StringLit(bytes) => {
                let text = quote_string(bytes);
                self.push(&text);
            }
            TypeKind::BoolLit(true) => self.push("true"),
            TypeKind::BoolLit(false) => self.push("false"),
            TypeKind::Nil => self.push("nil"),
            TypeKind::Typeof(inner) => {
                self.push("typeof(");
                self.gen_expr_prec(inner, 0);
                self.push(")");
            }
            TypeKind::Optional(inner) => {
                self.gen_type_prec(inner, 3);
                self.push("?");
            }
            TypeKind::Union(variants) => {
                for (index, variant) in variants.iter().enumerate() {
                    if index > 0 {
                        self.push("|");
                    }
                    self.gen_type_prec(variant, 1);
                }
            }
            TypeKind::Intersection(variants) => {
                for (index, variant) in variants.iter().enumerate() {
                    if index > 0 {
                        self.push("&");
                    }
                    self.gen_type_prec(variant, 2);
                }
            }
            TypeKind::Function {
                generics,
                params,
                returns,
            } => {
                if !generics.is_empty() {
                    self.gen_generic_params(generics);
                }
                self.push("(");
                for (index, param) in params.iter().enumerate() {
                    if index > 0 {
                        self.push(",");
                    }
                    self.gen_type_prec(param, 0);
                }
                self.push(")->");
                self.gen_type_prec(returns, 0);
            }
            TypeKind::Tuple(items) => {
                self.push("(");
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        self.push(",");
                    }
                    self.gen_type_prec(item, 0);
                }
                self.push(")");
            }
            TypeKind::Table(fields) => {
                self.push("{");
                for (index, field) in fields.iter().enumerate() {
                    if index > 0 {
                        self.push(",");
                    }
                    match field {
                        TypeField::Named { name, ty, .. } => {
                            self.push(name);
                            self.push(":");
                            self.gen_type_prec(ty, 0);
                        }
                        TypeField::Indexer { key, value } => {
                            self.push("[");
                            self.gen_type_prec(key, 0);
                            self.push("]:");
                            self.gen_type_prec(value, 0);
                        }
                        TypeField::Array(ty) => self.gen_type_prec(ty, 0),
                    }
                }
                self.push("}");
            }
            TypeKind::Variadic(inner) => {
                self.push("...");
                self.gen_type_prec(inner, 3);
            }
            TypeKind::GenericPack(inner) => {
                self.gen_type_prec(inner, 3);
                self.push("...");
            }
        }
    }
}

// ----------------------------------------------------------------------
// Literal normalization
// ----------------------------------------------------------------------

fn normalize_number(raw: &str, value: f64) -> String {
    if !value.is_finite() {
        // Overflowing literals such as `1e999`: preserve the original text
        // so the runtime's own conversion behavior is unchanged.
        return raw.to_string();
    }
    let abs = value.abs();
    if abs != 0.0 && (abs >= 1e15 || abs < 1e-4) {
        format!("{:e}", value)
    } else {
        format!("{}", value)
    }
}

fn quote_string(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 2);
    out.push('"');
    for &byte in bytes {
        match byte {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(byte as char),
            _ => out.push_str(&format!("\\{:03}", byte)),
        }
    }
    out.push('"');
    out
}

fn escape_interpolated_text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'`' => out.push_str("\\`"),
            b'{' => out.push_str("\\{"),
            b'}' => out.push_str("\\}"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(byte as char),
            _ => out.push_str(&format!("\\{:03}", byte)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use artex_diagnostics::is_clean;
    use artex_parser::parse;

    fn roundtrip(src: &str, dialect: Dialect) -> String {
        let parsed = parse(src, dialect);
        assert!(
            is_clean(&parsed.diagnostics),
            "input parse failed for {src:?}: {:?}",
            parsed.diagnostics
        );
        let output = generate(&parsed.chunk, dialect);
        let reparsed = parse(&output, dialect);
        assert!(
            is_clean(&reparsed.diagnostics),
            "generated output failed to parse: {output:?}: {:?}",
            reparsed.diagnostics
        );
        output
    }

    #[test]
    fn strips_comments_and_whitespace() {
        let src = r#"
-- header comment
local x = 1 -- trailing
--[[ block
comment ]]
local y = "not -- a comment" -- keep string
return x + y
"#;
        let output = roundtrip(src, Dialect::Lua51);
        assert!(!output.contains("header"));
        assert!(!output.contains("block"));
        assert!(output.contains("\"not -- a comment\""));
        assert!(output.contains("local x=1;local y="));
    }

    #[test]
    fn preserves_operator_associativity() {
        let output = roundtrip(
            "local x = a - (b - c)\nlocal y = (a - b) - c\nlocal z = (a .. b) .. c\nlocal w = a .. b .. c\nlocal p = (a ^ b) ^ c\nlocal q = a ^ b ^ c\n",
            Dialect::Lua51,
        );
        assert!(output.contains("a-(b-c)"), "{output}");
        assert!(output.contains("(a-b)-c"), "{output}");
        assert!(output.contains("(a..b)..c"), "{output}");
        assert!(output.contains("a..b..c"), "{output}");
        assert!(output.contains("(a^b)^c"), "{output}");
        assert!(output.contains("a^b^c"), "{output}");

        // Left-associative chains without parentheses are printed without
        // unnecessary parentheses and keep their grouping on reparse.
        let output = roundtrip(
            "local y = a - b - c\nlocal z = a / b / c\nlocal o = a and b or c\n",
            Dialect::Lua51,
        );
        assert_eq!(output, "local y=a-b-c;local z=a/b/c;local o=a and b or c");
        let parsed = parse(&output, Dialect::Lua51);
        assert!(is_clean(&parsed.diagnostics));
        match &parsed.chunk.block.stmts[0].kind {
            StmtKind::Local { values, .. } => match &values[0].kind {
                ExprKind::Binary {
                    op: BinOp::Sub,
                    left,
                    right,
                } => {
                    assert!(matches!(left.kind, ExprKind::Binary { op: BinOp::Sub, .. }));
                    assert!(matches!(right.kind, ExprKind::Name(_)));
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn parenthesizes_suffix_bases() {
        let output = roundtrip("local x = (function() return 1 end)()\nlocal y = (\"abc\"):upper()\nlocal z = ({ 1, 2 })[1]\nlocal w = (a + b).c\n", Dialect::Lua51);
        assert!(output.contains("(function()return 1 end)()"), "{output}");
        assert!(output.contains("(\"abc\"):upper()"), "{output}");
        assert!(output.contains("({1,2})[1]"), "{output}");
        assert!(output.contains("(a+b).c"), "{output}");
    }

    #[test]
    fn normalizes_literals() {
        let src = "local a = 0x10\nlocal b = 1.50\nlocal c = 1e2\nlocal d = \"a\\110\\x42\\u{43}\"\nlocal e = true\n";
        let output = roundtrip(src, Dialect::Luau);
        assert!(output.contains("local a=16;"), "{output}");
        assert!(output.contains("local b=1.5;"), "{output}");
        assert!(output.contains("local c=100;"), "{output}");
        assert!(output.contains("\"anBC\""), "{output}");
        assert!(output.contains("local e=true"), "{output}");
    }

    #[test]
    fn numbers_roundtrip_precision() {
        for literal in [
            "0",
            "1",
            "1.5",
            "0.1",
            "3.141592653589793",
            "1e15",
            "1e-5",
            "1e300",
            "123456789012345",
            "2.2250738585072014e-308",
            "1.7976931348623157e308",
        ] {
            let src = format!("return {}", literal);
            let parsed = parse(&src, Dialect::Lua51);
            assert!(
                is_clean(&parsed.diagnostics),
                "{literal}: {:?}",
                parsed.diagnostics
            );
            let original = match &parsed.chunk.block.stmts[0].kind {
                StmtKind::Return { values } => match &values[0].kind {
                    ExprKind::Number { value, .. } => *value,
                    other => panic!("{other:?}"),
                },
                other => panic!("{other:?}"),
            };
            let output = generate(&parsed.chunk, Dialect::Lua51);
            let reparsed = parse(&output, Dialect::Lua51);
            assert!(
                is_clean(&reparsed.diagnostics),
                "{literal} -> {output}: {:?}",
                reparsed.diagnostics
            );
            let normalized = match &reparsed.chunk.block.stmts[0].kind {
                StmtKind::Return { values } => match &values[0].kind {
                    ExprKind::Number { value, .. } => *value,
                    other => panic!("{other:?}"),
                },
                other => panic!("{other:?}"),
            };
            assert_eq!(
                normalized.to_bits(),
                original.to_bits(),
                "{literal} -> {output}"
            );
        }
    }

    #[test]
    fn binary_strings_are_escaped() {
        let src = "return \"\\0\\1\\127\\255\\n\\r\\t\\\\\\\"\"";
        let output = roundtrip(src, Dialect::Lua51);
        assert_eq!(output, "return \"\\000\\001\\127\\255\\n\\r\\t\\\\\\\"\"");
        let parsed = parse(&output, Dialect::Lua51);
        match &parsed.chunk.block.stmts[0].kind {
            StmtKind::Return { values } => match &values[0].kind {
                ExprKind::String(bytes) => {
                    assert_eq!(
                        bytes,
                        &vec![0, 1, 127, 255, b'\n', b'\r', b'\t', b'\\', b'"']
                    );
                }
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn generated_output_has_no_comment_artifacts() {
        let src = "local s = \"--[[ Artex ]]\"\nlocal t = [==[ long -- string ]==]\nreturn s, t\n";
        let output = roundtrip(src, Dialect::Lua51);
        assert!(!output.contains("[==["));
        assert!(!output.contains("]==]"));
        assert!(output.contains("\"--[[ Artex ]]\""));
        assert!(output.contains("\" long -- string \""));
    }

    #[test]
    fn generates_all_control_flow() {
        let src = r#"
local function f(a, ...)
    local sum = 0
    for i = 1, #a do
        if a[i] % 2 == 0 then
            sum += i
        elseif a[i] == 0 then
            break
        else
            continue
        end
    end
    while sum > 0 do sum -= 1 end
    repeat sum += 1 until sum >= 3
    for k, v in pairs(a) do print(k, v) end
    do local x = 1 end
    return sum, ...
end
"#;
        let output = roundtrip(src, Dialect::Luau);
        assert!(output.contains("local function f(a,...)"));
        assert!(output.contains("for i=1,#a do"));
        assert!(output.contains("elseif"));
        assert!(output.contains("repeat"));
        assert!(output.contains("until"));
        assert!(output.contains("return sum,..."));
    }

    #[test]
    fn generates_luau_types_and_expressions() {
        let src = r#"
export type Mapper<T, U...> = <A>(T, U...) -> (A, U...)
type Foo = { x: number, [string]: boolean, (number | string) & Bar }
local m: Mapper<number, string> = function(v: number): number
    return if v > 0 then v else -v
end
local x = (m(1) :: number) :: any
local s = `value={x}, escaped \{ok\}`
"#;
        let output = roundtrip(src, Dialect::Luau);
        assert!(
            output.contains("export type Mapper<T,U...>=<A>(T,U...)->(A,U...)"),
            "{output}"
        );
        assert!(
            output.contains("type Foo={x:number,[string]:boolean,(number|string)&Bar}"),
            "{output}"
        );
        assert!(output.contains("return if v>0 then v else-v"), "{output}");
        assert!(output.contains("value={x}, escaped \\{ok\\}"), "{output}");
    }

    #[test]
    fn preserves_method_declarations_and_compound_assignments() {
        let src = "local t = { value = 0 }\nfunction t:add(n: number): number\n  self.value += n\n  return self.value\nend\n";
        let output = roundtrip(src, Dialect::Luau);
        assert!(
            output.contains("function t:add(n:number):number"),
            "{output}"
        );
        assert!(output.contains("self.value+=n"), "{output}");
    }
}
