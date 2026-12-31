//! Version 1 instruction set: opcodes, layouts, canonical words and disassembly.
//!
//! Every instruction is one fixed 32-bit little-endian word. The abstract word
//! is `opcode | (A << 8) | (B << 16) | (C << 24)`, so the on-disk byte order
//! is opcode, A, B, C. See `docs/vm-design.md` section 6.

use std::fmt;

use crate::format::{Constant, Module};

/// Number of bytes in one encoded instruction.
pub const INSTRUCTION_SIZE: usize = 4;

/// Highest valid opcode in format version 1 (`SETLIST`).
pub const MAX_OPCODE: u8 = 0x26;

/// A format version 1 opcode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Opcode {
    Move = 0x00,
    LoadK = 0x01,
    LoadNil = 0x02,
    LoadBool = 0x03,
    NewTable = 0x04,
    GetTable = 0x05,
    SetTable = 0x06,
    GetGlobal = 0x07,
    SetGlobal = 0x08,
    Add = 0x09,
    Sub = 0x0A,
    Mul = 0x0B,
    Div = 0x0C,
    Mod = 0x0D,
    Pow = 0x0E,
    Concat = 0x0F,
    Eq = 0x10,
    Ne = 0x11,
    Lt = 0x12,
    Le = 0x13,
    Unm = 0x14,
    Not = 0x15,
    Len = 0x16,
    Jmp = 0x17,
    JmpIf = 0x18,
    JmpIfNot = 0x19,
    Call = 0x1A,
    TailCall = 0x1B,
    Return = 0x1C,
    Vararg = 0x1D,
    Closure = 0x1E,
    GetUpval = 0x1F,
    SetUpval = 0x20,
    NewCell = 0x21,
    GetCell = 0x22,
    SetCell = 0x23,
    ForPrep = 0x24,
    ForLoop = 0x25,
    SetList = 0x26,
}

impl Opcode {
    /// Every opcode in format version 1, in numeric order.
    pub const ALL: [Opcode; 39] = [
        Opcode::Move,
        Opcode::LoadK,
        Opcode::LoadNil,
        Opcode::LoadBool,
        Opcode::NewTable,
        Opcode::GetTable,
        Opcode::SetTable,
        Opcode::GetGlobal,
        Opcode::SetGlobal,
        Opcode::Add,
        Opcode::Sub,
        Opcode::Mul,
        Opcode::Div,
        Opcode::Mod,
        Opcode::Pow,
        Opcode::Concat,
        Opcode::Eq,
        Opcode::Ne,
        Opcode::Lt,
        Opcode::Le,
        Opcode::Unm,
        Opcode::Not,
        Opcode::Len,
        Opcode::Jmp,
        Opcode::JmpIf,
        Opcode::JmpIfNot,
        Opcode::Call,
        Opcode::TailCall,
        Opcode::Return,
        Opcode::Vararg,
        Opcode::Closure,
        Opcode::GetUpval,
        Opcode::SetUpval,
        Opcode::NewCell,
        Opcode::GetCell,
        Opcode::SetCell,
        Opcode::ForPrep,
        Opcode::ForLoop,
        Opcode::SetList,
    ];

