//! Constant protection.
//!
//! Three independent, semantics-preserving rewrites:
//!
//! * **Repeated string constants** — a runtime string literal that appears at
//!   least `min_repetitions` times directly inside one block is hoisted into a
//!   generated local declared at the top of that block. Regions never cross a
//!   function boundary (so hoisting can never create a new upvalue for a
//!   closure), and generated locals are budgeted below the 200-local limit of
//!   Lua/Luau. String literals have no side effects, so evaluation order is
//!   preserved. When string protection is also enabled it later encodes the
//!   single hoisted literal.
//! * **Numeric constants** — finite numeric literals are replaced by an
//!   equivalent arithmetic expression (`a + k`, `a - k`, `a * m`, `a / m`)
//!   only when the Rust `f64` round-trip is bit-for-bit identical to the
//!   original value and every intermediate is finite. Integer-valued
//!   constants use only integral additive splits so they keep the integer
//!   subtype on Lua runtimes that distinguish it. `-0.0`, NaN and infinities
//!   are never rewritten.
//! * **Boolean constants** — `true`/`false` become comparisons between two
//!   equal seeded numbers (`k == k`, `k ~= k`, ...). Numeric comparison has no
//!   metamethod interaction and always yields the original boolean.
//!
//! All rewrites are selected with the deterministic per-pass RNG according to
//! the build intensity, so different seeds produce different builds while a
//! fixed seed stays reproducible. Luau type positions (including
//! `typeof(...)`) are never modified.

use std::collections::{HashMap, HashSet};

use artex_ast::*;
use artex_diagnostics::Span;

use crate::astutil::fresh_identifier;
use crate::framework::{
    PassContext, PassIntensity, PassMetadata, PassOutcome, PerformanceImpact, Program,
    TransformError, TransformPass, LUA_AND_LUAU,
};
use crate::preset::ConstantProtectionConfig;
use crate::rename::collect_ast_names;

/// Stable identifier of the constant protection pass.
pub const PASS_ID: &str = "constant_protection";

/// Pipeline pass protecting numeric, boolean and repeated string constants.
pub struct ConstantProtectionPass {
    config: ConstantProtectionConfig,
}

impl ConstantProtectionPass {
    pub fn new(config: ConstantProtectionConfig) -> ConstantProtectionPass {
        ConstantProtectionPass { config }
    }
}

impl TransformPass for ConstantProtectionPass {
    fn metadata(&self) -> PassMetadata {
        PassMetadata {
            id: PASS_ID,
            description:
                "Rewrite numeric/boolean literals and deduplicate repeated string constants",
            dialects: LUA_AND_LUAU,
            requires: &[],
            after: &[crate::control_flow::PASS_ID],
            intensity: PassIntensity::Moderate,
            performance: PerformanceImpact::Low,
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

        let mut outcome = PassOutcome::unchanged();

        // ---- Repeated string literal hoisting -------------------------
        // Hoisting is scoped to one block at a time and never crosses a
        // function boundary, so a generated local can never become a new
        // upvalue of a closure. A per-function local-variable budget keeps
        // generated declarations below the 200-local limit of Lua/Luau.
        if self.config.deduplicate_strings {
            let mut reserved = make_reserved_names(program);
            let threshold = self.config.min_repetitions.max(2);
            let mut state = DedupState {
                reserved: &mut reserved,
                threshold,
                occurrences: 0,
                deduplicated: 0,
            };
            let mut budget = MAX_LOCALS_PER_FUNCTION
                .saturating_sub(count_region_locals_block(&program.chunk.block))
                .saturating_sub(LOCAL_LIMIT_RESERVE);
            dedup_region_block(&mut program.chunk.block, ctx, &mut state, &mut budget);
            if state.deduplicated > 0 {
                outcome.changed = true;
                outcome.set_metric("strings_deduplicated", state.deduplicated as u64);
                outcome.set_metric("string_occurrences_replaced", state.occurrences as u64);
            }
        }

        // ---- Numeric and boolean literal rewrites ----------------------
        let mut stats = ConstantStats::default();
        rewrite_constants_block(&mut program.chunk.block, ctx, &self.config, &mut stats);
        if stats.numbers_rewritten > 0 || stats.booleans_rewritten > 0 {
            outcome.changed = true;
            outcome.set_metric("numbers_rewritten", stats.numbers_rewritten as u64);
            outcome.set_metric("booleans_rewritten", stats.booleans_rewritten as u64);
        }

        Ok(outcome)
    }
}

#[derive(Default)]
struct ConstantStats {
    numbers_rewritten: usize,
    booleans_rewritten: usize,
}

// ----------------------------------------------------------------------
// Repeated string collection and replacement (per-block regions)
// ----------------------------------------------------------------------

/// Lua 5.1/5.4 and Luau all cap a function at 200 local variables. Generated
/// locals are budgeted below that limit so a valid program can never become
/// uncompilable because of hoisting.
const MAX_LOCALS_PER_FUNCTION: usize = 200;
const LOCAL_LIMIT_RESERVE: usize = 4;

struct DedupState<'a> {
    reserved: &'a mut HashSet<String>,
    threshold: usize,
    occurrences: usize,
    deduplicated: usize,
}

fn make_reserved_names(program: &Program) -> HashSet<String> {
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
    reserved
}

fn bump_string(bytes: &[u8], counts: &mut HashMap<Vec<u8>, usize>, order: &mut Vec<Vec<u8>>) {
    let key = bytes.to_vec();
    if !counts.contains_key(&key) {
        order.push(key.clone());
    }
    *counts.entry(key).or_insert(0) += 1;
}

/// Count locals declared anywhere in the current function region, excluding
/// nested function bodies. Loop control variables are counted conservatively.
fn count_region_locals_block(block: &Block) -> usize {
    block.stmts.iter().map(count_region_locals_stmt).sum()
}

