//! Semantic analysis: lexical scopes, symbol table, reference resolution and
//! upvalue tracking.
//!
//! The analyzer walks the AST produced by `artex-parser` and builds a
//! [`SemanticModel`] that later stages (renaming, transformations, the VM)
//! rely on:
//!
//! * Every local variable, parameter, loop variable and implicit `self` gets a
//!   unique [`SymbolId`] with its declaration span, scope and function depth.
//! * Every identifier occurrence is recorded as a [`Reference`] resolved to a
//!   local symbol or flagged as a global. Type-only references inside
//!   `typeof(...)` annotations are recorded too, because renaming a variable
//!   must also update those occurrences.
//! * Symbols captured by nested functions are marked `captured`, and every
//!   function scope lists the upvalues it needs transitively.
//! * Semantic errors are reported as diagnostics: `break`/`continue` outside
//!   loops and `...` outside vararg functions.

use std::collections::HashSet;

use artex_ast::*;
use artex_diagnostics::{Diagnostic, Dialect, Span};

pub type ScopeId = usize;
pub type SymbolId = usize;

/// The kind of a lexical scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    /// The top-level chunk.
    File,
    /// A function body (parameters and body locals live here).
    Function,
    /// A `do ... end` or branch block.
    Block,
    /// A loop scope (numeric/generic `for` variables).
    Loop,
    /// A `repeat ... until` body; its locals are visible in the condition.
    RepeatBlock,
}

/// A lexical scope node in the scope graph.
#[derive(Clone, Debug)]
pub struct Scope {
    pub id: ScopeId,
    pub parent: Option<ScopeId>,
    pub kind: ScopeKind,
    pub span: Span,
    /// Symbols declared directly in this scope, in declaration order.
    pub symbols: Vec<SymbolId>,
    /// Symbols from enclosing functions captured by this function scope, in
    /// order of first capture. Empty for non-function scopes.
    pub upvalues: Vec<SymbolId>,
    /// Nesting depth in function boundaries (file scope = 0).
    pub func_depth: u32,
}

/// The kind of a declared symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    Local,
    Parameter,
    LoopVariable,
    LocalFunction,
    /// The implicit `self` parameter of a `function a:b()` declaration.
    ImplicitSelf,
}

impl SymbolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SymbolKind::Local => "local",
            SymbolKind::Parameter => "parameter",
            SymbolKind::LoopVariable => "loop variable",
            SymbolKind::LocalFunction => "local function",
            SymbolKind::ImplicitSelf => "implicit self",
        }
    }
}

/// A declared local symbol.
#[derive(Clone, Debug)]
pub struct Symbol {
    pub id: SymbolId,
    pub name: String,
    pub kind: SymbolKind,
    pub decl_span: Span,
    pub scope: ScopeId,
    /// Function nesting depth of the declaring scope.
    pub func_depth: u32,
    /// True when a nested function captures this symbol.
    pub captured: bool,
    /// Spans of every identifier occurrence that refers to this symbol
    /// (declaration is not included).
    pub references: Vec<Span>,
}

/// How an identifier occurrence uses its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceKind {
    Read,
    Write,
    /// Both read and written, e.g. `x += 1`.
    ReadWrite,
}

impl ReferenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ReferenceKind::Read => "read",
            ReferenceKind::Write => "write",
            ReferenceKind::ReadWrite => "read+write",
        }
    }
}

/// Resolution result of an identifier occurrence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolved {
    Local(SymbolId),
    Global,
}

/// An identifier occurrence in the program.
#[derive(Clone, Debug)]
pub struct Reference {
    pub name: String,
    pub span: Span,
    pub target: Resolved,
    pub kind: ReferenceKind,
    /// True when the reference crosses a function boundary (upvalue access).
    pub is_upvalue: bool,
}

/// The result of semantic analysis.
#[derive(Clone, Debug, Default)]
pub struct SemanticModel {
    pub scopes: Vec<Scope>,
    pub symbols: Vec<Symbol>,
    pub references: Vec<Reference>,
    pub diagnostics: Vec<Diagnostic>,
    /// Number of function bodies in the program (named and anonymous).
    pub function_count: usize,
}