    /// Decode an opcode byte, rejecting `0x27..=0xFF`.
    pub fn from_u8(value: u8) -> Result<Self, InstructionError> {
        match value {
            0x00 => Ok(Opcode::Move),
            0x01 => Ok(Opcode::LoadK),
            0x02 => Ok(Opcode::LoadNil),
            0x03 => Ok(Opcode::LoadBool),
            0x04 => Ok(Opcode::NewTable),
            0x05 => Ok(Opcode::GetTable),
            0x06 => Ok(Opcode::SetTable),
            0x07 => Ok(Opcode::GetGlobal),
            0x08 => Ok(Opcode::SetGlobal),
            0x09 => Ok(Opcode::Add),
            0x0A => Ok(Opcode::Sub),
            0x0B => Ok(Opcode::Mul),
            0x0C => Ok(Opcode::Div),
            0x0D => Ok(Opcode::Mod),
            0x0E => Ok(Opcode::Pow),
            0x0F => Ok(Opcode::Concat),
            0x10 => Ok(Opcode::Eq),
            0x11 => Ok(Opcode::Ne),
            0x12 => Ok(Opcode::Lt),
            0x13 => Ok(Opcode::Le),
            0x14 => Ok(Opcode::Unm),
            0x15 => Ok(Opcode::Not),
            0x16 => Ok(Opcode::Len),
            0x17 => Ok(Opcode::Jmp),
            0x18 => Ok(Opcode::JmpIf),
            0x19 => Ok(Opcode::JmpIfNot),
            0x1A => Ok(Opcode::Call),
            0x1B => Ok(Opcode::TailCall),
            0x1C => Ok(Opcode::Return),
            0x1D => Ok(Opcode::Vararg),
            0x1E => Ok(Opcode::Closure),
            0x1F => Ok(Opcode::GetUpval),
            0x20 => Ok(Opcode::SetUpval),
            0x21 => Ok(Opcode::NewCell),
            0x22 => Ok(Opcode::GetCell),
            0x23 => Ok(Opcode::SetCell),
            0x24 => Ok(Opcode::ForPrep),
            0x25 => Ok(Opcode::ForLoop),
            0x26 => Ok(Opcode::SetList),
            other => Err(InstructionError::InvalidOpcode(other)),
        }
    }

    /// The numeric opcode byte.
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// The operand layout used by this opcode.
    pub const fn layout(self) -> Layout {
        match self {
            Opcode::Move
            | Opcode::LoadNil
            | Opcode::Unm
            | Opcode::Not
            | Opcode::Len
            | Opcode::TailCall
            | Opcode::Return
            | Opcode::Vararg
            | Opcode::GetUpval
            | Opcode::SetUpval
            | Opcode::GetCell
            | Opcode::SetCell => Layout::Ab,
            Opcode::LoadK | Opcode::GetGlobal | Opcode::SetGlobal | Opcode::Closure => Layout::Abx,
            Opcode::Jmp | Opcode::JmpIf | Opcode::JmpIfNot | Opcode::ForPrep | Opcode::ForLoop => {
                Layout::AsBx
            }
            Opcode::NewTable | Opcode::NewCell => Layout::A,
            _ => Layout::Abc,
        }
    }

    /// Upper-case mnemonic used in disassembly and diagnostics.
    pub const fn mnemonic(self) -> &'static str {
        match self {
            Opcode::Move => "MOVE",
            Opcode::LoadK => "LOADK",
            Opcode::LoadNil => "LOADNIL",
            Opcode::LoadBool => "LOADBOOL",
            Opcode::NewTable => "NEWTABLE",
            Opcode::GetTable => "GETTABLE",
            Opcode::SetTable => "SETTABLE",
            Opcode::GetGlobal => "GETGLOBAL",
            Opcode::SetGlobal => "SETGLOBAL",
            Opcode::Add => "ADD",
            Opcode::Sub => "SUB",
            Opcode::Mul => "MUL",
            Opcode::Div => "DIV",
            Opcode::Mod => "MOD",
            Opcode::Pow => "POW",
            Opcode::Concat => "CONCAT",
            Opcode::Eq => "EQ",
            Opcode::Ne => "NE",
            Opcode::Lt => "LT",
            Opcode::Le => "LE",
            Opcode::Unm => "UNM",
            Opcode::Not => "NOT",
            Opcode::Len => "LEN",
            Opcode::Jmp => "JMP",
            Opcode::JmpIf => "JMPIF",
            Opcode::JmpIfNot => "JMPIFNOT",
            Opcode::Call => "CALL",
            Opcode::TailCall => "TAILCALL",
            Opcode::Return => "RETURN",
            Opcode::Vararg => "VARARG",
            Opcode::Closure => "CLOSURE",
            Opcode::GetUpval => "GETUPVAL",
            Opcode::SetUpval => "SETUPVAL",
            Opcode::NewCell => "NEWCELL",
            Opcode::GetCell => "GETCELL",
            Opcode::SetCell => "SETCELL",
            Opcode::ForPrep => "FORPREP",
            Opcode::ForLoop => "FORLOOP",
            Opcode::SetList => "SETLIST",
        }
    }
}

