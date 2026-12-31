#![allow(dead_code)]

use artex_bytecode::{
    Constant, Instruction, Module, Opcode, Prototype, RootPrototype, UpvalueDescriptor,
};

pub fn inst(opcode: Opcode, a: u8, b: u8, c: u8) -> Instruction {
    Instruction::new(opcode, a, b, c).expect("test instruction must be canonical")
}

pub fn inst_bx(opcode: Opcode, a: u8, bx: u16) -> Instruction {
    Instruction::with_bx(opcode, a, bx).expect("test Bx instruction must be canonical")
}

pub fn inst_sbx(opcode: Opcode, a: u8, sbx: i16) -> Instruction {
    Instruction::with_sbx(opcode, a, sbx).expect("test sBx instruction must be canonical")
}

pub fn return_none() -> Instruction {
    inst(Opcode::Return, 0, 1, 0)
}

pub fn prototype(code: Vec<Instruction>, max_registers: u8) -> Prototype {
    Prototype {
        param_count: 0,
        is_vararg: false,
        max_registers,
        upvalues: Vec::new(),
        code,
    }
}

pub fn simple_module(code: Vec<Instruction>, max_registers: u8) -> Module {
    Module::new(
        Vec::new(),
        vec![prototype(code, max_registers)],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    )
}

pub fn simple_module_with_constants(
    code: Vec<Instruction>,
    max_registers: u8,
    constants: Vec<Constant>,
) -> Module {
    Module::new(
        constants,
        vec![prototype(code, max_registers)],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    )
}

pub fn simple_module_with_upvalues(
    code: Vec<Instruction>,
    max_registers: u8,
    upvalues: Vec<UpvalueDescriptor>,
) -> Module {
    let capture_count = upvalues.len() as u16;
    Module::new(
        Vec::new(),
        vec![Prototype {
            param_count: 0,
            is_vararg: false,
            max_registers,
            upvalues,
            code,
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count,
        }],
    )
}

/// Build an invalid raw instruction word from its file-order bytes
/// (`opcode, A, B, C`), for decoder tests that must bypass `Instruction::new`.
pub fn raw_instruction(opcode: u8, a: u8, b: u8, c: u8) -> [u8; 4] {
    [opcode, a, b, c]
}
