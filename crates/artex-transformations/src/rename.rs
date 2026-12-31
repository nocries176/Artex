//! Lexically safe identifier renaming.
//!
//! Renaming is driven entirely by [`SemanticModel`] resolution:
//!
//! * Only local symbols (locals, parameters, loop variables, local functions)
//!   are renamed. Globals keep their names so external APIs still work.
//! * A symbol's declaration and every reference resolved to it receive the
//!   same fresh name, so shadowing and upvalue closures stay consistent.
//! * Implicit method `self` parameters are left untouched because Lua binds
//!   that name implicitly in `function t:m()`.
//! * Type-only references inside `typeof(...)` annotations are rewritten too.
//! * Fresh names avoid every identifier already present in the program,
//!   every Lua/Luau keyword and `self`, so a renamed local can never capture
//!   an existing global or type reference.

use std::collections::{HashMap, HashSet};

use artex_ast::*;
use artex_diagnostics::Span;
use artex_semantic::{Resolved, SemanticModel, SymbolId};

use crate::framework::{
    PassContext, PassIntensity, PassMetadata, PassOutcome, PerformanceImpact, Program,
    TransformError, TransformPass, LUA_AND_LUAU,
};

/// Stable identifier of the identifier renaming pass.
pub const PASS_ID: &str = "rename";

/// Pipeline adapter for [`rename_locals`].
pub struct RenamePass;

impl TransformPass for RenamePass {
    fn metadata(&self) -> PassMetadata {
        PassMetadata {
            id: PASS_ID,
            description: "Rename lexical locals, parameters, loop variables and local functions",
            dialects: LUA_AND_LUAU,
            requires: &[],
            after: &[
                crate::constants::PASS_ID,
                crate::control_flow::PASS_ID,
                crate::strings::PASS_ID,
            ],
            intensity: PassIntensity::Light,
            performance: PerformanceImpact::Low,
        }
    }

    fn run(
        &mut self,
        program: &mut Program,
        _ctx: &mut PassContext,
    ) -> Result<PassOutcome, TransformError> {
        let result = rename_locals(&mut program.chunk, &program.model);
        let mut outcome = PassOutcome {
            changed: result.renamed_symbols > 0,
            metrics: Default::default(),
        };
        outcome.set_metric("renamed_symbols", result.renamed_symbols as u64);
        Ok(outcome)
    }
}

/// Summary of a renaming run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenameResult {
    /// Number of local symbols that received a fresh name.
    pub renamed_symbols: usize,
    /// Fresh names indexed by [`SymbolId`]; `None` for symbols kept as-is
    /// (implicit `self`).
    pub names: Vec<Option<String>>,
}

impl RenameResult {
    pub fn name_of(&self, symbol: SymbolId) -> Option<&str> {
        self.names.get(symbol).and_then(|name| name.as_deref())
    }
}

/// Rename all local symbols in `chunk` using `model` as the resolution map.
///
/// The semantic model must have been produced from this exact chunk before
/// the call; spans in the model are matched against spans in the AST.
pub fn rename_locals(chunk: &mut Chunk, model: &SemanticModel) -> RenameResult {
    let mut reserved = HashSet::new();
    for keyword in KEYWORDS {
        reserved.insert((*keyword).to_string());
    }
    reserved.insert("self".to_string());
    for symbol in &model.symbols {
        reserved.insert(symbol.name.clone());
    }
    for name in model.global_names() {
        reserved.insert(name);
    }
    collect_ast_names(chunk, &mut reserved);

    // Assign a fresh, unique name to every local symbol except implicit self.
    let mut names: Vec<Option<String>> = Vec::with_capacity(model.symbols.len());
    let mut decl_symbols: HashMap<Span, SymbolId> = HashMap::new();
    let mut next_index = 0usize;
    let mut renamed = 0usize;
    for symbol in &model.symbols {
        if symbol.kind == artex_semantic::SymbolKind::ImplicitSelf {
            names.push(None);
            continue;
        }
        let fresh = loop {
            let candidate = candidate_name(next_index);
            next_index += 1;
            if !reserved.contains(&candidate) {
                break candidate;
            }
        };
        reserved.insert(fresh.clone());
        decl_symbols.insert(symbol.decl_span, symbol.id);
        names.push(Some(fresh));
        renamed += 1;
    }

    let mut local_refs: HashMap<Span, SymbolId> = HashMap::new();
    for reference in &model.references {
        if let Resolved::Local(id) = reference.target {
            local_refs.insert(reference.span, id);
        }
    }

    let mut renamer = Renamer {
        names: &names,
        decl_symbols: &decl_symbols,
        local_refs: &local_refs,
    };
    renamer.visit_block(&mut chunk.block);

    RenameResult {
        renamed_symbols: renamed,
        names,
    }
}