impl fmt::Display for Opcode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.mnemonic())
    }
}

impl TryFrom<u8> for Opcode {
    type Error = InstructionError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_u8(value)
    }
}

/// The five instruction layouts of format version 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Layout {
    /// Independent `A`, `B`, `C` bytes.
    Abc,
    /// `A` plus 16-bit unsigned `Bx` in `B` (low) and `C` (high).
    Abx,
    /// `A` plus 16-bit signed two's-complement `sBx` in `B` (low) and `C`
    /// (high).
    AsBx,
    /// `A` and `B`, with `C` required to be zero.
    Ab,
    /// `A` only, with `B` and `C` required to be zero.
    A,
}

impl Layout {
    /// Layout tag used by the specification (`ABC`, `ABx`, `AsBx`, `AB`, `A`).
    pub const fn tag(self) -> &'static str {
        match self {
            Layout::Abc => "ABC",
            Layout::Abx => "ABx",
            Layout::AsBx => "AsBx",
            Layout::Ab => "AB",
            Layout::A => "A",
        }
    }
}

impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tag())
    }
}

/// A canonical version 1 instruction word.
///
/// The fields are private so every value that exists is already canonical:
/// unused fields are zero, `LOADBOOL` booleans are `{0,1}`, `LOADNIL` has a
/// non-zero count, `JMP` has `A=0`, a zero-result `RETURN` has `A=0`, and
/// `SETLIST` satisfies the canonical operand placement `A < B`, `C < B`,
/// `A != C`. Module-dependent checks (register windows, constant/prototype
/// indices, jump targets) live in [`crate::validate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Instruction {
    opcode: Opcode,
    a: u8,
    b: u8,
    c: u8,
}

impl Instruction {
    /// Build a canonical instruction from its raw fields.
    pub fn new(opcode: Opcode, a: u8, b: u8, c: u8) -> Result<Self, InstructionError> {
        validate_layout(opcode, a, b, c)?;
        validate_fixed_operands(opcode, a, b, c)?;
        Ok(Self { opcode, a, b, c })
    }

    /// Build an `ABx`/`AsBx` instruction from `A` and the unsigned `Bx` field.
    /// Use [`Instruction::with_sbx`] for the signed `sBx` form.
    pub fn with_bx(opcode: Opcode, a: u8, bx: u16) -> Result<Self, InstructionError> {
        if !matches!(opcode.layout(), Layout::Abx | Layout::AsBx) {
            return Err(InstructionError::WrongLayout {
                opcode,
                expected: Layout::Abx,
                actual: opcode.layout(),
            });
        }
        Self::new(opcode, a, (bx & 0xFF) as u8, (bx >> 8) as u8)
    }

    /// Build an `AsBx` instruction from `A` and a signed `sBx`.
    pub fn with_sbx(opcode: Opcode, a: u8, sbx: i16) -> Result<Self, InstructionError> {
        if opcode.layout() != Layout::AsBx {
            return Err(InstructionError::WrongLayout {
                opcode,
                expected: Layout::AsBx,
                actual: opcode.layout(),
            });
        }
        Self::with_bx(opcode, a, sbx as u16)
    }

    /// Decode an on-disk little-endian word (bytes in file order).
    pub fn decode(bytes: [u8; INSTRUCTION_SIZE]) -> Result<Self, InstructionError> {
        Self::decode_word(u32::from_le_bytes(bytes))
    }

