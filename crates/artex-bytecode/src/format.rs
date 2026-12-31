//! Version 1 bytecode container: data model, decoder and deterministic encoder.
//!
//! Layout and validation follow `docs/vm-design.md` sections 7.1–7.5. The
//! container has a 16-byte header, a payload made of length-delimited sections,
//! and exactly the required `CONSTANTS`, `PROTOTYPES` and `ENTRY` sections in
//! format version 1. A `DEBUG` section is forbidden and unknown optional
//! sections are skipped.

use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};

use crate::error::BytecodeError;
use crate::isa::{Instruction, INSTRUCTION_SIZE};
use crate::validate::validate_module;

/// Container magic bytes.
pub const MAGIC: [u8; 4] = *b"ARTX";
/// Format major version supported by this implementation.
pub const FORMAT_MAJOR: u8 = 1;
/// Format minor version supported by this implementation.
pub const FORMAT_MINOR: u8 = 0;
/// Dialect value for Lua 5.1.
pub const DIALECT_LUA51: u8 = 1;
/// Size of the fixed container header in bytes.
pub const HEADER_LEN: usize = 16;
/// Size of one section header: kind u8, flags u8, length u32.
pub const SECTION_HEADER_LEN: usize = 6;
/// Bit 0 of a section header's flags byte.
pub const SECTION_FLAG_OPTIONAL: u8 = 0x01;

/// Section kind for the constant pool.
pub const KIND_CONSTANTS: u8 = 1;
/// Section kind for prototypes.
pub const KIND_PROTOTYPES: u8 = 2;
/// Section kind for entry roots.
pub const KIND_ENTRY: u8 = 3;
/// Draft DEBUG kind, forbidden in v1.
pub const KIND_DEBUG: u8 = 4;

/// Maximum number of constant-pool entries in v1.
pub const MAX_CONSTANTS: usize = 65_536;
/// Maximum number of prototypes in v1.
pub const MAX_PROTOTYPES: usize = 65_536;
/// Maximum number of upvalues per prototype in v1.
pub const MAX_UPVALUES: usize = 200;
/// Maximum number of instructions per prototype in v1.
pub const MAX_CODE_LEN: usize = 65_535;
/// Minimum encoded size of one prototype record (one code word, no upvalues).
const MIN_PROTOTYPE_RECORD_LEN: usize = 1 + 1 + 1 + 2 + 4 + INSTRUCTION_SIZE;
/// Encoded size of one root entry.
const ROOT_RECORD_LEN: usize = 4 + 2;

/// A constant-pool value.
///
/// Number equality is bitwise: `-0.0` and `0.0` are distinct constants and NaN
/// payload bits compare equal so container round-trips are exact.
#[derive(Clone, Debug)]
pub enum Constant {
    Nil,
    Boolean(bool),
    Number(f64),
    String(Vec<u8>),
}

impl PartialEq for Constant {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Constant::Nil, Constant::Nil) => true,
            (Constant::Boolean(left), Constant::Boolean(right)) => left == right,
            (Constant::Number(left), Constant::Number(right)) => left.to_bits() == right.to_bits(),
            (Constant::String(left), Constant::String(right)) => left == right,
            _ => false,
        }
    }
}

impl Eq for Constant {}

impl Hash for Constant {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Constant::Nil => {}
            Constant::Boolean(value) => value.hash(state),
            Constant::Number(value) => value.to_bits().hash(state),
            Constant::String(bytes) => bytes.hash(state),
        }
    }
}

impl Constant {
    /// The constant's tag byte.
    pub const fn tag(&self) -> u8 {
        match self {
            Constant::Nil => 0,
            Constant::Boolean(false) => 1,
            Constant::Boolean(true) => 2,
            Constant::Number(_) => 3,
            Constant::String(_) => 4,
        }
    }

    /// Whether this is a string constant (used for global-name operands).
    pub const fn is_string(&self) -> bool {
        matches!(self, Constant::String(_))
    }
}

/// Where a prototype's upvalue comes from in its parent frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum UpvalueSource {
    /// Captured from a parent static register.
    ParentRegister = 0,
    /// Captured from a parent upvalue cell.
    ParentUpvalue = 1,
}

