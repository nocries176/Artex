//! Extensible transformation pipeline framework.
//!
//! Every protection pass implements [`TransformPass`] and exposes
//! [`PassMetadata`]: a unique identifier, description, supported dialects,
//! hard dependencies, ordering constraints, static intensity and estimated
//! performance impact. [`PipelineBuilder`] validates the requested set of
//! passes, resolves dependencies with a stable topological sort and produces
//! an executable [`Pipeline`].
//!
//! The pipeline owns the semantic model of the program and refreshes it after
//! every pass that changes the AST, so a pass never observes a stale model and
//! generated code is checked for semantic validity before the next pass runs.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::time::{Duration, Instant};

use artex_ast::Chunk;
use artex_diagnostics::{has_errors, Dialect};
use artex_semantic::{analyze, SemanticModel};

use crate::astutil::SpanAlloc;
use crate::seed::{Rng, Seed};

/// Dialects supported by all Phase 3 passes.
pub const LUA_AND_LUAU: &[Dialect] = &[Dialect::Lua51, Dialect::Luau];

/// Build-time transformation intensity. Controls how eagerly optional,
/// semantics-preserving rewrites are applied by a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Intensity {
    /// Apply optional rewrites to roughly half of eligible sites.
    Low,
    /// Apply optional rewrites to most eligible sites.
    Balanced,
    /// Apply every enabled rewrite at every eligible site.
    High,
}

impl Intensity {
    pub fn from_id(value: &str) -> Option<Intensity> {
        match value.trim().to_ascii_lowercase().as_str() {
            "low" | "light" => Some(Intensity::Low),
            "balanced" | "medium" | "standard" => Some(Intensity::Balanced),
            "high" | "aggressive" | "maximum" => Some(Intensity::High),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Intensity::Low => "low",
            Intensity::Balanced => "balanced",
            Intensity::High => "high",
        }
    }

    /// Percentage of eligible sites transformed by optional rewrites.
    pub fn percent(self) -> u32 {
        match self {
            Intensity::Low => 50,
            Intensity::Balanced => 80,
            Intensity::High => 100,
        }
    }
}

impl fmt::Display for Intensity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// Static intensity classification reported by a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassIntensity {
    Light,
    Moderate,
    Heavy,
}

impl PassIntensity {
    pub fn as_str(self) -> &'static str {
        match self {
            PassIntensity::Light => "light",
            PassIntensity::Moderate => "moderate",
            PassIntensity::Heavy => "heavy",
        }
    }
}

/// Estimated runtime/size impact reported by a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PerformanceImpact {
    Low,
    Medium,
    High,
}

impl PerformanceImpact {
    pub fn as_str(self) -> &'static str {
        match self {
            PerformanceImpact::Low => "low",
            PerformanceImpact::Medium => "medium",
            PerformanceImpact::High => "high",
        }
    }
}

/// Metadata every transformation pass must publish.
#[derive(Clone, Copy, Debug)]
pub struct PassMetadata {
    /// Unique stable identifier used in configuration and reports.
    pub id: &'static str,
    pub description: &'static str,
    /// Dialects for which this pass is implemented and tested.
    pub dialects: &'static [Dialect],
    /// Hard requirements: these passes must also be present in the pipeline.
    pub requires: &'static [&'static str],
    /// Soft ordering constraints: if these passes are present, this pass runs
    /// after them. Unlike `requires`, a missing pass is not an error.
    pub after: &'static [&'static str],
    pub intensity: PassIntensity,
    pub performance: PerformanceImpact,
}

/// Summary of one pass execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassOutcome {
    pub changed: bool,
    pub metrics: BTreeMap<String, u64>,
}

impl PassOutcome {
    pub fn unchanged() -> PassOutcome {
        PassOutcome {
            changed: false,
            metrics: BTreeMap::new(),
        }
    }

    pub fn changed() -> PassOutcome {
        PassOutcome {
            changed: true,
            metrics: BTreeMap::new(),
        }
    }

    pub fn with_metric(mut self, key: &str, value: u64) -> PassOutcome {
        self.metrics.insert(key.to_string(), value);
        self
    }

    pub fn set_metric(&mut self, key: &str, value: u64) {
        self.metrics.insert(key.to_string(), value);
    }

    pub fn add_metric(&mut self, key: &str, value: u64) {
        *self.metrics.entry(key.to_string()).or_insert(0) += value;
    }
}

/// A transformation pass.
pub trait TransformPass {
    fn metadata(&self) -> PassMetadata;

    fn run(
        &mut self,
        program: &mut Program,
        ctx: &mut PassContext,
    ) -> Result<PassOutcome, TransformError>;
}

