//! Artex VM format-version-1 bytecode representation and serialization.
//!
//! This crate implements the frozen v1 ISA and container from
//! `docs/vm-design.md`: fixed 32-bit little-endian instruction words, the
//! canonical `SETLIST` placement constraints, strict container validation, the
//! static bytecode validator and a deterministic disassembler. It has no AST
//! or runtime dependency.

pub mod error;
pub mod format;
pub mod isa;
pub mod validate;

pub use error::BytecodeError;
pub use format::{
    decode, encode, Constant, Module, Prototype, RootPrototype, UpvalueDescriptor, UpvalueSource,
    DIALECT_LUA51, FORMAT_MAJOR, FORMAT_MINOR, HEADER_LEN, KIND_CONSTANTS, KIND_DEBUG, KIND_ENTRY,
    KIND_PROTOTYPES, MAGIC, MAX_CODE_LEN, MAX_CONSTANTS, MAX_PROTOTYPES, MAX_UPVALUES,
    SECTION_FLAG_OPTIONAL, SECTION_HEADER_LEN,
};
pub use isa::{
    disassemble, format_instruction, Instruction, InstructionError, Layout, Opcode,
    INSTRUCTION_SIZE, MAX_OPCODE,
};
pub use validate::validate_module;

/// Compiler-side development metadata kept outside the serialized v1 blob.
///
/// The v1 container deliberately has no DEBUG section. A compiler may retain
/// source names, spans and line mappings in this structure for diagnostics,
/// tests and optional development-only sidecars; the bytecode encoder never
/// writes it and the runtime never reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DevelopmentMetadata {
    /// Optional prototype names or source labels, indexed by prototype.
    pub prototype_names: Vec<String>,
    /// Optional line/instruction annotations, keyed by prototype and pc.
    pub line_map: Vec<Vec<(usize, u32)>>,
}