impl SemanticModel {
    /// All global names referenced by the program, in order of first use.
    pub fn global_names(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut names = Vec::new();
        for reference in &self.references {
            if reference.target == Resolved::Global && seen.insert(reference.name.as_str()) {
                names.push(reference.name.clone());
            }
        }
        names
    }

    /// Total number of upvalue bindings across all function scopes.
    pub fn upvalue_count(&self) -> usize {
        self.scopes
            .iter()
            .filter(|s| s.kind == ScopeKind::Function)
            .map(|s| s.upvalues.len())
            .sum()
    }

    /// Number of function-scope nodes (should equal `function_count`).
    pub fn function_scope_count(&self) -> usize {
        self.scopes
            .iter()
            .filter(|s| s.kind == ScopeKind::Function)
            .count()
    }

    /// Find the reference recorded at exactly `span`.
    pub fn reference_at(&self, span: Span) -> Option<&Reference> {
        self.references.iter().find(|r| r.span == span)
    }

    /// Find the symbol resolved at exactly `span`.
    pub fn resolve_at(&self, span: Span) -> Option<&Reference> {
        self.reference_at(span)
    }

    pub fn symbol(&self, id: SymbolId) -> Option<&Symbol> {
        self.symbols.get(id)
    }

    pub fn scope(&self, id: ScopeId) -> Option<&Scope> {
        self.scopes.get(id)
    }
}

/// Run semantic analysis over `chunk` for the given dialect.
pub fn analyze(chunk: &Chunk, dialect: Dialect) -> SemanticModel {
    let mut analyzer = Analyzer::new(dialect);
    analyzer.analyze_chunk(chunk);
    analyzer.finish()
}

struct Analyzer {
    scopes: Vec<Scope>,
    symbols: Vec<Symbol>,
    references: Vec<Reference>,
    diagnostics: Vec<Diagnostic>,
    scope_stack: Vec<ScopeId>,
    func_stack: Vec<ScopeId>,
    loop_depth: usize,
    vararg_stack: Vec<bool>,
    function_count: usize,
    dialect: Dialect,
}

impl Analyzer {
    fn new(dialect: Dialect) -> Analyzer {
        Analyzer {
            scopes: Vec::new(),
            symbols: Vec::new(),
            references: Vec::new(),
            diagnostics: Vec::new(),
            scope_stack: Vec::new(),
            func_stack: Vec::new(),
            loop_depth: 0,
            // The main chunk is a vararg function in Lua 5.1 and Luau, so
            // `...` is legal at the top level.
            vararg_stack: vec![true],
            function_count: 0,
            dialect,
        }
    }

    fn finish(self) -> SemanticModel {
        SemanticModel {
            scopes: self.scopes,
            symbols: self.symbols,
            references: self.references,
            diagnostics: self.diagnostics,
            function_count: self.function_count,
        }
    }

    // ------------------------------------------------------------------
    // Scope helpers
    // ------------------------------------------------------------------

    fn current_scope(&self) -> ScopeId {
        *self
            .scope_stack
            .last()
            .expect("scope stack always contains at least the file scope")
    }

    fn current_func_depth(&self) -> u32 {
        self.scopes[self.current_scope()].func_depth
    }

    fn push_scope(&mut self, kind: ScopeKind, span: Span) -> ScopeId {
        let parent = self.scope_stack.last().copied();
        let parent_depth = parent.map(|p| self.scopes[p].func_depth).unwrap_or(0);
        let func_depth = match kind {
            ScopeKind::File => 0,
            ScopeKind::Function => parent_depth + 1,
            _ => parent_depth,
        };
        let id = self.scopes.len();
        self.scopes.push(Scope {
            id,
            parent,
            kind,
            span,
            symbols: Vec::new(),
            upvalues: Vec::new(),
            func_depth,
        });
        self.scope_stack.push(id);
        id
    }

    fn pop_scope(&mut self) {
        self.scope_stack.pop();
    }

