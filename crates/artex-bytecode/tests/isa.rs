mod common;

use artex_bytecode::{
    disassemble, format_instruction, Instruction, InstructionError, Layout, Opcode, MAX_OPCODE,
};
use common::{inst, inst_bx, inst_sbx, raw_instruction, simple_module};

fn valid_instruction(opcode: Opcode) -> Instruction {
    match opcode {
        Opcode::Move
        | Opcode::Unm
        | Opcode::Not
        | Opcode::Len
        | Opcode::GetCell
        | Opcode::SetCell => inst(opcode, 1, 2, 0),
        Opcode::LoadNil | Opcode::TailCall | Opcode::Return | Opcode::Vararg => {
            inst(opcode, 1, 2, 0)
        }
        Opcode::LoadK | Opcode::GetGlobal | Opcode::SetGlobal | Opcode::Closure => {
            inst_bx(opcode, 1, 0x1234)
        }
        Opcode::LoadBool => inst(opcode, 1, 1, 0),
        Opcode::NewTable | Opcode::NewCell => inst(opcode, 1, 0, 0),
        Opcode::GetTable
        | Opcode::SetTable
        | Opcode::Add
        | Opcode::Sub
        | Opcode::Mul
        | Opcode::Div
        | Opcode::Mod
        | Opcode::Pow
        | Opcode::Concat
        | Opcode::Eq
        | Opcode::Ne
        | Opcode::Lt
        | Opcode::Le
        | Opcode::Call => inst(opcode, 1, 2, 3),
        Opcode::Jmp => inst_sbx(opcode, 0, -32768),
        Opcode::JmpIf | Opcode::JmpIfNot | Opcode::ForPrep | Opcode::ForLoop => {
            inst_sbx(opcode, 1, 32767)
        }
        Opcode::GetUpval | Opcode::SetUpval => inst(opcode, 1, 0, 0),
        Opcode::SetList => inst(opcode, 1, 3, 2),
    }
}

#[test]
fn worked_encoding_examples_match_the_specification() {
    let add = inst(Opcode::Add, 5, 2, 7);
    assert_eq!(add.to_word(), 0x0702_0509);
    assert_eq!(add.encode(), [0x09, 0x05, 0x02, 0x07]);
    assert_eq!(Instruction::decode(add.encode()), Ok(add));

    let loadk = Instruction::with_bx(Opcode::LoadK, 3, 258).unwrap();
    assert_eq!(loadk.to_word(), 0x0102_0301);
    assert_eq!(loadk.encode(), [0x01, 0x03, 0x02, 0x01]);
    assert_eq!(loadk.bx(), 258);
    assert_eq!(Instruction::decode(loadk.encode()), Ok(loadk));

    let jmp = Instruction::with_sbx(Opcode::Jmp, 0, -2).unwrap();
    assert_eq!(jmp.to_word(), 0xFFFE_0017);
    assert_eq!(jmp.encode(), [0x17, 0x00, 0xFE, 0xFF]);
    assert_eq!(jmp.bx(), 0xFFFE);
    assert_eq!(jmp.sbx(), -2);
    assert_eq!(jmp.target(10), 9);
    assert_eq!(Instruction::decode(jmp.encode()), Ok(jmp));

    let jmpif = Instruction::with_sbx(Opcode::JmpIf, 4, 3).unwrap();
    assert_eq!(jmpif.to_word(), 0x0003_0418);
    assert_eq!(jmpif.encode(), [0x18, 0x04, 0x03, 0x00]);
    assert_eq!(jmpif.target(20), 24);
    assert_eq!(Instruction::decode(jmpif.encode()), Ok(jmpif));

    let setlist = inst(Opcode::SetList, 1, 3, 2);
    assert_eq!(setlist.to_word(), 0x0203_0126);
    assert_eq!(setlist.encode(), [0x26, 0x01, 0x03, 0x02]);
    assert_eq!(Instruction::decode(setlist.encode()), Ok(setlist));
}

