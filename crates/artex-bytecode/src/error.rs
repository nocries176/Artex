//! Structured errors for bytecode decoding, encoding and validation.

use std::fmt;

use crate::isa::{InstructionError, Opcode};

/// An error produced while decoding, encoding or validating v1 bytecode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BytecodeError {
    // Header and container structure.
    TruncatedHeader,
    InvalidMagic,
    UnsupportedFormatMajor(u8),
    UnsupportedFormatMinor(u8),
    UnsupportedDialect(u8),
    InvalidHeaderFlags(u8),
    ReservedHeaderNonZero(u16),
    NoSections,
    PayloadLengthMismatch {
        declared: u32,
        actual: u64,
    },
    SectionCountExceedsPayload {
        section_count: u16,
        payload_len: u32,
    },
    TruncatedSectionHeader {
        offset: usize,
    },
    InvalidSectionFlags {
        kind: u8,
        flags: u8,
    },
    SectionLengthOutOfBounds {
        kind: u8,
        offset: usize,
        length: u32,
    },
    ForbiddenDebugSection,
    InvalidSectionKind(u8),
    OptionalRequiredSection {
        kind: u8,
    },
    UnknownRequiredSection(u8),
    DuplicateSection(u8),
    MissingSection(u8),
    TrailingPayloadBytes {
        remaining: usize,
    },
    TrailingSectionBytes {
        section: &'static str,
        remaining: usize,
    },
    UnexpectedEnd {
        section: &'static str,
        offset: usize,
    },

    // Section contents and structural limits.
    InvalidConstantCount(u32),
    InvalidConstantTag(u8),
    InvalidPrototypeCount(u32),
    InvalidVarargFlag(u8),
    InvalidMaxRegisters(u8),
    ParamCountExceedsRegisters {
        param_count: u8,
        max_registers: u8,
    },
    InvalidUpvalueCount(usize),
    InvalidUpvalueSource(u8),
    PrototypeUpvalueIndexOutOfRange {
        prototype: usize,
        descriptor: usize,
        source: u8,
        index: u16,
        limit: u16,
    },
    InvalidCodeLength(usize),
    InvalidRootCount {
        root_count: u32,
        prototype_count: usize,
    },
    RootPrototypeOutOfRange {
        root: usize,
        proto_index: u32,
        prototype_count: usize,
    },
    DuplicateRootPrototype {
        proto_index: u32,
    },
    CaptureCountMismatch {
        root: usize,
        proto_index: u32,
        capture_count: u16,
        upvalue_count: usize,
    },
    InvalidInstruction {
        prototype: usize,
        pc: usize,
        error: InstructionError,
    },

    // In-memory validation.
    TooManyConstants(usize),
    TooManyPrototypes(usize),
    PrototypeCountOutOfRange(usize),
    ConstantIndexOutOfRange {
        prototype: usize,
        pc: usize,
        index: u16,
        constant_count: usize,
    },
    GlobalConstantNotString {
        prototype: usize,
        pc: usize,
        index: u16,
    },
    PrototypeIndexOutOfRange {
        prototype: usize,
        pc: usize,
        index: u16,
        prototype_count: usize,
    },
    RegisterOutOfRange {
        prototype: usize,
        pc: usize,
        opcode: Opcode,
        operand: &'static str,
        first: u32,
        last: u32,
        max_registers: u8,
    },
    UpvalueIndexOutOfRange {
        prototype: usize,
        pc: usize,
        index: u8,
        upvalue_count: usize,
    },
    ClosureUpvalueOutOfRange {
        prototype: usize,
        pc: usize,
        child: u16,
        descriptor: usize,
        source: u8,
        index: u16,
        limit: u16,
    },
    JumpTargetOutOfRange {
        prototype: usize,
        pc: usize,
        opcode: Opcode,
        target: i64,
        code_len: usize,
    },
    MissingFallthrough {
        prototype: usize,
        pc: usize,
        opcode: Opcode,
    },
    LoadBoolSkipOutOfRange {
        prototype: usize,
        pc: usize,
    },
    LastInstructionNotTerminating {
        prototype: usize,
        pc: usize,
        opcode: Opcode,
    },

    // Encoding size limits.
    ModuleTooLarge,
    StringTooLong {
        constant: usize,
        length: usize,
    },
}