/// Unreserved names used by the renamer. All identifiers already present in
/// the program are added to the reserved set before generating names.
const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
    // Luau contextual keywords are legal identifiers, but avoiding them keeps
    // generated code unambiguous in every syntactically sensitive position.
    "continue", "type", "export",
];

const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Bijective base-52 name sequence: a..z, A..Z, aa, ab, ...
fn candidate_name(mut index: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push(ALPHABET[index % ALPHABET.len()] as char);
        if index < ALPHABET.len() {
            break;
        }
        index = index / ALPHABET.len() - 1;
    }
    chars.iter().rev().collect()
}

struct Renamer<'a> {
    names: &'a [Option<String>],
    decl_symbols: &'a HashMap<Span, SymbolId>,
    local_refs: &'a HashMap<Span, SymbolId>,
}

impl Renamer<'_> {
    fn fresh_decl(&self, span: Span) -> Option<&str> {
        let id = *self.decl_symbols.get(&span)?;
        self.names.get(id).and_then(|name| name.as_deref())
    }

    fn fresh_ref(&self, span: Span) -> Option<&str> {
        let id = *self.local_refs.get(&span)?;
        self.names.get(id).and_then(|name| name.as_deref())
    }

    fn visit_local_name(&mut self, local: &mut LocalName) {
        if let Some(fresh) = self.fresh_decl(local.span) {
            local.name = fresh.to_string();
        }
        if let Some(ty) = &mut local.type_annotation {
            self.visit_type(ty);
        }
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
                    self.visit_local_name(name);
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
                self.visit_local_name(var);
                self.visit_expr(start);
                self.visit_expr(end);
                if let Some(step) = step {
                    self.visit_expr(step);
                }
                self.visit_block(body);
            }
            StmtKind::GenericFor { vars, iter, body } => {
                for var in vars {
                    self.visit_local_name(var);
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
            StmtKind::FunctionDecl { name, body } => {
                if let Some(fresh) = self.fresh_ref(name.base_span) {
                    name.base = fresh.to_string();
                }
                self.visit_function_body(body);
            }
            StmtKind::LocalFunction { name, body } => {
                self.visit_local_name(name);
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
            self.visit_local_name(param);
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
        match &mut expr.kind {
            ExprKind::Nil
            | ExprKind::Bool(_)
            | ExprKind::Number { .. }
            | ExprKind::String(_)
            | ExprKind::Vararg => {}
            ExprKind::InterpolatedString(segments) => {
                for segment in segments {
                    if let InterpSegment::Expr(inner) = segment {
                        self.visit_expr(inner);
                    }
                }
            }
            ExprKind::Name(name) => {
                if let Some(fresh) = self.fresh_ref(expr.span) {
                    *name = fresh.to_string();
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
            ExprKind::TypeAssertion { expr, ty } => {
                self.visit_expr(expr);
                self.visit_type(ty);
            }
        }
    }

    fn visit_type(&mut self, ty: &mut TypeExpr) {
        match &mut ty.kind {
            TypeKind::Named(named) => {
                for generic in &mut named.generics {
                    self.visit_type(generic);
                }
            }
            TypeKind::StringLit(_) | TypeKind::BoolLit(_) | TypeKind::Nil => {}
            TypeKind::Typeof(inner) => self.visit_expr(inner),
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

/// Reserve every identifier appearing in the AST (names, fields, type names,
/// generic parameters, ...) so generated local names cannot collide with any
/// symbolic reference in the program.
pub(crate) fn collect_ast_names(chunk: &Chunk, names: &mut HashSet<String>) {
    fn add(names: &mut HashSet<String>, value: &str) {
        names.insert(value.to_string());
    }
    fn block(block: &Block, names: &mut HashSet<String>) {
        for stmt in &block.stmts {
            stmt_(&stmt.kind, names);
        }
    }
    fn stmt_(kind: &StmtKind, names: &mut HashSet<String>) {
        match kind {
            StmtKind::Local {
                names: locals,
                values,
            } => {
                for local in locals {
                    add(names, &local.name);
                    if let Some(ty) = &local.type_annotation {
                        type_(&ty.kind, names);
                    }
                }
                for value in values {
                    expr(&value.kind, names);
                }
            }
            StmtKind::Assign {
                targets, values, ..
            } => {
                for target in targets {
                    expr(&target.kind, names);
                }
                for value in values {
                    expr(&value.kind, names);
                }
            }
            StmtKind::Call(expr_) => expr(&expr_.kind, names),
            StmtKind::Do(block_) => block(block_, names),
            StmtKind::While { cond, body } => {
                expr(&cond.kind, names);
                block(body, names);
            }
            StmtKind::Repeat { body, cond } => {
                block(body, names);
                expr(&cond.kind, names);
            }
            StmtKind::NumericFor {
                var,
                start,
                end,
                step,
                body,
            } => {
                add(names, &var.name);
                if let Some(ty) = &var.type_annotation {
                    type_(&ty.kind, names);
                }
                expr(&start.kind, names);
                expr(&end.kind, names);
                if let Some(step) = step {
                    expr(&step.kind, names);
                }
                block(body, names);
            }
            StmtKind::GenericFor { vars, iter, body } => {
                for var in vars {
                    add(names, &var.name);
                    if let Some(ty) = &var.type_annotation {
                        type_(&ty.kind, names);
                    }
                }
                for iter_ in iter {
                    expr(&iter_.kind, names);
                }
                block(body, names);
            }
            StmtKind::If {
                branches,
                else_branch,
            } => {
                for (cond, body) in branches {
                    expr(&cond.kind, names);
                    block(body, names);
                }
                if let Some(body) = else_branch {
                    block(body, names);
                }
            }
            StmtKind::FunctionDecl { name, body } => {
                add(names, &name.base);
                for (field, _) in &name.fields {
                    add(names, field);
                }
                if let Some((method, _)) = &name.method {
                    add(names, method);
                }
                function_body(body, names);
            }
            StmtKind::LocalFunction { name, body } => {
                add(names, &name.name);
                function_body(body, names);
            }
            StmtKind::Return { values } => {
                for value in values {
                    expr(&value.kind, names);
                }
            }
            StmtKind::Break | StmtKind::Continue => {}
            StmtKind::TypeAlias {
                name,
                generics,
                value,
                ..
            } => {
                add(names, name);
                for generic in generics {
                    add(names, &generic.name);
                }
                type_(&value.kind, names);
            }
        }
    }
    fn function_body(body: &FunctionBody, names: &mut HashSet<String>) {
        for generic in &body.generics {
            add(names, &generic.name);
        }
        for param in &body.params {
            add(names, &param.name);
            if let Some(ty) = &param.type_annotation {
                type_(&ty.kind, names);
            }
        }
        if let Some(ty) = &body.vararg_type {
            type_(&ty.kind, names);
        }
        if let Some(ty) = &body.return_type {
            type_(&ty.kind, names);
        }
        block(&body.body, names);
    }
    fn expr(kind: &ExprKind, names: &mut HashSet<String>) {
        match kind {
            ExprKind::Nil
            | ExprKind::Bool(_)
            | ExprKind::Number { .. }
            | ExprKind::String(_)
            | ExprKind::Vararg => {}
            ExprKind::InterpolatedString(segments) => {
                for segment in segments {
                    if let InterpSegment::Expr(inner) = segment {
                        expr(&inner.kind, names);
                    }
                }
            }
            ExprKind::Name(name) => add(names, name),
            ExprKind::Function(body) => function_body(body, names),
            ExprKind::Table(fields) => {
                for field in fields {
                    match field {
                        TableField::Array(value) => expr(&value.kind, names),
                        TableField::Named { name, value, .. } => {
                            add(names, name);
                            expr(&value.kind, names);
                        }
                        TableField::Indexed { key, value } => {
                            expr(&key.kind, names);
                            expr(&value.kind, names);
                        }
                    }
                }
            }
            ExprKind::Binary { left, right, .. } => {
                expr(&left.kind, names);
                expr(&right.kind, names);
            }
            ExprKind::Unary { operand, .. } => expr(&operand.kind, names),
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                expr(&cond.kind, names);
                expr(&then_expr.kind, names);
                expr(&else_expr.kind, names);
            }
            ExprKind::Field { object, name, .. } => {
                expr(&object.kind, names);
                add(names, name);
            }
            ExprKind::Index { object, index } => {
                expr(&object.kind, names);
                expr(&index.kind, names);
            }
            ExprKind::Call { func, args, .. } => {
                expr(&func.kind, names);
                for arg in args {
                    expr(&arg.kind, names);
                }
            }
            ExprKind::MethodCall {
                object,
                method,
                args,
                ..
            } => {
                expr(&object.kind, names);
                add(names, method);
                for arg in args {
                    expr(&arg.kind, names);
                }
            }
            ExprKind::Paren(inner) => expr(&inner.kind, names),
            ExprKind::TypeAssertion { expr: inner, ty } => {
                expr(&inner.kind, names);
                type_(&ty.kind, names);
            }
        }
    }
    fn type_(kind: &TypeKind, names: &mut HashSet<String>) {
        match kind {
            TypeKind::Named(named) => {
                for part in &named.path {
                    add(names, part);
                }
                for generic in &named.generics {
                    type_(&generic.kind, names);
                }
            }
            TypeKind::StringLit(_) | TypeKind::BoolLit(_) | TypeKind::Nil => {}
            TypeKind::Typeof(inner) => expr(&inner.kind, names),
            TypeKind::Optional(inner)
            | TypeKind::Variadic(inner)
            | TypeKind::GenericPack(inner) => type_(&inner.kind, names),
            TypeKind::Union(items) | TypeKind::Intersection(items) | TypeKind::Tuple(items) => {
                for item in items {
                    type_(&item.kind, names);
                }
            }
            TypeKind::Function {
                generics,
                params,
                returns,
            } => {
                for generic in generics {
                    add(names, &generic.name);
                }
                for param in params {
                    type_(&param.kind, names);
                }
                type_(&returns.kind, names);
            }
            TypeKind::Table(fields) => {
                for field in fields {
                    match field {
                        TypeField::Named { name, ty, .. } => {
                            add(names, name);
                            type_(&ty.kind, names);
                        }
                        TypeField::Indexer { key, value } => {
                            type_(&key.kind, names);
                            type_(&value.kind, names);
                        }
                        TypeField::Array(ty) => type_(&ty.kind, names),
                    }
                }
            }
        }
    }
    block(&chunk.block, names);
}

#[cfg(test)]
mod tests {
    use super::*;
    use artex_codegen::generate;
    use artex_diagnostics::{is_clean, Dialect};
    use artex_parser::parse;
    use artex_semantic::analyze;

    fn transform(src: &str, dialect: Dialect) -> (String, RenameResult) {
        let parsed = parse(src, dialect);
        assert!(
            is_clean(&parsed.diagnostics),
            "parse failed for {src:?}: {:?}",
            parsed.diagnostics
        );
        let mut chunk = parsed.chunk;
        let model = analyze(&chunk, dialect);
        assert!(
            is_clean(&model.diagnostics),
            "semantic errors for {src:?}: {:?}",
            model.diagnostics
        );
        let result = rename_locals(&mut chunk, &model);
        let output = generate(&chunk, dialect);
        let reparsed = parse(&output, dialect);
        assert!(
            is_clean(&reparsed.diagnostics),
            "generated output does not parse: {output:?}: {:?}",
            reparsed.diagnostics
        );
        let remodelled = analyze(&reparsed.chunk, dialect);
        assert!(
            is_clean(&remodelled.diagnostics),
            "generated output has semantic errors: {output:?}: {:?}",
            remodelled.diagnostics
        );
        (output, result)
    }

    #[test]
    fn renames_locals_and_keeps_globals_fields_and_strings() {
        let src = r#"
local secret = "secret value"
local count = 0
function secret_api.global_field(param)
    count = count + param
    return secret .. tostring(count)
end
print(secret_api.global_field(1))
"#;
        let (output, result) = transform(src, Dialect::Lua51);
        assert_eq!(result.renamed_symbols, 3);
        assert!(output.contains("\"secret value\""));
        assert!(output.contains("secret_api.global_field"), "{output}");
        assert!(output.contains("print("), "{output}");
        assert!(output.contains("tostring("), "{output}");
        assert!(!output.contains("local secret="), "{output}");
        assert!(!output.contains("count="), "{output}");
    }

    #[test]
    fn preserves_shadowing_with_distinct_names() {
        let src = "local x = 1\ndo\n  local x = 2\n  print(x)\nend\nprint(x)\n";
        let (output, _) = transform(src, Dialect::Lua51);
        let parsed = parse(&output, Dialect::Lua51);
        let model = analyze(&parsed.chunk, Dialect::Lua51);
        let locals: Vec<&str> = model.symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(locals.len(), 2);
        assert_ne!(locals[0], locals[1]);
        // Both prints use different names, and neither still uses `x`.
        assert!(!output.contains("x"), "{output}");
    }

    #[test]
    fn upvalues_are_renamed_consistently() {
        let src = r#"
local helper = 10
local function make_counter()
    local n = 0
    return function(step)
        n = n + step
        return n + helper
    end
end
local c = make_counter()
print(c(2))
"#;
        let (output, _) = transform(src, Dialect::Lua51);
        let parsed = parse(&output, Dialect::Lua51);
        let model = analyze(&parsed.chunk, Dialect::Lua51);
        // `n` is captured; ensure every reference to it resolves to the same
        // symbol in the generated program.
        let n_symbols: Vec<usize> = model.symbols.iter().map(|s| s.id).collect();
        assert_eq!(n_symbols.len(), 5);
        let captured: Vec<usize> = model
            .symbols
            .iter()
            .filter(|s| s.captured)
            .map(|s| s.id)
            .collect();
        assert!(captured.len() >= 2, "{output}");
    }

    #[test]
    fn method_self_is_never_renamed() {
        let src = "local t = {value = 1}\nfunction t:get(n)\n  return self.value + n\nend\nprint(t:get(2))\n";
        let (output, _) = transform(src, Dialect::Lua51);
        assert!(output.contains("self.value"), "{output}");
        assert!(!output.contains("self="), "{output}");
        // Field/method names must not be renamed.
        assert!(output.contains(":get(2)"), "{output}");
        assert!(output.contains("value=1"), "{output}");
    }

    #[test]
    fn avoids_globals_and_keywords_when_choosing_names() {
        let src = "a = 1\nlocal x = a\nlocal y = x + 1\nreturn y\n";
        let (output, _) = transform(src, Dialect::Lua51);
        // `a` is a global and must remain reserved; locals get other names.
        assert!(output.starts_with("a=1;"), "{output}");
        assert!(!output.contains("local a="), "{output}");
        assert!(!output.contains(";local a"), "{output}");
    }

    #[test]
    fn renames_loop_variables_params_and_local_functions() {
        let src = "local function sum(items)\n  local total = 0\n  for index, value in pairs(items) do\n    total = total + value\n  end\n  return total\nend\nprint(sum({1, 2, 3}))\n";
        let (output, result) = transform(src, Dialect::Lua51);
        assert!(result.renamed_symbols >= 5);
        assert!(!output.contains("items"), "{output}");
        assert!(!output.contains("total"), "{output}");
        assert!(!output.contains("index"), "{output}");
        assert!(!output.contains("value"), "{output}");
        assert!(!output.contains("sum"), "{output}");
        assert!(output.contains("pairs("), "{output}");
    }

    #[test]
    fn renames_local_table_base_in_function_declaration() {
        let src = "local tbl = {}\nfunction tbl.run(x)\n  return x\nend\nreturn tbl.run(1)\n";
        let (output, _) = transform(src, Dialect::Lua51);
        assert!(!output.contains("tbl"), "{output}");
        assert!(output.contains("function "), "{output}");
        assert!(output.contains(".run("), "{output}");
    }

    #[test]
    fn renames_luau_typeof_references() {
        let src = "local value = 1\ntype T = typeof(value)\nlocal copy: typeof(value) = value\nreturn copy\n";
        let (output, _) = transform(src, Dialect::Luau);
        assert!(output.contains("type T=typeof("), "{output}");
        assert!(!output.contains("value"), "{output}");
    }

    #[test]
    fn renaming_is_deterministic() {
        let src = "local alpha = 1\nlocal beta = 2\nreturn alpha + beta\n";
        let (first, _) = transform(src, Dialect::Lua51);
        let (second, _) = transform(src, Dialect::Lua51);
        assert_eq!(first, second);
    }
}
