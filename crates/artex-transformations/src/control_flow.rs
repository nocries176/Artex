//! Structural control-flow transformations.
//!
//! All rewrites in this pass are local, AST-based and provably
//! truthiness/control-flow preserving:
//!
//! * **Conditional inversion** — `if C then A else B end` becomes
//!   `if not C then B else A end` (and the no-`else` form becomes
//!   `if not C then else A end`). `C` is evaluated exactly once in both
//!   forms and only its truthiness is consumed.
//! * **Condition rewrites** — in condition contexts only, where Lua consumes
//!   truthiness rather than the produced value:
//!   * `not not X` -> `X`;
//!   * `not (A == B)` -> `A ~= B` and `not (A ~= B)` -> `A == B`
//!     (`==`/`~=` are exact negations in Lua even for NaN and metamethods);
//!   * `not (A and B)` -> `(not A) or (not B)` and
//!     `not (A or B)` -> `(not A) and (not B)` with identical short-circuit
//!     order and operand evaluation counts;
//!   * optional `not not` wrapping at the condition root.
//!
//! Relational comparisons (`<`, `<=`, `>`, `>=`) are deliberately left alone
//! because `not (a < b)` is not equivalent to `a >= b` when a NaN is
//! involved. Arithmetic and value-producing operators are never rewritten.
//! * **While-loop inversion** — `while C do B end` becomes
//!   `if C then repeat B until not C end`. This evaluates `C` the same number
//!   of times (once before the first iteration, once after every iteration)
//!   and in the same order relative to `B`. It is skipped when the body
//!   declares a local whose name is referenced by `C`: in a `repeat`, body
//!   locals are visible in the `until` condition and would capture `C`.
//! * **Repeat-to-while** — `repeat B until C` becomes
//!   `while true do B; if C then break end end`. Body locals remain visible
//!   in `C` because both live in the same loop block. It is skipped when the
//!   body contains a `continue` edge anywhere (the CFG detects `continue`,
//!   which would jump to the loop test and bypass `if C then break`), or when
//!   the body ends in `return`/`break`/`continue` (appending a statement after
//!   those is invalid in Lua 5.1).
//!
//! Every opportunity is selected with the per-pass deterministic RNG and the
//! configured intensity, so builds vary by seed while remaining reproducible.

use std::collections::HashSet;

use artex_ast::*;

use crate::astutil::fresh_clone_expr;
use crate::cfg::has_continue_edge;
use crate::framework::{
    PassContext, PassIntensity, PassMetadata, PassOutcome, PerformanceImpact, Program,
    TransformError, TransformPass, LUA_AND_LUAU,
};
use crate::preset::ControlFlowConfig;

/// Stable identifier of the control-flow transformation pass.
pub const PASS_ID: &str = "control_flow";

/// Pipeline pass applying structural control-flow transformations.
pub struct ControlFlowPass {
    config: ControlFlowConfig,
}

impl ControlFlowPass {
    pub fn new(config: ControlFlowConfig) -> ControlFlowPass {
        ControlFlowPass { config }
    }
}

