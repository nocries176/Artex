mod common;

use artex_bytecode::{
    BytecodeError, Constant, Module, Opcode, Prototype, RootPrototype, UpvalueDescriptor,
    UpvalueSource, MAX_CONSTANTS, MAX_PROTOTYPES,
};
use common::{
    inst, inst_bx, inst_sbx, prototype, return_none, simple_module, simple_module_with_constants,
    simple_module_with_upvalues,
};

fn assert_register_error(module: &Module, opcode: Opcode, operand: &'static str) {
    match module.validate() {
        Err(BytecodeError::RegisterOutOfRange {
            prototype: 0,
            pc: 0,
            opcode: found,
            operand: found_operand,
            ..
        }) => {
            assert_eq!(found, opcode);
            assert_eq!(found_operand, operand);
        }
        other => panic!("expected register error for {opcode} {operand}, got {other:?}"),
    }
}

#[test]
fn three_register_abc_opcodes_enforce_register_bounds() {
    const OPCODES: [Opcode; 13] = [
        Opcode::GetTable,
        Opcode::SetTable,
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
    ];
    for opcode in OPCODES {
        let valid = simple_module(vec![inst(opcode, 1, 2, 3), return_none()], 4);
        assert_eq!(valid.validate(), Ok(()), "valid {opcode}");

        for (a, b, c, operand) in [(4, 2, 3, "A"), (1, 4, 3, "B"), (1, 2, 4, "C")] {
            let invalid = simple_module(vec![inst(opcode, a, b, c), return_none()], 4);
            assert_register_error(&invalid, opcode, operand);
        }
    }
}

#[test]
fn two_register_ab_opcodes_enforce_register_bounds() {
    const OPCODES: [Opcode; 6] = [
        Opcode::Move,
        Opcode::Unm,
        Opcode::Not,
        Opcode::Len,
        Opcode::GetCell,
        Opcode::SetCell,
    ];
    for opcode in OPCODES {
        let valid = simple_module(vec![inst(opcode, 1, 2, 0), return_none()], 4);
        assert_eq!(valid.validate(), Ok(()), "valid {opcode}");
        let invalid_a = simple_module(vec![inst(opcode, 4, 2, 0), return_none()], 4);
        assert_register_error(&invalid_a, opcode, "A");
        let invalid_b = simple_module(vec![inst(opcode, 1, 4, 0), return_none()], 4);
        assert_register_error(&invalid_b, opcode, "B");
    }
}

#[test]
fn a_only_and_variable_range_opcodes_enforce_register_bounds() {
    for opcode in [Opcode::NewTable, Opcode::NewCell] {
        let valid = simple_module(vec![inst(opcode, 1, 0, 0), return_none()], 4);
        assert_eq!(valid.validate(), Ok(()), "valid {opcode}");
        let invalid = simple_module(vec![inst(opcode, 4, 0, 0), return_none()], 4);
        assert_register_error(&invalid, opcode, "A");
    }

    let valid = simple_module(vec![inst(Opcode::LoadNil, 1, 3, 0), return_none()], 4);
    assert_eq!(valid.validate(), Ok(()));
    let too_wide = simple_module(vec![inst(Opcode::LoadNil, 1, 4, 0), return_none()], 4);
    assert_register_error(&too_wide, Opcode::LoadNil, "A..A+B-1");
    let start_hi = simple_module(vec![inst(Opcode::LoadNil, 4, 1, 0), return_none()], 4);
    assert_register_error(&start_hi, Opcode::LoadNil, "A");

    let valid_bool = simple_module(vec![inst(Opcode::LoadBool, 1, 1, 0), return_none()], 4);
    assert_eq!(valid_bool.validate(), Ok(()));
    let invalid_bool = simple_module(vec![inst(Opcode::LoadBool, 4, 1, 0), return_none()], 4);
    assert_register_error(&invalid_bool, Opcode::LoadBool, "A");
}