/// The program being transformed together with its current semantic model.
#[derive(Clone, Debug)]
pub struct Program {
    pub chunk: Chunk,
    pub model: SemanticModel,
}

impl Program {
    pub fn new(chunk: Chunk, dialect: Dialect) -> Program {
        let model = analyze(&chunk, dialect);
        Program { chunk, model }
    }

    /// Refresh the semantic model after an AST change.
    pub fn reanalyze(&mut self, dialect: Dialect) {
        self.model = analyze(&self.chunk, dialect);
    }
}

/// State shared by passes during one pipeline run.
pub struct PassContext {
    pub dialect: Dialect,
    pub seed: Seed,
    pub intensity: Intensity,
    pub spans: SpanAlloc,
    rng: Rng,
}

impl PassContext {
    pub fn new(
        dialect: Dialect,
        seed: Seed,
        intensity: Intensity,
        spans: SpanAlloc,
    ) -> PassContext {
        PassContext {
            dialect,
            seed,
            intensity,
            spans,
            rng: seed.rng(),
        }
    }

    /// Reset the pass RNG to a deterministic stream derived from the build
    /// seed and the pass identifier.
    fn select_pass_rng(&mut self, pass_id: &str) {
        self.rng = self.seed.derive(pass_id).rng();
    }

    pub fn rng(&mut self) -> &mut Rng {
        &mut self.rng
    }

    pub fn alloc_span(&mut self) -> artex_diagnostics::Span {
        self.spans.alloc()
    }

    /// True when an optional rewrite should be applied at the current
    /// intensity level (100% for [`Intensity::High`]).
    pub fn should_transform(&mut self) -> bool {
        self.rng.chance_percent(self.intensity.percent())
    }
}

/// Structured transformation failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransformError {
    UnknownPass { pass: String },
    DuplicatePass { pass: String },
    MissingDependency { pass: String, dependency: String },
    DependencyCycle { passes: Vec<String> },
    UnsupportedDialect { pass: String, dialect: Dialect },
    PassFailed { pass: String, message: String },
    SemanticValidation { pass: String, messages: Vec<String> },
    InvalidConfiguration(String),
}

impl fmt::Display for TransformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransformError::UnknownPass { pass } => {
                write!(f, "unknown transformation pass '{}'", pass)
            }
            TransformError::DuplicatePass { pass } => {
                write!(
                    f,
                    "transformation pass '{}' was registered more than once",
                    pass
                )
            }
            TransformError::MissingDependency { pass, dependency } => write!(
                f,
                "transformation pass '{}' requires '{}', which is not enabled",
                pass, dependency
            ),
            TransformError::DependencyCycle { passes } => write!(
                f,
                "transformation dependencies form a cycle: {}",
                passes.join(", ")
            ),
            TransformError::UnsupportedDialect { pass, dialect } => write!(
                f,
                "transformation pass '{}' does not support target dialect {}",
                pass,
                dialect.display_name()
            ),
            TransformError::PassFailed { pass, message } => {
                write!(f, "transformation pass '{}' failed: {}", pass, message)
            }
            TransformError::SemanticValidation { pass, messages } => write!(
                f,
                "semantic validation failed after pass '{}': {}",
                pass,
                messages.join("; ")
            ),
            TransformError::InvalidConfiguration(message) => {
                write!(f, "invalid transformation configuration: {}", message)
            }
        }
    }
}

impl std::error::Error for TransformError {}

/// Per-pass execution report.
#[derive(Clone, Debug)]
pub struct PassReport {
    pub id: String,
    pub changed: bool,
    pub metrics: BTreeMap<String, u64>,
    pub duration: Duration,
}

/// Result of running a complete pipeline.
#[derive(Clone, Debug)]
pub struct PipelineRun {
    pub program: Program,
    pub reports: Vec<PassReport>,
    pub total_duration: Duration,
}

impl PipelineRun {
    /// Comma-separated list of passes that actually changed the program.
    pub fn changed_passes(&self) -> Vec<&str> {
        self.reports
            .iter()
            .filter(|r| r.changed)
            .map(|r| r.id.as_str())
            .collect()
    }

    pub fn report(&self, id: &str) -> Option<&PassReport> {
        self.reports.iter().find(|r| r.id == id)
    }
}

/// Builder for a validated, deterministically ordered pipeline.
pub struct PipelineBuilder {
    dialect: Dialect,
    seed: Seed,
    intensity: Intensity,
    passes: Vec<Box<dyn TransformPass>>,
    preferred_order: Option<Vec<String>>,
}

