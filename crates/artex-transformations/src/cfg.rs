//! Control-flow graph construction for statement blocks.
//!
//! The CFG is built from the AST of a statement block. Linear statements are
//! grouped into basic blocks; `if`, `while`, `repeat`, numeric/generic `for`,
//! `break`, `continue` and `return` introduce edges. Function bodies are
//! separate control-flow regions and are represented as opaque statements in
//! the enclosing graph (their own CFG can be built independently).
//!
//! The control-flow transformation pass uses the CFG to detect whether a
//! `repeat` loop contains a `continue` edge that would make a `while`
//! rewrite unsafe; tests also use the graph to verify basic block structure
//! and edge kinds. The representation deliberately stays close to the
//! structured AST so transformations can map decisions back to exact nodes.

use artex_ast::*;
use artex_diagnostics::Span;

pub type BlockId = usize;

/// Classification of the control-flow edge between two basic blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EdgeKind {
    /// Unconditional sequential flow.
    Fallthrough,
    /// Condition evaluated truthy.
    True,
    /// Condition evaluated falsy.
    False,
    /// Back edge of a loop body to its header.
    LoopBack,
    /// `break` transfer to the loop exit.
    Break,
    /// `continue` transfer to the loop continuation point.
    Continue,
    /// Function `return` transfer to the function exit.
    Return,
    /// Normal fall-off from the root block.
    Exit,
}

impl EdgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EdgeKind::Fallthrough => "fallthrough",
            EdgeKind::True => "true",
            EdgeKind::False => "false",
            EdgeKind::LoopBack => "loop-back",
            EdgeKind::Break => "break",
            EdgeKind::Continue => "continue",
            EdgeKind::Return => "return",
            EdgeKind::Exit => "exit",
        }
    }
}

/// Loop variant attached to a loop-header terminator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoopKind {
    While,
    Repeat,
    NumericFor,
    GenericFor,
}

impl LoopKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LoopKind::While => "while",
            LoopKind::Repeat => "repeat",
            LoopKind::NumericFor => "numeric-for",
            LoopKind::GenericFor => "generic-for",
        }
    }
}

/// A non-terminating statement attached to a basic block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StmtClass {
    Local,
    Assign,
    Call,
    FunctionDecl,
    LocalFunction,
    TypeAlias,
}

impl StmtClass {
    pub fn as_str(self) -> &'static str {
        match self {
            StmtClass::Local => "local",
            StmtClass::Assign => "assign",
            StmtClass::Call => "call",
            StmtClass::FunctionDecl => "function",
            StmtClass::LocalFunction => "local-function",
            StmtClass::TypeAlias => "type-alias",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CfgStmt {
    pub class: StmtClass,
    pub span: Span,
}

/// How a basic block ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminator {
    /// No explicit terminator; flow continues into the block's successors.
    Fallthrough,
    /// Conditional branch (one `True` edge per arm, one `False` edge for the
    /// fall-through arm / else / continuation).
    Branch {
        arms: usize,
    },
    /// Loop header test.
    Loop {
        kind: LoopKind,
    },
    Break,
    Continue,
    Return,
    /// Synthetic exit block.
    End,
}

impl Terminator {
    pub fn as_str(self) -> &'static str {
        match self {
            Terminator::Fallthrough => "fallthrough",
            Terminator::Branch { .. } => "branch",
            Terminator::Loop { .. } => "loop",
            Terminator::Break => "break",
            Terminator::Continue => "continue",
            Terminator::Return => "return",
            Terminator::End => "end",
        }
    }
}

/// A basic block of the control-flow graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasicBlock {
    pub id: BlockId,
    pub stmts: Vec<CfgStmt>,
    pub terminator: Terminator,
    pub successors: Vec<(BlockId, EdgeKind)>,
    pub predecessors: Vec<BlockId>,
}

/// Control-flow graph of a statement block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlFlowGraph {
    pub blocks: Vec<BasicBlock>,
    pub entry: BlockId,
    pub exit: BlockId,
}

impl ControlFlowGraph {
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    pub fn edge_count(&self) -> usize {
        self.blocks.iter().map(|b| b.successors.len()).sum()
    }

    pub fn edges(&self) -> Vec<(BlockId, BlockId, EdgeKind)> {
        let mut edges = Vec::new();
        for block in &self.blocks {
            for &(target, kind) in &block.successors {
                edges.push((block.id, target, kind));
            }
        }
        edges
    }