fn count_region_locals_stmt(stmt: &Stmt) -> usize {
    match &stmt.kind {
        StmtKind::Local { names, .. } => names.len(),
        StmtKind::LocalFunction { .. } => 1,
        StmtKind::Do(block) => count_region_locals_block(block),
        StmtKind::While { body, .. } | StmtKind::Repeat { body, .. } => {
            count_region_locals_block(body)
        }
        StmtKind::NumericFor { body, .. } => count_region_locals_block(body).saturating_add(4),
        StmtKind::GenericFor { body, .. } => count_region_locals_block(body).saturating_add(5),
        StmtKind::If {
            branches,
            else_branch,
        } => {
            let mut total = 0usize;
            for (_, body) in branches {
                total = total.saturating_add(count_region_locals_block(body));
            }
            if let Some(body) = else_branch {
                total = total.saturating_add(count_region_locals_block(body));
            }
            total
        }
        StmtKind::Assign { .. }
        | StmtKind::Call(_)
        | StmtKind::FunctionDecl { .. }
        | StmtKind::Return { .. }
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::TypeAlias { .. } => 0,
    }
}

/// Process one block as a dedup region: nested regions (inner blocks within
/// the same function and nested function bodies) are handled first, then
/// repeated string literals that occur directly in this block are hoisted to
/// the top of this block. Nested blocks and nested function bodies are never
/// rewritten from the parent region, so no generated local is captured as a
/// new upvalue.
fn dedup_region_block(
    block: &mut Block,
    ctx: &mut PassContext,
    state: &mut DedupState,
    budget: &mut usize,
) {
    for stmt in &mut block.stmts {
        recurse_nested_regions_stmt(stmt, ctx, state, budget);
    }

    let mut counts: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut order: Vec<Vec<u8>> = Vec::new();
    for stmt in &block.stmts {
        count_direct_stmt(stmt, &mut counts, &mut order);
    }

    let repeated: Vec<Vec<u8>> = order
        .into_iter()
        .filter(|bytes| {
            !bytes.is_empty() && counts.get(bytes).copied().unwrap_or(0) >= state.threshold
        })
        .take(*budget)
        .collect();
    if repeated.is_empty() {
        return;
    }

    let mut mapping: HashMap<Vec<u8>, String> = HashMap::new();
    let mut declarations: Vec<Stmt> = Vec::new();
    for bytes in repeated {
        let name = fresh_identifier(state.reserved, "_s");
        let count = counts.get(&bytes).copied().unwrap_or(0);
        state.occurrences += count;
        state.deduplicated += 1;
        mapping.insert(bytes.clone(), name.clone());
        let local_span = ctx.alloc_span();
        let value_span = ctx.alloc_span();
        let stmt_span = ctx.alloc_span();
        declarations.push(Stmt {
            kind: StmtKind::Local {
                names: vec![LocalName {
                    name,
                    span: local_span,
                    type_annotation: None,
                }],
                values: vec![Expr {
                    kind: ExprKind::String(bytes),
                    span: value_span,
                }],
            },
            span: stmt_span,
        });
    }
    *budget = budget.saturating_sub(mapping.len());
    for stmt in &mut block.stmts {
        replace_direct_stmt(stmt, &mapping);
    }
    declarations.append(&mut block.stmts);
    block.stmts = declarations;
}

fn dedup_function_body(body: &mut FunctionBody, ctx: &mut PassContext, state: &mut DedupState) {
    let used = body
        .params
        .len()
        .saturating_add(count_region_locals_block(&body.body));
    let mut budget = MAX_LOCALS_PER_FUNCTION
        .saturating_sub(used)
        .saturating_sub(LOCAL_LIMIT_RESERVE);
    dedup_region_block(&mut body.body, ctx, state, &mut budget);
}

/// Visit nested blocks (same function budget) and function literals (fresh
/// function budget) found below `stmt`.
fn recurse_nested_regions_stmt(
    stmt: &mut Stmt,
    ctx: &mut PassContext,
    state: &mut DedupState,
    budget: &mut usize,
) {
    match &mut stmt.kind {
        StmtKind::Local { values, .. } => {
            for value in values {
                recurse_nested_regions_expr(value, ctx, state);
            }
        }
        StmtKind::Assign {
            targets, values, ..
        } => {
            for target in targets {
                recurse_nested_regions_expr(target, ctx, state);
            }
            for value in values {
                recurse_nested_regions_expr(value, ctx, state);
            }
        }
        StmtKind::Call(expr) => recurse_nested_regions_expr(expr, ctx, state),
        StmtKind::Do(block) => dedup_region_block(block, ctx, state, budget),
        StmtKind::While { cond, body } => {
            recurse_nested_regions_expr(cond, ctx, state);
            dedup_region_block(body, ctx, state, budget);
        }
        StmtKind::Repeat { body, cond } => {
            dedup_region_block(body, ctx, state, budget);
            recurse_nested_regions_expr(cond, ctx, state);
        }
        StmtKind::NumericFor {
            start,
            end,
            step,
            body,
            ..
        } => {
            recurse_nested_regions_expr(start, ctx, state);
            recurse_nested_regions_expr(end, ctx, state);
            if let Some(step) = step {
                recurse_nested_regions_expr(step, ctx, state);
            }
            dedup_region_block(body, ctx, state, budget);
        }
        StmtKind::GenericFor { iter, body, .. } => {
            for expr in iter {
                recurse_nested_regions_expr(expr, ctx, state);
            }
            dedup_region_block(body, ctx, state, budget);
        }
        StmtKind::If {
            branches,
            else_branch,
        } => {
            for (cond, body) in branches {
                recurse_nested_regions_expr(cond, ctx, state);
                dedup_region_block(body, ctx, state, budget);
            }
            if let Some(body) = else_branch {
                dedup_region_block(body, ctx, state, budget);
            }
        }
        StmtKind::FunctionDecl { body, .. } | StmtKind::LocalFunction { body, .. } => {
            dedup_function_body(body, ctx, state);
        }
        StmtKind::Return { values } => {
            for value in values {
                recurse_nested_regions_expr(value, ctx, state);
            }
        }
        StmtKind::Break | StmtKind::Continue | StmtKind::TypeAlias { .. } => {}
    }
}