    fn declare(&mut self, name: &str, span: Span, kind: SymbolKind) -> SymbolId {
        let scope = self.current_scope();
        let func_depth = self.scopes[scope].func_depth;
        let id = self.symbols.len();
        self.symbols.push(Symbol {
            id,
            name: name.to_string(),
            kind,
            decl_span: span,
            scope,
            func_depth,
            captured: false,
            references: Vec::new(),
        });
        self.scopes[scope].symbols.push(id);
        id
    }

    /// Resolve an identifier occurrence and record a reference.
    fn resolve(&mut self, name: &str, span: Span, kind: ReferenceKind) {
        let current_depth = self.current_func_depth();
        let mut found: Option<SymbolId> = None;
        for scope_id in self.scope_stack.iter().rev() {
            let scope = &self.scopes[*scope_id];
            if let Some(&symbol_id) = scope
                .symbols
                .iter()
                .rev()
                .find(|&&id| self.symbols[id].name == name)
            {
                found = Some(symbol_id);
                break;
            }
        }
        match found {
            Some(symbol_id) => {
                let def_depth = self.symbols[symbol_id].func_depth;
                let is_upvalue = def_depth < current_depth;
                if is_upvalue {
                    self.symbols[symbol_id].captured = true;
                    // Every function scope between the use site and the
                    // defining function needs this upvalue, transitively.
                    for &func_scope_id in &self.func_stack {
                        let func_scope = &mut self.scopes[func_scope_id];
                        if func_scope.kind == ScopeKind::Function
                            && func_scope.func_depth > def_depth
                            && !func_scope.upvalues.contains(&symbol_id)
                        {
                            func_scope.upvalues.push(symbol_id);
                        }
                    }
                }
                self.symbols[symbol_id].references.push(span);
                self.references.push(Reference {
                    name: name.to_string(),
                    span,
                    target: Resolved::Local(symbol_id),
                    kind,
                    is_upvalue,
                });
            }
            None => {
                self.references.push(Reference {
                    name: name.to_string(),
                    span,
                    target: Resolved::Global,
                    kind,
                    is_upvalue: false,
                });
            }
        }
    }

    fn error(&mut self, message: impl Into<String>, span: Span) {
        self.diagnostics.push(Diagnostic::error(message, span));
    }

    // ------------------------------------------------------------------
    // Statements
    // ------------------------------------------------------------------

    fn analyze_chunk(&mut self, chunk: &Chunk) {
        self.push_scope(ScopeKind::File, chunk.span);
        self.analyze_statements(&chunk.block.stmts);
        self.pop_scope();
    }