impl TransformPass for ControlFlowPass {
    fn metadata(&self) -> PassMetadata {
        PassMetadata {
            id: PASS_ID,
            description: "Invert conditionals/loops and rewrite boolean conditions safely",
            dialects: LUA_AND_LUAU,
            requires: &[],
            after: &[],
            intensity: PassIntensity::Heavy,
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
        let mut stats = Stats::default();
        process_block(&mut program.chunk.block, ctx, &self.config, &mut stats);

        if stats.total() == 0 {
            return Ok(PassOutcome::unchanged());
        }
        let mut outcome = PassOutcome::changed();
        outcome.set_metric("conditionals_inverted", stats.conditionals_inverted as u64);
        outcome.set_metric("conditions_rewritten", stats.conditions_rewritten as u64);
        outcome.set_metric("double_negations", stats.double_negations as u64);
        outcome.set_metric("loops_inverted", stats.loops_inverted as u64);
        outcome.set_metric("repeat_loops_rewritten", stats.repeat_to_while as u64);
        Ok(outcome)
    }
}

#[derive(Default)]
struct Stats {
    conditionals_inverted: usize,
    conditions_rewritten: usize,
    double_negations: usize,
    loops_inverted: usize,
    repeat_to_while: usize,
}

impl Stats {
    fn total(&self) -> usize {
        self.conditionals_inverted
            + self.conditions_rewritten
            + self.double_negations
            + self.loops_inverted
            + self.repeat_to_while
    }
}

fn process_block(
    block: &mut Block,
    ctx: &mut PassContext,
    config: &ControlFlowConfig,
    stats: &mut Stats,
) {
    for stmt in &mut block.stmts {
        process_stmt(stmt, ctx, config, stats);
    }
}

fn process_stmt(
    stmt: &mut Stmt,
    ctx: &mut PassContext,
    config: &ControlFlowConfig,
    stats: &mut Stats,
) {
    // These guards must be computed before the statement kind is moved out.
    let repeat_blocks_while_rewrite = match &stmt.kind {
        StmtKind::Repeat { .. } => has_continue_edge(stmt),
        _ => false,
    };
    let repeat_tail_terminates = match &stmt.kind {
        StmtKind::Repeat { body, .. } => body
            .stmts
            .last()
            .map(|last| {
                matches!(
                    last.kind,
                    StmtKind::Return { .. } | StmtKind::Break | StmtKind::Continue
                )
            })
            .unwrap_or(false),
        _ => false,
    };

    let kind = std::mem::replace(&mut stmt.kind, StmtKind::Break);
    let new_kind = match kind {
        StmtKind::Local {
            mut names,
            mut values,
        } => {
            for value in &mut values {
                process_expr(value, ctx, config, stats);
            }
            // Type annotations are compile-time only and never transformed.
            let _ = &mut names;
            StmtKind::Local { names, values }
        }
        StmtKind::Assign {
            mut targets,
            mut values,
            op,
        } => {
            for target in &mut targets {
                process_expr(target, ctx, config, stats);
            }
            for value in &mut values {
                process_expr(value, ctx, config, stats);
            }
            StmtKind::Assign {
                targets,
                values,
                op,
            }
        }
        StmtKind::Call(mut expr) => {
            process_expr(&mut expr, ctx, config, stats);
            StmtKind::Call(expr)
        }
        StmtKind::Do(mut block) => {
            process_block(&mut block, ctx, config, stats);
            StmtKind::Do(block)
        }
        StmtKind::While { mut cond, mut body } => {
            process_block(&mut body, ctx, config, stats);
            rewrite_condition(&mut cond, ctx, config, stats);
            if config.invert_loops
                && ctx.should_transform()
                && while_inversion_is_safe(&cond, &body)
            {
                // `if cond then repeat body until not cond end`
                let until_cond = Expr {
                    kind: ExprKind::Unary {
                        op: UnOp::Not,
                        operand: Box::new(fresh_clone_expr(&cond, &mut ctx.spans)),
                    },
                    span: ctx.alloc_span(),
                };
                let repeat_span = ctx.alloc_span();
                let repeat = Stmt {
                    kind: StmtKind::Repeat {
                        body,
                        cond: until_cond,
                    },
                    span: repeat_span,
                };
                let block_span = ctx.alloc_span();
                let then_block = Block {
                    stmts: vec![repeat],
                    span: block_span,
                };
                stats.loops_inverted += 1;
                StmtKind::If {
                    branches: vec![(cond, then_block)],
                    else_branch: None,
                }
            } else {
                StmtKind::While { cond, body }
            }
        }
        StmtKind::Repeat { mut body, mut cond } => {
            process_block(&mut body, ctx, config, stats);
            rewrite_condition(&mut cond, ctx, config, stats);
            if config.repeat_to_while
                && !repeat_blocks_while_rewrite
                && !repeat_tail_terminates
                && ctx.should_transform()
            {
                // `while true do body; if cond then break end end`
                let break_stmt = Stmt {
                    kind: StmtKind::Break,
                    span: ctx.alloc_span(),
                };
                let break_block = Block {
                    stmts: vec![break_stmt],
                    span: ctx.alloc_span(),
                };
                let cond_if = Stmt {
                    kind: StmtKind::If {
                        branches: vec![(cond, break_block)],
                        else_branch: None,
                    },
                    span: ctx.alloc_span(),
                };
                body.stmts.push(cond_if);
                let true_expr = Expr {
                    kind: ExprKind::Bool(true),
                    span: ctx.alloc_span(),
                };
                stats.repeat_to_while += 1;
                StmtKind::While {
                    cond: true_expr,
                    body,
                }
            } else {
                StmtKind::Repeat { body, cond }
            }
        }
        StmtKind::NumericFor {
            var,
            mut start,
            mut end,
            mut step,
            mut body,
        } => {
            process_expr(&mut start, ctx, config, stats);
            process_expr(&mut end, ctx, config, stats);
            if let Some(step) = &mut step {
                process_expr(step, ctx, config, stats);
            }
            process_block(&mut body, ctx, config, stats);
            StmtKind::NumericFor {
                var,
                start,
                end,
                step,
                body,
            }
        }
        StmtKind::GenericFor {
            vars,
            mut iter,
            mut body,
        } => {
            for expr in &mut iter {
                process_expr(expr, ctx, config, stats);
            }
            process_block(&mut body, ctx, config, stats);
            StmtKind::GenericFor { vars, iter, body }
        }
        StmtKind::If {
            mut branches,
            mut else_branch,
        } => {
            for (cond, body) in &mut branches {
                process_block(body, ctx, config, stats);
                rewrite_condition(cond, ctx, config, stats);
            }
            if let Some(block) = &mut else_branch {
                process_block(block, ctx, config, stats);
            }
            if config.invert_conditionals && branches.len() == 1 && ctx.should_transform() {
                let (cond, then_block) = branches.pop().expect("one branch");
                let negated = negate_condition(cond, ctx);
                let false_block = else_branch.take().unwrap_or_else(|| Block {
                    stmts: Vec::new(),
                    span: ctx.alloc_span(),
                });
                stats.conditionals_inverted += 1;
                StmtKind::If {
                    branches: vec![(negated, false_block)],
                    else_branch: Some(then_block),
                }
            } else {
                StmtKind::If {
                    branches,
                    else_branch,
                }
            }
        }
        StmtKind::FunctionDecl { name, mut body } => {
            process_block(&mut body.body, ctx, config, stats);
            StmtKind::FunctionDecl { name, body }
        }
        StmtKind::LocalFunction { name, mut body } => {
            process_block(&mut body.body, ctx, config, stats);
            StmtKind::LocalFunction { name, body }
        }
        StmtKind::Return { mut values } => {
            for value in &mut values {
                process_expr(value, ctx, config, stats);
            }
            StmtKind::Return { values }
        }
        StmtKind::Break => StmtKind::Break,
        StmtKind::Continue => StmtKind::Continue,
        StmtKind::TypeAlias {
            export,
            name,
            name_span,
            generics,
            value,
        } => StmtKind::TypeAlias {
            export,
            name,
            name_span,
            generics,
            value,
        },
    };
    stmt.kind = new_kind;
}

fn process_expr(
    expr: &mut Expr,
    ctx: &mut PassContext,
    config: &ControlFlowConfig,
    stats: &mut Stats,
) {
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
                    process_expr(inner, ctx, config, stats);
                }
            }
        }
        ExprKind::Function(body) => process_block(&mut body.body, ctx, config, stats),
        ExprKind::Table(fields) => {
            for field in fields {
                match field {
                    TableField::Array(value) => process_expr(value, ctx, config, stats),
                    TableField::Named { value, .. } => process_expr(value, ctx, config, stats),
                    TableField::Indexed { key, value } => {
                        process_expr(key, ctx, config, stats);
                        process_expr(value, ctx, config, stats);
                    }
                }
            }
        }
        ExprKind::Binary { left, right, .. } => {
            process_expr(left, ctx, config, stats);
            process_expr(right, ctx, config, stats);
        }
        ExprKind::Unary { operand, .. } => process_expr(operand, ctx, config, stats),
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            process_expr(then_expr, ctx, config, stats);
            process_expr(else_expr, ctx, config, stats);
            rewrite_condition(cond, ctx, config, stats);
        }
        ExprKind::Field { object, .. } => process_expr(object, ctx, config, stats),
        ExprKind::Index { object, index } => {
            process_expr(object, ctx, config, stats);
            process_expr(index, ctx, config, stats);
        }
        ExprKind::Call { func, args, .. } => {
            process_expr(func, ctx, config, stats);
            for arg in args {
                process_expr(arg, ctx, config, stats);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            process_expr(object, ctx, config, stats);
            for arg in args {
                process_expr(arg, ctx, config, stats);
            }
        }
        ExprKind::Paren(inner) => process_expr(inner, ctx, config, stats),
        ExprKind::TypeAssertion { expr, .. } => process_expr(expr, ctx, config, stats),
    }
}