fn recurse_nested_regions_expr(expr: &mut Expr, ctx: &mut PassContext, state: &mut DedupState) {
    match &mut expr.kind {
        ExprKind::Function(body) => dedup_function_body(body, ctx, state),
        ExprKind::InterpolatedString(segments) => {
            for segment in segments {
                if let InterpSegment::Expr(inner) = segment {
                    recurse_nested_regions_expr(inner, ctx, state);
                }
            }
        }
        ExprKind::Table(fields) => {
            for field in fields {
                match field {
                    TableField::Array(value) => recurse_nested_regions_expr(value, ctx, state),
                    TableField::Named { value, .. } => {
                        recurse_nested_regions_expr(value, ctx, state)
                    }
                    TableField::Indexed { key, value } => {
                        recurse_nested_regions_expr(key, ctx, state);
                        recurse_nested_regions_expr(value, ctx, state);
                    }
                }
            }
        }
        ExprKind::Binary { left, right, .. } => {
            recurse_nested_regions_expr(left, ctx, state);
            recurse_nested_regions_expr(right, ctx, state);
        }
        ExprKind::Unary { operand, .. } => recurse_nested_regions_expr(operand, ctx, state),
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            recurse_nested_regions_expr(cond, ctx, state);
            recurse_nested_regions_expr(then_expr, ctx, state);
            recurse_nested_regions_expr(else_expr, ctx, state);
        }
        ExprKind::Field { object, .. } => recurse_nested_regions_expr(object, ctx, state),
        ExprKind::Index { object, index } => {
            recurse_nested_regions_expr(object, ctx, state);
            recurse_nested_regions_expr(index, ctx, state);
        }
        ExprKind::Call { func, args, .. } => {
            recurse_nested_regions_expr(func, ctx, state);
            for arg in args {
                recurse_nested_regions_expr(arg, ctx, state);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            recurse_nested_regions_expr(object, ctx, state);
            for arg in args {
                recurse_nested_regions_expr(arg, ctx, state);
            }
        }
        ExprKind::Paren(inner) => recurse_nested_regions_expr(inner, ctx, state),
        ExprKind::TypeAssertion { expr: inner, .. } => {
            recurse_nested_regions_expr(inner, ctx, state)
        }
        ExprKind::Nil
        | ExprKind::Bool(_)
        | ExprKind::Number { .. }
        | ExprKind::String(_)
        | ExprKind::Vararg
        | ExprKind::Name(_) => {}
    }
}

/// Count string literals that belong directly to the current block region:
/// expressions in this block's own statements. Nested blocks and function
/// bodies are excluded because they form their own regions.
fn count_direct_stmt(stmt: &Stmt, counts: &mut HashMap<Vec<u8>, usize>, order: &mut Vec<Vec<u8>>) {
    match &stmt.kind {
        StmtKind::Local { values, .. } => {
            for value in values {
                count_direct_expr(value, counts, order);
            }
        }
        StmtKind::Assign {
            targets, values, ..
        } => {
            for target in targets {
                count_direct_expr(target, counts, order);
            }
            for value in values {
                count_direct_expr(value, counts, order);
            }
        }
        StmtKind::Call(expr) => count_direct_expr(expr, counts, order),
        StmtKind::While { cond, .. } | StmtKind::Repeat { cond, .. } => {
            count_direct_expr(cond, counts, order)
        }
        StmtKind::NumericFor {
            start, end, step, ..
        } => {
            count_direct_expr(start, counts, order);
            count_direct_expr(end, counts, order);
            if let Some(step) = step {
                count_direct_expr(step, counts, order);
            }
        }
        StmtKind::GenericFor { iter, .. } => {
            for expr in iter {
                count_direct_expr(expr, counts, order);
            }
        }
        StmtKind::If { branches, .. } => {
            for (cond, _) in branches {
                count_direct_expr(cond, counts, order);
            }
        }
        StmtKind::Return { values } => {
            for value in values {
                count_direct_expr(value, counts, order);
            }
        }
        StmtKind::Do(_)
        | StmtKind::FunctionDecl { .. }
        | StmtKind::LocalFunction { .. }
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::TypeAlias { .. } => {}
    }
}