    /// Decode an abstract 32-bit word.
    pub fn decode_word(word: u32) -> Result<Self, InstructionError> {
        let opcode = Opcode::from_u8((word & 0xFF) as u8)?;
        Self::new(
            opcode,
            ((word >> 8) & 0xFF) as u8,
            ((word >> 16) & 0xFF) as u8,
            ((word >> 24) & 0xFF) as u8,
        )
    }

    /// The abstract 32-bit word.
    pub const fn to_word(self) -> u32 {
        (self.opcode as u32)
            | ((self.a as u32) << 8)
            | ((self.b as u32) << 16)
            | ((self.c as u32) << 24)
    }

    /// Encode to on-disk little-endian bytes.
    pub const fn encode(self) -> [u8; INSTRUCTION_SIZE] {
        self.to_word().to_le_bytes()
    }

    /// The decoded opcode.
    pub const fn opcode(self) -> Opcode {
        self.opcode
    }

    /// Raw `A` byte.
    pub const fn a(self) -> u8 {
        self.a
    }

    /// Raw `B` byte.
    pub const fn b(self) -> u8 {
        self.b
    }

    /// Raw `C` byte.
    pub const fn c(self) -> u8 {
        self.c
    }

    /// Unsigned `Bx = B | (C << 8)` for `ABx`/`AsBx` instructions.
    pub const fn bx(self) -> u16 {
        self.b as u16 | ((self.c as u16) << 8)
    }

    /// Signed two's-complement `sBx` for `AsBx` instructions.
    pub const fn sbx(self) -> i16 {
        self.bx() as i16
    }

    /// Jump target `pc + 1 + sBx` for an `AsBx` instruction at `pc`.
    pub fn target(self, pc: usize) -> i64 {
        pc as i64 + 1 + i64::from(self.sbx())
    }

    /// Disassemble one instruction in the stable text form used by diagnostics.
    pub fn format(self) -> String {
        format_instruction(self)
    }
}

fn validate_layout(opcode: Opcode, _a: u8, b: u8, c: u8) -> Result<(), InstructionError> {
    match opcode.layout() {
        Layout::Abc | Layout::Abx | Layout::AsBx => {}
        Layout::Ab => {
            if c != 0 {
                return Err(InstructionError::NonCanonicalField {
                    opcode,
                    field: "C",
                    value: c,
                });
            }
        }
        Layout::A => {
            if b != 0 {
                return Err(InstructionError::NonCanonicalField {
                    opcode,
                    field: "B",
                    value: b,
                });
            }
            if c != 0 {
                return Err(InstructionError::NonCanonicalField {
                    opcode,
                    field: "C",
                    value: c,
                });
            }
        }
    }
    Ok(())
}

fn validate_fixed_operands(opcode: Opcode, a: u8, b: u8, c: u8) -> Result<(), InstructionError> {
    match opcode {
        Opcode::Jmp if a != 0 => Err(InstructionError::NonCanonicalField {
            opcode,
            field: "A",
            value: a,
        }),
        Opcode::LoadNil if b == 0 => Err(InstructionError::InvalidOperand {
            opcode,
            operand: "B",
            value: b,
            requirement: "B >= 1",
        }),
        Opcode::LoadBool => {
            if b > 1 {
                return Err(InstructionError::InvalidBoolean {
                    opcode,
                    operand: "B",
                    value: b,
                });
            }
            if c > 1 {
                return Err(InstructionError::InvalidBoolean {
                    opcode,
                    operand: "C",
                    value: c,
                });
            }
            Ok(())
        }
        Opcode::Return if b == 1 && a != 0 => Err(InstructionError::InvalidOperand {
            opcode,
            operand: "A",
            value: a,
            requirement: "A = 0 when B = 1",
        }),
        Opcode::SetList if !(a < b && c < b && a != c) => {
            Err(InstructionError::SetListOperands { a, b, c })
        }
        _ => Ok(()),
    }
}