#[test]
fn loadbool_skip_landing_must_stay_inside_the_code() {
    // pc=0 with C=1 needs pc+2 = 2 < code_len.
    let boundary_fail = simple_module(
        vec![inst(Opcode::LoadBool, 1, 0, 1), inst(Opcode::Move, 1, 0, 0)],
        4,
    );
    assert_eq!(
        boundary_fail.validate(),
        Err(BytecodeError::LoadBoolSkipOutOfRange {
            prototype: 0,
            pc: 0,
        })
    );
    let valid = simple_module(
        vec![
            inst(Opcode::LoadBool, 1, 0, 1),
            inst(Opcode::Move, 1, 0, 0),
            return_none(),
        ],
        4,
    );
    assert_eq!(valid.validate(), Ok(()));
}

#[test]
fn loadk_and_global_operands_check_constants_and_string_kind() {
    let valid_load = simple_module_with_constants(
        vec![inst_bx(Opcode::LoadK, 1, 0), return_none()],
        4,
        vec![Constant::Nil],
    );
    assert_eq!(valid_load.validate(), Ok(()));
    let bad_load_index = simple_module_with_constants(
        vec![inst_bx(Opcode::LoadK, 1, 1), return_none()],
        4,
        vec![Constant::Nil],
    );
    assert_eq!(
        bad_load_index.validate(),
        Err(BytecodeError::ConstantIndexOutOfRange {
            prototype: 0,
            pc: 0,
            index: 1,
            constant_count: 1,
        })
    );
    let bad_load_reg = simple_module_with_constants(
        vec![inst_bx(Opcode::LoadK, 4, 0), return_none()],
        4,
        vec![Constant::Nil],
    );
    assert_register_error(&bad_load_reg, Opcode::LoadK, "A");

    for opcode in [Opcode::GetGlobal, Opcode::SetGlobal] {
        let valid = simple_module_with_constants(
            vec![inst_bx(opcode, 0, 0), return_none()],
            2,
            vec![Constant::String(b"g".to_vec())],
        );
        assert_eq!(valid.validate(), Ok(()), "valid {opcode}");
        let non_string = simple_module_with_constants(
            vec![inst_bx(opcode, 0, 0), return_none()],
            2,
            vec![Constant::Number(1.0)],
        );
        assert_eq!(
            non_string.validate(),
            Err(BytecodeError::GlobalConstantNotString {
                prototype: 0,
                pc: 0,
                index: 0,
            })
        );
        let missing =
            simple_module_with_constants(vec![inst_bx(opcode, 0, 0), return_none()], 2, Vec::new());
        assert_eq!(
            missing.validate(),
            Err(BytecodeError::ConstantIndexOutOfRange {
                prototype: 0,
                pc: 0,
                index: 0,
                constant_count: 0,
            })
        );
        let bad_reg = simple_module_with_constants(
            vec![inst_bx(opcode, 2, 0), return_none()],
            2,
            vec![Constant::String(b"g".to_vec())],
        );
        assert_register_error(&bad_reg, opcode, "A");
    }
}