fn rewrite_condition(
    expr: &mut Expr,
    ctx: &mut PassContext,
    config: &ControlFlowConfig,
    stats: &mut Stats,
) {
    if !config.rewrite_conditions {
        return;
    }
    if !ctx.should_transform() {
        return;
    }
    if rewrite_condition_expr(expr, ctx) {
        stats.conditions_rewritten += 1;
    }
    if config.double_negation && ctx.should_transform() {
        let owned = std::mem::replace(
            expr,
            Expr {
                kind: ExprKind::Nil,
                span: ctx.alloc_span(),
            },
        );
        let inner = Expr {
            kind: ExprKind::Unary {
                op: UnOp::Not,
                operand: Box::new(owned),
            },
            span: ctx.alloc_span(),
        };
        *expr = Expr {
            kind: ExprKind::Unary {
                op: UnOp::Not,
                operand: Box::new(inner),
            },
            span: ctx.alloc_span(),
        };
        stats.double_negations += 1;
    }
}

/// Rewrite a condition expression using only rules that preserve its
/// truthiness, operand evaluation order and operand evaluation count.
fn rewrite_condition_expr(expr: &mut Expr, ctx: &mut PassContext) -> bool {
    let kind = std::mem::replace(&mut expr.kind, ExprKind::Nil);
    let (new_kind, changed) = match kind {
        ExprKind::Unary {
            op: UnOp::Not,
            operand,
        } => {
            let mut operand = *operand;
            // Parentheses do not affect truthiness in a condition context.
            loop {
                match operand.kind {
                    ExprKind::Paren(inner) => operand = *inner,
                    other => {
                        operand = Expr {
                            kind: other,
                            span: operand.span,
                        };
                        break;
                    }
                }
            }
            let operand_span = operand.span;
            match operand.kind {
                ExprKind::Unary {
                    op: UnOp::Not,
                    operand: inner,
                } => {
                    // `not not X` -> `X`; only truthiness is observed here.
                    let inner_expr = *inner;
                    (inner_expr.kind, true)
                }
                ExprKind::Binary { op, left, right } => match op {
                    BinOp::Eq => (
                        ExprKind::Binary {
                            op: BinOp::Ne,
                            left,
                            right,
                        },
                        true,
                    ),
                    BinOp::Ne => (
                        ExprKind::Binary {
                            op: BinOp::Eq,
                            left,
                            right,
                        },
                        true,
                    ),
                    BinOp::And => {
                        let new_left = not_wrap(*left, ctx);
                        let new_right = not_wrap(*right, ctx);
                        (
                            ExprKind::Binary {
                                op: BinOp::Or,
                                left: Box::new(new_left),
                                right: Box::new(new_right),
                            },
                            true,
                        )
                    }
                    BinOp::Or => {
                        let new_left = not_wrap(*left, ctx);
                        let new_right = not_wrap(*right, ctx);
                        (
                            ExprKind::Binary {
                                op: BinOp::And,
                                left: Box::new(new_left),
                                right: Box::new(new_right),
                            },
                            true,
                        )
                    }
                    other => (
                        ExprKind::Unary {
                            op: UnOp::Not,
                            operand: Box::new(Expr {
                                kind: ExprKind::Binary {
                                    op: other,
                                    left,
                                    right,
                                },
                                span: operand_span,
                            }),
                        },
                        false,
                    ),
                },
                other => (
                    ExprKind::Unary {
                        op: UnOp::Not,
                        operand: Box::new(Expr {
                            kind: other,
                            span: operand_span,
                        }),
                    },
                    false,
                ),
            }
        }
        ExprKind::Binary {
            op: op @ (BinOp::And | BinOp::Or),
            left,
            right,
        } => {
            let mut left = *left;
            let mut right = *right;
            let left_changed = rewrite_condition_expr(&mut left, ctx);
            let right_changed = rewrite_condition_expr(&mut right, ctx);
            (
                ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                left_changed || right_changed,
            )
        }
        ExprKind::Paren(inner) => {
            let mut inner = *inner;
            let changed = rewrite_condition_expr(&mut inner, ctx);
            (ExprKind::Paren(Box::new(inner)), changed)
        }
        other => (other, false),
    };
    expr.kind = new_kind;
    changed
}