#[test]
fn every_opcode_has_the_exact_assignment_and_layout() {
    assert_eq!(Opcode::ALL.len(), 39);
    assert_eq!(MAX_OPCODE, 0x26);
    for (index, opcode) in Opcode::ALL.into_iter().enumerate() {
        assert_eq!(opcode.code() as usize, index);
        assert_eq!(Opcode::from_u8(opcode.code()), Ok(opcode));
        let instruction = valid_instruction(opcode);
        assert_eq!(instruction.opcode(), opcode);
        assert_eq!(
            Instruction::decode(instruction.encode()),
            Ok(instruction),
            "byte round-trip failed for {opcode}"
        );
        assert_eq!(
            Instruction::decode_word(instruction.to_word()),
            Ok(instruction),
            "word round-trip failed for {opcode}"
        );
    }

    assert_eq!(Opcode::Move.layout(), Layout::Ab);
    assert_eq!(Opcode::LoadK.layout(), Layout::Abx);
    assert_eq!(Opcode::GetGlobal.layout(), Layout::Abx);
    assert_eq!(Opcode::Jmp.layout(), Layout::AsBx);
    assert_eq!(Opcode::ForLoop.layout(), Layout::AsBx);
    assert_eq!(Opcode::NewCell.layout(), Layout::A);
    assert_eq!(Opcode::SetList.layout(), Layout::Abc);
    assert_eq!(Layout::Abc.tag(), "ABC");
    assert_eq!(Layout::Abx.tag(), "ABx");
    assert_eq!(Layout::AsBx.tag(), "AsBx");
    assert_eq!(Layout::Ab.tag(), "AB");
    assert_eq!(Layout::A.tag(), "A");
}

#[test]
fn every_opcode_byte_outside_the_v1_range_is_rejected() {
    for raw in 0x27u8..=0xFF {
        for a in [0u8, 1, 0xFF] {
            let word = u32::from_le_bytes([raw, a, 0, 0]);
            assert_eq!(
                Instruction::decode([raw, a, 0, 0]),
                Err(InstructionError::InvalidOpcode(raw))
            );
            assert_eq!(
                Instruction::decode_word(word),
                Err(InstructionError::InvalidOpcode(raw))
            );
        }
    }
}

#[test]
fn unused_fields_must_be_zero_for_ab_and_a_layouts() {
    const AB_OPCODES: [Opcode; 12] = [
        Opcode::Move,
        Opcode::LoadNil,
        Opcode::Unm,
        Opcode::Not,
        Opcode::Len,
        Opcode::TailCall,
        Opcode::Return,
        Opcode::Vararg,
        Opcode::GetUpval,
        Opcode::SetUpval,
        Opcode::GetCell,
        Opcode::SetCell,
    ];
    for opcode in AB_OPCODES {
        assert_eq!(opcode.layout(), Layout::Ab);
        assert_eq!(
            Instruction::new(opcode, 0, 2, 1),
            Err(InstructionError::NonCanonicalField {
                opcode,
                field: "C",
                value: 1,
            })
        );
        assert_eq!(
            Instruction::decode(raw_instruction(opcode.code(), 0, 2, 1)),
            Err(InstructionError::NonCanonicalField {
                opcode,
                field: "C",
                value: 1,
            })
        );
    }
    for opcode in [Opcode::NewTable, Opcode::NewCell] {
        assert_eq!(opcode.layout(), Layout::A);
        assert_eq!(
            Instruction::new(opcode, 1, 1, 0),
            Err(InstructionError::NonCanonicalField {
                opcode,
                field: "B",
                value: 1,
            })
        );
        assert_eq!(
            Instruction::new(opcode, 1, 0, 1),
            Err(InstructionError::NonCanonicalField {
                opcode,
                field: "C",
                value: 1,
            })
        );
    }
    assert_eq!(
        Instruction::new(Opcode::Jmp, 1, 0, 0),
        Err(InstructionError::NonCanonicalField {
            opcode: Opcode::Jmp,
            field: "A",
            value: 1,
        })
    );
}

#[test]
fn fixed_operand_requirements_are_enforced() {
    assert_eq!(
        Instruction::new(Opcode::LoadNil, 0, 0, 0),
        Err(InstructionError::InvalidOperand {
            opcode: Opcode::LoadNil,
            operand: "B",
            value: 0,
            requirement: "B >= 1",
        })
    );
    assert_eq!(
        Instruction::new(Opcode::Return, 1, 1, 0),
        Err(InstructionError::InvalidOperand {
            opcode: Opcode::Return,
            operand: "A",
            value: 1,
            requirement: "A = 0 when B = 1",
        })
    );
    for (b, c) in [(2, 0), (0, 2), (2, 2), (255, 255)] {
        assert_eq!(
            Instruction::new(Opcode::LoadBool, 0, b, c),
            Err(InstructionError::InvalidBoolean {
                opcode: Opcode::LoadBool,
                operand: if b > 1 { "B" } else { "C" },
                value: if b > 1 { b } else { c },
            })
        );
    }
    assert_eq!(Instruction::new(Opcode::LoadBool, 0, 1, 1).unwrap().b(), 1);
}