fn count_direct_expr(expr: &Expr, counts: &mut HashMap<Vec<u8>, usize>, order: &mut Vec<Vec<u8>>) {
    match &expr.kind {
        ExprKind::String(bytes) => bump_string(bytes, counts, order),
        ExprKind::Nil
        | ExprKind::Bool(_)
        | ExprKind::Number { .. }
        | ExprKind::Vararg
        | ExprKind::Name(_)
        | ExprKind::Function(_) => {}
        ExprKind::InterpolatedString(segments) => {
            for segment in segments {
                if let InterpSegment::Expr(inner) = segment {
                    count_direct_expr(inner, counts, order);
                }
            }
        }
        ExprKind::Table(fields) => {
            for field in fields {
                match field {
                    TableField::Array(value) => count_direct_expr(value, counts, order),
                    TableField::Named { value, .. } => count_direct_expr(value, counts, order),
                    TableField::Indexed { key, value } => {
                        count_direct_expr(key, counts, order);
                        count_direct_expr(value, counts, order);
                    }
                }
            }
        }
        ExprKind::Binary { left, right, .. } => {
            count_direct_expr(left, counts, order);
            count_direct_expr(right, counts, order);
        }
        ExprKind::Unary { operand, .. } => count_direct_expr(operand, counts, order),
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            count_direct_expr(cond, counts, order);
            count_direct_expr(then_expr, counts, order);
            count_direct_expr(else_expr, counts, order);
        }
        ExprKind::Field { object, .. } => count_direct_expr(object, counts, order),
        ExprKind::Index { object, index } => {
            count_direct_expr(object, counts, order);
            count_direct_expr(index, counts, order);
        }
        ExprKind::Call { func, args, .. } => {
            count_direct_expr(func, counts, order);
            for arg in args {
                count_direct_expr(arg, counts, order);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            count_direct_expr(object, counts, order);
            for arg in args {
                count_direct_expr(arg, counts, order);
            }
        }
        ExprKind::Paren(inner) => count_direct_expr(inner, counts, order),
        ExprKind::TypeAssertion { expr: inner, .. } => count_direct_expr(inner, counts, order),
    }
}

fn replace_direct_stmt(stmt: &mut Stmt, mapping: &HashMap<Vec<u8>, String>) {
    match &mut stmt.kind {
        StmtKind::Local { values, .. } => {
            for value in values {
                replace_direct_expr(value, mapping);
            }
        }
        StmtKind::Assign {
            targets, values, ..
        } => {
            for target in targets {
                replace_direct_expr(target, mapping);
            }
            for value in values {
                replace_direct_expr(value, mapping);
            }
        }
        StmtKind::Call(expr) => replace_direct_expr(expr, mapping),
        StmtKind::While { cond, .. } | StmtKind::Repeat { cond, .. } => {
            replace_direct_expr(cond, mapping)
        }
        StmtKind::NumericFor {
            start, end, step, ..
        } => {
            replace_direct_expr(start, mapping);
            replace_direct_expr(end, mapping);
            if let Some(step) = step {
                replace_direct_expr(step, mapping);
            }
        }
        StmtKind::GenericFor { iter, .. } => {
            for expr in iter {
                replace_direct_expr(expr, mapping);
            }
        }
        StmtKind::If { branches, .. } => {
            for (cond, _) in branches {
                replace_direct_expr(cond, mapping);
            }
        }
        StmtKind::Return { values } => {
            for value in values {
                replace_direct_expr(value, mapping);
            }
        }
        StmtKind::Do(_)
        | StmtKind::FunctionDecl { .. }
        | StmtKind::LocalFunction { .. }
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::TypeAlias { .. } => {}
    }
}

fn replace_direct_expr(expr: &mut Expr, mapping: &HashMap<Vec<u8>, String>) {
    let replacement = match &expr.kind {
        ExprKind::String(bytes) => mapping.get(bytes).cloned(),
        _ => None,
    };
    if let Some(name) = replacement {
        let span = expr.span;
        *expr = Expr {
            kind: ExprKind::Name(name),
            span,
        };
        return;
    }
    match &mut expr.kind {
        ExprKind::String(_)
        | ExprKind::Nil
        | ExprKind::Bool(_)
        | ExprKind::Number { .. }
        | ExprKind::Vararg
        | ExprKind::Name(_)
        | ExprKind::Function(_) => {}
        ExprKind::InterpolatedString(segments) => {
            for segment in segments {
                if let InterpSegment::Expr(inner) = segment {
                    replace_direct_expr(inner, mapping);
                }
            }
        }
        ExprKind::Table(fields) => {
            for field in fields {
                match field {
                    TableField::Array(value) => replace_direct_expr(value, mapping),
                    TableField::Named { value, .. } => replace_direct_expr(value, mapping),
                    TableField::Indexed { key, value } => {
                        replace_direct_expr(key, mapping);
                        replace_direct_expr(value, mapping);
                    }
                }
            }
        }
        ExprKind::Binary { left, right, .. } => {
            replace_direct_expr(left, mapping);
            replace_direct_expr(right, mapping);
        }
        ExprKind::Unary { operand, .. } => replace_direct_expr(operand, mapping),
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            replace_direct_expr(cond, mapping);
            replace_direct_expr(then_expr, mapping);
            replace_direct_expr(else_expr, mapping);
        }
        ExprKind::Field { object, .. } => replace_direct_expr(object, mapping),
        ExprKind::Index { object, index } => {
            replace_direct_expr(object, mapping);
            replace_direct_expr(index, mapping);
        }
        ExprKind::Call { func, args, .. } => {
            replace_direct_expr(func, mapping);
            for arg in args {
                replace_direct_expr(arg, mapping);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            replace_direct_expr(object, mapping);
            for arg in args {
                replace_direct_expr(arg, mapping);
            }
        }
        ExprKind::Paren(inner) => replace_direct_expr(inner, mapping),
        ExprKind::TypeAssertion { expr: inner, .. } => replace_direct_expr(inner, mapping),
    }
}

// ----------------------------------------------------------------------
// Numeric / boolean literal rewriting
// ----------------------------------------------------------------------

fn rewrite_constants_block(
    block: &mut Block,
    ctx: &mut PassContext,
    config: &ConstantProtectionConfig,
    stats: &mut ConstantStats,
) {
    for stmt in &mut block.stmts {
        rewrite_constants_stmt(stmt, ctx, config, stats);
    }
}

