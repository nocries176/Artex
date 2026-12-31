//! Runtime loader: strict v1 container validation followed by one-time
//! decoding into dispatch-ready per-prototype instruction records.

use artex_bytecode::{
    BytecodeError, Constant, Module, Opcode, Prototype, RootPrototype, UpvalueDescriptor,
};

use crate::value::Value;

/// One already-decoded instruction word. The interpreter never re-parses raw
/// bytes or reconstructs operands during dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedInstruction {
    pub opcode: Opcode,
    pub a: u8,
    pub b: u8,
    pub c: u8,
}

impl DecodedInstruction {
    pub fn new(opcode: Opcode, a: u8, b: u8, c: u8) -> Self {
        Self { opcode, a, b, c }
    }

    pub const fn bx(self) -> u16 {
        self.b as u16 | ((self.c as u16) << 8)
    }

    pub const fn sbx(self) -> i16 {
        self.bx() as i16
    }
}

/// Validated prototype with pre-decoded code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedPrototype {
    pub param_count: u8,
    pub is_vararg: bool,
    pub max_registers: u8,
    pub upvalues: Vec<UpvalueDescriptor>,
    pub code: Vec<DecodedInstruction>,
}

/// Fully validated module prepared for execution.
#[derive(Clone, Debug)]
pub struct LoadedModule {
    pub constants: Vec<Constant>,
    pub prototypes: Vec<LoadedPrototype>,
    pub roots: Vec<RootPrototype>,
}

impl LoadedModule {
    /// Decode and statically validate a v1 container. The whole module must
    /// pass before any prototype/instruction becomes available.
    pub fn decode(bytes: &[u8]) -> Result<Self, BytecodeError> {
        let module = Module::decode(bytes)?;
        Ok(Self::from_validated(module))
    }

    /// Validate and prepare an in-memory module.
    pub fn from_module(module: Module) -> Result<Self, BytecodeError> {
        module.validate()?;
        Ok(Self::from_validated(module))
    }

    fn from_validated(module: Module) -> Self {
        let prototypes = module
            .prototypes
            .into_iter()
            .map(|prototype| {
                let code = prototype
                    .code
                    .into_iter()
                    .map(|instruction| {
                        DecodedInstruction::new(
                            instruction.opcode(),
                            instruction.a(),
                            instruction.b(),
                            instruction.c(),
                        )
                    })
                    .collect();
                LoadedPrototype {
                    param_count: prototype.param_count,
                    is_vararg: prototype.is_vararg,
                    max_registers: prototype.max_registers,
                    upvalues: prototype.upvalues,
                    code,
                }
            })
            .collect();
        Self {
            constants: module.constants,
            prototypes,
            roots: module.roots,
        }
    }

    /// Convert a constant-pool entry to its runtime value. Number constants
    /// retain their exact IEEE-754 bits from the decoder.
    pub fn constant_value(&self, index: usize) -> Value {
        match &self.constants[index] {
            Constant::Nil => Value::Nil,
            Constant::Boolean(value) => Value::Boolean(*value),
            Constant::Number(number) => Value::Number(*number),
            Constant::String(bytes) => Value::string(bytes.clone()),
        }
    }

    /// Whether `proto_index` is listed as a root prototype in ENTRY.
    pub fn is_root(&self, proto_index: usize) -> bool {
        self.roots
            .iter()
            .any(|root| root.proto_index as usize == proto_index)
    }

    /// Capture count registered for a root prototype, if present.
    pub fn root_capture_count(&self, proto_index: usize) -> Option<u16> {
        self.roots
            .iter()
            .find(|root| root.proto_index as usize == proto_index)
            .map(|root| root.capture_count)
    }
}