#[test]
fn setlist_rejects_every_non_canonical_overlap() {
    for (a, b, c) in [
        (0, 0, 0),
        (1, 1, 0),
        (2, 1, 0),
        (0, 1, 0),
        (0, 1, 1),
        (0, 2, 2),
        (1, 2, 1),
        (1, 3, 1),
        (2, 3, 2),
        (1, 2, 2),
        (3, 2, 1),
        (255, 255, 254),
    ] {
        assert_eq!(
            Instruction::new(Opcode::SetList, a, b, c),
            Err(InstructionError::SetListOperands { a, b, c })
        );
        assert_eq!(
            Instruction::decode(raw_instruction(0x26, a, b, c)),
            Err(InstructionError::SetListOperands { a, b, c })
        );
    }
    for (a, b, c) in [(0, 2, 1), (0, 255, 254), (1, 3, 2), (253, 255, 254)] {
        let instruction = inst(Opcode::SetList, a, b, c);
        assert_eq!(
            instruction,
            Instruction::decode(instruction.encode()).unwrap()
        );
    }
}

#[test]
fn bx_and_sbx_boundaries_round_trip_and_compose_little_endian() {
    for bx in [0u16, 1, 0x00FF, 0x0100, 0x7FFF, 0x8000, 0xFFFE, 0xFFFF] {
        let instruction = inst_bx(Opcode::LoadK, 0x7F, bx);
        assert_eq!(instruction.bx(), bx);
        assert_eq!(instruction.b(), (bx & 0xFF) as u8);
        assert_eq!(instruction.c(), (bx >> 8) as u8);
        let bytes = instruction.encode();
        assert_eq!(bytes[0], 0x01);
        assert_eq!(bytes[1], 0x7F);
        assert_eq!(bytes[2], (bx & 0xFF) as u8);
        assert_eq!(bytes[3], (bx >> 8) as u8);
        assert_eq!(Instruction::decode(bytes), Ok(instruction));
    }
    for sbx in [-32768i16, -1, 0, 1, 32767] {
        let instruction = inst_sbx(Opcode::JmpIf, 0x22, sbx);
        assert_eq!(instruction.sbx(), sbx);
        assert_eq!(instruction.bx(), sbx as u16);
        assert_eq!(Instruction::decode(instruction.encode()), Ok(instruction));
        assert_eq!(
            Instruction::decode_word(instruction.to_word()),
            Ok(instruction)
        );
    }

    assert!(matches!(
        Instruction::with_bx(Opcode::Move, 0, 1),
        Err(InstructionError::WrongLayout {
            opcode: Opcode::Move,
            expected: Layout::Abx,
            actual: Layout::Ab,
        })
    ));
    assert!(matches!(
        Instruction::with_sbx(Opcode::LoadK, 0, 1),
        Err(InstructionError::WrongLayout {
            opcode: Opcode::LoadK,
            expected: Layout::AsBx,
            actual: Layout::Abx,
        })
    ));
}

#[test]
fn disassembler_is_deterministic_and_shows_canonical_setlist() {
    let module = simple_module(
        vec![
            inst(Opcode::SetList, 1, 3, 2),
            inst(Opcode::Return, 0, 1, 0),
        ],
        4,
    );
    module.validate().unwrap();
    let text = disassemble(&module);
    assert!(text.contains("; artex-bytecode v1.0 (Lua 5.1)"));
    assert!(text.contains("; prototype 0: params=0 vararg=false registers=4 upvalues=0"));
    assert!(text.contains("0000  SETLIST R1, source R3, key R2"));
    assert!(text.contains("0001  RETURN A=0, B=1"));
    assert_eq!(text, disassemble(&module));
    assert_eq!(
        format_instruction(inst(Opcode::Add, 1, 2, 3)),
        "ADD R1, R2, R3"
    );
}