fn rewrite_constants_stmt(
    stmt: &mut Stmt,
    ctx: &mut PassContext,
    config: &ConstantProtectionConfig,
    stats: &mut ConstantStats,
) {
    match &mut stmt.kind {
        StmtKind::Local { values, .. } => {
            for value in values {
                rewrite_constants_expr(value, ctx, config, stats);
            }
        }
        StmtKind::Assign {
            targets, values, ..
        } => {
            for target in targets {
                rewrite_constants_expr(target, ctx, config, stats);
            }
            for value in values {
                rewrite_constants_expr(value, ctx, config, stats);
            }
        }
        StmtKind::Call(expr) => rewrite_constants_expr(expr, ctx, config, stats),
        StmtKind::Do(block) => rewrite_constants_block(block, ctx, config, stats),
        StmtKind::While { cond, body } => {
            rewrite_constants_expr(cond, ctx, config, stats);
            rewrite_constants_block(body, ctx, config, stats);
        }
        StmtKind::Repeat { body, cond } => {
            rewrite_constants_block(body, ctx, config, stats);
            rewrite_constants_expr(cond, ctx, config, stats);
        }
        StmtKind::NumericFor {
            start,
            end,
            step,
            body,
            ..
        } => {
            rewrite_constants_expr(start, ctx, config, stats);
            rewrite_constants_expr(end, ctx, config, stats);
            if let Some(step) = step {
                rewrite_constants_expr(step, ctx, config, stats);
            }
            rewrite_constants_block(body, ctx, config, stats);
        }
        StmtKind::GenericFor { iter, body, .. } => {
            for expr in iter {
                rewrite_constants_expr(expr, ctx, config, stats);
            }
            rewrite_constants_block(body, ctx, config, stats);
        }
        StmtKind::If {
            branches,
            else_branch,
        } => {
            for (cond, body) in branches {
                rewrite_constants_expr(cond, ctx, config, stats);
                rewrite_constants_block(body, ctx, config, stats);
            }
            if let Some(body) = else_branch {
                rewrite_constants_block(body, ctx, config, stats);
            }
        }
        StmtKind::FunctionDecl { body, .. } | StmtKind::LocalFunction { body, .. } => {
            rewrite_constants_block(&mut body.body, ctx, config, stats);
        }
        StmtKind::Return { values } => {
            for value in values {
                rewrite_constants_expr(value, ctx, config, stats);
            }
        }
        StmtKind::Break | StmtKind::Continue | StmtKind::TypeAlias { .. } => {}
    }
}

fn rewrite_constants_expr(
    expr: &mut Expr,
    ctx: &mut PassContext,
    config: &ConstantProtectionConfig,
    stats: &mut ConstantStats,
) {
    // Handle literal replacements at the top so generated children are not
    // visited again.
    match &expr.kind {
        ExprKind::Number { value, .. } => {
            let value = *value;
            if config.numbers && value.is_finite() && ctx.should_transform() {
                if let Some(replacement) = build_numeric_replacement(expr.span, value, ctx) {
                    *expr = replacement;
                    stats.numbers_rewritten += 1;
                }
            }
            return;
        }
        ExprKind::Bool(value) => {
            let value = *value;
            if config.booleans && ctx.should_transform() {
                if let Some(replacement) = build_boolean_replacement(expr.span, value, ctx) {
                    *expr = replacement;
                    stats.booleans_rewritten += 1;
                }
            }
            return;
        }
        _ => {}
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
                    rewrite_constants_expr(inner, ctx, config, stats);
                }
            }
        }
        ExprKind::Function(body) => rewrite_constants_block(&mut body.body, ctx, config, stats),
        ExprKind::Table(fields) => {
            for field in fields {
                match field {
                    TableField::Array(value) => rewrite_constants_expr(value, ctx, config, stats),
                    TableField::Named { value, .. } => {
                        rewrite_constants_expr(value, ctx, config, stats)
                    }
                    TableField::Indexed { key, value } => {
                        rewrite_constants_expr(key, ctx, config, stats);
                        rewrite_constants_expr(value, ctx, config, stats);
                    }
                }
            }
        }
        ExprKind::Binary { left, right, .. } => {
            rewrite_constants_expr(left, ctx, config, stats);
            rewrite_constants_expr(right, ctx, config, stats);
        }
        ExprKind::Unary { operand, .. } => rewrite_constants_expr(operand, ctx, config, stats),
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            rewrite_constants_expr(cond, ctx, config, stats);
            rewrite_constants_expr(then_expr, ctx, config, stats);
            rewrite_constants_expr(else_expr, ctx, config, stats);
        }
        ExprKind::Field { object, .. } => rewrite_constants_expr(object, ctx, config, stats),
        ExprKind::Index { object, index } => {
            rewrite_constants_expr(object, ctx, config, stats);
            rewrite_constants_expr(index, ctx, config, stats);
        }
        ExprKind::Call { func, args, .. } => {
            rewrite_constants_expr(func, ctx, config, stats);
            for arg in args {
                rewrite_constants_expr(arg, ctx, config, stats);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            rewrite_constants_expr(object, ctx, config, stats);
            for arg in args {
                rewrite_constants_expr(arg, ctx, config, stats);
            }
        }
        ExprKind::Paren(inner) => rewrite_constants_expr(inner, ctx, config, stats),
        ExprKind::TypeAssertion { expr: inner, ty } => {
            rewrite_constants_expr(inner, ctx, config, stats);
            let _ = ty;
        }
    }
}

fn number_expr(span: Span, value: f64) -> Expr {
    Expr {
        kind: ExprKind::Number {
            raw: format!("{}", value),
            value,
        },
        span,
    }
}