fn not_wrap(expr: Expr, ctx: &mut PassContext) -> Expr {
    Expr {
        kind: ExprKind::Unary {
            op: UnOp::Not,
            operand: Box::new(expr),
        },
        span: ctx.alloc_span(),
    }
}

/// Negate a condition for branch swapping. `not X` becomes `X` so repeated
/// inversion does not accumulate negation layers.
fn negate_condition(cond: Expr, ctx: &mut PassContext) -> Expr {
    match cond.kind {
        ExprKind::Unary {
            op: UnOp::Not,
            operand,
        } => *operand,
        other => {
            let span = ctx.alloc_span();
            Expr {
                kind: ExprKind::Unary {
                    op: UnOp::Not,
                    operand: Box::new(Expr {
                        kind: other,
                        span: cond.span,
                    }),
                },
                span,
            }
        }
    }
}

/// `while C do B end` -> `if C then repeat B until not C end` is unsafe when a
/// local declared directly in `B` has the same name as any variable referenced
/// by `C`: in `repeat ... until`, locals from the loop body are visible in the
/// `until` expression, so the cloned condition would resolve differently.
fn while_inversion_is_safe(cond: &Expr, body: &Block) -> bool {
    let mut referenced = HashSet::new();
    collect_expr_names(cond, &mut referenced);
    if referenced.is_empty() {
        return true;
    }
    for stmt in &body.stmts {
        match &stmt.kind {
            StmtKind::Local { names, .. } => {
                for name in names {
                    if referenced.contains(&name.name) {
                        return false;
                    }
                }
            }
            StmtKind::LocalFunction { name, .. } if referenced.contains(&name.name) => {
                return false
            }
            _ => {}
        }
    }
    true
}

