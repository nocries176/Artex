//! Parser front end for Lua 5.1 and Luau.
//!
//! Entry points:
//!
//! * [`parse`] parses source with an explicit dialect (lexing included).
//! * [`parse_tokens`] parses a pre-tokenized stream.
//! * [`parse_auto`] detects the dialect with [`detect::detect_dialect`] first.
//! * [`parse_with_target`] parses for an explicit or automatically detected
//!   dialect, returning the dialect that was used.

pub mod detect;
pub mod parser;

use artex_diagnostics::Dialect;

pub use detect::detect_dialect;
pub use parser::{parse, parse_tokens, ParseOutput, Parser};

/// Parse `src`, detecting the dialect automatically when `target` is `None`.
pub fn parse_with_target(src: &str, target: Option<Dialect>) -> (ParseOutput, Dialect) {
    match target {
        Some(dialect) => (parse(src, dialect), dialect),
        None => {
            let dialect = detect_dialect(src);
            (parse(src, dialect), dialect)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use artex_ast::{ExprKind, StmtKind, TypeKind};
    use artex_diagnostics::{Dialect, Severity};

    fn parse_ok(src: &str, dialect: Dialect) -> artex_ast::Chunk {
        let out = parse(src, dialect);
        assert!(
            out.diagnostics.is_empty(),
            "expected clean parse of {src:?}, got {:?}",
            out.diagnostics
        );
        out.chunk
    }

    fn parse_errors(src: &str, dialect: Dialect) -> Vec<String> {
        parse(src, dialect)
            .diagnostics
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| format!("{} @{}..{}", d.message, d.span.start, d.span.end))
            .collect()
    }

    fn first_expr(chunk: &artex_ast::Chunk) -> &artex_ast::Expr {
        match &chunk.block.stmts[0].kind {
            StmtKind::Local { values, .. } => &values[0],
            StmtKind::Return { values } => &values[0],
            StmtKind::Call(e) => e,
            other => panic!("unexpected first statement: {other:?}"),
        }
    }

    // ---------------- Lua 5.1 core syntax ----------------

    #[test]
    fn lua51_locals_and_assignments() {
        let chunk = parse_ok(
            "local a, b = 1, 2\na, b = b, a\nc = 3\nd.e[1] = 4\n",
            Dialect::Lua51,
        );
        assert_eq!(chunk.block.stmts.len(), 4);
        match &chunk.block.stmts[0].kind {
            StmtKind::Local { names, values } => {
                assert_eq!(names.len(), 2);
                assert_eq!(values.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        match &chunk.block.stmts[2].kind {
            StmtKind::Assign {
                targets,
                values,
                op,
            } => {
                assert_eq!(targets.len(), 1);
                assert_eq!(values.len(), 1);
                assert!(op.is_none());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lua51_operator_precedence() {
        let chunk = parse_ok(
            "local x = -2^2 + 3 * 4 .. 'a' .. 'b' and true or false",
            Dialect::Lua51,
        );
        // Top level: (A and true) or false
        let expr = first_expr(&chunk);
        let ExprKind::Binary { op, left, right } = &expr.kind else {
            panic!("expected binary, got {:?}", expr.kind);
        };
        assert_eq!(*op, artex_ast::BinOp::Or);
        assert_eq!(right.kind, ExprKind::Bool(false));
        let ExprKind::Binary { op, left, .. } = &left.kind else {
            panic!("expected binary");
        };
        assert_eq!(*op, artex_ast::BinOp::And);
        // left of `and` is concat (right associative): (sum) .. ('a' .. 'b')
        let ExprKind::Binary { op, right, .. } = &left.kind else {
            panic!("expected binary");
        };
        assert_eq!(*op, artex_ast::BinOp::Concat);
        let ExprKind::Binary { op, .. } = &right.kind else {
            panic!("concat rhs should be a nested concat");
        };
        assert_eq!(*op, artex_ast::BinOp::Concat);
    }

    #[test]
    fn unary_binds_looser_than_power() {
        // -2^2 == -(2^2)
        let chunk = parse_ok("local x = -2^2", Dialect::Lua51);
        let expr = first_expr(&chunk);
        match &expr.kind {
            ExprKind::Unary {
                op: artex_ast::UnOp::Neg,
                operand,
            } => match &operand.kind {
                ExprKind::Binary {
                    op: artex_ast::BinOp::Pow,
                    ..
                } => {}
                other => panic!("expected power inside unary, got {other:?}"),
            },
            other => panic!("expected unary minus, got {other:?}"),
        }
        // 2^-3 parses as 2^(-3)
        let chunk = parse_ok("local x = 2^-3", Dialect::Lua51);
        let expr = first_expr(&chunk);
        match &expr.kind {
            ExprKind::Binary {
                op: artex_ast::BinOp::Pow,
                right,
                ..
            } => {
                assert!(matches!(right.kind, ExprKind::Unary { .. }));
            }
            other => panic!("expected power, got {other:?}"),
        }
    }

    #[test]
    fn power_is_right_associative() {
        let chunk = parse_ok("local x = 2^3^4", Dialect::Lua51);
        let expr = first_expr(&chunk);
        match &expr.kind {
            ExprKind::Binary {
                op: artex_ast::BinOp::Pow,
                right,
                ..
            } => {
                assert!(matches!(
                    &right.kind,
                    ExprKind::Binary {
                        op: artex_ast::BinOp::Pow,
                        ..
                    }
                ));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn left_associative_operators_group_to_the_left() {
        for src in [
            "local x = a - b - c",
            "local x = a / b / c",
            "local x = a % b * c",
            "local x = a .. b == c",
            "local x = a == b < c",
            "local x = a and b and c",
            "local x = a or b or c",
        ] {
            let chunk = parse_ok(src, Dialect::Lua51);
            let expr = first_expr(&chunk);
            let ExprKind::Binary { left, .. } = &expr.kind else {
                panic!("expected binary for {src}, got {:?}", expr.kind);
            };
            assert!(
                matches!(left.kind, ExprKind::Binary { .. }),
                "expected left child to be binary for {src}, got {:?}",
                expr.kind
            );
        }
        // Mixed precedence: a - b * c == a - (b * c), still left grouped at top.
        let chunk = parse_ok("local x = a - b * c - d", Dialect::Lua51);
        let ExprKind::Binary {
            op: artex_ast::BinOp::Sub,
            left,
            right,
        } = &first_expr(&chunk).kind
        else {
            panic!("expected subtraction at top");
        };
        assert!(matches!(&right.kind, ExprKind::Name(_)));
        let ExprKind::Binary {
            op: artex_ast::BinOp::Sub,
            right: product,
            ..
        } = &left.kind
        else {
            panic!("expected subtraction on the left");
        };
        assert!(matches!(
            &product.kind,
            ExprKind::Binary {
                op: artex_ast::BinOp::Mul,
                ..
            }
        ));
    }

    #[test]
    fn lua51_control_flow() {
        let src = r#"
local function fib(n)
    if n < 2 then
        return n
    elseif n == 2 then
        return 1
    else
        return fib(n - 1) + fib(n - 2)
    end
end

local sum = 0
for i = 1, 10 do
    sum = sum + i
end
for i = 10, 1, -1 do
    if i == 5 then break end
end
for k, v in pairs({ a = 1, b = 2 }) do
    print(k, v)
end
while sum > 0 do
    sum = sum - 1
end
repeat
    local done = true
until done
do
    local x <const> = nil
end
"#;
        // `<const>` is Lua 5.4, not 5.1; remove that line.
        let src = src.replace("local x <const> = nil", "local x = nil");
        let chunk = parse_ok(&src, Dialect::Lua51);
        assert!(chunk.block.stmts.len() >= 7);
    }

    #[test]
    fn lua51_tables_and_calls() {
        let chunk = parse_ok(
            r#"
local t = { 1, 2, x = 3, ["y"] = 4, [5] = 6; 7, }
local s = f(1)(2).x:method "str" { key = true }
local r = (function(...) return ... end)(1, 2, 3)
"#,
            Dialect::Lua51,
        );
        assert_eq!(chunk.block.stmts.len(), 3);
    }

    #[test]
    fn lua51_vararg_in_function() {
        let chunk = parse_ok(
            "local f = function(a, ...) return a, ... end",
            Dialect::Lua51,
        );
        let expr = first_expr(&chunk);
        match &expr.kind {
            ExprKind::Function(body) => {
                assert!(body.is_vararg);
                assert_eq!(body.params.len(), 1);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lua51_function_declaration_forms() {
        let chunk = parse_ok(
            "function a() end\nfunction a.b.c() end\nfunction a.b:c(x) end\nlocal function d() end",
            Dialect::Lua51,
        );
        match &chunk.block.stmts[1].kind {
            StmtKind::FunctionDecl { name, .. } => {
                assert_eq!(name.base, "a");
                assert_eq!(name.fields.len(), 2);
                assert!(name.method.is_none());
            }
            other => panic!("{other:?}"),
        }
        match &chunk.block.stmts[2].kind {
            StmtKind::FunctionDecl { name, .. } => {
                assert_eq!(name.base, "a");
                assert_eq!(name.fields.len(), 1);
                assert_eq!(name.method.as_ref().unwrap().0, "c");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            chunk.block.stmts[3].kind,
            StmtKind::LocalFunction { .. }
        ));
    }

    #[test]
    fn lua51_rejects_luau_syntax() {
        assert!(parse_errors("local x: number = 1", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("Luau")));
        assert!(parse_errors("local x = 1\nx += 1", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("Luau")));
        assert!(parse_errors("local x = 7 // 2", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("not supported in Lua 5.1")));
        assert!(parse_errors("local x = `hi`", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("Luau")));
        assert!(parse_errors("function f(): number end", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("Luau")));
        assert!(parse_errors("local x = 1 & 2", Dialect::Lua51)
            .iter()
            .any(|m| m.contains("not supported")));
    }

    // ---------------- Syntax errors and messages ----------------

    #[test]
    fn reports_syntax_errors_with_locations() {
        let errors = parse_errors("local = 1", Dialect::Lua51);
        assert!(
            errors.iter().any(|m| m.contains("variable name expected")),
            "{errors:?}"
        );
        let errors = parse_errors("if x then\n  local y = 1\n", Dialect::Lua51);
        assert!(
            errors
                .iter()
                .any(|m| m.contains("'end' expected near <eof>")),
            "{errors:?}"
        );
        let errors = parse_errors("local x = 1 +", Dialect::Lua51);
        assert!(
            errors.iter().any(|m| m.contains("expected an expression")),
            "{errors:?}"
        );
    }

    #[test]
    fn reports_multiple_errors() {
        let errors = parse_errors(
            "local a = @\nlocal b = 1\nlocal c = ?\nlocal d = 2\n",
            Dialect::Lua51,
        );
        assert!(errors.len() >= 2, "{errors:?}");
    }

    #[test]
    fn rejects_statements_after_return_in_both_dialects() {
        for dialect in [Dialect::Lua51, Dialect::Luau] {
            let errors = parse_errors("local function f() return 1 local x = 2 end", dialect);
            assert!(
                errors
                    .iter()
                    .any(|m| m.contains("must be the last statement")),
                "{dialect:?}: {errors:?}"
            );
        }
    }

    #[test]
    fn lua51_break_must_be_last_but_luau_is_permissive() {
        let src = "while true do break local x = 1 end";
        let errors = parse_errors(src, Dialect::Lua51);
        assert!(
            errors
                .iter()
                .any(|m| m.contains("must be the last statement")),
            "{errors:?}"
        );
        let out = parse(src, Dialect::Luau);
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    }

    #[test]
    fn rejects_invalid_assignment_targets() {
        let errors = parse_errors("f() = 1", Dialect::Lua51);
        assert!(
            errors.iter().any(|m| m.contains("cannot assign")),
            "{errors:?}"
        );
        let errors = parse_errors("(a) = 1", Dialect::Lua51);
        assert!(!errors.is_empty());
        let errors = parse_errors("local x = 1\nx + 2\n", Dialect::Lua51);
        assert!(
            errors
                .iter()
                .any(|m| m.contains("only function calls and assignments")),
            "{errors:?}"
        );
    }

    #[test]
    fn error_recovery_continues_after_bad_statement() {
        let out = parse("local a = 1\nlocal = 2\nlocal b = 3\n", Dialect::Lua51);
        let errors: Vec<_> = out.diagnostics.iter().filter(|d| d.is_error()).collect();
        assert_eq!(errors.len(), 1, "{:?}", out.diagnostics);
        // Two valid statements survived recovery.
        assert_eq!(out.chunk.block.stmts.len(), 2);
    }

    #[test]
    fn deep_nesting_is_guarded() {
        let src = format!("local x = {}1{}", "(".repeat(500), ")".repeat(500));
        let errors = parse_errors(&src, Dialect::Lua51);
        assert!(
            errors.iter().any(|m| m.contains("nesting is too deep")),
            "{errors:?}"
        );
    }

    // ---------------- Luau syntax ----------------

    #[test]
    fn luau_type_annotations() {
        let src = r#"
type Point = { x: number, y: number }
export type Callback<T> = (value: T, index: number) -> boolean
type Maybe<T> = T?
type Handler = (a: string) -> (number, string)
type WithGeneric = Map<string, Array<number>>
type Nested = Foo<Bar<Baz<number>>>
type Mixed = (number | string) & { id: number }
type Pack = { ...number }
type Opt = { [string]: number? }
type Lit = "hello" | "world" | true | false | nil
type Fn = <T>(T) -> T
type T2 = typeof(setmetatable)

local x: number = 1
local y: string, z: boolean = "a", true
local function id<T>(value: T): T
    return value
end
function mod.fn(a: number, b: string?, ...: any): (number, string)
    return a, b
end
local f: (number) -> string = function(n: number): string
    return tostring(n)
end
local t = { a = 1 } :: any
"#;
        let chunk = parse_ok(src, Dialect::Luau);
        assert!(chunk.block.stmts.len() >= 10);
        // Check nested generics split correctly: Foo<Bar<Baz<number>>>
        let aliases: Vec<_> = chunk
            .block
            .stmts
            .iter()
            .filter_map(|s| match &s.kind {
                StmtKind::TypeAlias { name, value, .. } => Some((name.clone(), value.clone())),
                _ => None,
            })
            .collect();
        let nested = aliases.iter().find(|(n, _)| n == "Nested").unwrap();
        match &nested.1.kind {
            TypeKind::Named(named) => {
                assert_eq!(named.path, vec!["Foo"]);
                assert_eq!(named.generics.len(), 1);
                match &named.generics[0].kind {
                    TypeKind::Named(inner) => {
                        assert_eq!(inner.path, vec!["Bar"]);
                        assert_eq!(inner.generics.len(), 1);
                    }
                    other => panic!("{other:?}"),
                }
            }
            other => panic!("{other:?}"),
        }
        let (callback_generics, callback_value) = chunk
            .block
            .stmts
            .iter()
            .find_map(|s| match &s.kind {
                StmtKind::TypeAlias {
                    name,
                    generics,
                    value,
                    ..
                } if name == "Callback" => Some((generics, value)),
                _ => None,
            })
            .expect("Callback alias");
        assert_eq!(callback_generics.len(), 1);
        match &callback_value.kind {
            TypeKind::Function {
                generics, params, ..
            } => {
                assert!(generics.is_empty());
                assert_eq!(params.len(), 2);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn luau_type_annotation_followed_by_equals_without_space() {
        let chunk = parse_ok("local x: Foo<T>= 1", Dialect::Luau);
        match &chunk.block.stmts[0].kind {
            StmtKind::Local { names, values } => {
                assert!(names[0].type_annotation.is_some());
                assert_eq!(values.len(), 1);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn luau_compound_assignment() {
        let chunk = parse_ok(
            "x += 1\nx -= 2\nx *= 3\nx /= 4\nx //= 5\nx %= 6\nx ^= 7\ns ..= 'a'\nt.x += 1",
            Dialect::Luau,
        );
        let ops: Vec<_> = chunk
            .block
            .stmts
            .iter()
            .filter_map(|s| match &s.kind {
                StmtKind::Assign { op: Some(op), .. } => Some(*op),
                _ => None,
            })
            .collect();
        assert_eq!(ops.len(), 9);
        assert_eq!(ops[0], artex_ast::CompoundOp::Add);
        assert_eq!(ops[7], artex_ast::CompoundOp::Concat);
    }

    #[test]
    fn luau_if_expression() {
        let chunk = parse_ok(
            "local x = if b then a else c\nlocal y = if c then a + b else d\ny = if x > 0 then 1 else 3\nlocal z = `{if b then a else c}`",
            Dialect::Luau,
        );
        assert_eq!(chunk.block.stmts.len(), 4);
    }

    #[test]
    fn luau_if_expression_structure() {
        let chunk = parse_ok("local x = if cond then a + 1 else b * 2", Dialect::Luau);
        let expr = first_expr(&chunk);
        match &expr.kind {
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                assert!(matches!(cond.kind, ExprKind::Name(_)));
                assert!(matches!(
                    then_expr.kind,
                    ExprKind::Binary {
                        op: artex_ast::BinOp::Add,
                        ..
                    }
                ));
                assert!(matches!(
                    else_expr.kind,
                    ExprKind::Binary {
                        op: artex_ast::BinOp::Mul,
                        ..
                    }
                ));
            }
            other => panic!("{other:?}"),
        }
        // Nested if-expression in the else branch.
        let chunk = parse_ok(
            "local x = if b then a else if d then c else e",
            Dialect::Luau,
        );
        let expr = first_expr(&chunk);
        match &expr.kind {
            ExprKind::IfExpr { else_expr, .. } => {
                assert!(matches!(else_expr.kind, ExprKind::IfExpr { .. }));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn luau_continue_is_contextual() {
        let chunk = parse_ok(
            "for i = 1, 10 do\n  if i % 2 == 0 then continue end\n  print(i)\nend\nlocal continue = 1\ncontinue = continue + 1\nlocal type = 2\ntype = type + 1\nlocal export = 3\nexport = export + 1\n",
            Dialect::Luau,
        );
        let has_continue = chunk
            .block
            .stmts
            .iter()
            .any(|s| matches!(s.kind, StmtKind::NumericFor { .. }));
        assert!(has_continue);
        // `continue`, `type`, `export` used as variables parse as assignments.
        let assignments = chunk
            .block
            .stmts
            .iter()
            .filter(|s| matches!(s.kind, StmtKind::Assign { .. }))
            .count();
        assert_eq!(assignments, 3);
    }

    #[test]
    fn luau_continue_as_call_and_field() {
        let chunk = parse_ok(
            "continue()\ncontinue.x = 1\ncontinue[1] = 2\n",
            Dialect::Luau,
        );
        assert!(matches!(chunk.block.stmts[0].kind, StmtKind::Call(_)));
        assert!(matches!(chunk.block.stmts[1].kind, StmtKind::Assign { .. }));
    }

    #[test]
    fn luau_interpolated_strings() {
        let chunk = parse_ok(
            r#"local name = "world"
local s = `hello {name}, {1 + 2} and {f({a = 1})}!`
local t = `no interpolation`
local u = `escaped \{ braces \} and \` ticks`
local v = `{a}{b}`
"#,
            Dialect::Luau,
        );
        let s = match &chunk.block.stmts[1].kind {
            StmtKind::Local { values, .. } => &values[0],
            other => panic!("{other:?}"),
        };
        let ExprKind::InterpolatedString(segments) = &s.kind else {
            panic!("expected interpolated string");
        };
        assert_eq!(segments.len(), 7);
        assert!(
            matches!(&segments[1], artex_ast::InterpSegment::Expr(e) if matches!(e.kind, ExprKind::Name(_)))
        );
        // Escaped braces stay literal.
        let u = match &chunk.block.stmts[3].kind {
            StmtKind::Local { values, .. } => &values[0],
            other => panic!("{other:?}"),
        };
        match &u.kind {
            ExprKind::InterpolatedString(segments) => {
                assert_eq!(segments.len(), 1);
                match &segments[0] {
                    artex_ast::InterpSegment::Text(text) => {
                        assert_eq!(text, b"escaped { braces } and ` ticks");
                    }
                    other => panic!("{other:?}"),
                }
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn luau_generalized_iteration() {
        let chunk = parse_ok(
            "for i, v in t do print(i, v) end\nfor k in {1, 2, 3} do print(k) end",
            Dialect::Luau,
        );
        assert!(matches!(
            chunk.block.stmts[0].kind,
            StmtKind::GenericFor { .. }
        ));
        assert!(matches!(
            chunk.block.stmts[1].kind,
            StmtKind::GenericFor { .. }
        ));
    }

    #[test]
    fn luau_type_assertion_precedence() {
        let chunk = parse_ok("local x = a :: number + b :: string", Dialect::Luau);
        let expr = first_expr(&chunk);
        match &expr.kind {
            ExprKind::Binary {
                op: artex_ast::BinOp::Add,
                left,
                right,
            } => {
                assert!(matches!(left.kind, ExprKind::TypeAssertion { .. }));
                assert!(matches!(right.kind, ExprKind::TypeAssertion { .. }));
            }
            other => panic!("{other:?}"),
        }
        let chunk = parse_ok("local x = (a :: any).b", Dialect::Luau);
        let expr = first_expr(&chunk);
        assert!(matches!(expr.kind, ExprKind::Field { .. }));
    }

    #[test]
    fn luau_generic_function_type() {
        let chunk = parse_ok(
            "type Mapper = <T, U...>(T, U...) -> (T, U...)\nlocal m: <T>(T) -> T = function(x) return x end",
            Dialect::Luau,
        );
        assert_eq!(chunk.block.stmts.len(), 2);
    }

    #[test]
    fn luau_typeof_type_with_expression() {
        let chunk = parse_ok("type T = typeof(f(1, {a = 2}))\n", Dialect::Luau);
        match &chunk.block.stmts[0].kind {
            StmtKind::TypeAlias { value, .. } => {
                assert!(matches!(value.kind, TypeKind::Typeof(_)));
            }
            other => panic!("{other:?}"),
        }
    }

    // ---------------- Dialect detection ----------------

    #[test]
    fn detects_lua51_and_luau() {
        assert_eq!(detect_dialect("local x = 1\nprint(x)"), Dialect::Lua51);
        assert_eq!(detect_dialect("local x: number = 1"), Dialect::Luau);
        assert_eq!(detect_dialect("x += 1"), Dialect::Luau);
        assert_eq!(
            detect_dialect("for i = 1, 10 do if i == 2 then continue end end"),
            Dialect::Luau
        );
        assert_eq!(detect_dialect("local s = `hi {name}`"), Dialect::Luau);
        assert_eq!(detect_dialect("type Foo = number"), Dialect::Luau);
        assert_eq!(detect_dialect("local x = y :: any"), Dialect::Luau);
        assert_eq!(
            detect_dialect("local x = if b then a else c"),
            Dialect::Luau
        );
        // Method calls must not be mistaken for type annotations.
        assert_eq!(detect_dialect("local s = obj:method(1)"), Dialect::Lua51);
        assert_eq!(detect_dialect("local s = f(a:b())"), Dialect::Lua51);
    }

    #[test]
    fn spans_point_into_source() {
        let src = "local abc = 1 + 2";
        let out = parse(src, Dialect::Lua51);
        let stmt = &out.chunk.block.stmts[0];
        assert_eq!(
            &src[stmt.span.start_usize()..stmt.span.end_usize()],
            "local abc = 1 + 2"
        );
    }
}