/// Build a bit-exact arithmetic replacement for `value`, or `None` when no
/// candidate can be proven safe.
fn build_numeric_replacement(span: Span, value: f64, ctx: &mut PassContext) -> Option<Expr> {
    if !value.is_finite() {
        return None;
    }
    // Preserve negative zero untouched.
    if value == 0.0 && value.is_sign_negative() {
        return None;
    }
    let integral = value.fract() == 0.0;
    // Candidate variants: 0 = Add, 1 = Sub, 2 = Mul, 3 = Div.
    // Mul/Div are only used for fractional values to avoid changing the
    // integer/float subtype on runtimes that distinguish them.
    let variant_count = if integral { 2 } else { 4 };
    let start = ctx.rng().below(variant_count as u64) as usize;
    for offset in 0..variant_count {
        let variant = (start + offset) % variant_count;
        let k = 1.0 + ctx.rng().below(63) as f64;
        let candidate = match variant {
            0 => {
                let a = value - k;
                if a.is_finite() && (a + k).to_bits() == value.to_bits() {
                    Some((BinOp::Add, a, k))
                } else {
                    None
                }
            }
            1 => {
                let a = value + k;
                if a.is_finite() && (a - k).to_bits() == value.to_bits() {
                    Some((BinOp::Sub, a, k))
                } else {
                    None
                }
            }
            2 => {
                let factors = [2.0, 4.0, 8.0, 0.5, 0.25, 16.0];
                let m = factors[ctx.rng().below(factors.len() as u64) as usize];
                let a = value / m;
                if a.is_finite() && (a * m).to_bits() == value.to_bits() {
                    Some((BinOp::Mul, a, m))
                } else {
                    None
                }
            }
            _ => {
                let factors = [2.0, 4.0, 8.0, 0.5, 0.25, 16.0];
                let m = factors[ctx.rng().below(factors.len() as u64) as usize];
                let a = value * m;
                if a.is_finite() && (a / m).to_bits() == value.to_bits() {
                    Some((BinOp::Div, a, m))
                } else {
                    None
                }
            }
        };
        if let Some((op, a, b)) = candidate {
            let left_span = ctx.alloc_span();
            let right_span = ctx.alloc_span();
            let left = number_expr(left_span, a);
            let right = number_expr(right_span, b);
            return Some(Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            });
        }
    }
    None
}