fn collect_expr_names(expr: &Expr, names: &mut HashSet<String>) {
    match &expr.kind {
        ExprKind::Name(name) => {
            names.insert(name.clone());
        }
        ExprKind::Nil
        | ExprKind::Bool(_)
        | ExprKind::Number { .. }
        | ExprKind::String(_)
        | ExprKind::Vararg => {}
        ExprKind::InterpolatedString(segments) => {
            for segment in segments {
                if let InterpSegment::Expr(inner) = segment {
                    collect_expr_names(inner, names);
                }
            }
        }
        ExprKind::Function(body) => collect_block_names(&body.body, names),
        ExprKind::Table(fields) => {
            for field in fields {
                match field {
                    TableField::Array(value) => collect_expr_names(value, names),
                    TableField::Named { value, .. } => collect_expr_names(value, names),
                    TableField::Indexed { key, value } => {
                        collect_expr_names(key, names);
                        collect_expr_names(value, names);
                    }
                }
            }
        }
        ExprKind::Binary { left, right, .. } => {
            collect_expr_names(left, names);
            collect_expr_names(right, names);
        }
        ExprKind::Unary { operand, .. } => collect_expr_names(operand, names),
        ExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_expr_names(cond, names);
            collect_expr_names(then_expr, names);
            collect_expr_names(else_expr, names);
        }
        ExprKind::Field { object, .. } => collect_expr_names(object, names),
        ExprKind::Index { object, index } => {
            collect_expr_names(object, names);
            collect_expr_names(index, names);
        }
        ExprKind::Call { func, args, .. } => {
            collect_expr_names(func, names);
            for arg in args {
                collect_expr_names(arg, names);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            collect_expr_names(object, names);
            for arg in args {
                collect_expr_names(arg, names);
            }
        }
        ExprKind::Paren(inner) => collect_expr_names(inner, names),
        ExprKind::TypeAssertion { expr, .. } => collect_expr_names(expr, names),
    }
}