/// Convenience conversion retained for callers constructing prototypes
/// manually in tests (the same validation as the decoder applies).
pub fn prepare_prototype(prototype: Prototype) -> Result<LoadedPrototype, BytecodeError> {
    let module = Module::new(Vec::new(), vec![prototype], Vec::new());
    module.validate()?;
    let loaded = LoadedModule::from_validated(module);
    Ok(loaded.prototypes.into_iter().next().expect("one prototype"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use artex_bytecode::{Instruction, UpvalueSource};

    fn inst(opcode: Opcode, a: u8, b: u8, c: u8) -> Instruction {
        Instruction::new(opcode, a, b, c).unwrap()
    }

    fn inst_bx(opcode: Opcode, a: u8, bx: u16) -> Instruction {
        Instruction::with_bx(opcode, a, bx).unwrap()
    }

    fn rich_module() -> Module {
        let constants = vec![
            Constant::Nil,
            Constant::Boolean(false),
            Constant::Boolean(true),
            Constant::Number(-0.0),
            Constant::Number(f64::from_bits(0x7ff8_0000_0000_1234)),
            Constant::Number(f64::from_bits(1)),
            Constant::String(b"g\0\xff".to_vec()),
        ];
        let parent = Prototype {
            param_count: 0,
            is_vararg: false,
            max_registers: 3,
            upvalues: Vec::new(),
            code: vec![
                inst_bx(Opcode::LoadK, 0, 3),
                inst_bx(Opcode::LoadK, 1, 4),
                inst_bx(Opcode::GetGlobal, 2, 6),
                inst_bx(Opcode::SetGlobal, 2, 6),
                inst(Opcode::LoadBool, 0, 1, 0),
                inst_bx(Opcode::Closure, 0, 1),
                inst(Opcode::Return, 0, 1, 0),
            ],
        };
        let child = Prototype {
            param_count: 0,
            is_vararg: false,
            max_registers: 1,
            upvalues: vec![UpvalueDescriptor {
                source: UpvalueSource::ParentRegister,
                index: 0,
            }],
            code: vec![inst(Opcode::Return, 0, 1, 0)],
        };
        Module::new(
            constants,
            vec![parent, child],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        )
    }

    fn section_data_range(blob: &[u8], wanted_kind: u8) -> (usize, usize) {
        let count = u16::from_le_bytes([blob[8], blob[9]]) as usize;
        let mut offset = 16usize;
        for _ in 0..count {
            let kind = blob[offset];
            let len = u32::from_le_bytes(blob[offset + 2..offset + 6].try_into().unwrap()) as usize;
            let start = offset + 6;
            let end = start + len;
            if kind == wanted_kind {
                return (start, end);
            }
            offset = end;
        }
        panic!("section kind {wanted_kind} not found");
    }

    #[test]
    fn loaded_module_predecodes_validated_instructions_and_preserves_constants() {
        let module = rich_module();
        let blob = module.encode().unwrap();
        let loaded = LoadedModule::decode(&blob).unwrap();
        assert_eq!(loaded.constants, module.constants);
        assert_eq!(loaded.roots, module.roots);
        assert_eq!(loaded.prototypes.len(), 2);

        let parent = &loaded.prototypes[0];
        assert_eq!(parent.param_count, 0);
        assert!(!parent.is_vararg);
        assert_eq!(parent.max_registers, 3);
        assert!(parent.upvalues.is_empty());
        assert_eq!(parent.code.len(), 7);
        assert_eq!(
            parent.code[0],
            DecodedInstruction::new(Opcode::LoadK, 0, 3, 0)
        );
        assert_eq!(parent.code[0].bx(), 3);
        assert_eq!(
            parent.code[2],
            DecodedInstruction::new(Opcode::GetGlobal, 2, 6, 0)
        );
        assert_eq!(
            parent.code[5],
            DecodedInstruction::new(Opcode::Closure, 0, 1, 0)
        );
        assert_eq!(
            parent.code[6],
            DecodedInstruction::new(Opcode::Return, 0, 1, 0)
        );

        let child = &loaded.prototypes[1];
        assert_eq!(child.upvalues, module.prototypes[1].upvalues);
        assert_eq!(child.code.len(), 1);

        assert_eq!(loaded.constant_value(0), Value::Nil);
        assert_eq!(loaded.constant_value(1), Value::Boolean(false));
        assert_eq!(loaded.constant_value(2), Value::Boolean(true));
        assert_eq!(loaded.constant_value(3), Value::Number(-0.0));
        // NaN constant keeps its exact container payload in the Rust value.
        match loaded.constant_value(4) {
            Value::Number(value) => {
                assert!(value.is_nan());
                assert_eq!(value.to_bits(), 0x7ff8_0000_0000_1234);
            }
            other => panic!("expected NaN, got {other:?}"),
        }
        // Smallest positive subnormal reconstructs bit-exactly.
        match loaded.constant_value(5) {
            Value::Number(value) => assert_eq!(value.to_bits(), 1),
            other => panic!("expected subnormal, got {other:?}"),
        }
        assert_eq!(loaded.constant_value(6), Value::string(b"g\0\xff".to_vec()));

        assert!(loaded.is_root(0));
        assert!(!loaded.is_root(1));
        assert_eq!(loaded.root_capture_count(0), Some(0));
        assert_eq!(loaded.root_capture_count(1), None);

        // Decoding from an in-memory module applies the same validation.
        let from_module = LoadedModule::from_module(rich_module()).unwrap();
        assert_eq!(from_module.prototypes, loaded.prototypes);
    }

    #[test]
    fn decoded_instruction_bx_and_sbx_use_little_endian_bc_fields() {
        let instruction = DecodedInstruction::new(Opcode::LoadK, 2, 0x34, 0x12);
        assert_eq!(instruction.bx(), 0x1234);
        assert_eq!(instruction.sbx(), 0x1234);
        let negative = DecodedInstruction::new(Opcode::Jmp, 0, 0xFF, 0xFF);
        assert_eq!(negative.bx(), 0xFFFF);
        assert_eq!(negative.sbx(), -1);
        let minimum = DecodedInstruction::new(Opcode::Jmp, 0, 0x00, 0x80);
        assert_eq!(minimum.sbx(), i16::MIN);
        let maximum = DecodedInstruction::new(Opcode::Jmp, 0, 0xFF, 0x7F);
        assert_eq!(maximum.sbx(), i16::MAX);
    }

    #[test]
    fn loader_rejects_truncated_containers_and_mutated_instruction_words() {
        assert_eq!(
            LoadedModule::decode(&[]).unwrap_err(),
            BytecodeError::TruncatedHeader
        );

        let blob = rich_module().encode().unwrap();
        let mut bad_magic = blob.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            LoadedModule::decode(&bad_magic).unwrap_err(),
            BytecodeError::InvalidMagic
        );

        let mut trailing = blob.clone();
        trailing.push(0);
        assert!(matches!(
            LoadedModule::decode(&trailing).unwrap_err(),
            BytecodeError::PayloadLengthMismatch { .. }
        ));

        let (prototypes_start, _) = section_data_range(&blob, 2);
        // PROTOTYPES payload: count(4) + first prototype header(9, no
        // upvalue descriptors) + code words.
        let first_code_word = prototypes_start + 4 + 9;
        assert_eq!(blob[first_code_word], Opcode::LoadK as u8);

        let mut invalid_opcode = blob.clone();
        invalid_opcode[first_code_word] = 0x27;
        assert!(matches!(
            LoadedModule::decode(&invalid_opcode).unwrap_err(),
            BytecodeError::InvalidInstruction {
                prototype: 0,
                pc: 0,
                ..
            }
        ));

        let mut noncanonical_move = blob.clone();
        // Replace the first word with MOVE A=0 B=0 C=1 (unused C must be 0).
        noncanonical_move[first_code_word] = Opcode::Move as u8;
        noncanonical_move[first_code_word + 1] = 0;
        noncanonical_move[first_code_word + 2] = 0;
        noncanonical_move[first_code_word + 3] = 1;
        assert!(matches!(
            LoadedModule::decode(&noncanonical_move).unwrap_err(),
            BytecodeError::InvalidInstruction {
                prototype: 0,
                pc: 0,
                ..
            }
        ));

        // Module-dependent validation runs even when every raw word decodes.
        let invalid_module = Module::new(
            Vec::new(),
            vec![Prototype {
                param_count: 0,
                is_vararg: false,
                max_registers: 2,
                upvalues: Vec::new(),
                code: vec![inst(Opcode::Move, 0, 0, 0)],
            }],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        );
        assert!(matches!(
            LoadedModule::from_module(invalid_module).unwrap_err(),
            BytecodeError::LastInstructionNotTerminating { .. }
        ));
        // Raw encoder validation catches the same defect before bytes exist.
        let invalid_by_code = Module::new(
            vec![Constant::Number(1.0)],
            vec![Prototype {
                param_count: 0,
                is_vararg: false,
                max_registers: 1,
                upvalues: Vec::new(),
                code: vec![inst_bx(Opcode::LoadK, 0, 5), inst(Opcode::Return, 0, 1, 0)],
            }],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        );
        assert!(matches!(
            LoadedModule::from_module(invalid_by_code).unwrap_err(),
            BytecodeError::ConstantIndexOutOfRange { .. }
        ));
    }
}
