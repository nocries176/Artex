//! Static validation for format-version-1 modules.
//!
//! Container parsing already rejects malformed headers/sections and non-canonical
//! instruction words. This module performs the complete module-dependent
//! validation from `docs/vm-design.md` section 7.5: section-independent sizes,
//! prototype headers and descriptors, entry roots, register ranges, constant
//! and prototype indices, upvalue references, control-flow targets, fallthrough
//! and the terminating last instruction.

use std::collections::BTreeSet;

use crate::error::BytecodeError;
use crate::format::{
    Constant, Module, Prototype, UpvalueSource, MAX_CODE_LEN, MAX_CONSTANTS, MAX_PROTOTYPES,
    MAX_UPVALUES,
};
use crate::isa::{Instruction, Opcode};

/// Validate a complete module before serialization or execution.
pub fn validate_module(module: &Module) -> Result<(), BytecodeError> {
    let constant_count = module.constants.len();
    if constant_count > MAX_CONSTANTS {
        return Err(BytecodeError::TooManyConstants(constant_count));
    }
    let prototype_count = module.prototypes.len();
    if prototype_count == 0 || prototype_count > MAX_PROTOTYPES {
        return Err(BytecodeError::PrototypeCountOutOfRange(prototype_count));
    }

    for (prototype_index, prototype) in module.prototypes.iter().enumerate() {
        validate_prototype_header(prototype_index, prototype)?;
    }
    validate_roots(module)?;

    for (prototype_index, prototype) in module.prototypes.iter().enumerate() {
        validate_prototype_code(module, prototype_index, prototype)?;
    }
    Ok(())
}

fn validate_prototype_header(
    prototype_index: usize,
    prototype: &Prototype,
) -> Result<(), BytecodeError> {
    if prototype.max_registers == 0 {
        return Err(BytecodeError::InvalidMaxRegisters(prototype.max_registers));
    }
    if prototype.param_count > prototype.max_registers {
        return Err(BytecodeError::ParamCountExceedsRegisters {
            param_count: prototype.param_count,
            max_registers: prototype.max_registers,
        });
    }
    if prototype.upvalues.len() > MAX_UPVALUES {
        return Err(BytecodeError::InvalidUpvalueCount(prototype.upvalues.len()));
    }
    for (descriptor_index, descriptor) in prototype.upvalues.iter().enumerate() {
        let limit: u16 = match descriptor.source {
            UpvalueSource::ParentRegister => 256,
            UpvalueSource::ParentUpvalue => MAX_UPVALUES as u16,
        };
        if u32::from(descriptor.index) >= u32::from(limit) {
            return Err(BytecodeError::PrototypeUpvalueIndexOutOfRange {
                prototype: prototype_index,
                descriptor: descriptor_index,
                source: descriptor.source.code(),
                index: descriptor.index,
                limit,
            });
        }
    }
    if prototype.code.is_empty() || prototype.code.len() > MAX_CODE_LEN {
        return Err(BytecodeError::InvalidCodeLength(prototype.code.len()));
    }
    Ok(())
}

fn validate_roots(module: &Module) -> Result<(), BytecodeError> {
    let prototype_count = module.prototypes.len();
    if module.roots.len() > prototype_count {
        return Err(BytecodeError::InvalidRootCount {
            root_count: module.roots.len().min(u32::MAX as usize) as u32,
            prototype_count,
        });
    }
    let mut seen = BTreeSet::new();
    for (root_index, root) in module.roots.iter().enumerate() {
        let Some(prototype) = usize::try_from(root.proto_index)
            .ok()
            .and_then(|index| module.prototypes.get(index))
        else {
            return Err(BytecodeError::RootPrototypeOutOfRange {
                root: root_index,
                proto_index: root.proto_index,
                prototype_count,
            });
        };
        if !seen.insert(root.proto_index) {
            return Err(BytecodeError::DuplicateRootPrototype {
                proto_index: root.proto_index,
            });
        }
        let expected = prototype.upvalues.len() as u16;
        if root.capture_count != expected {
            return Err(BytecodeError::CaptureCountMismatch {
                root: root_index,
                proto_index: root.proto_index,
                capture_count: root.capture_count,
                upvalue_count: prototype.upvalues.len(),
            });
        }
    }
    Ok(())
}

fn validate_prototype_code(
    module: &Module,
    prototype_index: usize,
    prototype: &Prototype,
) -> Result<(), BytecodeError> {
    let context = Context {
        module,
        prototype_index,
        prototype,
    };
    for (pc, instruction) in prototype.code.iter().copied().enumerate() {
        validate_instruction(&context, pc, instruction)?;
    }
    let last_pc = prototype.code.len() - 1;
    let last = prototype.code[last_pc];
    if !matches!(
        last.opcode(),
        Opcode::Return | Opcode::TailCall | Opcode::Jmp
    ) {
        return Err(BytecodeError::LastInstructionNotTerminating {
            prototype: prototype_index,
            pc: last_pc,
            opcode: last.opcode(),
        });
    }
    Ok(())
}