#[test]
fn call_tailcall_return_and_vararg_enforce_static_ranges() {
    for (a, b, c) in [(1, 2, 2), (1, 0, 0), (1, 1, 1), (3, 1, 1)] {
        let valid = simple_module(vec![inst(Opcode::Call, a, b, c), return_none()], 4);
        assert_eq!(valid.validate(), Ok(()), "valid CALL {a},{b},{c}");
    }
    let call_a = simple_module(vec![inst(Opcode::Call, 4, 1, 1), return_none()], 4);
    assert_register_error(&call_a, Opcode::Call, "A");
    let call_b = simple_module(vec![inst(Opcode::Call, 1, 4, 1), return_none()], 4);
    assert_register_error(&call_b, Opcode::Call, "A..A+B-1");
    let call_c = simple_module(vec![inst(Opcode::Call, 1, 1, 5), return_none()], 4);
    assert_register_error(&call_c, Opcode::Call, "A..A+C-2");

    for (a, b) in [(1, 2), (1, 0), (3, 1)] {
        let valid = simple_module(vec![inst(Opcode::TailCall, a, b, 0), return_none()], 4);
        assert_eq!(valid.validate(), Ok(()), "valid TAILCALL {a},{b}");
    }
    let tail_a = simple_module(vec![inst(Opcode::TailCall, 4, 1, 0), return_none()], 4);
    assert_register_error(&tail_a, Opcode::TailCall, "A");
    let tail_b = simple_module(vec![inst(Opcode::TailCall, 1, 4, 0), return_none()], 4);
    assert_register_error(&tail_b, Opcode::TailCall, "A..A+B-1");

    for (a, b) in [(3, 0), (0, 1), (2, 2), (0, 4)] {
        let valid = simple_module(vec![inst(Opcode::Return, a, b, 0)], 4);
        assert_eq!(valid.validate(), Ok(()), "valid RETURN {a},{b}");
    }
    let return_a = simple_module(vec![inst(Opcode::Return, 4, 0, 0)], 4);
    assert_register_error(&return_a, Opcode::Return, "A");
    let return_range = simple_module(vec![inst(Opcode::Return, 1, 5, 0)], 4);
    assert_register_error(&return_range, Opcode::Return, "A..A+B-2");

    for (a, b) in [(1, 0), (3, 1), (1, 4)] {
        let valid = simple_module(vec![inst(Opcode::Vararg, a, b, 0), return_none()], 4);
        assert_eq!(valid.validate(), Ok(()), "valid VARARG {a},{b}");
    }
    let vararg_a = simple_module(vec![inst(Opcode::Vararg, 4, 0, 0), return_none()], 4);
    assert_register_error(&vararg_a, Opcode::Vararg, "A");
    let vararg_range = simple_module(vec![inst(Opcode::Vararg, 1, 5, 0), return_none()], 4);
    assert_register_error(&vararg_range, Opcode::Vararg, "A..A+B-2");
}

#[test]
fn upvalue_instructions_check_parent_register_and_upvalue_index() {
    let upvalues = vec![
        UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 0,
        },
        UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 1,
        },
    ];
    for opcode in [Opcode::GetUpval, Opcode::SetUpval] {
        let valid = simple_module_with_upvalues(
            vec![inst(opcode, 0, 1, 0), return_none()],
            2,
            upvalues.clone(),
        );
        assert_eq!(valid.validate(), Ok(()), "valid {opcode}");
        let bad_index = simple_module_with_upvalues(
            vec![inst(opcode, 0, 2, 0), return_none()],
            2,
            upvalues.clone(),
        );
        assert_eq!(
            bad_index.validate(),
            Err(BytecodeError::UpvalueIndexOutOfRange {
                prototype: 0,
                pc: 0,
                index: 2,
                upvalue_count: 2,
            })
        );
        let bad_reg = simple_module_with_upvalues(
            vec![inst(opcode, 2, 0, 0), return_none()],
            2,
            upvalues.clone(),
        );
        assert_register_error(&bad_reg, opcode, "A");
    }
}

fn closure_module(
    parent_code: Vec<artex_bytecode::Instruction>,
    parent_upvalues: Vec<UpvalueDescriptor>,
    child_upvalues: Vec<UpvalueDescriptor>,
) -> Module {
    let parent_capture_count = parent_upvalues.len() as u16;
    Module::new(
        Vec::new(),
        vec![
            Prototype {
                param_count: 0,
                is_vararg: false,
                max_registers: 2,
                upvalues: parent_upvalues,
                code: parent_code,
            },
            Prototype {
                param_count: 0,
                is_vararg: false,
                max_registers: 1,
                upvalues: child_upvalues,
                code: vec![return_none()],
            },
        ],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: parent_capture_count,
        }],
    )
}