impl fmt::Display for BytecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BytecodeError::TruncatedHeader => write!(f, "truncated v1 header (need 16 bytes)"),
            BytecodeError::InvalidMagic => write!(f, "invalid bytecode magic (expected ARTX)"),
            BytecodeError::UnsupportedFormatMajor(major) => {
                write!(f, "unsupported bytecode format major version {major} (expected 1)")
            }
            BytecodeError::UnsupportedFormatMinor(minor) => {
                write!(f, "unsupported bytecode format minor version {minor} (expected 0)")
            }
            BytecodeError::UnsupportedDialect(dialect) => {
                write!(f, "unsupported bytecode dialect {dialect} (expected 1, Lua 5.1)")
            }
            BytecodeError::InvalidHeaderFlags(flags) => {
                write!(f, "invalid v1 header flags 0x{flags:02X} (must be zero)")
            }
            BytecodeError::ReservedHeaderNonZero(value) => {
                write!(f, "reserved header field is non-zero ({value})")
            }
            BytecodeError::NoSections => write!(f, "bytecode container has no sections"),
            BytecodeError::PayloadLengthMismatch { declared, actual } => {
                write!(
                    f,
                    "payload length mismatch: header declares {declared}, blob contains {actual}"
                )
            }
            BytecodeError::SectionCountExceedsPayload {
                section_count,
                payload_len,
            } => write!(
                f,
                "section count {section_count} cannot fit in payload length {payload_len}"
            ),
            BytecodeError::TruncatedSectionHeader { offset } => {
                write!(f, "truncated section header at payload offset {offset}")
            }
            BytecodeError::InvalidSectionFlags { kind, flags } => {
                write!(f, "invalid flags 0x{flags:02X} on section kind {kind}")
            }
            BytecodeError::SectionLengthOutOfBounds {
                kind,
                offset,
                length,
            } => write!(
                f,
                "section kind {kind} at payload offset {offset} has out-of-bounds length {length}"
            ),
            BytecodeError::ForbiddenDebugSection => {
                write!(f, "DEBUG section (kind 4) is forbidden in format v1")
            }
            BytecodeError::InvalidSectionKind(kind) => {
                write!(f, "invalid section kind {kind}")
            }
            BytecodeError::OptionalRequiredSection { kind } => {
                write!(f, "required section kind {kind} must not be marked optional")
            }
            BytecodeError::UnknownRequiredSection(kind) => {
                write!(f, "unknown section kind {kind} is not optional")
            }
            BytecodeError::DuplicateSection(kind) => {
                write!(f, "duplicate required section kind {kind}")
            }
            BytecodeError::MissingSection(kind) => {
                write!(f, "missing required section kind {kind}")
            }
            BytecodeError::TrailingPayloadBytes { remaining } => {
                write!(f, "{remaining} trailing byte(s) after the last section")
            }
            BytecodeError::TrailingSectionBytes { section, remaining } => {
                write!(f, "{remaining} trailing byte(s) in {section} section")
            }
            BytecodeError::UnexpectedEnd { section, offset } => {
                write!(f, "unexpected end of {section} section at offset {offset}")
            }
            BytecodeError::InvalidConstantCount(count) => {
                write!(f, "invalid constant count {count} (maximum 65536)")
            }
            BytecodeError::InvalidConstantTag(tag) => {
                write!(f, "invalid constant tag {tag} (valid tags are 0..=4)")
            }
            BytecodeError::InvalidPrototypeCount(count) => {
                write!(f, "invalid prototype count {count} (valid range 1..=65536)")
            }
            BytecodeError::InvalidVarargFlag(value) => {
                write!(f, "invalid is_vararg byte {value} (expected 0 or 1)")
            }
            BytecodeError::InvalidMaxRegisters(value) => {
                write!(f, "invalid max_registers {value} (valid range 1..=255)")
            }
            BytecodeError::ParamCountExceedsRegisters {
                param_count,
                max_registers,
            } => write!(
                f,
                "param_count {param_count} exceeds max_registers {max_registers}"
            ),
            BytecodeError::InvalidUpvalueCount(count) => {
                write!(f, "invalid upvalue count {count} (maximum 200)")
            }
            BytecodeError::InvalidUpvalueSource(source) => {
                write!(f, "invalid upvalue source {source} (expected 0 or 1)")
            }
            BytecodeError::PrototypeUpvalueIndexOutOfRange {
                prototype,
                descriptor,
                source,
                index,
                limit,
            } => write!(
                f,
                "prototype {prototype} upvalue descriptor {descriptor} (source {source}) index {index} is not below {limit}"
            ),
            BytecodeError::InvalidCodeLength(length) => {
                write!(f, "invalid code length {length} (valid range 1..=65535)")
            }
            BytecodeError::InvalidRootCount {
                root_count,
                prototype_count,
            } => write!(
                f,
                "entry root count {root_count} exceeds prototype count {prototype_count}"
            ),
            BytecodeError::RootPrototypeOutOfRange {
                root,
                proto_index,
                prototype_count,
            } => write!(
                f,
                "entry root {root} references prototype {proto_index}, but prototype count is {prototype_count}"
            ),
            BytecodeError::DuplicateRootPrototype { proto_index } => {
                write!(f, "entry lists prototype {proto_index} more than once")
            }
            BytecodeError::CaptureCountMismatch {
                root,
                proto_index,
                capture_count,
                upvalue_count,
            } => write!(
                f,
                "entry root {root} (prototype {proto_index}) capture_count {capture_count} does not match upvalue_count {upvalue_count}"
            ),
            BytecodeError::InvalidInstruction {
                prototype,
                pc,
                error,
            } => write!(
                f,
                "invalid instruction in prototype {prototype} at pc {pc}: {error}"
            ),
            BytecodeError::TooManyConstants(count) => {
                write!(f, "too many constants: {count} (maximum 65536)")
            }
            BytecodeError::TooManyPrototypes(count) => {
                write!(f, "too many prototypes: {count} (maximum 65536)")
            }
            BytecodeError::PrototypeCountOutOfRange(count) => {
                write!(f, "prototype count {count} is outside 1..=65536")
            }
            BytecodeError::ConstantIndexOutOfRange {
                prototype,
                pc,
                index,
                constant_count,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: constant index {index} is not below {constant_count}"
            ),
            BytecodeError::GlobalConstantNotString {
                prototype,
                pc,
                index,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: global-name constant {index} is not a string"
            ),
            BytecodeError::PrototypeIndexOutOfRange {
                prototype,
                pc,
                index,
                prototype_count,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: prototype index {index} is not below {prototype_count}"
            ),
            BytecodeError::RegisterOutOfRange {
                prototype,
                pc,
                opcode,
                operand,
                first,
                last,
                max_registers,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: {opcode:?} operand {operand} uses register range {first}..={last}, outside max_registers {max_registers}"
            ),
            BytecodeError::UpvalueIndexOutOfRange {
                prototype,
                pc,
                index,
                upvalue_count,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: upvalue index {index} is not below {upvalue_count}"
            ),
            BytecodeError::ClosureUpvalueOutOfRange {
                prototype,
                pc,
                child,
                descriptor,
                source,
                index,
                limit,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: closure prototype {child} descriptor {descriptor} (source {source}) index {index} is not below parent limit {limit}"
            ),
            BytecodeError::JumpTargetOutOfRange {
                prototype,
                pc,
                opcode,
                target,
                code_len,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: {opcode:?} target {target} is outside 0..{code_len}"
            ),
            BytecodeError::MissingFallthrough {
                prototype,
                pc,
                opcode,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: {opcode:?} has no following instruction for fallthrough"
            ),
            BytecodeError::LoadBoolSkipOutOfRange { prototype, pc } => write!(
                f,
                "prototype {prototype} pc {pc}: LOADBOOL skip landing is outside the code"
            ),
            BytecodeError::LastInstructionNotTerminating {
                prototype,
                pc,
                opcode,
            } => write!(
                f,
                "prototype {prototype} pc {pc}: last instruction {opcode:?} can fall off the code"
            ),
            BytecodeError::ModuleTooLarge => {
                write!(f, "encoded module exceeds a v1 length limit")
            }
            BytecodeError::StringTooLong { constant, length } => write!(
                f,
                "constant {constant} string length {length} does not fit in u32"
            ),
        }
    }
}

impl std::error::Error for BytecodeError {}