/// Errors from decoding or building a single canonical instruction word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstructionError {
    /// Opcode outside `0x00..=0x26`.
    InvalidOpcode(u8),
    /// A field the layout requires to be zero was non-zero.
    NonCanonicalField {
        opcode: Opcode,
        field: &'static str,
        value: u8,
    },
    /// A boolean field for `LOADBOOL` was outside `{0,1}`.
    InvalidBoolean {
        opcode: Opcode,
        operand: &'static str,
        value: u8,
    },
    /// An opcode-specific fixed operand requirement failed.
    InvalidOperand {
        opcode: Opcode,
        operand: &'static str,
        value: u8,
        requirement: &'static str,
    },
    /// `SETLIST` violated `A < B`, `C < B`, `A != C`.
    SetListOperands { a: u8, b: u8, c: u8 },
    /// A `Bx`/`sBx` helper was called for an opcode with a different layout.
    WrongLayout {
        opcode: Opcode,
        expected: Layout,
        actual: Layout,
    },
}

impl fmt::Display for InstructionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstructionError::InvalidOpcode(value) => write!(
                f,
                "invalid v1 opcode 0x{value:02X} (valid range is 0x00..=0x26)"
            ),
            InstructionError::NonCanonicalField {
                opcode,
                field,
                value,
            } => write!(f, "{opcode} {} field must be zero (found {value})", field),
            InstructionError::InvalidBoolean {
                opcode,
                operand,
                value,
            } => write!(
                f,
                "{opcode} operand {operand} must be 0 or 1 (found {value})"
            ),
            InstructionError::InvalidOperand {
                opcode,
                operand,
                value,
                requirement,
            } => write!(
                f,
                "{opcode} operand {operand}={value} violates {requirement}"
            ),
            InstructionError::SetListOperands { a, b, c } => write!(
                f,
                "SETLIST operands A={a}, B={b}, C={c} violate canonical A < B, C < B, A != C"
            ),
            InstructionError::WrongLayout {
                opcode,
                expected,
                actual,
            } => write!(f, "{opcode} requires a {expected} layout, not {actual}"),
        }
    }
}

impl std::error::Error for InstructionError {}