#[test]
fn closure_checks_child_prototype_and_parent_descriptor_limits() {
    let child_for_parent = vec![
        UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 1,
        },
        UpvalueDescriptor {
            source: UpvalueSource::ParentUpvalue,
            index: 0,
        },
    ];
    let valid = closure_module(
        vec![inst_bx(Opcode::Closure, 0, 1), return_none()],
        vec![UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 0,
        }],
        child_for_parent.clone(),
    );
    assert_eq!(valid.validate(), Ok(()));

    let bad_reg = closure_module(
        vec![inst_bx(Opcode::Closure, 2, 1), return_none()],
        vec![UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 0,
        }],
        child_for_parent.clone(),
    );
    assert_register_error(&bad_reg, Opcode::Closure, "A");

    let bad_proto = closure_module(
        vec![inst_bx(Opcode::Closure, 0, 2), return_none()],
        Vec::new(),
        Vec::new(),
    );
    assert_eq!(
        bad_proto.validate(),
        Err(BytecodeError::PrototypeIndexOutOfRange {
            prototype: 0,
            pc: 0,
            index: 2,
            prototype_count: 2,
        })
    );

    let parent_register_too_high = closure_module(
        vec![inst_bx(Opcode::Closure, 0, 1), return_none()],
        Vec::new(),
        vec![UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 2,
        }],
    );
    assert_eq!(
        parent_register_too_high.validate(),
        Err(BytecodeError::ClosureUpvalueOutOfRange {
            prototype: 0,
            pc: 0,
            child: 1,
            descriptor: 0,
            source: 0,
            index: 2,
            limit: 2,
        })
    );

    let parent_upvalue_too_high = closure_module(
        vec![inst_bx(Opcode::Closure, 0, 1), return_none()],
        Vec::new(),
        vec![UpvalueDescriptor {
            source: UpvalueSource::ParentUpvalue,
            index: 0,
        }],
    );
    assert_eq!(
        parent_upvalue_too_high.validate(),
        Err(BytecodeError::ClosureUpvalueOutOfRange {
            prototype: 0,
            pc: 0,
            child: 1,
            descriptor: 0,
            source: 1,
            index: 0,
            limit: 0,
        })
    );
}

#[test]
fn setlist_requires_canonical_placement_and_in_range_operands() {
    let valid = simple_module(vec![inst(Opcode::SetList, 0, 3, 2), return_none()], 4);
    assert_eq!(valid.validate(), Ok(()));

    let bad_b = simple_module(vec![inst(Opcode::SetList, 0, 3, 2), return_none()], 3);
    assert_register_error(&bad_b, Opcode::SetList, "B");

    let bad_a = simple_module(vec![inst(Opcode::SetList, 3, 4, 2), return_none()], 3);
    assert_register_error(&bad_a, Opcode::SetList, "A");
}