    pub fn edge_count_of(&self, kind: EdgeKind) -> usize {
        self.blocks
            .iter()
            .flat_map(|b| b.successors.iter())
            .filter(|(_, k)| *k == kind)
            .count()
    }

    pub fn has_edge_kind(&self, kind: EdgeKind) -> bool {
        self.edge_count_of(kind) > 0
    }

    /// Total number of branch/loop decisions in the graph.
    pub fn decision_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.terminator,
                    Terminator::Branch { .. } | Terminator::Loop { .. }
                )
            })
            .count()
    }
}

/// Build the CFG for a block of statements.
pub fn build_cfg(block: &Block) -> ControlFlowGraph {
    let mut builder = CfgBuilder::new();
    let mut loops: Vec<LoopTargets> = Vec::new();
    let fallthrough = builder.build_stmts(&block.stmts, builder.entry, &mut loops);
    if let Some(last) = fallthrough {
        let exit = builder.exit;
        builder.add_edge(last, exit, EdgeKind::Exit);
    }
    builder.finish()
}

#[derive(Clone, Copy)]
struct LoopTargets {
    break_target: BlockId,
    continue_target: BlockId,
}

struct CfgBuilder {
    blocks: Vec<BasicBlock>,
    entry: BlockId,
    exit: BlockId,
}

impl CfgBuilder {
    fn new() -> CfgBuilder {
        let entry = BasicBlock {
            id: 0,
            stmts: Vec::new(),
            terminator: Terminator::Fallthrough,
            successors: Vec::new(),
            predecessors: Vec::new(),
        };
        let exit = BasicBlock {
            id: 1,
            stmts: Vec::new(),
            terminator: Terminator::End,
            successors: Vec::new(),
            predecessors: Vec::new(),
        };
        CfgBuilder {
            blocks: vec![entry, exit],
            entry: 0,
            exit: 1,
        }
    }

    fn new_block(&mut self) -> BlockId {
        let id = self.blocks.len();
        self.blocks.push(BasicBlock {
            id,
            stmts: Vec::new(),
            terminator: Terminator::Fallthrough,
            successors: Vec::new(),
            predecessors: Vec::new(),
        });
        id
    }

    fn add_edge(&mut self, from: BlockId, to: BlockId, kind: EdgeKind) {
        let successors = &mut self.blocks[from].successors;
        if !successors
            .iter()
            .any(|&(target, k)| target == to && k == kind)
        {
            successors.push((to, kind));
        }
    }

    fn push_stmt(&mut self, block: BlockId, class: StmtClass, span: Span) {
        self.blocks[block].stmts.push(CfgStmt { class, span });
    }