fn collect_block_names(block: &Block, names: &mut HashSet<String>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Local { values, .. } => {
                for value in values {
                    collect_expr_names(value, names);
                }
            }
            StmtKind::Assign {
                targets, values, ..
            } => {
                for target in targets {
                    collect_expr_names(target, names);
                }
                for value in values {
                    collect_expr_names(value, names);
                }
            }
            StmtKind::Call(expr) => collect_expr_names(expr, names),
            StmtKind::Do(block) => collect_block_names(block, names),
            StmtKind::While { cond, body } => {
                collect_expr_names(cond, names);
                collect_block_names(body, names);
            }
            StmtKind::Repeat { body, cond } => {
                collect_block_names(body, names);
                collect_expr_names(cond, names);
            }
            StmtKind::NumericFor {
                start,
                end,
                step,
                body,
                ..
            } => {
                collect_expr_names(start, names);
                collect_expr_names(end, names);
                if let Some(step) = step {
                    collect_expr_names(step, names);
                }
                collect_block_names(body, names);
            }
            StmtKind::GenericFor { iter, body, .. } => {
                for expr in iter {
                    collect_expr_names(expr, names);
                }
                collect_block_names(body, names);
            }
            StmtKind::If {
                branches,
                else_branch,
            } => {
                for (cond, body) in branches {
                    collect_expr_names(cond, names);
                    collect_block_names(body, names);
                }
                if let Some(block) = else_branch {
                    collect_block_names(block, names);
                }
            }
            StmtKind::FunctionDecl { body, .. } | StmtKind::LocalFunction { body, .. } => {
                collect_block_names(&body.body, names);
            }
            StmtKind::Return { values } => {
                for value in values {
                    collect_expr_names(value, names);
                }
            }
            StmtKind::Break | StmtKind::Continue | StmtKind::TypeAlias { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::astutil::SpanAlloc;
    use crate::framework::{Intensity, PassContext};
    use crate::seed::Seed;
    use artex_codegen::generate;
    use artex_diagnostics::{is_clean, Dialect};
    use artex_parser::parse;
    use artex_semantic::analyze;

    fn config() -> ControlFlowConfig {
        ControlFlowConfig {
            enabled: true,
            invert_conditionals: true,
            rewrite_conditions: true,
            invert_loops: true,
            repeat_to_while: true,
            double_negation: false,
        }
    }

    fn run(src: &str, dialect: Dialect, config: ControlFlowConfig) -> (String, PassOutcome) {
        let parsed = parse(src, dialect);
        assert!(
            is_clean(&parsed.diagnostics),
            "parse failed for {src:?}: {:?}",
            parsed.diagnostics
        );
        let mut program = Program::new(parsed.chunk, dialect);
        let alloc = SpanAlloc::new(&program.chunk);
        let mut ctx = PassContext::new(dialect, Seed::from_u64(7), Intensity::High, alloc);
        let mut pass = ControlFlowPass::new(config);
        let outcome = pass.run(&mut program, &mut ctx).unwrap();
        let output = generate(&program.chunk, dialect);
        let reparsed = parse(&output, dialect);
        assert!(
            is_clean(&reparsed.diagnostics),
            "generated output does not parse: {output:?}: {:?}",
            reparsed.diagnostics
        );
        let model = analyze(&reparsed.chunk, dialect);
        assert!(
            is_clean(&model.diagnostics),
            "generated output has semantic errors: {output:?}: {:?}",
            model.diagnostics
        );
        (output, outcome)
    }

    #[test]
    fn inverts_if_else_and_swaps_branches() {
        let src = "local x = 0\nif a then x = 1 else x = 2 end\nreturn x\n";
        let (output, outcome) = run(src, Dialect::Lua51, config());
        assert_eq!(outcome.metrics.get("conditionals_inverted"), Some(&1));
        assert!(
            output.contains("if not a then x=2 else x=1 end"),
            "{output}"
        );
    }

    #[test]
    fn inverts_if_without_else_using_empty_then() {
        let src = "if a then work() end\n";
        let (output, outcome) = run(src, Dialect::Lua51, config());
        assert_eq!(outcome.metrics.get("conditionals_inverted"), Some(&1));
        assert!(output.contains("if not a then else work()end"), "{output}");
    }

    fn condition_only_config() -> ControlFlowConfig {
        ControlFlowConfig {
            enabled: true,
            invert_conditionals: false,
            rewrite_conditions: true,
            invert_loops: false,
            repeat_to_while: false,
            double_negation: false,
        }
    }

    #[test]
    fn rewrites_de_morgan_and_knows_nan_safe_limits() {
        let src = "if not (a == b) then work() end\nif not (a < b) then work() end\n";
        let (output, _) = run(src, Dialect::Lua51, condition_only_config());
        assert!(output.contains("if a~=b then"), "{output}");
        // `not (a < b)` must not become `a >= b` because of NaN.
        assert!(output.contains("if not(a<b)then"), "{output}");
        assert!(!output.contains("a>=b"), "{output}");
    }

    #[test]
    fn rewrites_de_morgan_for_and_or_conditions() {
        let src = "if not (a and b) then work() end\nif not (a or b) then work() end\n";
        let (output, _) = run(src, Dialect::Lua51, condition_only_config());
        assert!(output.contains("if not a or not b then"), "{output}");
        assert!(output.contains("if not a and not b then"), "{output}");
    }

    #[test]
    fn double_negation_is_opt_in() {
        let src = "if x then work() end\n";
        let (base, _) = run(src, Dialect::Lua51, config());
        assert!(!base.contains("not not"), "{base}");
        let mut doubled = config();
        doubled.invert_conditionals = false;
        doubled.double_negation = true;
        let (output, outcome) = run(src, Dialect::Lua51, doubled);
        assert!(output.contains("if not not x then"), "{output}");
        assert!(outcome.metrics.get("double_negations").unwrap() >= &1);
    }

    #[test]
    fn inverts_while_loop_preserving_evaluation_structure() {
        let src = "local i = 0\nwhile i < 3 do i = i + 1 end\nreturn i\n";
        let (output, outcome) = run(src, Dialect::Lua51, config());
        assert_eq!(outcome.metrics.get("loops_inverted"), Some(&1));
        assert!(
            output.contains("if i<3 then repeat i=i+1 until not(i<3)end"),
            "{output}"
        );
    }

    #[test]
    fn skips_while_inversion_when_body_shadows_condition_name() {
        let src = "local x = true\nwhile x do local x = false; work() end\n";
        let (output, outcome) = run(src, Dialect::Lua51, config());
        assert_eq!(outcome.metrics.get("loops_inverted"), None);
        assert!(output.contains("while x do"), "{output}");
    }

    #[test]
    fn rewrites_repeat_to_while_without_continue() {
        let src = "local i = 0\nrepeat i = i + 1 until i == 3\nreturn i\n";
        let (output, outcome) = run(src, Dialect::Lua51, config());
        assert_eq!(outcome.metrics.get("repeat_loops_rewritten"), Some(&1));
        assert!(
            output.contains("while true do i=i+1;if i==3 then break end end"),
            "{output}"
        );
    }

    #[test]
    fn repeat_continue_blocks_while_rewrite() {
        let src = "repeat if skip then continue end; work() until done\n";
        let (output, outcome) = run(src, Dialect::Luau, config());
        assert_eq!(outcome.metrics.get("repeat_loops_rewritten"), Some(&0));
        assert!(output.starts_with("repeat"), "{output}");
    }

    #[test]
    fn repeat_with_tail_return_is_not_rewritten() {
        let src = "local function f() repeat return 1 until false end\nreturn f\n";
        let (output, outcome) = run(src, Dialect::Lua51, config());
        assert_ne!(outcome.metrics.get("repeat_loops_rewritten"), Some(&1));
        assert!(output.contains("repeat return 1 until false"), "{output}");
    }

    #[test]
    fn repeat_condition_still_sees_body_locals_after_rewrite() {
        let src = "local n = 0\nrepeat local next_value = n + 1; n = next_value until next_value > 2\nreturn n\n";
        let (output, outcome) = run(src, Dialect::Lua51, config());
        assert_eq!(outcome.metrics.get("repeat_loops_rewritten"), Some(&1));
        assert!(
            output.contains("while true do local "),
            "body local must stay in loop scope: {output}"
        );
        // Semantic analysis above already verified `next_value` in the
        // condition resolves to the local declared in the loop body.
    }

    #[test]
    fn deterministic_for_same_seed_and_varies_for_other_seeds() {
        let src = "if a then work() end\nwhile b do work() end\n";
        let parsed = parse(src, Dialect::Lua51);
        let render = |seed: u64| {
            let mut program = Program::new(parsed.chunk.clone(), Dialect::Lua51);
            let alloc = SpanAlloc::new(&program.chunk);
            let mut ctx = PassContext::new(
                Dialect::Lua51,
                Seed::from_u64(seed),
                Intensity::Balanced,
                alloc,
            );
            let mut pass = ControlFlowPass::new(config());
            pass.run(&mut program, &mut ctx).unwrap();
            generate(&program.chunk, Dialect::Lua51)
        };
        assert_eq!(render(1), render(1));
        // Balanced transforms ~80% of sites, so across several seeds some
        // output must differ.
        let outputs: HashSet<String> = (0..16).map(render).collect();
        assert!(outputs.len() > 1, "expected seed-dependent selection");
    }
}