/// Format one instruction for diagnostics and disassembly.
pub fn format_instruction(instruction: Instruction) -> String {
    let a = instruction.a();
    let b = instruction.b();
    let c = instruction.c();
    let opcode = instruction.opcode();
    match opcode {
        Opcode::Move => format!("MOVE R{a}, R{b}"),
        Opcode::LoadK => format!("LOADK R{a}, K[{}]", instruction.bx()),
        Opcode::LoadNil => format!("LOADNIL R{a}, {b}"),
        Opcode::LoadBool => format!("LOADBOOL R{a}, {b}, {c}"),
        Opcode::NewTable => format!("NEWTABLE R{a}"),
        Opcode::GetTable => format!("GETTABLE R{a}, R{b}, R{c}"),
        Opcode::SetTable => format!("SETTABLE R{a}, R{b}, R{c}"),
        Opcode::GetGlobal => format!("GETGLOBAL R{a}, K[{}]", instruction.bx()),
        Opcode::SetGlobal => format!("SETGLOBAL R{a}, K[{}]", instruction.bx()),
        Opcode::Add => format!("ADD R{a}, R{b}, R{c}"),
        Opcode::Sub => format!("SUB R{a}, R{b}, R{c}"),
        Opcode::Mul => format!("MUL R{a}, R{b}, R{c}"),
        Opcode::Div => format!("DIV R{a}, R{b}, R{c}"),
        Opcode::Mod => format!("MOD R{a}, R{b}, R{c}"),
        Opcode::Pow => format!("POW R{a}, R{b}, R{c}"),
        Opcode::Concat => format!("CONCAT R{a}, R{b}, R{c}"),
        Opcode::Eq => format!("EQ R{a}, R{b}, R{c}"),
        Opcode::Ne => format!("NE R{a}, R{b}, R{c}"),
        Opcode::Lt => format!("LT R{a}, R{b}, R{c}"),
        Opcode::Le => format!("LE R{a}, R{b}, R{c}"),
        Opcode::Unm => format!("UNM R{a}, R{b}"),
        Opcode::Not => format!("NOT R{a}, R{b}"),
        Opcode::Len => format!("LEN R{a}, R{b}"),
        Opcode::Jmp => format!("JMP {:+}", instruction.sbx()),
        Opcode::JmpIf => format!("JMPIF R{a}, {:+}", instruction.sbx()),
        Opcode::JmpIfNot => format!("JMPIFNOT R{a}, {:+}", instruction.sbx()),
        Opcode::Call => format!("CALL R{a}, B={b}, C={c}"),
        Opcode::TailCall => format!("TAILCALL R{a}, B={b}"),
        Opcode::Return => format!("RETURN A={a}, B={b}"),
        Opcode::Vararg => format!("VARARG R{a}, B={b}"),
        Opcode::Closure => format!("CLOSURE R{a}, P[{}]", instruction.bx()),
        Opcode::GetUpval => format!("GETUPVAL R{a}, U[{b}]"),
        Opcode::SetUpval => format!("SETUPVAL R{a}, U[{b}]"),
        Opcode::NewCell => format!("NEWCELL R{a}"),
        Opcode::GetCell => format!("GETCELL R{a}, R{b}"),
        Opcode::SetCell => format!("SETCELL R{a}, R{b}"),
        Opcode::ForPrep => {
            format!(
                "FORPREP R{a}..R{}, {:+}",
                u16::from(a) + 2,
                instruction.sbx()
            )
        }
        Opcode::ForLoop => {
            format!(
                "FORLOOP R{a}..R{}, {:+}",
                u16::from(a) + 2,
                instruction.sbx()
            )
        }
        Opcode::SetList => format!("SETLIST R{a}, source R{b}, key R{c}"),
    }
}

/// Disassemble a whole module in a deterministic, human-readable form.
pub fn disassemble(module: &Module) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "; artex-bytecode v{}.{} (Lua 5.1)", 1, 0);
    let _ = writeln!(
        out,
        "; {} constant(s), {} prototype(s), {} root(s)",
        module.constants.len(),
        module.prototypes.len(),
        module.roots.len()
    );
    for (index, constant) in module.constants.iter().enumerate() {
        let _ = writeln!(out, "; K[{index}] = {}", format_constant(constant));
    }
    for (index, prototype) in module.prototypes.iter().enumerate() {
        let _ = writeln!(
            out,
            "; prototype {index}: params={} vararg={} registers={} upvalues={}",
            prototype.param_count,
            prototype.is_vararg,
            prototype.max_registers,
            prototype.upvalues.len()
        );
        for (pc, instruction) in prototype.code.iter().copied().enumerate() {
            let _ = writeln!(out, "{pc:04X}  {}", instruction.format());
        }
    }
    out
}

fn format_constant(constant: &Constant) -> String {
    match constant {
        Constant::Nil => "nil".to_owned(),
        Constant::Boolean(value) => value.to_string(),
        Constant::Number(value) => format!("{value:?}"),
        Constant::String(bytes) => {
            format!("string({} bytes, 0x{})", bytes.len(), hex_prefix(bytes))
        }
    }
}

fn hex_prefix(bytes: &[u8]) -> String {
    const LIMIT: usize = 8;
    let shown = &bytes[..bytes.len().min(LIMIT)];
    let mut out = String::with_capacity(shown.len() * 2 + 3);
    for byte in shown {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02X}");
    }
    if bytes.len() > LIMIT {
        out.push_str("...");
    }
    out
}
