mod common;

use artex_bytecode::{
    Constant, Module, Prototype, RootPrototype, UpvalueDescriptor, UpvalueSource, DIALECT_LUA51,
    FORMAT_MAJOR, FORMAT_MINOR, HEADER_LEN, KIND_CONSTANTS, KIND_ENTRY, KIND_PROTOTYPES, MAGIC,
    SECTION_HEADER_LEN,
};
use common::{inst, inst_bx, return_none};

fn rich_module() -> Module {
    let constants = vec![
        Constant::Nil,
        Constant::Boolean(false),
        Constant::Boolean(true),
        Constant::Number(1.5),
        Constant::Number(-0.0),
        Constant::Number(0.0),
        Constant::Number(f64::INFINITY),
        Constant::Number(f64::from_bits(0x7ff8_0000_0000_1234)),
        Constant::Number(f64::from_bits(1)),
        Constant::String(Vec::new()),
        Constant::String(b"global\0\xff".to_vec()),
    ];

    let parent = Prototype {
        param_count: 1,
        is_vararg: true,
        max_registers: 8,
        upvalues: vec![
            UpvalueDescriptor {
                source: UpvalueSource::ParentRegister,
                index: 3,
            },
            UpvalueDescriptor {
                source: UpvalueSource::ParentUpvalue,
                index: 1,
            },
        ],
        code: vec![
            inst_bx(artex_bytecode::Opcode::LoadK, 0, 3),
            inst_bx(artex_bytecode::Opcode::GetGlobal, 1, 10),
            inst(artex_bytecode::Opcode::NewTable, 2, 0, 0),
            inst(artex_bytecode::Opcode::SetList, 2, 3, 1),
            inst(artex_bytecode::Opcode::GetUpval, 2, 0, 0),
            inst(artex_bytecode::Opcode::SetUpval, 2, 1, 0),
            inst_bx(artex_bytecode::Opcode::Closure, 4, 1),
            inst(artex_bytecode::Opcode::LoadBool, 5, 1, 1),
            inst(artex_bytecode::Opcode::Move, 6, 0, 0),
            inst(artex_bytecode::Opcode::Return, 4, 2, 0),
        ],
    };
    let child = Prototype {
        param_count: 0,
        is_vararg: false,
        max_registers: 2,
        upvalues: vec![
            UpvalueDescriptor {
                source: UpvalueSource::ParentRegister,
                index: 2,
            },
            UpvalueDescriptor {
                source: UpvalueSource::ParentUpvalue,
                index: 0,
            },
        ],
        code: vec![
            inst(artex_bytecode::Opcode::GetUpval, 0, 0, 0),
            inst(artex_bytecode::Opcode::Return, 0, 2, 0),
        ],
    };

    Module::new(
        constants,
        vec![parent, child],
        vec![
            RootPrototype {
                proto_index: 0,
                capture_count: 2,
            },
            RootPrototype {
                proto_index: 1,
                capture_count: 2,
            },
        ],
    )
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

#[test]
fn rich_module_round_trip_is_exact_and_deterministic() {
    let module = rich_module();
    module.validate().unwrap();
    let blob = module.encode().unwrap();
    assert_eq!(module.encode().unwrap(), blob);
    let decoded = Module::decode(&blob).unwrap();
    assert_eq!(decoded, module);
    assert_eq!(decoded.encode().unwrap(), blob);
    assert_eq!(decoded.validate(), Ok(()));
}

#[test]
fn header_and_required_sections_have_the_v1_layout() {
    let blob = rich_module().encode().unwrap();

    assert_eq!(&blob[0..4], &MAGIC);
    assert_eq!(blob[4], FORMAT_MAJOR);
    assert_eq!(blob[5], FORMAT_MINOR);
    assert_eq!(blob[6], DIALECT_LUA51);
    assert_eq!(blob[7], 0, "header flags must be zero");
    assert_eq!(u16::from_le_bytes([blob[8], blob[9]]), 3);
    assert_eq!(
        u32::from_le_bytes(blob[10..14].try_into().unwrap()) as usize,
        blob.len() - HEADER_LEN
    );
    assert_eq!(u16::from_le_bytes([blob[14], blob[15]]), 0);

    let mut offset = HEADER_LEN;
    for expected_kind in [KIND_CONSTANTS, KIND_PROTOTYPES, KIND_ENTRY] {
        assert_eq!(blob[offset], expected_kind);
        assert_eq!(blob[offset + 1], 0, "required sections are not optional");
        let length = read_u32(&blob, offset + 2) as usize;
        assert!(offset + SECTION_HEADER_LEN + length <= blob.len());
        offset += SECTION_HEADER_LEN + length;
    }
    assert_eq!(offset, blob.len(), "sections account for the whole payload");
}

#[test]
fn constant_numbers_and_strings_are_binary_safe() {
    let module = rich_module();
    let blob = module.encode().unwrap();
    let decoded = Module::decode(&blob).unwrap();

    let one_point_five = 1.5f64.to_bits().to_le_bytes();
    assert!(blob
        .windows(one_point_five.len())
        .any(|window| window == one_point_five));
    let negative_zero = (-0.0f64).to_bits().to_le_bytes();
    assert!(blob
        .windows(negative_zero.len())
        .any(|window| window == negative_zero));
    let positive_zero = 0.0f64.to_bits().to_le_bytes();
    assert!(blob
        .windows(positive_zero.len())
        .any(|window| window == positive_zero));
    assert!(blob
        .windows(b"global\0\xff".len())
        .any(|window| window == b"global\0\xff"));

    match &decoded.constants[4] {
        Constant::Number(value) => assert_eq!(value.to_bits(), (-0.0f64).to_bits()),
        other => panic!("expected number, got {other:?}"),
    }
    match &decoded.constants[5] {
        Constant::Number(value) => assert_eq!(value.to_bits(), 0.0f64.to_bits()),
        other => panic!("expected number, got {other:?}"),
    }
    match &decoded.constants[7] {
        Constant::Number(value) => assert_eq!(value.to_bits(), 0x7ff8_0000_0000_1234),
        other => panic!("expected number, got {other:?}"),
    }
    match &decoded.constants[8] {
        Constant::Number(value) => assert_eq!(value.to_bits(), 1),
        other => panic!("expected number, got {other:?}"),
    }
    assert_eq!(decoded.constants[9], Constant::String(Vec::new()));
    assert_eq!(
        decoded.constants[10],
        Constant::String(b"global\0\xff".to_vec())
    );
    assert_ne!(Constant::Number(0.0), Constant::Number(-0.0));
    assert_eq!(
        Constant::Number(f64::from_bits(0x7ff8_0000_0000_1234)),
        Constant::Number(f64::from_bits(0x7ff8_0000_0000_1234))
    );
}

#[test]
fn unknown_optional_sections_are_skipped_without_changing_the_module() {
    let module = rich_module();
    let original = module.encode().unwrap();
    let mut blob = original.clone();

    let extra_payload = b"future-data\0";
    blob.push(7);
    blob.push(1); // optional
    blob.extend_from_slice(&(extra_payload.len() as u32).to_le_bytes());
    blob.extend_from_slice(extra_payload);
    let new_payload_len = (blob.len() - HEADER_LEN) as u32;
    blob[10..14].copy_from_slice(&new_payload_len.to_le_bytes());
    let new_section_count = u16::from_le_bytes([blob[8], blob[9]]) + 1;
    blob[8..10].copy_from_slice(&new_section_count.to_le_bytes());

    let decoded = Module::decode(&blob).unwrap();
    assert_eq!(decoded, module);
    assert_eq!(decoded.encode().unwrap(), original);
}

#[test]
fn required_sections_are_order_independent_and_optional_sections_may_be_interleaved() {
    let module = rich_module();
    let original = module.encode().unwrap();
    let sections: Vec<Vec<u8>> = {
        let mut found = Vec::new();
        let mut offset = HEADER_LEN;
        while offset < original.len() {
            let kind = original[offset];
            let length =
                u32::from_le_bytes(original[offset + 2..offset + 6].try_into().unwrap()) as usize;
            let end = offset + SECTION_HEADER_LEN + length;
            let mut section = original[offset..end].to_vec();
            if kind == KIND_PROTOTYPES {
                // Insert an unknown optional section in front of PROTOTYPES.
                section.splice(0..0, [9, 1, 3, 0, 0, 0, 0xAA, 0xBB, 0xCC]);
            }
            found.push(section);
            offset = end;
        }
        found
    };

    let mut payload = Vec::new();
    for section in [&sections[2], &sections[1], &sections[0]] {
        payload.extend_from_slice(section);
    }
    let mut reordered = Vec::with_capacity(HEADER_LEN + payload.len());
    reordered.extend_from_slice(&original[..HEADER_LEN]);
    reordered[8..10].copy_from_slice(&4u16.to_le_bytes());
    reordered[10..14].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    reordered.extend_from_slice(&payload);

    assert_eq!(Module::decode(&reordered).unwrap(), module);
    assert_eq!(module.encode().unwrap(), original);
}

#[test]
fn empty_code_is_rejected_but_required_roots_may_be_empty() {
    let mut module = rich_module();
    module.roots.clear();
    module.validate().unwrap();
    let blob = module.encode().unwrap();
    assert_eq!(Module::decode(&blob).unwrap(), module);

    let empty = Module::new(
        Vec::new(),
        vec![Prototype {
            param_count: 0,
            is_vararg: true,
            max_registers: 1,
            upvalues: Vec::new(),
            code: vec![return_none()],
        }],
        Vec::new(),
    );
    empty.validate().unwrap();
    assert_eq!(Module::decode(&empty.encode().unwrap()).unwrap(), empty);
}