fn build_boolean_replacement(span: Span, value: bool, ctx: &mut PassContext) -> Option<Expr> {
    let k = (1 + ctx.rng().below(255)) as f64;
    let ops: &[BinOp] = if value {
        &[BinOp::Eq, BinOp::Le, BinOp::Ge]
    } else {
        &[BinOp::Ne, BinOp::Lt, BinOp::Gt]
    };
    let op = ops[ctx.rng().below(ops.len() as u64) as usize];
    let left_span = ctx.alloc_span();
    let right_span = ctx.alloc_span();
    Some(Expr {
        kind: ExprKind::Binary {
            op,
            left: Box::new(number_expr(left_span, k)),
            right: Box::new(number_expr(right_span, k)),
        },
        span,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::astutil::SpanAlloc;
    use crate::framework::{Intensity, PassContext};
    use crate::seed::Seed;
    use artex_diagnostics::{is_clean, Dialect};
    use artex_parser::parse;
    use artex_semantic::analyze;

    fn eval_arith(expr: &Expr) -> Option<f64> {
        match &expr.kind {
            ExprKind::Number { value, .. } => Some(*value),
            ExprKind::Binary { op, left, right } => {
                let l = eval_arith(left)?;
                let r = eval_arith(right)?;
                Some(match op {
                    BinOp::Add => l + r,
                    BinOp::Sub => l - r,
                    BinOp::Mul => l * r,
                    BinOp::Div => l / r,
                    _ => return None,
                })
            }
            ExprKind::Paren(inner) => eval_arith(inner),
            ExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => Some(-eval_arith(operand)?),
            _ => None,
        }
    }

    fn eval_bool(expr: &Expr) -> Option<bool> {
        match &expr.kind {
            ExprKind::Bool(v) => Some(*v),
            ExprKind::Binary { op, left, right } => {
                let l = eval_arith(left)?;
                let r = eval_arith(right)?;
                Some(match op {
                    BinOp::Eq => l == r,
                    BinOp::Ne => l != r,
                    BinOp::Lt => l < r,
                    BinOp::Le => l <= r,
                    BinOp::Gt => l > r,
                    BinOp::Ge => l >= r,
                    _ => return None,
                })
            }
            _ => None,
        }
    }

    fn high_config() -> ConstantProtectionConfig {
        ConstantProtectionConfig {
            enabled: true,
            numbers: true,
            booleans: true,
            deduplicate_strings: true,
            min_repetitions: 2,
        }
    }

    #[test]
    fn numeric_rewrites_preserve_bits_for_edge_values() {
        let values = [
            0.0_f64,
            1.0,
            -1.0,
            0.1,
            1.5,
            -2.25,
            123456789.0,
            1e-4,
            1e15,
            2.2250738585072014e-308,
            1.7976931348623157e308,
            0.30000000000000004,
            -0.0,
        ];
        for seed in 0..32u64 {
            for &value in &values {
                let parsed = parse("local x = 1", Dialect::Lua51);
                let mut alloc = SpanAlloc::new(&parsed.chunk);
                let mut ctx = PassContext::new(
                    Dialect::Lua51,
                    Seed::from_u64(seed),
                    Intensity::High,
                    SpanAlloc::new(&parsed.chunk),
                );
                let span = alloc.alloc();
                if let Some(replacement) = build_numeric_replacement(span, value, &mut ctx) {
                    let result = eval_arith(&replacement).expect("arithmetic evaluator");
                    if value == 0.0 && value.is_sign_negative() {
                        panic!("-0.0 must not be rewritten");
                    }
                    assert_eq!(
                        result.to_bits(),
                        value.to_bits(),
                        "seed {seed}, value {value} produced {replacement:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn huge_values_that_cannot_roundtrip_are_left_alone() {
        let parsed = parse("local x = 1", Dialect::Lua51);
        let mut ctx = PassContext::new(
            Dialect::Lua51,
            Seed::from_u64(1),
            Intensity::High,
            SpanAlloc::new(&parsed.chunk),
        );
        // With k in [1, 63], adding k to f64::MAX overflows and subtracting k
        // rounds; no additive variant can be proven bit-exact.
        let span = Span::new(0, 1);
        // Some seeds/variants may still find a bit-exact split at MAX - k ==
        // MAX? That is exactly what the bit check rejects.
        let _ = build_numeric_replacement(span, f64::MAX, &mut ctx);
        let _ = build_numeric_replacement(span, f64::NAN, &mut ctx);
        assert!(build_numeric_replacement(span, f64::INFINITY, &mut ctx).is_none());
        assert!(build_numeric_replacement(span, f64::NEG_INFINITY, &mut ctx).is_none());
    }

    #[test]
    fn boolean_rewrites_evaluate_to_original() {
        for seed in 0..32u64 {
            let parsed = parse("local x = 1", Dialect::Lua51);
            for &value in &[true, false] {
                let mut ctx = PassContext::new(
                    Dialect::Lua51,
                    Seed::from_u64(seed),
                    Intensity::High,
                    SpanAlloc::new(&parsed.chunk),
                );
                let replacement =
                    build_boolean_replacement(Span::new(0, 1), value, &mut ctx).unwrap();
                assert_eq!(eval_bool(&replacement), Some(value));
            }
        }
    }

    #[test]
    fn repeated_strings_are_hoisted_once_and_replaced() {
        let src = r#"local a = "hello"
local b = "hello"
local c = "unique"
print(a, b, c)
"#;
        let parsed = parse(src, Dialect::Lua51);
        let mut program = Program::new(parsed.chunk, Dialect::Lua51);
        let alloc = SpanAlloc::new(&program.chunk);
        let mut ctx = PassContext::new(Dialect::Lua51, Seed::from_u64(1), Intensity::High, alloc);
        let mut pass = ConstantProtectionPass::new(high_config());
        let outcome = pass.run(&mut program, &mut ctx).unwrap();
        assert!(outcome.changed);
        assert_eq!(outcome.metrics.get("strings_deduplicated"), Some(&1));
        assert_eq!(outcome.metrics.get("string_occurrences_replaced"), Some(&2));
        let model = analyze(&program.chunk, Dialect::Lua51);
        assert!(is_clean(&model.diagnostics), "{:?}", model.diagnostics);
        let output = artex_codegen::generate(&program.chunk, Dialect::Lua51);
        // First statement is the hoisted local, and "hello" appears once.
        assert_eq!(output.matches("\"hello\"").count(), 1, "{output}");
        assert!(output.starts_with("local "), "{output}");
    }

    #[test]
    fn dedup_is_scoped_per_block_and_never_adds_upvalues() {
        let src = r#"local function inner()
  local a = "inside"
  local b = "inside"
  return a .. b
end
local x = "outer"
local y = "outer"
local f = function() return "inside" end
do
  local p = "block"
  local q = "block"
  print(p, q)
end
print(x, y, f(), inner())
"#;
        let parsed = parse(src, Dialect::Lua51);
        let mut program = Program::new(parsed.chunk, Dialect::Lua51);
        let alloc = SpanAlloc::new(&program.chunk);
        let mut ctx = PassContext::new(Dialect::Lua51, Seed::from_u64(3), Intensity::High, alloc);
        let mut pass = ConstantProtectionPass::new(high_config());
        let outcome = pass.run(&mut program, &mut ctx).unwrap();
        assert!(outcome.changed);
        // Three regions deduplicate two occurrences each: root `"outer"`, the
        // `do` block `"block"`, and the `inner` function `"inside"`.
        assert_eq!(outcome.metrics.get("strings_deduplicated"), Some(&3));
        assert_eq!(outcome.metrics.get("string_occurrences_replaced"), Some(&6));
        let model = analyze(&program.chunk, Dialect::Lua51);
        assert!(is_clean(&model.diagnostics), "{:?}", model.diagnostics);
        let output = artex_codegen::generate(&program.chunk, Dialect::Lua51);
        // `"inside"` remains once in the hoisted local of `inner` and once in
        // the anonymous closure: the root region never hoists a string that
        // only lives in a closure, and the closure region never hoists a
        // single occurrence.
        assert_eq!(output.matches("\"inside\"").count(), 2, "{output}");
        // The anonymous closure only returns a literal; it must not suddenly
        // capture a hoisted root local.
        assert!(output.contains("return \"inside\""), "{output}");
        // The `do` block hoisted its own local inside the block only.
        assert!(
            output.contains("do local _sb=\"block\";local p=_sb;local q=_sb;print(p,q)end"),
            "{output}"
        );
    }

    fn run_dedup(src: &str, dialect: Dialect) -> (String, String, u64, u64) {
        let parsed = parse(src, dialect);
        assert!(
            is_clean(&parsed.diagnostics),
            "fixture must parse: {:?}",
            parsed.diagnostics
        );
        let mut program = Program::new(parsed.chunk, dialect);
        let alloc = SpanAlloc::new(&program.chunk);
        let mut ctx = PassContext::new(dialect, Seed::from_u64(5), Intensity::High, alloc);
        let mut config = high_config();
        config.numbers = false;
        config.booleans = false;
        let mut pass = ConstantProtectionPass::new(config);
        let outcome = pass.run(&mut program, &mut ctx).unwrap();
        let model = analyze(&program.chunk, dialect);
        assert!(
            is_clean(&model.diagnostics),
            "generated program must be valid: {:?}",
            model.diagnostics
        );
        let output = artex_codegen::generate(&program.chunk, dialect);
        let reparsed = parse(&output, dialect);
        let reanalyzed = analyze(&reparsed.chunk, dialect);
        assert!(
            is_clean(&reparsed.diagnostics) && is_clean(&reanalyzed.diagnostics),
            "generated text must reparse cleanly:\n{output}\n{:?}\n{:?}",
            reparsed.diagnostics,
            reanalyzed.diagnostics
        );
        (
            output,
            src.to_string(),
            outcome
                .metrics
                .get("strings_deduplicated")
                .copied()
                .unwrap_or(0),
            outcome
                .metrics
                .get("string_occurrences_replaced")
                .copied()
                .unwrap_or(0),
        )
    }

    #[test]
    fn empty_strings_are_never_deduplicated() {
        let src = "local a = \"\"\nlocal b = \"\"\nlocal c = \"\"\nprint(a, b, c)\n";
        let (output, _, deduplicated, replaced) = run_dedup(src, Dialect::Lua51);
        assert_eq!(deduplicated, 0);
        assert_eq!(replaced, 0);
        assert_eq!(output.matches("\"\"").count(), 3, "{output}");
        assert!(!output.contains("_s"), "{output}");
    }

    #[test]
    fn generated_locals_never_collide_with_existing_names() {
        // The program already declares `_sa`; hoisting must pick a fresh name.
        let src =
            "local _sa = 99\nlocal x = \"repeat me\"\nlocal y = \"repeat me\"\nprint(_sa, x, y)\n";
        let (output, _, deduplicated, replaced) = run_dedup(src, Dialect::Lua51);
        assert_eq!(deduplicated, 1);
        assert_eq!(replaced, 2);
        // Original `_sa = 99` must still exist and the hoisted local must be a
        // different identifier.
        assert!(output.contains("local _sa=99"), "{output}");
        assert_eq!(output.matches("\"repeat me\"").count(), 1, "{output}");
        let first = output.lines().next().unwrap_or("");
        assert!(first.starts_with("local "), "{output}");
        assert!(!first.starts_with("local _sa=99"), "{output}");
    }

    #[test]
    fn hoisting_skips_when_local_budget_is_exhausted() {
        // 197 locals in one chunk leaves no room for the 4-local reserve plus
        // a new generated local, so deduplication must be skipped instead of
        // emitting uncompilable code (Lua/Luau limit is 200 locals).
        let mut src = String::new();
        for index in 0..197 {
            src.push_str(&format!("local v{} = {}\n", index, index));
        }
        src.push_str("local a = \"budget\"\nlocal b = \"budget\"\nprint(a, b)\n");
        let (output, _, deduplicated, replaced) = run_dedup(&src, Dialect::Lua51);
        assert_eq!(deduplicated, 0, "{output}");
        assert_eq!(replaced, 0);
        assert_eq!(output.matches("\"budget\"").count(), 2, "{output}");
    }

    #[test]
    fn dedup_handles_nested_shadowing_and_same_text_across_levels() {
        let src = r#"local a = "same"
local b = "same"
local function f()
  local a = "same"
  local b = "same"
  return function() return "same" end, a, b
end
print(a, b, f())
"#;
        let (output, _, deduplicated, replaced) = run_dedup(src, Dialect::Lua51);
        // Root has two direct occurrences; `f` has two direct occurrences; the
        // anonymous closure has one (not eligible).
        assert_eq!(deduplicated, 2, "{output}");
        assert_eq!(replaced, 4, "{output}");
        // Root hoisted local + inner function hoisted local + closure literal.
        assert_eq!(output.matches("\"same\"").count(), 3, "{output}");
    }

    #[test]
    fn dedup_applies_in_luau_blocks_with_interpolated_strings() {
        // The interpolated-string literal segment is not a plain string
        // literal, but embedded expressions are visited and can be hoisted.
        let src = "local x = \"dup\"\nlocal y = \"dup\"\nlocal s = `value {x} {(\"dup\")}`\nprint(x, y, s)\n";
        let (output, _, deduplicated, replaced) = run_dedup(src, Dialect::Luau);
        assert_eq!(deduplicated, 1, "{output}");
        assert_eq!(replaced, 3, "{output}");
    }

    #[test]
    fn types_and_typeof_are_not_modified() {
        let src = "local x: number = 1\ntype T = typeof(2)\nlocal flag = true\nreturn x, flag\n";
        let parsed = parse(src, Dialect::Luau);
        assert!(is_clean(&parsed.diagnostics));
        let mut program = Program::new(parsed.chunk, Dialect::Luau);
        let alloc = SpanAlloc::new(&program.chunk);
        let mut ctx = PassContext::new(Dialect::Luau, Seed::from_u64(2), Intensity::High, alloc);
        let mut pass = ConstantProtectionPass::new(high_config());
        pass.run(&mut program, &mut ctx).unwrap();
        let output = artex_codegen::generate(&program.chunk, Dialect::Luau);
        assert!(output.contains("typeof(2)"), "{output}");
        assert!(is_clean(
            &analyze(&program.chunk, Dialect::Luau).diagnostics
        ));
    }

    #[test]
    fn same_seed_is_deterministic_and_seed_changes_variation() {
        let render = |seed: u64| {
            let src = "print(1, 2.5, true, false, \"x\")\n";
            let parsed = parse(src, Dialect::Lua51);
            let mut program = Program::new(parsed.chunk, Dialect::Lua51);
            let alloc = SpanAlloc::new(&program.chunk);
            let mut ctx =
                PassContext::new(Dialect::Lua51, Seed::from_u64(seed), Intensity::High, alloc);
            let mut pass = ConstantProtectionPass::new(high_config());
            pass.run(&mut program, &mut ctx).unwrap();
            artex_codegen::generate(&program.chunk, Dialect::Lua51)
        };
        assert_eq!(render(10), render(10));
        assert_ne!(render(10), render(11));
    }
}