impl UpvalueSource {
    /// Decode the descriptor source byte.
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(UpvalueSource::ParentRegister),
            1 => Some(UpvalueSource::ParentUpvalue),
            _ => None,
        }
    }

    /// The descriptor source byte.
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// One upvalue descriptor in a prototype record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UpvalueDescriptor {
    pub source: UpvalueSource,
    pub index: u16,
}

/// A compiled function prototype.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prototype {
    pub param_count: u8,
    pub is_vararg: bool,
    pub max_registers: u8,
    pub upvalues: Vec<UpvalueDescriptor>,
    pub code: Vec<Instruction>,
}

/// An entry root that native code may instantiate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RootPrototype {
    pub proto_index: u32,
    pub capture_count: u16,
}

/// A complete format-version-1 module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub constants: Vec<Constant>,
    pub prototypes: Vec<Prototype>,
    pub roots: Vec<RootPrototype>,
}

impl Module {
    /// Construct a module from its sections.
    pub fn new(
        constants: Vec<Constant>,
        prototypes: Vec<Prototype>,
        roots: Vec<RootPrototype>,
    ) -> Self {
        Self {
            constants,
            prototypes,
            roots,
        }
    }

    /// Validate and deterministically serialize this module.
    pub fn encode(&self) -> Result<Vec<u8>, BytecodeError> {
        validate_module(self)?;
        encode_validated(self)
    }

    /// Decode and validate a complete module blob.
    pub fn decode(blob: &[u8]) -> Result<Self, BytecodeError> {
        let module = decode_blob(blob)?;
        validate_module(&module)?;
        Ok(module)
    }

    /// Run the static bytecode validator on this module.
    pub fn validate(&self) -> Result<(), BytecodeError> {
        validate_module(self)
    }
}

/// Encode a module after validation.
pub fn encode(module: &Module) -> Result<Vec<u8>, BytecodeError> {
    module.encode()
}

/// Decode and validate a module blob.
pub fn decode(blob: &[u8]) -> Result<Module, BytecodeError> {
    Module::decode(blob)
}