impl PipelineBuilder {
    pub fn new(dialect: Dialect, seed: Seed, intensity: Intensity) -> PipelineBuilder {
        PipelineBuilder {
            dialect,
            seed,
            intensity,
            passes: Vec::new(),
            preferred_order: None,
        }
    }

    pub fn add_pass(&mut self, pass: Box<dyn TransformPass>) -> &mut Self {
        self.passes.push(pass);
        self
    }

    /// Preferred ordering for independent passes. Dependencies and soft
    /// ordering constraints (`requires`/`after`) are still enforced.
    pub fn preferred_order(&mut self, order: Vec<String>) -> &mut Self {
        self.preferred_order = Some(order);
        self
    }

    pub fn build(self) -> Result<Pipeline, TransformError> {
        let PipelineBuilder {
            dialect,
            seed,
            intensity,
            mut passes,
            preferred_order,
        } = self;

        // Collect metadata and validate uniques/dialects.
        let mut ids: Vec<String> = Vec::with_capacity(passes.len());
        let mut seen: HashSet<String> = HashSet::new();
        for pass in &passes {
            let meta = pass.metadata();
            if !seen.insert(meta.id.to_string()) {
                return Err(TransformError::DuplicatePass {
                    pass: meta.id.to_string(),
                });
            }
            if !meta.dialects.contains(&dialect) {
                return Err(TransformError::UnsupportedDialect {
                    pass: meta.id.to_string(),
                    dialect,
                });
            }
            ids.push(meta.id.to_string());
        }

        // Validate preferred order references only enabled passes.
        if let Some(order) = &preferred_order {
            for id in order {
                if !seen.contains(id) {
                    return Err(TransformError::UnknownPass { pass: id.clone() });
                }
            }
        }

        // Build dependency edges: dep -> pass.
        let count = passes.len();
        let mut deps: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (index, pass) in passes.iter().enumerate() {
            let meta = pass.metadata();
            for required in meta.requires {
                let Some(dep_index) = ids.iter().position(|id| id == required) else {
                    return Err(TransformError::MissingDependency {
                        pass: meta.id.to_string(),
                        dependency: (*required).to_string(),
                    });
                };
                if dep_index != index {
                    deps[index].push(dep_index);
                }
            }
            for after in meta.after {
                if let Some(dep_index) = ids.iter().position(|id| id == after) {
                    if dep_index != index {
                        deps[index].push(dep_index);
                    }
                }
            }
            deps[index].sort_unstable();
            deps[index].dedup();
        }

        // Stable Kahn topological sort. Selection priority is the preferred
        // order when given, otherwise original registration order.
        let rank = |index: usize| -> usize {
            if let Some(order) = &preferred_order {
                order
                    .iter()
                    .position(|id| id == &ids[index])
                    .unwrap_or(usize::MAX / 2 + index)
            } else {
                index
            }
        };
        let mut emitted = vec![false; count];
        let mut order_indices: Vec<usize> = Vec::with_capacity(count);
        while order_indices.len() < count {
            let mut ready: Vec<usize> = (0..count)
                .filter(|&i| !emitted[i] && deps[i].iter().all(|&d| emitted[d]))
                .collect();
            if ready.is_empty() {
                let remaining: Vec<String> = (0..count)
                    .filter(|&i| !emitted[i])
                    .map(|i| ids[i].clone())
                    .collect();
                return Err(TransformError::DependencyCycle { passes: remaining });
            }
            ready.sort_by_key(|&i| (rank(i), i));
            let chosen = ready[0];
            emitted[chosen] = true;
            order_indices.push(chosen);
        }

        let mut ordered: Vec<Option<Box<dyn TransformPass>>> = passes.drain(..).map(Some).collect();
        let ordered_passes: Vec<Box<dyn TransformPass>> = order_indices
            .into_iter()
            .map(|i| ordered[i].take().expect("each pass selected once"))
            .collect();

        Ok(Pipeline {
            dialect,
            seed,
            intensity,
            passes: ordered_passes,
        })
    }
}

/// Validated transformation pipeline ready to execute.
pub struct Pipeline {
    dialect: Dialect,
    seed: Seed,
    intensity: Intensity,
    passes: Vec<Box<dyn TransformPass>>,
}

impl Pipeline {
    pub fn builder(dialect: Dialect, seed: Seed, intensity: Intensity) -> PipelineBuilder {
        PipelineBuilder::new(dialect, seed, intensity)
    }

