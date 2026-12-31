//! Structured execution errors for the Rust reference interpreter.

use std::fmt;

use artex_bytecode::{BytecodeError, Opcode};

/// An error raised while loading or executing v1 bytecode.
#[derive(Clone, Debug, PartialEq)]
pub enum VmError {
    /// Container decode or static validation failed.
    Load(BytecodeError),
    /// The loader accepted this structurally valid instruction, but milestone
    /// 4.4 does not execute it yet.
    UnsupportedOpcode {
        prototype: usize,
        pc: usize,
        opcode: Opcode,
    },
    /// A static register helper was called outside `0..max_registers`.
    RegisterOutOfRange { index: usize, max_registers: usize },
    /// An open consumer requires an active range.
    OpenRangeNoActive { pc: usize },
    /// The active open range's base does not match the consumer's base.
    OpenRangeBaseMismatch {
        expected: usize,
        found: usize,
        pc: usize,
    },
    /// The active range has `top < open_base`.
    OpenRangeUnderflow {
        open_base: usize,
        top: usize,
        pc: usize,
    },
    /// Defensive `SETLIST` placement recheck failed (`A < B`, `C < B`, `A != C`).
    SetListOperands { a: usize, b: usize, c: usize },
    /// `SETLIST`'s starting key is not a finite integral number `>= 1`.
    SetListBase { pc: usize },
    /// Numeric `for` conversion failed for the named control value.
    ForNumber { which: &'static str },
    /// Table key is nil or NaN (on a write).
    InvalidTableKey { reason: &'static str },
    /// Arithmetic on a non-numeric value without a usable metamethod.
    Arithmetic { operand_type: &'static str },
    /// Ordering comparison failed.
    Compare {
        left: &'static str,
        right: &'static str,
    },
    /// Concatenation on a non-string/non-number value without `__concat`.
    Concat { operand_type: &'static str },
    /// Length operator on an unsupported value.
    Length { operand_type: &'static str },
    /// Indexing a non-table value without a usable `__index`/`__newindex`.
    Index { operand_type: &'static str },
    /// Calling a non-function value or an unusable metamethod.
    Call { operand_type: &'static str },
    /// Too many nested table/metatable operations.
    MetamethodDepth,
    /// Calling a root VM function is deferred to milestone 4.5.
    UnsupportedRootCall { proto_index: usize },
    /// Error reported by a host function or metamethod.
    Host(String),
}

impl VmError {
    /// Coarse error class used by differential fixtures.
    pub fn class(&self) -> &'static str {
        match self {
            Self::Load(_) => "invalid_bytecode",
            Self::UnsupportedOpcode { .. } => "unsupported_opcode",
            Self::RegisterOutOfRange { .. } => "register_out_of_range",
            Self::OpenRangeNoActive { .. } => "open_no_active",
            Self::OpenRangeBaseMismatch { .. } => "open_base_mismatch",
            Self::OpenRangeUnderflow { .. } => "open_underflow",
            Self::SetListOperands { .. } => "setlist_operands",
            Self::SetListBase { .. } => "setlist_base",
            Self::ForNumber { .. } => "for_number",
            Self::InvalidTableKey { .. } => "table_key",
            Self::Arithmetic { .. } => "arithmetic",
            Self::Compare { .. } => "compare",
            Self::Concat { .. } => "concat",
            Self::Length { .. } => "length",
            Self::Index { .. } => "index",
            Self::Call { .. } => "call",
            Self::MetamethodDepth => "metamethod_depth",
            Self::UnsupportedRootCall { .. } => "unsupported_call",
            Self::Host(_) => "host",
        }
    }

    pub fn arithmetic(operand_type: &'static str) -> Self {
        Self::Arithmetic { operand_type }
    }

    pub fn concat(operand_type: &'static str) -> Self {
        Self::Concat { operand_type }
    }

    pub fn length(operand_type: &'static str) -> Self {
        Self::Length { operand_type }
    }

    pub fn index(operand_type: &'static str) -> Self {
        Self::Index { operand_type }
    }

    pub fn call(operand_type: &'static str) -> Self {
        Self::Call { operand_type }
    }
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(error) => write!(f, "invalid bytecode: {error}"),
            Self::UnsupportedOpcode {
                prototype,
                pc,
                opcode,
            } => write!(
                f,
                "artex vm: unsupported opcode 0x{:02X} ({opcode:?}) at pc {pc} in prototype {prototype}",
                *opcode as u8
            ),
            Self::RegisterOutOfRange {
                index,
                max_registers,
            } => write!(
                f,
                "artex vm: invalid bytecode: register {index} out of range (max_registers={max_registers})"
            ),
            Self::OpenRangeNoActive { .. } => {
                write!(f, "artex vm: invalid bytecode: no active open range")
            }
            Self::OpenRangeBaseMismatch { .. } => {
                write!(f, "artex vm: invalid bytecode: open range base mismatch")
            }
            Self::OpenRangeUnderflow { .. } => {
                write!(f, "artex vm: invalid bytecode: open range underflow")
            }
            Self::SetListOperands { .. } => {
                write!(f, "artex vm: invalid bytecode: SETLIST operands")
            }
            Self::SetListBase { .. } => write!(f, "artex vm: invalid bytecode: SETLIST base"),
            Self::ForNumber { which } => write!(f, "'for' {which} must be a number"),
            Self::InvalidTableKey { reason } => write!(f, "{reason}"),
            Self::Arithmetic { operand_type } => write!(
                f,
                "attempt to perform arithmetic on a {operand_type} value"
            ),
            Self::Compare { left, right } => {
                write!(f, "attempt to compare {left} with {right}")
            }
            Self::Concat { operand_type } => {
                write!(f, "attempt to concatenate a {operand_type} value")
            }
            Self::Length { operand_type } => {
                write!(f, "attempt to get length of a {operand_type} value")
            }
            Self::Index { operand_type } => {
                write!(f, "attempt to index a {operand_type} value")
            }
            Self::Call { operand_type } => {
                write!(f, "attempt to call a {operand_type} value")
            }
            Self::MetamethodDepth => write!(f, "metamethod chain too deep"),
            Self::UnsupportedRootCall { proto_index } => write!(
                f,
                "artex vm: root function calls are not implemented in milestone 4.4 (prototype {proto_index})"
            ),
            Self::Host(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for VmError {}

impl From<BytecodeError> for VmError {
    fn from(error: BytecodeError) -> Self {
        Self::Load(error)
    }
}