#[test]
fn all_jump_targets_and_fallthroughs_are_checked() {
    let valid_jmp = simple_module(vec![inst_sbx(Opcode::Jmp, 0, 0), return_none()], 1);
    assert_eq!(valid_jmp.validate(), Ok(()));
    let self_loop = simple_module(vec![inst_sbx(Opcode::Jmp, 0, -1)], 1);
    assert_eq!(self_loop.validate(), Ok(()));

    let positive = simple_module(vec![inst_sbx(Opcode::Jmp, 0, 1)], 1);
    assert_eq!(
        positive.validate(),
        Err(BytecodeError::JumpTargetOutOfRange {
            prototype: 0,
            pc: 0,
            opcode: Opcode::Jmp,
            target: 2,
            code_len: 1,
        })
    );
    let negative = simple_module(vec![inst_sbx(Opcode::Jmp, 0, -2)], 1);
    assert_eq!(
        negative.validate(),
        Err(BytecodeError::JumpTargetOutOfRange {
            prototype: 0,
            pc: 0,
            opcode: Opcode::Jmp,
            target: -1,
            code_len: 1,
        })
    );

    for opcode in [
        Opcode::JmpIf,
        Opcode::JmpIfNot,
        Opcode::ForPrep,
        Opcode::ForLoop,
    ] {
        let min_regs = if matches!(opcode, Opcode::ForPrep | Opcode::ForLoop) {
            3
        } else {
            1
        };
        let valid_code = vec![inst_sbx(opcode, 0, 0), return_none()];
        let valid = simple_module(valid_code, min_regs);
        assert_eq!(valid.validate(), Ok(()), "valid {opcode}");

        if matches!(opcode, Opcode::JmpIf | Opcode::JmpIfNot) {
            let bad_reg = simple_module(vec![inst_sbx(opcode, 1, 0), return_none()], 1);
            assert_register_error(&bad_reg, opcode, "A");
        } else {
            let bad_regs = simple_module(vec![inst_sbx(opcode, 0, 0), return_none()], 2);
            assert_register_error(&bad_regs, opcode, "A..A+2");
        }

        let bad_positive = simple_module(vec![inst_sbx(opcode, 0, 1), return_none()], min_regs);
        assert_eq!(
            bad_positive.validate(),
            Err(BytecodeError::JumpTargetOutOfRange {
                prototype: 0,
                pc: 0,
                opcode,
                target: 2,
                code_len: 2,
            })
        );
        let bad_negative = simple_module(vec![inst_sbx(opcode, 0, -2), return_none()], min_regs);
        assert_eq!(
            bad_negative.validate(),
            Err(BytecodeError::JumpTargetOutOfRange {
                prototype: 0,
                pc: 0,
                opcode,
                target: -1,
                code_len: 2,
            })
        );
        let missing_fallthrough = simple_module(vec![inst_sbx(opcode, 0, -1)], min_regs);
        assert_eq!(
            missing_fallthrough.validate(),
            Err(BytecodeError::MissingFallthrough {
                prototype: 0,
                pc: 0,
                opcode,
            })
        );
    }
}

#[test]
fn last_instruction_must_be_return_tailcall_or_jmp() {
    for opcode in [
        Opcode::Move,
        Opcode::Add,
        Opcode::Call,
        Opcode::Vararg,
        Opcode::SetTable,
    ] {
        let (instruction, max_registers) = match opcode {
            Opcode::Move => (inst(opcode, 0, 0, 0), 1),
            Opcode::Add | Opcode::SetTable => (inst(opcode, 0, 0, 0), 1),
            Opcode::Call => (inst(opcode, 0, 1, 1), 1),
            _ => (inst(opcode, 0, 0, 0), 1),
        };
        let module = simple_module(vec![instruction], max_registers);
        assert_eq!(
            module.validate(),
            Err(BytecodeError::LastInstructionNotTerminating {
                prototype: 0,
                pc: 0,
                opcode,
            }),
            "{opcode}"
        );
    }
    for instruction in [
        return_none(),
        inst(Opcode::TailCall, 0, 1, 0),
        inst_sbx(Opcode::Jmp, 0, -1),
    ] {
        let module = simple_module(vec![instruction], 1);
        assert_eq!(module.validate(), Ok(()));
    }
}

#[test]
fn prototype_headers_and_descriptors_are_validated() {
    let empty_code = Module::new(Vec::new(), vec![prototype(Vec::new(), 1)], Vec::new());
    assert_eq!(
        empty_code.validate(),
        Err(BytecodeError::InvalidCodeLength(0))
    );

    let zero_registers = Module::new(
        Vec::new(),
        vec![prototype(vec![return_none()], 0)],
        Vec::new(),
    );
    assert_eq!(
        zero_registers.validate(),
        Err(BytecodeError::InvalidMaxRegisters(0))
    );

    let mut params = prototype(vec![return_none()], 1);
    params.param_count = 2;
    assert_eq!(
        Module::new(Vec::new(), vec![params], Vec::new()).validate(),
        Err(BytecodeError::ParamCountExceedsRegisters {
            param_count: 2,
            max_registers: 1,
        })
    );

    let too_many_upvalues = vec![
        UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 0,
        };
        201
    ];
    let module = Module::new(
        Vec::new(),
        vec![Prototype {
            param_count: 0,
            is_vararg: false,
            max_registers: 1,
            upvalues: too_many_upvalues.clone(),
            code: vec![return_none()],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: too_many_upvalues.len() as u16,
        }],
    );
    assert_eq!(
        module.validate(),
        Err(BytecodeError::InvalidUpvalueCount(201))
    );

    let bad_parent_register = simple_module_with_upvalues(
        vec![return_none()],
        1,
        vec![UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 256,
        }],
    );
    assert_eq!(
        bad_parent_register.validate(),
        Err(BytecodeError::PrototypeUpvalueIndexOutOfRange {
            prototype: 0,
            descriptor: 0,
            source: 0,
            index: 256,
            limit: 256,
        })
    );

    let bad_parent_upvalue = simple_module_with_upvalues(
        vec![return_none()],
        1,
        vec![UpvalueDescriptor {
            source: UpvalueSource::ParentUpvalue,
            index: 200,
        }],
    );
    assert_eq!(
        bad_parent_upvalue.validate(),
        Err(BytecodeError::PrototypeUpvalueIndexOutOfRange {
            prototype: 0,
            descriptor: 0,
            source: 1,
            index: 200,
            limit: 200,
        })
    );
}