    /// Assemble the configured passes for a resolved [`TransformConfig`].
    ///
    /// Only enabled passes are registered. Dependencies and the optional
    /// preferred order are enforced by [`PipelineBuilder::build`].
    ///
    /// [`TransformConfig`]: crate::preset::TransformConfig
    pub fn from_config(
        dialect: Dialect,
        seed: Seed,
        config: &crate::preset::TransformConfig,
    ) -> Result<Pipeline, TransformError> {
        let mut builder = Pipeline::builder(dialect, seed, config.intensity);
        if config.constants.enabled {
            builder.add_pass(Box::new(crate::constants::ConstantProtectionPass::new(
                config.constants.clone(),
            )));
        }
        if config.control_flow.enabled {
            builder.add_pass(Box::new(crate::control_flow::ControlFlowPass::new(
                config.control_flow.clone(),
            )));
        }
        if config.strings.enabled {
            builder.add_pass(Box::new(crate::strings::StringProtectionPass::new(
                config.strings.clone(),
            )));
        }
        if config.rename {
            builder.add_pass(Box::new(crate::rename::RenamePass));
        }
        if let Some(order) = &config.preferred_order {
            builder.preferred_order(order.clone());
        }
        builder.build()
    }

    /// Ordered identifiers of the passes in this pipeline.
    pub fn pass_ids(&self) -> Vec<&str> {
        self.passes.iter().map(|p| p.metadata().id).collect()
    }