fn encode_validated(module: &Module) -> Result<Vec<u8>, BytecodeError> {
    let constants = encode_constants_section(module)?;
    let prototypes = encode_prototypes_section(module)?;
    let entry = encode_entry_section(module)?;

    let payload_len = SECTION_HEADER_LEN
        .checked_mul(3)
        .and_then(|headers| headers.checked_add(constants.len()))
        .and_then(|len| len.checked_add(prototypes.len()))
        .and_then(|len| len.checked_add(entry.len()))
        .ok_or(BytecodeError::ModuleTooLarge)?;
    let payload_len_u32 = u32::try_from(payload_len).map_err(|_| BytecodeError::ModuleTooLarge)?;
    let section_count = 3u16;

    let mut out = Vec::with_capacity(HEADER_LEN + payload_len);
    out.extend_from_slice(&MAGIC);
    out.push(FORMAT_MAJOR);
    out.push(FORMAT_MINOR);
    out.push(DIALECT_LUA51);
    out.push(0); // header flags: DEBUG is forbidden in v1
    out.extend_from_slice(&section_count.to_le_bytes());
    out.extend_from_slice(&payload_len_u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved

    write_section(&mut out, KIND_CONSTANTS, &constants)?;
    write_section(&mut out, KIND_PROTOTYPES, &prototypes)?;
    write_section(&mut out, KIND_ENTRY, &entry)?;
    Ok(out)
}

fn write_section(out: &mut Vec<u8>, kind: u8, payload: &[u8]) -> Result<(), BytecodeError> {
    let length = u32::try_from(payload.len()).map_err(|_| BytecodeError::ModuleTooLarge)?;
    out.push(kind);
    out.push(0); // required sections are never optional
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

fn encode_constants_section(module: &Module) -> Result<Vec<u8>, BytecodeError> {
    let count = u32::try_from(module.constants.len()).map_err(|_| BytecodeError::ModuleTooLarge)?;
    let mut out = Vec::new();
    out.extend_from_slice(&count.to_le_bytes());
    for (index, constant) in module.constants.iter().enumerate() {
        out.push(constant.tag());
        match constant {
            Constant::Nil | Constant::Boolean(_) => {}
            Constant::Number(value) => out.extend_from_slice(&value.to_bits().to_le_bytes()),
            Constant::String(bytes) => {
                let len = u32::try_from(bytes.len()).map_err(|_| BytecodeError::StringTooLong {
                    constant: index,
                    length: bytes.len(),
                })?;
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(bytes);
            }
        }
    }
    Ok(out)
}

fn encode_prototypes_section(module: &Module) -> Result<Vec<u8>, BytecodeError> {
    let count =
        u32::try_from(module.prototypes.len()).map_err(|_| BytecodeError::ModuleTooLarge)?;
    let mut out = Vec::new();
    out.extend_from_slice(&count.to_le_bytes());
    for prototype in &module.prototypes {
        out.push(prototype.param_count);
        out.push(u8::from(prototype.is_vararg));
        out.push(prototype.max_registers);
        let upvalue_count = u16::try_from(prototype.upvalues.len())
            .map_err(|_| BytecodeError::InvalidUpvalueCount(prototype.upvalues.len()))?;
        out.extend_from_slice(&upvalue_count.to_le_bytes());
        for descriptor in &prototype.upvalues {
            out.push(descriptor.source.code());
            out.extend_from_slice(&descriptor.index.to_le_bytes());
        }
        let code_len =
            u32::try_from(prototype.code.len()).map_err(|_| BytecodeError::ModuleTooLarge)?;
        out.extend_from_slice(&code_len.to_le_bytes());
        for instruction in &prototype.code {
            out.extend_from_slice(&instruction.encode());
        }
    }
    Ok(out)
}

fn encode_entry_section(module: &Module) -> Result<Vec<u8>, BytecodeError> {
    let count = u32::try_from(module.roots.len()).map_err(|_| BytecodeError::ModuleTooLarge)?;
    let mut out = Vec::new();
    out.extend_from_slice(&count.to_le_bytes());
    for root in &module.roots {
        out.extend_from_slice(&root.proto_index.to_le_bytes());
        out.extend_from_slice(&root.capture_count.to_le_bytes());
    }
    Ok(out)
}

fn decode_blob(blob: &[u8]) -> Result<Module, BytecodeError> {
    if blob.len() < HEADER_LEN {
        return Err(BytecodeError::TruncatedHeader);
    }
    if blob[0..4] != MAGIC {
        return Err(BytecodeError::InvalidMagic);
    }
    let major = blob[4];
    if major != FORMAT_MAJOR {
        return Err(BytecodeError::UnsupportedFormatMajor(major));
    }
    let minor = blob[5];
    if minor != FORMAT_MINOR {
        return Err(BytecodeError::UnsupportedFormatMinor(minor));
    }
    let dialect = blob[6];
    if dialect != DIALECT_LUA51 {
        return Err(BytecodeError::UnsupportedDialect(dialect));
    }
    let flags = blob[7];
    if flags != 0 {
        return Err(BytecodeError::InvalidHeaderFlags(flags));
    }
    let section_count = u16::from_le_bytes([blob[8], blob[9]]);
    let declared_payload = u32::from_le_bytes([blob[10], blob[11], blob[12], blob[13]]);
    let reserved = u16::from_le_bytes([blob[14], blob[15]]);
    if reserved != 0 {
        return Err(BytecodeError::ReservedHeaderNonZero(reserved));
    }
    if section_count == 0 {
        return Err(BytecodeError::NoSections);
    }

    let actual_payload = (blob.len() - HEADER_LEN) as u64;
    if u64::from(declared_payload) != actual_payload {
        return Err(BytecodeError::PayloadLengthMismatch {
            declared: declared_payload,
            actual: actual_payload,
        });
    }
    let payload_len =
        usize::try_from(declared_payload).map_err(|_| BytecodeError::ModuleTooLarge)?;
    if u64::from(section_count) * (SECTION_HEADER_LEN as u64) > u64::from(declared_payload) {
        return Err(BytecodeError::SectionCountExceedsPayload {
            section_count,
            payload_len: declared_payload,
        });
    }

    let payload = &blob[HEADER_LEN..HEADER_LEN + payload_len];
    let sections = scan_sections(payload, section_count)?;
    let constants =
        parse_constants_section(section_slice(payload, sections.constants, "CONSTANTS")?)?;
    let prototypes =
        parse_prototypes_section(section_slice(payload, sections.prototypes, "PROTOTYPES")?)?;
    let roots = parse_entry_section(
        section_slice(payload, sections.entry, "ENTRY")?,
        &prototypes,
    )?;
    Ok(Module {
        constants,
        prototypes,
        roots,
    })
}

#[derive(Default)]
struct SectionRanges {
    constants: Option<(usize, usize)>,
    prototypes: Option<(usize, usize)>,
    entry: Option<(usize, usize)>,
}

fn section_slice<'a>(
    payload: &'a [u8],
    range: Option<(usize, usize)>,
    name: &'static str,
) -> Result<&'a [u8], BytecodeError> {
    match range {
        Some((start, end)) => Ok(&payload[start..end]),
        None => Err(match name {
            "CONSTANTS" => BytecodeError::MissingSection(KIND_CONSTANTS),
            "PROTOTYPES" => BytecodeError::MissingSection(KIND_PROTOTYPES),
            _ => BytecodeError::MissingSection(KIND_ENTRY),
        }),
    }
}

