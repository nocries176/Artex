mod common;

use artex_bytecode::{
    BytecodeError, Constant, InstructionError, Module, Prototype, RootPrototype, DIALECT_LUA51,
    FORMAT_MAJOR, FORMAT_MINOR, HEADER_LEN, KIND_CONSTANTS, KIND_ENTRY, KIND_PROTOTYPES, MAGIC,
};
use common::{inst, inst_bx, raw_instruction, return_none};

type RawSection = (u8, u8, Vec<u8>);

fn base_module() -> Module {
    Module::new(
        vec![Constant::Nil, Constant::String(b"g".to_vec())],
        vec![Prototype {
            param_count: 0,
            is_vararg: true,
            max_registers: 2,
            upvalues: Vec::new(),
            code: vec![
                inst_bx(artex_bytecode::Opcode::LoadK, 0, 0),
                inst(artex_bytecode::Opcode::Return, 0, 2, 0),
            ],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    )
}

fn base_blob() -> Vec<u8> {
    base_module().encode().unwrap()
}

fn split_sections(blob: &[u8]) -> Vec<RawSection> {
    let count = u16::from_le_bytes([blob[8], blob[9]]) as usize;
    let mut offset = HEADER_LEN;
    let mut sections = Vec::with_capacity(count);
    for _ in 0..count {
        let kind = blob[offset];
        let flags = blob[offset + 1];
        let len = u32::from_le_bytes(blob[offset + 2..offset + 6].try_into().unwrap()) as usize;
        let data = blob[offset + 6..offset + 6 + len].to_vec();
        sections.push((kind, flags, data));
        offset += 6 + len;
    }
    sections
}

fn make_blob(sections: &[RawSection]) -> Vec<u8> {
    let mut payload = Vec::new();
    for (kind, flags, data) in sections {
        payload.push(*kind);
        payload.push(*flags);
        payload.extend_from_slice(&(data.len() as u32).to_le_bytes());
        payload.extend_from_slice(data);
    }
    let mut blob = Vec::with_capacity(HEADER_LEN + payload.len());
    blob.extend_from_slice(&MAGIC);
    blob.push(FORMAT_MAJOR);
    blob.push(FORMAT_MINOR);
    blob.push(DIALECT_LUA51);
    blob.push(0);
    blob.extend_from_slice(&(sections.len() as u16).to_le_bytes());
    blob.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    blob.extend_from_slice(&0u16.to_le_bytes());
    blob.extend_from_slice(&payload);
    blob
}

fn raw_payload_blob(section_count: u16, payload: &[u8]) -> Vec<u8> {
    let mut blob = Vec::with_capacity(HEADER_LEN + payload.len());
    blob.extend_from_slice(&MAGIC);
    blob.push(FORMAT_MAJOR);
    blob.push(FORMAT_MINOR);
    blob.push(DIALECT_LUA51);
    blob.push(0);
    blob.extend_from_slice(&section_count.to_le_bytes());
    blob.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    blob.extend_from_slice(&0u16.to_le_bytes());
    blob.extend_from_slice(payload);
    blob
}

fn with_payload(kind: u8, payload: Vec<u8>) -> Vec<u8> {
    let mut sections = split_sections(&base_blob());
    let slot = sections
        .iter_mut()
        .find(|(section_kind, _, _)| *section_kind == kind)
        .expect("base module has required section");
    slot.2 = payload;
    make_blob(&sections)
}

fn raw_proto(
    param_count: u8,
    is_vararg: u8,
    max_registers: u8,
    upvalue_count: u16,
    descriptors: &[(u8, u16)],
    code_len: u32,
    words: &[[u8; 4]],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(param_count);
    out.push(is_vararg);
    out.push(max_registers);
    out.extend_from_slice(&upvalue_count.to_le_bytes());
    for (source, index) in descriptors {
        out.push(*source);
        out.extend_from_slice(&index.to_le_bytes());
    }
    out.extend_from_slice(&code_len.to_le_bytes());
    for word in words {
        out.extend_from_slice(word);
    }
    out
}

fn prototypes_payload(records: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for record in records {
        out.extend_from_slice(record);
    }
    out
}

fn valid_proto_record() -> Vec<u8> {
    raw_proto(0, 0, 1, 0, &[], 1, &[return_none().encode()])
}

fn entry_payload(roots: &[(u32, u16)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(roots.len() as u32).to_le_bytes());
    for (proto_index, capture_count) in roots {
        out.extend_from_slice(&proto_index.to_le_bytes());
        out.extend_from_slice(&capture_count.to_le_bytes());
    }
    out
}

#[test]
fn header_validation_rejects_every_non_v1_field() {
    let base = base_blob();

    assert_eq!(
        Module::decode(&base[..HEADER_LEN - 1]),
        Err(BytecodeError::TruncatedHeader)
    );

    let mut blob = base.clone();
    blob[0..4].copy_from_slice(b"BAD!");
    assert_eq!(Module::decode(&blob), Err(BytecodeError::InvalidMagic));

    for (offset, value, expected) in [
        (4usize, 2u8, BytecodeError::UnsupportedFormatMajor(2)),
        (5, 1, BytecodeError::UnsupportedFormatMinor(1)),
        (6, 2, BytecodeError::UnsupportedDialect(2)),
        (7, 0x01, BytecodeError::InvalidHeaderFlags(0x01)),
        (7, 0x80, BytecodeError::InvalidHeaderFlags(0x80)),
    ] {
        let mut blob = base.clone();
        blob[offset] = value;
        assert_eq!(Module::decode(&blob), Err(expected));
    }

    let mut blob = base.clone();
    blob[8..10].copy_from_slice(&0u16.to_le_bytes());
    assert_eq!(Module::decode(&blob), Err(BytecodeError::NoSections));

    let mut blob = base.clone();
    blob[14..16].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        Module::decode(&blob),
        Err(BytecodeError::ReservedHeaderNonZero(1))
    );

    let actual_payload = (base.len() - HEADER_LEN) as u32;
    let mut blob = base.clone();
    blob[10..14].copy_from_slice(&(actual_payload + 1).to_le_bytes());
    assert_eq!(
        Module::decode(&blob),
        Err(BytecodeError::PayloadLengthMismatch {
            declared: actual_payload + 1,
            actual: u64::from(actual_payload),
        })
    );

    let mut blob = base.clone();
    blob.push(0xAA);
    assert_eq!(
        Module::decode(&blob),
        Err(BytecodeError::PayloadLengthMismatch {
            declared: actual_payload,
            actual: u64::from(actual_payload + 1),
        })
    );

    let mut blob = base.clone();
    blob.push(0xAA);
    blob[10..14].copy_from_slice(&(actual_payload + 1).to_le_bytes());
    assert_eq!(
        Module::decode(&blob),
        Err(BytecodeError::TrailingPayloadBytes { remaining: 1 })
    );

    let mut blob = base;
    blob[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
    assert_eq!(
        Module::decode(&blob),
        Err(BytecodeError::SectionCountExceedsPayload {
            section_count: u16::MAX,
            payload_len: actual_payload,
        })
    );
}

#[test]
fn section_table_rules_reject_flags_duplicates_missing_and_debug() {
    let base = base_blob();
    let base_sections = split_sections(&base);

    let mut blob = base.clone();
    blob[HEADER_LEN + 1] = 0x02;
    assert_eq!(
        Module::decode(&blob),
        Err(BytecodeError::InvalidSectionFlags { kind: 1, flags: 2 })
    );

    for kind in [KIND_CONSTANTS, KIND_PROTOTYPES, KIND_ENTRY] {
        let mut sections = base_sections.clone();
        let slot = sections
            .iter_mut()
            .find(|(section_kind, _, _)| *section_kind == kind)
            .unwrap();
        slot.1 = 1;
        assert_eq!(
            Module::decode(&make_blob(&sections)),
            Err(BytecodeError::OptionalRequiredSection { kind })
        );
    }

    for flags in [0u8, 1] {
        let mut sections = base_sections.clone();
        sections[0].0 = 4;
        sections[0].1 = flags;
        assert_eq!(
            Module::decode(&make_blob(&sections)),
            Err(BytecodeError::ForbiddenDebugSection),
            "kind 4 with flags {flags}"
        );
    }

    for flags in [0u8, 1] {
        let mut sections = base_sections.clone();
        sections[0].0 = 0;
        sections[0].1 = flags;
        assert_eq!(
            Module::decode(&make_blob(&sections)),
            Err(BytecodeError::InvalidSectionKind(0)),
            "kind 0 with flags {flags}"
        );
    }

    let mut sections = base_sections.clone();
    sections.push((7, 0, Vec::new()));
    assert_eq!(
        Module::decode(&make_blob(&sections)),
        Err(BytecodeError::UnknownRequiredSection(7))
    );

    let mut sections = base_sections.clone();
    sections.insert(1, sections[0].clone());
    assert_eq!(
        Module::decode(&make_blob(&sections)),
        Err(BytecodeError::DuplicateSection(KIND_CONSTANTS))
    );

    for missing in [KIND_CONSTANTS, KIND_PROTOTYPES, KIND_ENTRY] {
        let sections: Vec<RawSection> = base_sections
            .iter()
            .filter(|(kind, _, _)| *kind != missing)
            .cloned()
            .collect();
        assert_eq!(
            Module::decode(&make_blob(&sections)),
            Err(BytecodeError::MissingSection(missing))
        );
    }

    let truncated_header_payload = [1, 0, 5, 0, 0, 0, 1, 2, 3, 4, 5, 9];
    assert_eq!(
        Module::decode(&raw_payload_blob(2, &truncated_header_payload)),
        Err(BytecodeError::TruncatedSectionHeader { offset: 11 })
    );

    let out_of_bounds = [7, 1, 5, 0, 0, 0];
    assert_eq!(
        Module::decode(&raw_payload_blob(1, &out_of_bounds)),
        Err(BytecodeError::SectionLengthOutOfBounds {
            kind: 7,
            offset: 0,
            length: 5,
        })
    );
}

#[test]
fn section_count_and_header_bounds_use_six_byte_section_headers() {
    // The layout-defined section header is kind u8 + flags u8 + length u32
    // = 6 bytes. Two sections therefore require at least 12 payload bytes.
    let eleven_payload_bytes = [0u8; 11];
    assert_eq!(
        Module::decode(&raw_payload_blob(2, &eleven_payload_bytes)),
        Err(BytecodeError::SectionCountExceedsPayload {
            section_count: 2,
            payload_len: 11,
        })
    );

    // Exactly 12 bytes admit two 6-byte headers: a zero-length CONSTANTS
    // section followed by a zero-length optional unknown section. Scanning
    // succeeds and the failure comes from parsing the CONSTANTS payload.
    let two_complete_headers = [1, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0, 0];
    assert!(matches!(
        Module::decode(&raw_payload_blob(2, &two_complete_headers)),
        Err(BytecodeError::UnexpectedEnd {
            section: "CONSTANTS",
            ..
        })
    ));

    // Two headers fit the count bound (12 bytes), but the first declares a
    // 1-byte payload and leaves only 5 bytes for the second 6-byte header.
    let short_second_header = [1, 0, 1, 0, 0, 0, 0xAA, 5, 1, 0, 0, 0];
    assert_eq!(
        Module::decode(&raw_payload_blob(2, &short_second_header)),
        Err(BytecodeError::TruncatedSectionHeader { offset: 7 })
    );
}

#[test]
fn constants_section_rejects_bad_counts_tags_lengths_and_trailing_bytes() {
    assert_eq!(
        Module::decode(&with_payload(KIND_CONSTANTS, vec![0x01, 0x00, 0x01, 0x00],)),
        Err(BytecodeError::InvalidConstantCount(65_537))
    );
    assert_eq!(
        Module::decode(&with_payload(KIND_CONSTANTS, vec![1, 0, 0, 0, 5],)),
        Err(BytecodeError::InvalidConstantTag(5))
    );
    let mut truncated_number = vec![1, 0, 0, 0, 3];
    truncated_number.extend_from_slice(&[0; 7]);
    assert!(matches!(
        Module::decode(&with_payload(KIND_CONSTANTS, truncated_number)),
        Err(BytecodeError::UnexpectedEnd {
            section: "CONSTANTS",
            ..
        })
    ));
    let oversized_string = vec![1, 0, 0, 0, 4, 100, 0, 0, 0, b'x', b'y'];
    assert!(matches!(
        Module::decode(&with_payload(KIND_CONSTANTS, oversized_string)),
        Err(BytecodeError::UnexpectedEnd {
            section: "CONSTANTS",
            ..
        })
    ));
    let mut count_without_entries = vec![100, 0, 0, 0];
    count_without_entries.truncate(4);
    assert!(matches!(
        Module::decode(&with_payload(KIND_CONSTANTS, count_without_entries)),
        Err(BytecodeError::UnexpectedEnd {
            section: "CONSTANTS",
            ..
        })
    ));

    let mut trailing = split_sections(&base_blob())[0].2.clone();
    trailing.push(0);
    assert_eq!(
        Module::decode(&with_payload(KIND_CONSTANTS, trailing)),
        Err(BytecodeError::TrailingSectionBytes {
            section: "CONSTANTS",
            remaining: 1,
        })
    );
}

#[test]
fn prototypes_section_rejects_bad_counts_headers_and_trailing_bytes() {
    for (count, expected) in [
        (0u32, BytecodeError::InvalidPrototypeCount(0)),
        (65_537, BytecodeError::InvalidPrototypeCount(65_537)),
    ] {
        let payload = count.to_le_bytes().to_vec();
        assert_eq!(
            Module::decode(&with_payload(KIND_PROTOTYPES, payload)),
            Err(expected)
        );
    }

    let cases: Vec<(Vec<u8>, BytecodeError)> = vec![
        (
            raw_proto(0, 2, 1, 0, &[], 1, &[return_none().encode()]),
            BytecodeError::InvalidVarargFlag(2),
        ),
        (
            raw_proto(0, 0, 0, 0, &[], 1, &[return_none().encode()]),
            BytecodeError::InvalidMaxRegisters(0),
        ),
        (
            raw_proto(3, 0, 2, 0, &[], 1, &[return_none().encode()]),
            BytecodeError::ParamCountExceedsRegisters {
                param_count: 3,
                max_registers: 2,
            },
        ),
        (
            raw_proto(0, 0, 1, 201, &[], 1, &[return_none().encode()]),
            BytecodeError::InvalidUpvalueCount(201),
        ),
        (
            // Padding keeps the record at the minimum 13-byte prototype size
            // so the explicit invalid code_len is reached.
            raw_proto(0, 0, 1, 0, &[], 0, &[[0; 4]]),
            BytecodeError::InvalidCodeLength(0),
        ),
        (
            raw_proto(0, 0, 1, 0, &[], 65_536, &[[0; 4]]),
            BytecodeError::InvalidCodeLength(65_536),
        ),
    ];
    for (record, expected) in cases {
        let payload = prototypes_payload(&[record]);
        assert_eq!(
            Module::decode(&with_payload(KIND_PROTOTYPES, payload)),
            Err(expected)
        );
    }

    let truncated_code = raw_proto(
        0,
        0,
        1,
        0,
        &[],
        3,
        &[return_none().encode(), return_none().encode()],
    );
    assert!(matches!(
        Module::decode(&with_payload(
            KIND_PROTOTYPES,
            prototypes_payload(&[truncated_code]),
        )),
        Err(BytecodeError::UnexpectedEnd {
            section: "PROTOTYPES",
            ..
        })
    ));

    let bad_source = raw_proto(0, 0, 1, 1, &[(2, 0)], 1, &[return_none().encode()]);
    assert_eq!(
        Module::decode(&with_payload(
            KIND_PROTOTYPES,
            prototypes_payload(&[bad_source]),
        )),
        Err(BytecodeError::InvalidUpvalueSource(2))
    );

    let bad_register_descriptor = raw_proto(0, 0, 1, 1, &[(0, 256)], 1, &[return_none().encode()]);
    assert_eq!(
        Module::decode(&with_payload(
            KIND_PROTOTYPES,
            prototypes_payload(&[bad_register_descriptor]),
        )),
        Err(BytecodeError::PrototypeUpvalueIndexOutOfRange {
            prototype: 0,
            descriptor: 0,
            source: 0,
            index: 256,
            limit: 256,
        })
    );

    let bad_upvalue_descriptor = raw_proto(0, 0, 1, 1, &[(1, 200)], 1, &[return_none().encode()]);
    assert_eq!(
        Module::decode(&with_payload(
            KIND_PROTOTYPES,
            prototypes_payload(&[bad_upvalue_descriptor]),
        )),
        Err(BytecodeError::PrototypeUpvalueIndexOutOfRange {
            prototype: 0,
            descriptor: 0,
            source: 1,
            index: 200,
            limit: 200,
        })
    );

    let invalid_opcode = raw_proto(0, 0, 1, 0, &[], 1, &[raw_instruction(0x27, 0, 0, 0)]);
    assert_eq!(
        Module::decode(&with_payload(
            KIND_PROTOTYPES,
            prototypes_payload(&[invalid_opcode]),
        )),
        Err(BytecodeError::InvalidInstruction {
            prototype: 0,
            pc: 0,
            error: InstructionError::InvalidOpcode(0x27),
        })
    );

    let overlapping_setlist = raw_proto(0, 0, 4, 0, &[], 1, &[raw_instruction(0x26, 1, 1, 2)]);
    assert_eq!(
        Module::decode(&with_payload(
            KIND_PROTOTYPES,
            prototypes_payload(&[overlapping_setlist]),
        )),
        Err(BytecodeError::InvalidInstruction {
            prototype: 0,
            pc: 0,
            error: InstructionError::SetListOperands { a: 1, b: 1, c: 2 },
        })
    );

    let mut trailing = split_sections(&base_blob())[1].2.clone();
    trailing.push(0);
    assert_eq!(
        Module::decode(&with_payload(KIND_PROTOTYPES, trailing)),
        Err(BytecodeError::TrailingSectionBytes {
            section: "PROTOTYPES",
            remaining: 1,
        })
    );
}

#[test]
fn entry_section_rejects_bad_roots_captures_and_trailing_bytes() {
    assert_eq!(
        Module::decode(&with_payload(KIND_ENTRY, vec![2, 0, 0, 0])),
        Err(BytecodeError::InvalidRootCount {
            root_count: 2,
            prototype_count: 1,
        })
    );
    assert_eq!(
        Module::decode(&with_payload(KIND_ENTRY, entry_payload(&[(1, 0)]),)),
        Err(BytecodeError::RootPrototypeOutOfRange {
            root: 0,
            proto_index: 1,
            prototype_count: 1,
        })
    );
    assert_eq!(
        Module::decode(&with_payload(KIND_ENTRY, entry_payload(&[(0, 1)]),)),
        Err(BytecodeError::CaptureCountMismatch {
            root: 0,
            proto_index: 0,
            capture_count: 1,
            upvalue_count: 0,
        })
    );

    let duplicate_prototypes = prototypes_payload(&[valid_proto_record(), valid_proto_record()]);
    let mut sections = split_sections(&base_blob());
    sections
        .iter_mut()
        .find(|(kind, _, _)| *kind == KIND_PROTOTYPES)
        .unwrap()
        .2 = duplicate_prototypes;
    sections
        .iter_mut()
        .find(|(kind, _, _)| *kind == KIND_ENTRY)
        .unwrap()
        .2 = entry_payload(&[(0, 0), (0, 0)]);
    assert_eq!(
        Module::decode(&make_blob(&sections)),
        Err(BytecodeError::DuplicateRootPrototype { proto_index: 0 })
    );

    let truncated = [1, 0, 0, 0, 0, 0];
    assert!(matches!(
        Module::decode(&with_payload(KIND_ENTRY, truncated.to_vec())),
        Err(BytecodeError::UnexpectedEnd {
            section: "ENTRY",
            ..
        })
    ));

    let mut trailing = split_sections(&base_blob())[2].2.clone();
    trailing.push(0);
    assert_eq!(
        Module::decode(&with_payload(KIND_ENTRY, trailing)),
        Err(BytecodeError::TrailingSectionBytes {
            section: "ENTRY",
            remaining: 1,
        })
    );
}