struct Context<'a> {
    module: &'a Module,
    prototype_index: usize,
    prototype: &'a Prototype,
}

impl Context<'_> {
    fn max_registers(&self) -> u8 {
        self.prototype.max_registers
    }

    fn check_register(
        &self,
        pc: usize,
        opcode: Opcode,
        operand: &'static str,
        register: u8,
    ) -> Result<(), BytecodeError> {
        if u32::from(register) >= u32::from(self.max_registers()) {
            return Err(BytecodeError::RegisterOutOfRange {
                prototype: self.prototype_index,
                pc,
                opcode,
                operand,
                first: u32::from(register),
                last: u32::from(register),
                max_registers: self.max_registers(),
            });
        }
        Ok(())
    }

    fn check_register_range(
        &self,
        pc: usize,
        opcode: Opcode,
        operand: &'static str,
        first: u32,
        last: u32,
    ) -> Result<(), BytecodeError> {
        if last >= u32::from(self.max_registers()) {
            return Err(BytecodeError::RegisterOutOfRange {
                prototype: self.prototype_index,
                pc,
                opcode,
                operand,
                first,
                last,
                max_registers: self.max_registers(),
            });
        }
        Ok(())
    }

    fn check_constant(
        &self,
        pc: usize,
        index: u16,
        require_string: bool,
    ) -> Result<(), BytecodeError> {
        let constant_count = self.module.constants.len();
        if usize::from(index) >= constant_count {
            return Err(BytecodeError::ConstantIndexOutOfRange {
                prototype: self.prototype_index,
                pc,
                index,
                constant_count,
            });
        }
        if require_string && !self.module.constants[usize::from(index)].is_string() {
            return Err(BytecodeError::GlobalConstantNotString {
                prototype: self.prototype_index,
                pc,
                index,
            });
        }
        Ok(())
    }

    fn check_target(
        &self,
        pc: usize,
        opcode: Opcode,
        instruction: Instruction,
    ) -> Result<(), BytecodeError> {
        let target = instruction.target(pc);
        let code_len = self.prototype.code.len();
        if target < 0 || target >= code_len as i64 {
            return Err(BytecodeError::JumpTargetOutOfRange {
                prototype: self.prototype_index,
                pc,
                opcode,
                target,
                code_len,
            });
        }
        Ok(())
    }

    fn check_fallthrough(&self, pc: usize, opcode: Opcode) -> Result<(), BytecodeError> {
        if pc + 1 >= self.prototype.code.len() {
            return Err(BytecodeError::MissingFallthrough {
                prototype: self.prototype_index,
                pc,
                opcode,
            });
        }
        Ok(())
    }
}