fn scan_sections(payload: &[u8], section_count: u16) -> Result<SectionRanges, BytecodeError> {
    let mut ranges = SectionRanges::default();
    let mut offset = 0usize;
    for _ in 0..section_count {
        if payload.len().saturating_sub(offset) < SECTION_HEADER_LEN {
            return Err(BytecodeError::TruncatedSectionHeader { offset });
        }
        let kind = payload[offset];
        let flags = payload[offset + 1];
        let length = u32::from_le_bytes([
            payload[offset + 2],
            payload[offset + 3],
            payload[offset + 4],
            payload[offset + 5],
        ]);
        if flags & !SECTION_FLAG_OPTIONAL != 0 {
            return Err(BytecodeError::InvalidSectionFlags { kind, flags });
        }
        if kind == KIND_DEBUG {
            return Err(BytecodeError::ForbiddenDebugSection);
        }
        if kind == 0 {
            return Err(BytecodeError::InvalidSectionKind(kind));
        }

        let content_start = offset + SECTION_HEADER_LEN;
        let content_end = usize::try_from(length)
            .ok()
            .and_then(|len| content_start.checked_add(len))
            .filter(|&end| end <= payload.len())
            .ok_or(BytecodeError::SectionLengthOutOfBounds {
                kind,
                offset,
                length,
            })?;

        if (KIND_CONSTANTS..=KIND_ENTRY).contains(&kind) {
            if flags & SECTION_FLAG_OPTIONAL != 0 {
                return Err(BytecodeError::OptionalRequiredSection { kind });
            }
            let slot = match kind {
                KIND_CONSTANTS => &mut ranges.constants,
                KIND_PROTOTYPES => &mut ranges.prototypes,
                _ => &mut ranges.entry,
            };
            if slot.is_some() {
                return Err(BytecodeError::DuplicateSection(kind));
            }
            *slot = Some((content_start, content_end));
        } else if flags & SECTION_FLAG_OPTIONAL == 0 {
            return Err(BytecodeError::UnknownRequiredSection(kind));
        }
        offset = content_end;
    }
    if offset != payload.len() {
        return Err(BytecodeError::TrailingPayloadBytes {
            remaining: payload.len() - offset,
        });
    }
    if ranges.constants.is_none() {
        return Err(BytecodeError::MissingSection(KIND_CONSTANTS));
    }
    if ranges.prototypes.is_none() {
        return Err(BytecodeError::MissingSection(KIND_PROTOTYPES));
    }
    if ranges.entry.is_none() {
        return Err(BytecodeError::MissingSection(KIND_ENTRY));
    }
    Ok(ranges)
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
    section: &'static str,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8], section: &'static str) -> Self {
        Self {
            data,
            pos: 0,
            section,
        }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn unexpected_end(&self) -> BytecodeError {
        BytecodeError::UnexpectedEnd {
            section: self.section,
            offset: self.pos,
        }
    }

    fn read_u8(&mut self) -> Result<u8, BytecodeError> {
        if self.remaining() < 1 {
            return Err(self.unexpected_end());
        }
        let value = self.data[self.pos];
        self.pos += 1;
        Ok(value)
    }

    fn read_u16_le(&mut self) -> Result<u16, BytecodeError> {
        let bytes = self.read_array::<2>()?;
        Ok(u16::from_le_bytes(bytes))
    }

    fn read_u32_le(&mut self) -> Result<u32, BytecodeError> {
        let bytes = self.read_array::<4>()?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], BytecodeError> {
        if self.remaining() < N {
            return Err(self.unexpected_end());
        }
        let mut bytes = [0u8; N];
        bytes.copy_from_slice(&self.data[self.pos..self.pos + N]);
        self.pos += N;
        Ok(bytes)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], BytecodeError> {
        if self.remaining() < len {
            return Err(self.unexpected_end());
        }
        let start = self.pos;
        self.pos += len;
        Ok(&self.data[start..self.pos])
    }

    fn finish(&self) -> Result<(), BytecodeError> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(BytecodeError::TrailingSectionBytes {
                section: self.section,
                remaining: self.data.len() - self.pos,
            })
        }
    }
}

