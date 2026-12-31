//! AST transformation passes for the Artex obfuscator.
//!
//! The crate is organized as an extensible pipeline:
//!
//! * [`framework`] defines [`framework::TransformPass`], pass metadata,
//!   dependency-aware ordering, per-pass deterministic RNG streams, semantic
//!   revalidation and timing reports.
//! * [`rename`] renames lexical locals from the semantic model.
//! * [`strings`] encodes runtime string literals behind generated decoders.
//! * [`constants`] rewrites numeric/boolean literals and deduplicates repeated
//!   string constants.
//! * [`control_flow`] performs semantics-preserving structural rewrites on
//!   conditionals and loops using the [`cfg`] control-flow graph.
//! * [`preset`] resolves the LITE/STANDARD/ADVANCED/MAXIMUM profiles.
//! * [`seed`] provides reproducible seeds and per-pass RNG derivation.
//! * [`astutil`] provides synthetic span allocation and fresh identifiers.
//!
//! Every pass declares interface metadata, preserves dialect compatibility
//! (Lua 5.1 and Luau), and is exercised by unit and integration tests.

pub mod astutil;
pub mod cfg;
pub mod constants;
pub mod control_flow;
pub mod framework;
pub mod preset;
pub mod rename;
pub mod seed;
pub mod strings;

pub use constants::{ConstantProtectionPass, PASS_ID as CONSTANT_PROTECTION_PASS_ID};
pub use control_flow::{ControlFlowPass, PASS_ID as CONTROL_FLOW_PASS_ID};
pub use framework::{
    Intensity, PassContext, PassMetadata, PassOutcome, PassReport, PerformanceImpact, Pipeline,
    PipelineBuilder, PipelineRun, Program, TransformError, TransformPass,
};
pub use preset::{
    ConstantProtectionConfig, ControlFlowConfig, Preset, StringProtectionConfig, StringStrategy,
    TransformConfig,
};
pub use rename::{rename_locals, RenamePass, RenameResult, PASS_ID as RENAME_PASS_ID};
pub use seed::{Rng, Seed, SeedError};
pub use strings::{StringProtectionPass, PASS_ID as STRING_PROTECTION_PASS_ID};