    /// Execute the pipeline over `chunk`. The semantic model is refreshed after
    /// every pass that reports a change and checked for errors.
    pub fn run(&mut self, chunk: Chunk) -> Result<PipelineRun, TransformError> {
        let started = Instant::now();
        let mut program = Program::new(chunk, self.dialect);
        let mut ctx = PassContext::new(
            self.dialect,
            self.seed,
            self.intensity,
            SpanAlloc::new(&program.chunk),
        );
        let mut reports = Vec::new();
        for pass in &mut self.passes {
            let meta = pass.metadata();
            ctx.select_pass_rng(meta.id);
            let pass_started = Instant::now();
            let outcome = pass.run(&mut program, &mut ctx).map_err(|err| match err {
                TransformError::PassFailed { .. } => err,
                other => TransformError::PassFailed {
                    pass: meta.id.to_string(),
                    message: other.to_string(),
                },
            })?;
            if outcome.changed {
                program.reanalyze(self.dialect);
                if has_errors(&program.model.diagnostics) {
                    let messages = program
                        .model
                        .diagnostics
                        .iter()
                        .filter(|d| d.is_error())
                        .map(|d| d.message.clone())
                        .collect();
                    return Err(TransformError::SemanticValidation {
                        pass: meta.id.to_string(),
                        messages,
                    });
                }
            }
            let duration = pass_started.elapsed();
            reports.push(PassReport {
                id: meta.id.to_string(),
                changed: outcome.changed,
                metrics: outcome.metrics,
                duration,
            });
        }
        Ok(PipelineRun {
            program,
            reports,
            total_duration: started.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use artex_diagnostics::Dialect;

    struct DummyPass {
        id: &'static str,
        requires: &'static [&'static str],
        after: &'static [&'static str],
        log: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
    }

    impl TransformPass for DummyPass {
        fn metadata(&self) -> PassMetadata {
            PassMetadata {
                id: self.id,
                description: "test pass",
                dialects: LUA_AND_LUAU,
                requires: self.requires,
                after: self.after,
                intensity: PassIntensity::Light,
                performance: PerformanceImpact::Low,
            }
        }

        fn run(
            &mut self,
            _program: &mut Program,
            _ctx: &mut PassContext,
        ) -> Result<PassOutcome, TransformError> {
            self.log.borrow_mut().push(self.id);
            Ok(PassOutcome::changed().with_metric("ran", 1))
        }
    }

    fn dummy(
        id: &'static str,
        requires: &'static [&'static str],
        after: &'static [&'static str],
        log: &std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
    ) -> Box<dyn TransformPass> {
        Box::new(DummyPass {
            id,
            requires,
            after,
            log: log.clone(),
        })
    }

    fn empty_chunk() -> Chunk {
        artex_parser::parse("local x = 1", Dialect::Lua51).chunk
    }

    #[test]
    fn orders_passes_by_dependencies() {
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut builder = Pipeline::builder(Dialect::Lua51, Seed::from_u64(1), Intensity::High);
        builder.add_pass(dummy("rename", &[], &["string"], &log));
        builder.add_pass(dummy("string", &[], &[], &log));
        builder.add_pass(dummy("constant", &[], &["string"], &log));
        let mut pipeline = builder.build().unwrap();
        assert_eq!(pipeline.pass_ids(), vec!["string", "rename", "constant"]);
        pipeline.run(empty_chunk()).unwrap();
        assert_eq!(*log.borrow(), vec!["string", "rename", "constant"]);
    }

    #[test]
    fn preferred_order_reorders_independent_passes_only() {
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut builder = Pipeline::builder(Dialect::Lua51, Seed::from_u64(1), Intensity::High);
        builder.add_pass(dummy("a", &[], &[], &log));
        builder.add_pass(dummy("b", &[], &[], &log));
        builder.add_pass(dummy("c", &[], &["a"], &log));
        builder.preferred_order(vec!["b".to_string(), "c".to_string(), "a".to_string()]);
        let mut pipeline = builder.build().unwrap();
        // `a` must stay before `c` because of the soft ordering constraint.
        assert_eq!(pipeline.pass_ids(), vec!["b", "a", "c"]);
        pipeline.run(empty_chunk()).unwrap();
    }

    #[test]
    fn missing_hard_dependency_is_reported() {
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut builder = Pipeline::builder(Dialect::Lua51, Seed::from_u64(1), Intensity::High);
        builder.add_pass(dummy("a", &["missing"], &[], &log));
        match builder.build() {
            Err(TransformError::MissingDependency { pass, dependency }) => {
                assert_eq!(pass, "a");
                assert_eq!(dependency, "missing");
            }
            other => panic!("unexpected result: {:?}", other.err()),
        }
    }

    #[test]
    fn cycles_are_rejected() {
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut builder = Pipeline::builder(Dialect::Lua51, Seed::from_u64(1), Intensity::High);
        builder.add_pass(dummy("a", &["b"], &[], &log));
        builder.add_pass(dummy("b", &["a"], &[], &log));
        match builder.build() {
            Err(TransformError::DependencyCycle { passes }) => {
                assert_eq!(passes.len(), 2);
            }
            other => panic!("unexpected result: {:?}", other.err()),
        }
    }

    #[test]
    fn duplicate_pass_is_rejected() {
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut builder = Pipeline::builder(Dialect::Lua51, Seed::from_u64(1), Intensity::High);
        builder.add_pass(dummy("a", &[], &[], &log));
        builder.add_pass(dummy("a", &[], &[], &log));
        assert!(matches!(
            builder.build(),
            Err(TransformError::DuplicatePass { .. })
        ));
    }

    #[test]
    fn from_config_registers_only_enabled_passes_in_dependency_order() {
        use crate::preset::Preset;

        let lite = Preset::Lite.profile();
        let pipeline = Pipeline::from_config(Dialect::Lua51, Seed::from_u64(1), &lite).unwrap();
        assert_eq!(pipeline.pass_ids(), vec!["string_protection", "rename"]);

        let mut custom = Preset::Lite.profile();
        custom.rename = false;
        custom.constants.enabled = true;
        custom.control_flow.enabled = true;
        let pipeline = Pipeline::from_config(Dialect::Lua51, Seed::from_u64(1), &custom).unwrap();
        assert_eq!(
            pipeline.pass_ids(),
            vec!["control_flow", "constant_protection", "string_protection"]
        );

        let maximum = Preset::Maximum.profile();
        let pipeline = Pipeline::from_config(Dialect::Luau, Seed::from_u64(1), &maximum).unwrap();
        assert_eq!(
            pipeline.pass_ids(),
            vec![
                "control_flow",
                "constant_protection",
                "string_protection",
                "rename"
            ]
        );

        let mut none = Preset::Lite.profile();
        none.rename = false;
        none.strings.enabled = false;
        let pipeline = Pipeline::from_config(Dialect::Lua51, Seed::from_u64(1), &none).unwrap();
        assert!(pipeline.pass_ids().is_empty());
    }

    #[test]
    fn intensity_controls_chance_deterministically() {
        let mut low_ctx = PassContext::new(
            Dialect::Lua51,
            Seed::from_u64(5),
            Intensity::Low,
            SpanAlloc::new(&empty_chunk()),
        );
        low_ctx.select_pass_rng("p");
        let mut low_true = 0;
        for _ in 0..1000 {
            if low_ctx.should_transform() {
                low_true += 1;
            }
        }
        assert!((350..650).contains(&low_true));

        let mut high_ctx = PassContext::new(
            Dialect::Lua51,
            Seed::from_u64(5),
            Intensity::High,
            SpanAlloc::new(&empty_chunk()),
        );
        high_ctx.select_pass_rng("p");
        assert!((0..200).all(|_| high_ctx.should_transform()));
    }
}