#[test]
fn module_counts_and_entry_roots_are_validated() {
    let mut too_many_constants = simple_module_with_constants(
        vec![return_none()],
        1,
        vec![Constant::Nil; MAX_CONSTANTS + 1],
    );
    too_many_constants.prototypes[0].code = vec![return_none()];
    assert_eq!(
        too_many_constants.validate(),
        Err(BytecodeError::TooManyConstants(MAX_CONSTANTS + 1))
    );

    let too_many_prototypes = Module::new(
        Vec::new(),
        vec![prototype(Vec::new(), 1); MAX_PROTOTYPES + 1],
        Vec::new(),
    );
    assert_eq!(
        too_many_prototypes.validate(),
        Err(BytecodeError::PrototypeCountOutOfRange(MAX_PROTOTYPES + 1))
    );
    assert_eq!(
        Module::new(Vec::new(), Vec::new(), Vec::new()).validate(),
        Err(BytecodeError::PrototypeCountOutOfRange(0))
    );

    let valid = simple_module(vec![return_none()], 1);
    let mut bad_root_count = valid.clone();
    bad_root_count.roots = vec![
        RootPrototype {
            proto_index: 0,
            capture_count: 0,
        },
        RootPrototype {
            proto_index: 1,
            capture_count: 0,
        },
    ];
    assert_eq!(
        bad_root_count.validate(),
        Err(BytecodeError::InvalidRootCount {
            root_count: 2,
            prototype_count: 1,
        })
    );

    let mut out_of_range = valid.clone();
    out_of_range.roots[0].proto_index = 1;
    assert_eq!(
        out_of_range.validate(),
        Err(BytecodeError::RootPrototypeOutOfRange {
            root: 0,
            proto_index: 1,
            prototype_count: 1,
        })
    );

    let mut duplicate = valid.clone();
    duplicate.prototypes.push(prototype(vec![return_none()], 1));
    duplicate.roots = vec![
        RootPrototype {
            proto_index: 0,
            capture_count: 0,
        },
        RootPrototype {
            proto_index: 0,
            capture_count: 0,
        },
    ];
    assert_eq!(
        duplicate.validate(),
        Err(BytecodeError::DuplicateRootPrototype { proto_index: 0 })
    );

    let mut capture_mismatch = valid;
    capture_mismatch.roots[0].capture_count = 1;
    assert_eq!(
        capture_mismatch.validate(),
        Err(BytecodeError::CaptureCountMismatch {
            root: 0,
            proto_index: 0,
            capture_count: 1,
            upvalue_count: 0,
        })
    );
}

#[test]
fn encode_rejects_an_invalid_module_before_writing_bytes() {
    let invalid = simple_module(vec![inst(Opcode::Add, 0, 0, 0)], 1);
    assert_eq!(
        invalid.encode(),
        Err(BytecodeError::LastInstructionNotTerminating {
            prototype: 0,
            pc: 0,
            opcode: Opcode::Add,
        })
    );
}