fn parse_constants_section(bytes: &[u8]) -> Result<Vec<Constant>, BytecodeError> {
    let mut cursor = Cursor::new(bytes, "CONSTANTS");
    let count = cursor.read_u32_le()?;
    if count as usize > MAX_CONSTANTS {
        return Err(BytecodeError::InvalidConstantCount(count));
    }
    let count_usize = count as usize;
    // Every entry has at least its one-byte tag.
    if count_usize > cursor.remaining() {
        return Err(cursor.unexpected_end());
    }
    let mut constants = Vec::with_capacity(count_usize);
    for _ in 0..count_usize {
        let tag = cursor.read_u8()?;
        let constant = match tag {
            0 => Constant::Nil,
            1 => Constant::Boolean(false),
            2 => Constant::Boolean(true),
            3 => {
                let bits = u64::from_le_bytes(cursor.read_array::<8>()?);
                Constant::Number(f64::from_bits(bits))
            }
            4 => {
                let len = cursor.read_u32_le()?;
                let len = usize::try_from(len).map_err(|_| cursor.unexpected_end())?;
                let bytes = cursor.read_bytes(len)?;
                Constant::String(bytes.to_vec())
            }
            _ => return Err(BytecodeError::InvalidConstantTag(tag)),
        };
        constants.push(constant);
    }
    cursor.finish()?;
    Ok(constants)
}