fn validate_instruction(
    context: &Context<'_>,
    pc: usize,
    instruction: Instruction,
) -> Result<(), BytecodeError> {
    let opcode = instruction.opcode();
    // Defensive revalidation of word-level canonical constraints (including
    // SETLIST placement). Instructions constructed through the public API are
    // already canonical, but the validator owns the static contract as well.
    Instruction::new(opcode, instruction.a(), instruction.b(), instruction.c()).map_err(
        |error| BytecodeError::InvalidInstruction {
            prototype: context.prototype_index,
            pc,
            error,
        },
    )?;

    let a = instruction.a();
    let b = instruction.b();
    let c = instruction.c();
    match opcode {
        Opcode::Move => {
            context.check_register(pc, opcode, "A", a)?;
            context.check_register(pc, opcode, "B", b)?;
        }
        Opcode::LoadK => {
            context.check_register(pc, opcode, "A", a)?;
            context.check_constant(pc, instruction.bx(), false)?;
        }
        Opcode::LoadNil => {
            context.check_register(pc, opcode, "A", a)?;
            context.check_register_range(
                pc,
                opcode,
                "A..A+B-1",
                u32::from(a),
                u32::from(a) + u32::from(b) - 1,
            )?;
        }
        Opcode::LoadBool => {
            context.check_register(pc, opcode, "A", a)?;
            if c == 1 && pc + 2 >= context.prototype.code.len() {
                return Err(BytecodeError::LoadBoolSkipOutOfRange {
                    prototype: context.prototype_index,
                    pc,
                });
            }
        }
        Opcode::NewTable | Opcode::NewCell => {
            context.check_register(pc, opcode, "A", a)?;
        }
        Opcode::GetTable | Opcode::SetTable => {
            context.check_register(pc, opcode, "A", a)?;
            context.check_register(pc, opcode, "B", b)?;
            context.check_register(pc, opcode, "C", c)?;
        }
        Opcode::GetGlobal | Opcode::SetGlobal => {
            context.check_register(pc, opcode, "A", a)?;
            context.check_constant(pc, instruction.bx(), true)?;
        }
        Opcode::Add
        | Opcode::Sub
        | Opcode::Mul
        | Opcode::Div
        | Opcode::Mod
        | Opcode::Pow
        | Opcode::Concat
        | Opcode::Eq
        | Opcode::Ne
        | Opcode::Lt
        | Opcode::Le => {
            context.check_register(pc, opcode, "A", a)?;
            context.check_register(pc, opcode, "B", b)?;
            context.check_register(pc, opcode, "C", c)?;
        }
        Opcode::Unm | Opcode::Not | Opcode::Len | Opcode::GetCell | Opcode::SetCell => {
            context.check_register(pc, opcode, "A", a)?;
            context.check_register(pc, opcode, "B", b)?;
        }
        Opcode::Jmp => {
            context.check_target(pc, opcode, instruction)?;
        }
        Opcode::JmpIf | Opcode::JmpIfNot => {
            context.check_register(pc, opcode, "A", a)?;
            context.check_target(pc, opcode, instruction)?;
            context.check_fallthrough(pc, opcode)?;
        }
        Opcode::Call => {
            context.check_register(pc, opcode, "A", a)?;
            if b != 0 {
                context.check_register_range(
                    pc,
                    opcode,
                    "A..A+B-1",
                    u32::from(a),
                    u32::from(a) + u32::from(b) - 1,
                )?;
            }
            if c >= 2 {
                context.check_register_range(
                    pc,
                    opcode,
                    "A..A+C-2",
                    u32::from(a),
                    u32::from(a) + u32::from(c) - 2,
                )?;
            }
        }
        Opcode::TailCall => {
            context.check_register(pc, opcode, "A", a)?;
            if b != 0 {
                context.check_register_range(
                    pc,
                    opcode,
                    "A..A+B-1",
                    u32::from(a),
                    u32::from(a) + u32::from(b) - 1,
                )?;
            }
        }
        Opcode::Return => match b {
            0 => context.check_register(pc, opcode, "A", a)?,
            1 => context.check_register(pc, opcode, "A", a)?,
            _ => context.check_register_range(
                pc,
                opcode,
                "A..A+B-2",
                u32::from(a),
                u32::from(a) + u32::from(b) - 2,
            )?,
        },
        Opcode::Vararg => {
            context.check_register(pc, opcode, "A", a)?;
            if b >= 2 {
                context.check_register_range(
                    pc,
                    opcode,
                    "A..A+B-2",
                    u32::from(a),
                    u32::from(a) + u32::from(b) - 2,
                )?;
            }
        }
        Opcode::Closure => {
            context.check_register(pc, opcode, "A", a)?;
            let child_index = instruction.bx();
            let prototype_count = context.module.prototypes.len();
            if usize::from(child_index) >= prototype_count {
                return Err(BytecodeError::PrototypeIndexOutOfRange {
                    prototype: context.prototype_index,
                    pc,
                    index: child_index,
                    prototype_count,
                });
            }
            let child = &context.module.prototypes[usize::from(child_index)];
            for (descriptor_index, descriptor) in child.upvalues.iter().enumerate() {
                let (limit, actual_limit) = match descriptor.source {
                    UpvalueSource::ParentRegister => (
                        u16::from(context.prototype.max_registers),
                        u32::from(context.prototype.max_registers),
                    ),
                    UpvalueSource::ParentUpvalue => (
                        context.prototype.upvalues.len() as u16,
                        context.prototype.upvalues.len() as u32,
                    ),
                };
                if u32::from(descriptor.index) >= actual_limit {
                    return Err(BytecodeError::ClosureUpvalueOutOfRange {
                        prototype: context.prototype_index,
                        pc,
                        child: child_index,
                        descriptor: descriptor_index,
                        source: descriptor.source.code(),
                        index: descriptor.index,
                        limit,
                    });
                }
            }
        }
        Opcode::GetUpval | Opcode::SetUpval => {
            context.check_register(pc, opcode, "A", a)?;
            let upvalue_count = context.prototype.upvalues.len();
            if usize::from(b) >= upvalue_count {
                return Err(BytecodeError::UpvalueIndexOutOfRange {
                    prototype: context.prototype_index,
                    pc,
                    index: b,
                    upvalue_count,
                });
            }
        }
        Opcode::ForPrep | Opcode::ForLoop => {
            context.check_register_range(pc, opcode, "A..A+2", u32::from(a), u32::from(a) + 2)?;
            context.check_target(pc, opcode, instruction)?;
            context.check_fallthrough(pc, opcode)?;
        }
        Opcode::SetList => {
            if !(a < b && c < b && a != c) {
                return Err(BytecodeError::InvalidInstruction {
                    prototype: context.prototype_index,
                    pc,
                    error: crate::isa::InstructionError::SetListOperands { a, b, c },
                });
            }
            context.check_register(pc, opcode, "A", a)?;
            context.check_register(pc, opcode, "B", b)?;
            context.check_register(pc, opcode, "C", c)?;
        }
    }
    Ok(())
}

/// Helper used by tests and compiler diagnostics: whether a constant is a
/// string suitable for a global-name operand.
pub fn is_global_name(constant: &Constant) -> bool {
    constant.is_string()
}