    /// Build statements starting in `current`. Returns the block where normal
    /// fall-through continues, or `None` if the code path terminates.
    fn build_stmts(
        &mut self,
        stmts: &[Stmt],
        mut current: BlockId,
        loops: &mut Vec<LoopTargets>,
    ) -> Option<BlockId> {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Local { .. } => self.push_stmt(current, StmtClass::Local, stmt.span),
                StmtKind::Assign { .. } => self.push_stmt(current, StmtClass::Assign, stmt.span),
                StmtKind::Call(_) => self.push_stmt(current, StmtClass::Call, stmt.span),
                StmtKind::FunctionDecl { .. } => {
                    self.push_stmt(current, StmtClass::FunctionDecl, stmt.span)
                }
                StmtKind::LocalFunction { .. } => {
                    self.push_stmt(current, StmtClass::LocalFunction, stmt.span)
                }
                StmtKind::TypeAlias { .. } => {
                    self.push_stmt(current, StmtClass::TypeAlias, stmt.span)
                }
                StmtKind::Do(block) => {
                    current = self.build_stmts(&block.stmts, current, loops)?;
                }
                StmtKind::Return { .. } => {
                    self.blocks[current].terminator = Terminator::Return;
                    let exit = self.exit;
                    self.add_edge(current, exit, EdgeKind::Return);
                    return None;
                }
                StmtKind::Break => {
                    self.blocks[current].terminator = Terminator::Break;
                    if let Some(target) = loops.last().copied() {
                        self.add_edge(current, target.break_target, EdgeKind::Break);
                    }
                    return None;
                }
                StmtKind::Continue => {
                    self.blocks[current].terminator = Terminator::Continue;
                    if let Some(target) = loops.last().copied() {
                        self.add_edge(current, target.continue_target, EdgeKind::Continue);
                    }
                    return None;
                }
                StmtKind::If {
                    branches,
                    else_branch,
                } => {
                    current = self.build_if(current, branches, else_branch, loops);
                }
                StmtKind::While { body, .. } => {
                    current = self.build_loop_header(
                        current,
                        LoopKind::While,
                        body,
                        loops,
                        LoopShape::While,
                    );
                }
                StmtKind::Repeat { body, .. } => {
                    current = self.build_repeat(current, body, loops);
                }
                StmtKind::NumericFor { body, .. } => {
                    current = self.build_loop_header(
                        current,
                        LoopKind::NumericFor,
                        body,
                        loops,
                        LoopShape::While,
                    );
                }
                StmtKind::GenericFor { body, .. } => {
                    current = self.build_loop_header(
                        current,
                        LoopKind::GenericFor,
                        body,
                        loops,
                        LoopShape::While,
                    );
                }
            }
        }
        Some(current)
    }

    fn build_if(
        &mut self,
        start: BlockId,
        branches: &[(Expr, Block)],
        else_branch: &Option<Block>,
        loops: &mut Vec<LoopTargets>,
    ) -> BlockId {
        let continuation = self.new_block();
        let mut cond_block = start;
        let total = branches.len();
        for (index, (_, body)) in branches.iter().enumerate() {
            let then_block = self.new_block();
            let is_last = index + 1 == total;
            let false_target = if !is_last || else_branch.is_some() {
                self.new_block()
            } else {
                continuation
            };
            self.blocks[cond_block].terminator = Terminator::Branch { arms: total };
            self.add_edge(cond_block, then_block, EdgeKind::True);
            self.add_edge(cond_block, false_target, EdgeKind::False);
            if let Some(fall) = self.build_stmts(&body.stmts, then_block, loops) {
                self.add_edge(fall, continuation, EdgeKind::Fallthrough);
            }
            if is_last {
                if let Some(else_block) = else_branch {
                    if let Some(fall) = self.build_stmts(&else_block.stmts, false_target, loops) {
                        self.add_edge(fall, continuation, EdgeKind::Fallthrough);
                    }
                }
            } else {
                cond_block = false_target;
            }
        }
        continuation
    }

    fn build_loop_header(
        &mut self,
        start: BlockId,
        kind: LoopKind,
        body: &Block,
        loops: &mut Vec<LoopTargets>,
        _shape: LoopShape,
    ) -> BlockId {
        let header = self.new_block();
        let body_block = self.new_block();
        let exit = self.new_block();
        self.add_edge(start, header, EdgeKind::Fallthrough);
        self.blocks[header].terminator = Terminator::Loop { kind };
        self.add_edge(header, body_block, EdgeKind::True);
        self.add_edge(header, exit, EdgeKind::False);
        loops.push(LoopTargets {
            break_target: exit,
            continue_target: header,
        });
        if let Some(fall) = self.build_stmts(&body.stmts, body_block, loops) {
            self.add_edge(fall, header, EdgeKind::LoopBack);
        }
        loops.pop();
        exit
    }

    fn build_repeat(
        &mut self,
        start: BlockId,
        body: &Block,
        loops: &mut Vec<LoopTargets>,
    ) -> BlockId {
        let body_block = self.new_block();
        let cond_block = self.new_block();
        let exit = self.new_block();
        self.add_edge(start, body_block, EdgeKind::Fallthrough);
        loops.push(LoopTargets {
            break_target: exit,
            continue_target: cond_block,
        });
        if let Some(fall) = self.build_stmts(&body.stmts, body_block, loops) {
            self.add_edge(fall, cond_block, EdgeKind::Fallthrough);
        }
        loops.pop();
        self.blocks[cond_block].terminator = Terminator::Loop {
            kind: LoopKind::Repeat,
        };
        // Repeat evaluates the condition after the body: true exits, false
        // loops back into the body.
        self.add_edge(cond_block, exit, EdgeKind::True);
        self.add_edge(cond_block, body_block, EdgeKind::False);
        exit
    }

    fn finish(mut self) -> ControlFlowGraph {
        for source in 0..self.blocks.len() {
            let source_id = self.blocks[source].id;
            let successors = self.blocks[source].successors.clone();
            for (target, _) in successors {
                let preds = &mut self.blocks[target].predecessors;
                if !preds.contains(&source_id) {
                    preds.push(source_id);
                }
            }
        }
        for block in &mut self.blocks {
            block.predecessors.sort_unstable();
        }
        ControlFlowGraph {
            blocks: self.blocks,
            entry: self.entry,
            exit: self.exit,
        }
    }
}

#[derive(Clone, Copy)]
enum LoopShape {
    While,
}