    fn analyze_statements(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            self.analyze_statement(stmt);
        }
    }

    fn analyze_block(&mut self, block: &Block) {
        self.push_scope(ScopeKind::Block, block.span);
        self.analyze_statements(&block.stmts);
        self.pop_scope();
    }

    fn analyze_statement(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Local { names, values } => {
                // RHS is evaluated in the enclosing scope before the new
                // locals come into existence (`local x = x`).
                for value in values {
                    self.analyze_expr(value);
                }
                for local in names {
                    if let Some(ty) = &local.type_annotation {
                        self.analyze_type_expr(ty);
                    }
                }
                for local in names {
                    self.declare(&local.name, local.span, SymbolKind::Local);
                }
            }
            StmtKind::Assign {
                targets,
                values,
                op,
            } => {
                for value in values {
                    self.analyze_expr(value);
                }
                for target in targets {
                    let kind = if op.is_some() {
                        ReferenceKind::ReadWrite
                    } else {
                        ReferenceKind::Write
                    };
                    self.analyze_assignment_target(target, kind);
                }
            }
            StmtKind::Call(expr) => self.analyze_expr(expr),
            StmtKind::Do(block) => self.analyze_block(block),
            StmtKind::While { cond, body } => {
                self.analyze_expr(cond);
                self.push_scope(ScopeKind::Block, body.span);
                self.loop_depth += 1;
                self.analyze_statements(&body.stmts);
                self.loop_depth -= 1;
                self.pop_scope();
            }
            StmtKind::Repeat { body, cond } => {
                // Locals declared in a repeat body stay visible in `until`.
                self.push_scope(ScopeKind::RepeatBlock, body.span.merge(cond.span));
                self.loop_depth += 1;
                self.analyze_statements(&body.stmts);
                self.loop_depth -= 1;
                self.analyze_expr(cond);
                self.pop_scope();
            }
            StmtKind::NumericFor {
                var,
                start,
                end,
                step,
                body,
            } => {
                self.analyze_expr(start);
                self.analyze_expr(end);
                if let Some(step) = step {
                    self.analyze_expr(step);
                }
                if let Some(ty) = &var.type_annotation {
                    self.analyze_type_expr(ty);
                }
                self.push_scope(ScopeKind::Loop, body.span);
                self.loop_depth += 1;
                self.declare(&var.name, var.span, SymbolKind::LoopVariable);
                self.analyze_statements(&body.stmts);
                self.loop_depth -= 1;
                self.pop_scope();
            }
            StmtKind::GenericFor { vars, iter, body } => {
                for expr in iter {
                    self.analyze_expr(expr);
                }
                for var in vars {
                    if let Some(ty) = &var.type_annotation {
                        self.analyze_type_expr(ty);
                    }
                }
                self.push_scope(ScopeKind::Loop, body.span);
                self.loop_depth += 1;
                for var in vars {
                    self.declare(&var.name, var.span, SymbolKind::LoopVariable);
                }
                self.analyze_statements(&body.stmts);
                self.loop_depth -= 1;
                self.pop_scope();
            }
            StmtKind::If {
                branches,
                else_branch,
            } => {
                for (cond, block) in branches {
                    self.analyze_expr(cond);
                    self.analyze_block(block);
                }
                if let Some(block) = else_branch {
                    self.analyze_block(block);
                }
            }
            StmtKind::FunctionDecl { name, body } => {
                // `function a()` assigns to `a`; `function a.b()` or
                // `function a:b()` reads `a` and writes a field.
                let kind = if name.fields.is_empty() && name.method.is_none() {
                    ReferenceKind::Write
                } else {
                    ReferenceKind::Read
                };
                self.resolve(&name.base, name.base_span, kind);
                let self_span = name.method.as_ref().map(|(_, span)| *span);
                self.analyze_function_body(body, self_span);
            }
            StmtKind::LocalFunction { name, body } => {
                // The local is in scope inside its own body (recursion).
                self.declare(&name.name, name.span, SymbolKind::LocalFunction);
                self.analyze_function_body(body, None);
            }
            StmtKind::Return { values } => {
                for value in values {
                    self.analyze_expr(value);
                }
            }
            StmtKind::Break => {
                if self.loop_depth == 0 {
                    self.error("break outside a loop (no loop to break)", stmt.span);
                }
            }
            StmtKind::Continue => {
                if self.loop_depth == 0 {
                    self.error("continue must be inside a loop", stmt.span);
                }
                if self.dialect != Dialect::Luau {
                    self.error("continue is only supported in Luau", stmt.span);
                }
            }
            StmtKind::TypeAlias { value, .. } => {
                self.analyze_type_expr(value);
            }
        }
    }

    fn analyze_assignment_target(&mut self, target: &Expr, kind: ReferenceKind) {
        match &target.kind {
            ExprKind::Name(name) => self.resolve(name, target.span, kind),
            ExprKind::Field { object, .. } => self.analyze_expr(object),
            ExprKind::Index { object, index } => {
                self.analyze_expr(object);
                self.analyze_expr(index);
            }
            // Parser already rejects other targets; nothing else to do.
            _ => self.analyze_expr(target),
        }
    }

    fn analyze_function_body(&mut self, body: &FunctionBody, self_span: Option<Span>) {
        self.function_count += 1;
        let scope_id = self.push_scope(ScopeKind::Function, body.span);
        self.func_stack.push(scope_id);
        if let Some(span) = self_span {
            // Implicit `self` of a method declaration.
            let decl_span = Span::new(span.start_usize(), span.end_usize());
            let _ = decl_span;
            self.declare("self", body.span, SymbolKind::ImplicitSelf);
        }
        for param in &body.params {
            if let Some(ty) = &param.type_annotation {
                self.analyze_type_expr(ty);
            }
        }
        if let Some(ty) = &body.vararg_type {
            self.analyze_type_expr(ty);
        }
        if let Some(ty) = &body.return_type {
            self.analyze_type_expr(ty);
        }
        for param in &body.params {
            self.declare(&param.name, param.span, SymbolKind::Parameter);
        }
        self.vararg_stack.push(body.is_vararg);
        self.analyze_statements(&body.body.stmts);
        self.vararg_stack.pop();
        self.func_stack.pop();
        self.pop_scope();
    }

    // ------------------------------------------------------------------
    // Expressions and types
    // ------------------------------------------------------------------

    fn analyze_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Nil | ExprKind::Bool(_) | ExprKind::Number { .. } | ExprKind::String(_) => {}
            ExprKind::Vararg => {
                if self.vararg_stack.last() != Some(&true) {
                    self.error("cannot use '...' outside a vararg function", expr.span);
                }
            }
            ExprKind::InterpolatedString(segments) => {
                for segment in segments {
                    if let InterpSegment::Expr(inner) = segment {
                        self.analyze_expr(inner);
                    }
                }
            }
            ExprKind::Name(name) => self.resolve(name, expr.span, ReferenceKind::Read),
            ExprKind::Function(body) => self.analyze_function_body(body, None),
            ExprKind::Table(fields) => {
                for field in fields {
                    match field {
                        TableField::Array(value) => self.analyze_expr(value),
                        TableField::Named { value, .. } => self.analyze_expr(value),
                        TableField::Indexed { key, value } => {
                            self.analyze_expr(key);
                            self.analyze_expr(value);
                        }
                    }
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.analyze_expr(left);
                self.analyze_expr(right);
            }
            ExprKind::Unary { operand, .. } => self.analyze_expr(operand),
            ExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.analyze_expr(cond);
                self.analyze_expr(then_expr);
                self.analyze_expr(else_expr);
            }
            ExprKind::Field { object, .. } => self.analyze_expr(object),
            ExprKind::Index { object, index } => {
                self.analyze_expr(object);
                self.analyze_expr(index);
            }
            ExprKind::Call { func, args, .. } => {
                self.analyze_expr(func);
                for arg in args {
                    self.analyze_expr(arg);
                }
            }
            ExprKind::MethodCall { object, args, .. } => {
                self.analyze_expr(object);
                for arg in args {
                    self.analyze_expr(arg);
                }
            }
            ExprKind::Paren(inner) => self.analyze_expr(inner),
            ExprKind::TypeAssertion { expr, ty } => {
                self.analyze_expr(expr);
                self.analyze_type_expr(ty);
            }
        }
    }

    /// Type expressions are erased at runtime, but `typeof(expr)` contains
    /// real value references that must be resolved (and later renamed).
    fn analyze_type_expr(&mut self, ty: &TypeExpr) {
        match &ty.kind {
            TypeKind::Named(named) => {
                for generic in &named.generics {
                    self.analyze_type_expr(generic);
                }
            }
            TypeKind::StringLit(_) | TypeKind::BoolLit(_) | TypeKind::Nil => {}
            TypeKind::Typeof(inner) => self.analyze_expr(inner),
            TypeKind::Optional(inner)
            | TypeKind::Variadic(inner)
            | TypeKind::GenericPack(inner) => self.analyze_type_expr(inner),
            TypeKind::Union(items) | TypeKind::Intersection(items) | TypeKind::Tuple(items) => {
                for item in items {
                    self.analyze_type_expr(item);
                }
            }
            TypeKind::Function {
                params, returns, ..
            } => {
                for param in params {
                    self.analyze_type_expr(param);
                }
                self.analyze_type_expr(returns);
            }
            TypeKind::Table(fields) => {
                for field in fields {
                    match field {
                        TypeField::Named { ty, .. } | TypeField::Array(ty) => {
                            self.analyze_type_expr(ty)
                        }
                        TypeField::Indexer { key, value } => {
                            self.analyze_type_expr(key);
                            self.analyze_type_expr(value);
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
    use artex_diagnostics::is_clean;
    use artex_parser::parse;

    fn model(src: &str, dialect: Dialect) -> (SemanticModel, artex_ast::Chunk) {
        let parsed = parse(src, dialect);
        assert!(
            is_clean(&parsed.diagnostics),
            "parse errors for {src:?}: {:?}",
            parsed.diagnostics
        );
        let model = analyze(&parsed.chunk, dialect);
        (model, parsed.chunk)
    }

    fn analyze_errors(src: &str, dialect: Dialect) -> Vec<String> {
        let parsed = parse(src, dialect);
        let model = analyze(&parsed.chunk, dialect);
        model.diagnostics.into_iter().map(|d| d.message).collect()
    }

    /// Find the target of the reference at the first occurrence of `needle`
    /// (byte offset search starting from `from`).
    fn resolve_offset(model: &SemanticModel, src: &str, offset: usize) -> Resolved {
        let reference = model
            .references
            .iter()
            .find(|r| r.span.start_usize() == offset)
            .unwrap_or_else(|| {
                panic!(
                    "no reference recorded at offset {offset} ({:?})",
                    &src[offset..offset + 8.min(src.len() - offset)]
                )
            });
        reference.target
    }

    #[test]
    fn scopes_and_shadowing() {
        let src = "local x = 1\ndo\n  local x = 2\n  print(x)\nend\nprint(x)\n";
        let (model, _) = model(src, Dialect::Lua51);
        assert!(model.diagnostics.is_empty());
        let first_x = &model.symbols[0];
        let second_x = &model.symbols[1];
        assert_eq!(first_x.name, "x");
        assert_eq!(second_x.name, "x");
        assert_ne!(first_x.scope, second_x.scope);
        // print(x) inside do-block refers to the inner x (offset of inner call).
        let inner_print_arg = src.find("print(x)").unwrap() + "print(".len();
        assert_eq!(
            resolve_offset(&model, src, inner_print_arg),
            Resolved::Local(1)
        );
        // Outer print(x) refers to the outer x.
        let outer_arg = src.rfind("print(x)").unwrap() + "print(".len();
        assert_eq!(resolve_offset(&model, src, outer_arg), Resolved::Local(0));
        // Globals are recorded but not declared.
        assert_eq!(model.global_names(), vec!["print".to_string()]);
        // Scope graph: file -> block.
        assert_eq!(model.scopes.len(), 2);
        assert_eq!(model.scopes[0].kind, ScopeKind::File);
        assert_eq!(model.scopes[1].kind, ScopeKind::Block);
        assert_eq!(model.scopes[1].parent, Some(0));
    }

    #[test]
    fn local_rhs_resolves_before_declaration() {
        let src = "local x = 1\nlocal x = x\n";
        let (model, _) = model(src, Dialect::Lua51);
        let rhs_x = src.rfind("x\n").unwrap();
        assert_eq!(resolve_offset(&model, src, rhs_x), Resolved::Local(0));
        assert_eq!(model.symbols.len(), 2);
    }

    #[test]
    fn upvalues_are_tracked_and_transitive() {
        let src = r#"
local function outer()
    local count = 0
    local function mid()
        local function inner()
            count = count + 1
            return count
        end
        return inner
    end
    return mid
end
"#;
        let (model, _) = model(src, Dialect::Lua51);
        assert!(model.diagnostics.is_empty());
        let count = model
            .symbols
            .iter()
            .find(|s| s.name == "count")
            .expect("count symbol");
        assert!(count.captured, "count must be marked captured");
        // Every function scope between the use and the definition carries the
        // upvalue: inner (depth 3), mid (depth 2).
        let count_id = count.id;
        let with_upvalue: Vec<u32> = model
            .scopes
            .iter()
            .filter(|s| s.kind == ScopeKind::Function && s.upvalues.contains(&count_id))
            .map(|s| s.func_depth)
            .collect();
        assert_eq!(with_upvalue, vec![2, 3]);
        // The references to count are upvalue references.
        let count_refs: Vec<&Reference> = model
            .references
            .iter()
            .filter(|r| r.name == "count")
            .collect();
        assert_eq!(count_refs.len(), 3);
        assert!(count_refs.iter().all(|r| r.is_upvalue));
        let assignment = src.find("count = count + 1").unwrap();
        let target = model
            .reference_at(Span::new(assignment, assignment + "count".len()))
            .expect("assignment target reference");
        assert_eq!(target.kind, ReferenceKind::Write);
        let rhs = assignment + "count = ".len();
        let value = model
            .reference_at(Span::new(rhs, rhs + "count".len()))
            .expect("assignment value reference");
        assert_eq!(value.kind, ReferenceKind::Read);
        assert_eq!(model.function_count, 3);
    }

    #[test]
    fn repeat_condition_sees_body_locals() {
        let src = "repeat\n  local done = check()\nuntil done\n";
        let (model, _) = model(src, Dialect::Lua51);
        let done = &model.symbols[0];
        assert_eq!(done.name, "done");
        // `until done` resolves to the body local (not a global).
        let until_done = src.rfind("done").unwrap();
        assert_eq!(resolve_offset(&model, src, until_done), Resolved::Local(0));
        assert!(model.global_names().contains(&"check".to_string()));
    }

    #[test]
    fn loop_variables_are_scoped_to_the_loop() {
        let src = "for i = 1, 3 do print(i) end\nprint(i)\n";
        let (model, _) = model(src, Dialect::Lua51);
        let i_symbol = &model.symbols[0];
        assert_eq!(i_symbol.kind, SymbolKind::LoopVariable);
        let inside = src.find("print(i)").unwrap() + "print(".len();
        assert_eq!(resolve_offset(&model, src, inside), Resolved::Local(0));
        let outside = src.rfind("print(i)").unwrap() + "print(".len();
        assert_eq!(resolve_offset(&model, src, outside), Resolved::Global);
    }

    #[test]
    fn generic_for_declares_all_variables() {
        let src = "for k, v in pairs(t) do print(k, v) end";
        let (model, _) = model(src, Dialect::Lua51);
        let names: Vec<&str> = model.symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["k", "v"]);
        assert!(model
            .symbols
            .iter()
            .all(|s| s.kind == SymbolKind::LoopVariable));
    }

    #[test]
    fn method_declaration_has_implicit_self() {
        let src = "local t = {}\nfunction t:greet(name)\n  return self.prefix .. name\nend\n";
        let (model, _) = model(src, Dialect::Lua51);
        let self_symbol = model
            .symbols
            .iter()
            .find(|s| s.name == "self")
            .expect("implicit self");
        assert_eq!(self_symbol.kind, SymbolKind::ImplicitSelf);
        let self_use = src.find("self.prefix").unwrap();
        assert_eq!(
            resolve_offset(&model, src, self_use),
            Resolved::Local(self_symbol.id)
        );
        // The base `t` in `function t:greet` is a read reference.
        let base = src.rfind("t:greet").unwrap();
        assert_eq!(resolve_offset(&model, src, base), Resolved::Local(0));
    }

    #[test]
    fn function_declaration_names_are_references() {
        let src = "function global_fn() end\nfunction tbl.method() end\n";
        let (model, _) = model(src, Dialect::Lua51);
        let g = src.find("global_fn").unwrap();
        let reference = model
            .reference_at(Span::new(g, g + "global_fn".len()))
            .unwrap();
        assert_eq!(reference.target, Resolved::Global);
        assert_eq!(reference.kind, ReferenceKind::Write);
        let t = src.find("tbl").unwrap();
        let reference = model.reference_at(Span::new(t, t + 3)).unwrap();
        assert_eq!(reference.target, Resolved::Global);
        assert_eq!(reference.kind, ReferenceKind::Read);
        // `method` is a field name, not a variable reference.
        assert!(!model.references.iter().any(|r| r.name == "method"));
    }

    #[test]
    fn break_and_continue_diagnostics() {
        let errs = analyze_errors("break", Dialect::Lua51);
        assert!(
            errs.iter().any(|m| m.contains("break outside a loop")),
            "{errs:?}"
        );
        let errs = analyze_errors("for i = 1, 2 do break end", Dialect::Lua51);
        assert!(errs.is_empty(), "{errs:?}");
        let errs = analyze_errors("continue", Dialect::Luau);
        assert!(
            errs.iter()
                .any(|m| m.contains("continue must be inside a loop")),
            "{errs:?}"
        );
        let errs = analyze_errors("while true do if x then continue end end", Dialect::Luau);
        assert!(errs.is_empty(), "{errs:?}");
        let errs = analyze_errors("if x then return end break", Dialect::Lua51);
        assert!(
            errs.iter().any(|m| m.contains("break outside a loop")),
            "{errs:?}"
        );
    }

    #[test]
    fn vararg_usage_rules() {
        // Top level and vararg functions allow `...`.
        let errs = analyze_errors("print(...)", Dialect::Lua51);
        assert!(errs.is_empty(), "{errs:?}");
        let errs = analyze_errors("local f = function(...) return ... end", Dialect::Lua51);
        assert!(errs.is_empty(), "{errs:?}");
        // Non-vararg functions do not.
        let errs = analyze_errors("local f = function() return ... end", Dialect::Lua51);
        assert!(
            errs.iter().any(|m| m.contains("outside a vararg function")),
            "{errs:?}"
        );
        let errs = analyze_errors("function f() return ... end", Dialect::Lua51);
        assert!(
            errs.iter().any(|m| m.contains("outside a vararg function")),
            "{errs:?}"
        );
        let errs = analyze_errors(
            "function f(...) return function() return ... end end",
            Dialect::Lua51,
        );
        assert!(
            errs.iter().any(|m| m.contains("outside a vararg function")),
            "{errs:?}"
        );
    }

    #[test]
    fn compound_assignment_is_read_write() {
        let src = "local x = 1\nx += 2\n";
        let (model, _) = model(src, Dialect::Luau);
        let write = src.rfind("x").unwrap();
        let reference = model.reference_at(Span::new(write, write + 1)).unwrap();
        assert_eq!(reference.kind, ReferenceKind::ReadWrite);
        assert_eq!(reference.target, Resolved::Local(0));
    }

    #[test]
    fn typeof_type_references_are_resolved() {
        let src = "local value = 1\ntype T = typeof(value)\nlocal f = function()\n  local y: typeof(value) = 2\n  return y\nend\n";
        let (model, _) = model(src, Dialect::Luau);
        let typeof_value = src.find("typeof(value)").unwrap() + "typeof(".len();
        assert_eq!(
            resolve_offset(&model, src, typeof_value),
            Resolved::Local(0)
        );
        // The second occurrence is inside a nested function: an upvalue.
        let second = src.rfind("typeof(value)").unwrap() + "typeof(".len();
        let reference = model
            .reference_at(Span::new(second, second + "value".len()))
            .unwrap();
        assert_eq!(reference.target, Resolved::Local(0));
        assert!(reference.is_upvalue);
        assert!(model.symbols[0].captured);
        // Type names themselves are not runtime references.
        assert!(!model
            .references
            .iter()
            .any(|r| r.name == "T" || r.name == "typeof"));
    }

    #[test]
    fn local_function_is_visible_in_its_body() {
        let src = "local function fact(n)\n  if n <= 1 then return 1 end\n  return n * fact(n - 1)\nend\n";
        let (model, _) = model(src, Dialect::Lua51);
        let fact_symbol = &model.symbols[0];
        assert_eq!(fact_symbol.kind, SymbolKind::LocalFunction);
        let recursive_call = src.rfind("fact(n - 1)").unwrap();
        assert_eq!(
            resolve_offset(&model, src, recursive_call),
            Resolved::Local(0)
        );
    }

    #[test]
    fn errors_do_not_panic_on_broken_ast() {
        // A parse with errors still yields a partial AST; analysis must be robust.
        let parsed = parse("local = 1\nfor i = 1 do end\n", Dialect::Lua51);
        let model = analyze(&parsed.chunk, Dialect::Lua51);
        assert!(!model.scopes.is_empty());
    }
}