fn parse_prototypes_section(bytes: &[u8]) -> Result<Vec<Prototype>, BytecodeError> {
    let mut cursor = Cursor::new(bytes, "PROTOTYPES");
    let count = cursor.read_u32_le()?;
    if count == 0 || count as usize > MAX_PROTOTYPES {
        return Err(BytecodeError::InvalidPrototypeCount(count));
    }
    let count_usize = count as usize;
    // Every encoded prototype has at least its headers, one code word and no
    // upvalue descriptors. Check the count against that minimum before
    // allocating or looping (section 7.5 Phase B).
    if count_usize > cursor.remaining() / MIN_PROTOTYPE_RECORD_LEN {
        return Err(cursor.unexpected_end());
    }
    let mut prototypes = Vec::with_capacity(count_usize);
    for prototype_index in 0..count_usize {
        let param_count = cursor.read_u8()?;
        let is_vararg_byte = cursor.read_u8()?;
        let is_vararg = match is_vararg_byte {
            0 => false,
            1 => true,
            other => return Err(BytecodeError::InvalidVarargFlag(other)),
        };
        let max_registers = cursor.read_u8()?;
        if max_registers == 0 {
            return Err(BytecodeError::InvalidMaxRegisters(max_registers));
        }
        if param_count > max_registers {
            return Err(BytecodeError::ParamCountExceedsRegisters {
                param_count,
                max_registers,
            });
        }
        let upvalue_count = cursor.read_u16_le()?;
        let upvalue_count_usize = usize::from(upvalue_count);
        if upvalue_count_usize > MAX_UPVALUES {
            return Err(BytecodeError::InvalidUpvalueCount(upvalue_count_usize));
        }
        // Descriptors plus the code_len field must still be present.
        let descriptors_and_length = upvalue_count_usize
            .checked_mul(3)
            .and_then(|len| len.checked_add(4))
            .ok_or_else(|| cursor.unexpected_end())?;
        if cursor.remaining() < descriptors_and_length {
            return Err(cursor.unexpected_end());
        }

        let mut upvalues = Vec::with_capacity(upvalue_count_usize);
        for descriptor_index in 0..upvalue_count_usize {
            let source_byte = cursor.read_u8()?;
            let source = UpvalueSource::from_u8(source_byte)
                .ok_or(BytecodeError::InvalidUpvalueSource(source_byte))?;
            let index = cursor.read_u16_le()?;
            let limit = match source {
                UpvalueSource::ParentRegister => 256u16,
                UpvalueSource::ParentUpvalue => MAX_UPVALUES as u16,
            };
            if u32::from(index) >= u32::from(limit) {
                return Err(BytecodeError::PrototypeUpvalueIndexOutOfRange {
                    prototype: prototype_index,
                    descriptor: descriptor_index,
                    source: source_byte,
                    index,
                    limit,
                });
            }
            upvalues.push(UpvalueDescriptor { source, index });
        }

        let code_len = cursor.read_u32_le()?;
        let code_len_usize = code_len as usize;
        if code_len_usize == 0 || code_len_usize > MAX_CODE_LEN {
            return Err(BytecodeError::InvalidCodeLength(code_len_usize));
        }
        let code_bytes = code_len_usize
            .checked_mul(INSTRUCTION_SIZE)
            .ok_or_else(|| cursor.unexpected_end())?;
        if cursor.remaining() < code_bytes {
            return Err(cursor.unexpected_end());
        }
        let mut code = Vec::with_capacity(code_len_usize);
        for pc in 0..code_len_usize {
            let encoded = cursor.read_array::<INSTRUCTION_SIZE>()?;
            let instruction = Instruction::decode(encoded).map_err(|error| {
                BytecodeError::InvalidInstruction {
                    prototype: prototype_index,
                    pc,
                    error,
                }
            })?;
            code.push(instruction);
        }
        prototypes.push(Prototype {
            param_count,
            is_vararg,
            max_registers,
            upvalues,
            code,
        });
    }
    cursor.finish()?;
    Ok(prototypes)
}

fn parse_entry_section(
    bytes: &[u8],
    prototypes: &[Prototype],
) -> Result<Vec<RootPrototype>, BytecodeError> {
    let mut cursor = Cursor::new(bytes, "ENTRY");
    let root_count = cursor.read_u32_le()?;
    let root_count_usize = root_count as usize;
    if root_count_usize > prototypes.len() {
        return Err(BytecodeError::InvalidRootCount {
            root_count,
            prototype_count: prototypes.len(),
        });
    }
    if root_count_usize > cursor.remaining() / ROOT_RECORD_LEN {
        return Err(cursor.unexpected_end());
    }
    let mut roots = Vec::with_capacity(root_count_usize);
    let mut seen = BTreeSet::new();
    for root_index in 0..root_count_usize {
        let proto_index = cursor.read_u32_le()?;
        let capture_count = cursor.read_u16_le()?;
        let prototype_count = prototypes.len();
        let Some(prototype) = usize::try_from(proto_index)
            .ok()
            .and_then(|index| prototypes.get(index))
        else {
            return Err(BytecodeError::RootPrototypeOutOfRange {
                root: root_index,
                proto_index,
                prototype_count,
            });
        };
        if !seen.insert(proto_index) {
            return Err(BytecodeError::DuplicateRootPrototype { proto_index });
        }
        let expected_capture_count = prototype.upvalues.len() as u16;
        if capture_count != expected_capture_count {
            return Err(BytecodeError::CaptureCountMismatch {
                root: root_index,
                proto_index,
                capture_count,
                upvalue_count: prototype.upvalues.len(),
            });
        }
        roots.push(RootPrototype {
            proto_index,
            capture_count,
        });
    }
    cursor.finish()?;
    Ok(roots)
}