/// True when the CFG for a wrapper block containing `stmt` has a `continue`
/// edge. Used conservatively by the `repeat` -> `while` rewrite: any
/// `continue` inside the repeat (including nested loops) blocks the rewrite
/// because `continue` skips the trailing condition test in the transformed
/// loop.
pub fn has_continue_edge(stmt: &Stmt) -> bool {
    let wrapper = Block {
        stmts: vec![stmt.clone()],
        span: stmt.span,
    };
    build_cfg(&wrapper).has_edge_kind(EdgeKind::Continue)
}

#[cfg(test)]
mod tests {
    use super::*;
    use artex_diagnostics::Dialect;
    use artex_parser::parse;

    fn cfg_of(src: &str) -> ControlFlowGraph {
        let parsed = parse(src, Dialect::Luau);
        assert!(
            parsed.diagnostics.iter().all(|d| !d.is_error()),
            "{:?}",
            parsed.diagnostics
        );
        build_cfg(&parsed.chunk.block)
    }

    #[test]
    fn straight_line_code_is_one_basic_block() {
        let cfg = cfg_of("local a = 1\na = a + 1\nprint(a)\n");
        // entry + exit only; all statements live in the entry block.
        assert_eq!(cfg.block_count(), 2);
        assert_eq!(cfg.blocks[cfg.entry].stmts.len(), 3);
        assert_eq!(cfg.blocks[cfg.entry].terminator, Terminator::Fallthrough);
        assert!(cfg.has_edge_kind(EdgeKind::Exit));
    }

    #[test]
    fn if_else_produces_true_false_edges_and_join() {
        let cfg = cfg_of("if x then print(1) else print(2) end\nprint(3)\n");
        assert!(cfg.has_edge_kind(EdgeKind::True));
        assert!(cfg.has_edge_kind(EdgeKind::False));
        assert!(cfg.has_edge_kind(EdgeKind::Fallthrough));
        assert!(cfg.decision_count() >= 1);
        // Join block has two predecessors (then and else arms).
        assert!(cfg.blocks.iter().any(|b| b.predecessors.len() >= 2));
    }

    #[test]
    fn while_loop_has_back_edge_and_break_continue_edges() {
        let cfg = cfg_of(
            "while x do\n  if y then break end\n  if z then continue end\n  x = x - 1\nend\n",
        );
        assert!(cfg.has_edge_kind(EdgeKind::LoopBack));
        assert!(cfg.has_edge_kind(EdgeKind::Break));
        assert!(cfg.has_edge_kind(EdgeKind::Continue));
        assert!(cfg.blocks.iter().any(|b| matches!(
            b.terminator,
            Terminator::Loop {
                kind: LoopKind::While
            }
        )));
    }

    #[test]
    fn repeat_continue_targets_condition_block() {
        let cfg = cfg_of("repeat\n  if skip then continue end\n  work()\nuntil done\n");
        assert!(cfg.has_edge_kind(EdgeKind::Continue));
        let cond_block = cfg
            .blocks
            .iter()
            .find(|b| {
                matches!(
                    b.terminator,
                    Terminator::Loop {
                        kind: LoopKind::Repeat
                    }
                )
            })
            .expect("repeat condition block");
        assert!(cfg.blocks.iter().any(|b| b
            .successors
            .iter()
            .any(|&(target, k)| target == cond_block.id && k == EdgeKind::Continue)));
    }

    #[test]
    fn numeric_and_generic_for_have_loop_headers() {
        let cfg =
            cfg_of("for i = 1, 10 do print(i) end\nfor k, v in pairs(t) do print(k, v) end\n");
        assert!(cfg.blocks.iter().any(|b| matches!(
            b.terminator,
            Terminator::Loop {
                kind: LoopKind::NumericFor
            }
        )));
        assert!(cfg.blocks.iter().any(|b| matches!(
            b.terminator,
            Terminator::Loop {
                kind: LoopKind::GenericFor
            }
        )));
    }

    #[test]
    fn return_creates_return_edge_to_exit() {
        let cfg = cfg_of("local function f() return 1 end\nreturn f()\n");
        assert!(cfg.has_edge_kind(EdgeKind::Return));
    }

    #[test]
    fn has_continue_edge_detects_continue_for_repeat_rewrite() {
        let parsed = parse("repeat if x then continue end until y", Dialect::Luau);
        assert!(has_continue_edge(&parsed.chunk.block.stmts[0]));
        let parsed = parse("repeat work() until y", Dialect::Lua51);
        assert!(!has_continue_edge(&parsed.chunk.block.stmts[0]));
    }
}
