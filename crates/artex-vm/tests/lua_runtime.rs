mod common;

use artex_bytecode::{
    Constant, Instruction, Module, Opcode, Prototype, RootPrototype, UpvalueDescriptor,
    UpvalueSource,
};
use common::*;

fn simple(code: Vec<Instruction>, constants: Vec<Constant>, max_registers: u8) -> Module {
    simple_module(code, constants, max_registers)
}

fn vararg(code: Vec<Instruction>, constants: Vec<Constant>, max_registers: u8) -> Module {
    Module::new(
        constants,
        vec![Prototype {
            param_count: 0,
            is_vararg: true,
            max_registers,
            upvalues: Vec::new(),
            code,
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    )
}

fn numeric_for_module(init: Constant, limit: Constant, step: Constant) -> Module {
    simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst_bx(Opcode::LoadK, 2, 2),
            inst_bx(Opcode::LoadK, 3, 3),
            inst_sbx(Opcode::ForPrep, 0, 2), // exit = RETURN pc7
            inst(Opcode::Add, 3, 3, 0),
            inst_sbx(Opcode::ForLoop, 0, -2), // body = pc5
            return_none(),
        ],
        vec![init, limit, step, Constant::Number(0.0)],
        4,
    )
}

#[test]
fn lua_515_version_is_confirmed_and_runtime_smoke_executes() {
    let _ = lua_executable();
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Add, 2, 0, 1),
            return_reg(2),
        ],
        vec![Constant::Number(3.0), Constant::Number(4.0)],
        3,
    );
    let output = check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(result.opcode == 28 and result.pc == 3)
assert(rt.read_reg(result.frame, 0) == 3)
assert(rt.read_reg(result.frame, 2) == 7)
assert(result.frame.open_valid == false)
assert(result.frame.open_base == 0 and result.frame.top == 0)
"#,
    );
    assert_eq!(output.trim(), "ok");
}

#[test]
fn lua_runtime_executes_move() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 1, 0),
            inst(Opcode::Move, 2, 1, 0),
            return_none(),
        ],
        vec![Constant::Number(7.0)],
        3,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 1) == 7)
assert(rt.read_reg(result.frame, 2) == 7)
"#,
    );
}

#[test]
fn lua_runtime_executes_loadk_for_all_constant_kinds_and_special_numbers() {
    let nan_positive = f64::from_bits(0x7ff8_0000_0000_1234);
    let module = simple(
        (0..11)
            .map(|index: u8| inst_bx(Opcode::LoadK, index, u16::from(index)))
            .chain([return_none()])
            .collect(),
        vec![
            Constant::Nil,
            Constant::Boolean(false),
            Constant::Boolean(true),
            Constant::Number(-0.0),
            Constant::Number(f64::INFINITY),
            Constant::Number(f64::NEG_INFINITY),
            Constant::Number(f64::from_bits(1)),
            Constant::Number(f64::MAX),
            Constant::Number(nan_positive),
            Constant::String(b"s\0\xff".to_vec()),
            Constant::String(Vec::new()),
        ],
        12,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
local nan_positive
local inf = math.huge
assert(rt.read_reg(result.frame, 0) == nil)
assert(rt.read_reg(result.frame, 1) == false)
assert(rt.read_reg(result.frame, 2) == true)
local nz = rt.read_reg(result.frame, 3)
assert(nz == 0 and 1 / nz == -inf)
assert(rt.read_reg(result.frame, 4) == inf)
assert(rt.read_reg(result.frame, 5) == -inf)
assert(rt.read_reg(result.frame, 6) == 2 ^ -1074)
assert(rt.read_reg(result.frame, 6) > 0)
assert(rt.read_reg(result.frame, 7) == 1.7976931348623157e308)
nan_positive = rt.read_reg(result.frame, 8)
assert(nan_positive ~= nan_positive)
assert(rt.read_reg(result.frame, 9) == "s\0\255")
assert(rt.read_reg(result.frame, 10) == "")
"#,
    );
}

#[test]
fn lua_runtime_executes_loadnil() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0),
            inst_bx(Opcode::LoadK, 2, 0),
            inst(Opcode::LoadNil, 0, 2, 0),
            return_none(),
        ],
        vec![Constant::String(b"v".to_vec())],
        3,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 0) == nil)
assert(rt.read_reg(result.frame, 1) == nil)
assert(rt.read_reg(result.frame, 2) == "v")
"#,
    );
}

#[test]
fn lua_runtime_executes_loadbool_with_skip_flag() {
    let module = simple(
        vec![
            inst(Opcode::LoadBool, 0, 1, 0),
            inst(Opcode::LoadBool, 1, 0, 0),
            inst(Opcode::LoadBool, 2, 1, 1),
            inst_bx(Opcode::LoadK, 3, 0),
            return_none(),
        ],
        vec![Constant::Number(99.0)],
        4,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(result.pc == 4)
assert(rt.read_reg(result.frame, 0) == true)
assert(rt.read_reg(result.frame, 1) == false)
assert(rt.read_reg(result.frame, 2) == true)
assert(rt.read_reg(result.frame, 3) == nil)
"#,
    );
}

#[test]
fn lua_runtime_executes_getglobal_dynamically_through_getfenv() {
    let module = simple(
        vec![
            inst_bx(Opcode::GetGlobal, 0, 0),
            inst_bx(Opcode::GetGlobal, 1, 1),
            return_none(),
        ],
        vec![
            Constant::String(b"x".to_vec()),
            Constant::String(b"missing".to_vec()),
        ],
        2,
    );
    check_fixture(
        &module,
        "env.x = 41",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 0) == 41)
assert(rt.read_reg(result.frame, 1) == nil)
"#,
    );

    // Changing the closure environment externally with setfenv must change
    // what GETGLOBAL reads on the next execution.
    let blob = encode_module(&module);
    let driver = r#"
local rt = __artex
local mod = rt.module()
local env_one = { x = 1 }
local env_two = { x = 2 }
local fn = rt.make(0, {}, env_one)
local first = rt.exec_root(mod, 0, fn, {}, {}, 0)
assert(rt.read_reg(first.frame, 0) == 1)
setfenv(fn, env_two)
local second = rt.exec_root(mod, 0, fn, {}, {}, 0)
assert(rt.read_reg(second.frame, 0) == 2)
assert(env_one.x == 1)
print("ok")
"#;
    assert_eq!(run_runtime_driver(&blob, driver).trim(), "ok");

    // __index on the environment table is honored by ordinary indexing.
    check_fixture(
        &module,
        "env = setmetatable({}, { __index = function(_, key) if key == 'x' then return 77 end end })",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 0) == 77)
assert(rt.read_reg(result.frame, 1) == nil)
"#,
    );
}

#[test]
fn lua_runtime_executes_setglobal_and_honors_environment_metamethods() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 1),
            inst_bx(Opcode::SetGlobal, 0, 0),
            return_none(),
        ],
        vec![Constant::String(b"out".to_vec()), Constant::Number(8.0)],
        1,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(env.out == 8)
"#,
    );
    check_fixture(
        &module,
        "local target = {}\nenv = setmetatable({}, { __newindex = function(_, key, value) target[key] = value end })",
        "",
        0,
        r#"
assert(env.out == nil)
assert(target.out == 8)
"#,
    );

    // Changing the closure environment between runs redirects SETGLOBAL.
    let blob = encode_module(&module);
    let driver = r#"
local rt = __artex
local mod = rt.module()
local env_one = {}
local env_two = {}
local fn = rt.make(0, {}, env_one)
rt.exec_root(mod, 0, fn, {}, {}, 0)
assert(env_one.out == 8 and env_two.out == nil)
setfenv(fn, env_two)
rt.exec_root(mod, 0, fn, {}, {}, 0)
assert(env_one.out == 8 and env_two.out == 8)
print("ok")
"#;
    assert_eq!(run_runtime_driver(&blob, driver).trim(), "ok");
}

#[test]
fn lua_runtime_executes_add() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Add, 2, 0, 1),
            inst_bx(Opcode::LoadK, 3, 2),
            inst_bx(Opcode::LoadK, 4, 3),
            inst(Opcode::Add, 5, 3, 4),
            return_none(),
        ],
        vec![
            Constant::Number(2.5),
            Constant::Number(4.0),
            Constant::String(b" 12 ".to_vec()),
            Constant::String(b"0x10".to_vec()),
        ],
        6,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 2) == 6.5)
assert(rt.read_reg(result.frame, 5) == 28)
"#,
    );
}

#[test]
fn lua_runtime_executes_sub() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Sub, 2, 0, 1),
            return_none(),
        ],
        vec![Constant::Number(5.0), Constant::Number(7.0)],
        3,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        "assert(rt.read_reg(result.frame, 2) == -2)",
    );
}

#[test]
fn lua_runtime_executes_mul_including_negative_zero() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Mul, 2, 0, 1),
            inst_bx(Opcode::LoadK, 3, 2),
            inst_bx(Opcode::LoadK, 4, 3),
            inst(Opcode::Mul, 5, 3, 4),
            return_none(),
        ],
        vec![
            Constant::Number(-3.0),
            Constant::Number(4.0),
            Constant::Number(0.0),
            Constant::Number(-1.0),
        ],
        6,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 2) == -12)
local nz = rt.read_reg(result.frame, 5)
assert(nz == 0 and 1 / nz == -math.huge)
"#,
    );
}

#[test]
fn lua_runtime_executes_div_with_infinities_and_nan() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Div, 2, 0, 1),
            inst(Opcode::Div, 3, 1, 1),
            inst_bx(Opcode::LoadK, 4, 2),
            inst(Opcode::Div, 5, 1, 4),
            inst(Opcode::Div, 6, 4, 4),
            return_none(),
        ],
        vec![
            Constant::Number(1.0),
            Constant::Number(0.0),
            Constant::Number(-1.0),
        ],
        7,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
local inf = math.huge
assert(rt.read_reg(result.frame, 2) == inf)
local nan = rt.read_reg(result.frame, 3)
assert(nan ~= nan)
local nz = rt.read_reg(result.frame, 5)
assert(nz == 0 and 1 / nz == -inf)
assert(rt.read_reg(result.frame, 6) == 1)
"#,
    );
}

#[test]
fn lua_runtime_executes_mod_with_floor_semantics() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Mod, 2, 0, 1),
            inst_bx(Opcode::LoadK, 3, 2),
            inst_bx(Opcode::LoadK, 4, 3),
            inst(Opcode::Mod, 5, 3, 4),
            inst_bx(Opcode::LoadK, 6, 4),
            inst(Opcode::Mod, 7, 6, 4),
            return_none(),
        ],
        vec![
            Constant::Number(-7.0),
            Constant::Number(3.0),
            Constant::Number(5.5),
            Constant::Number(2.0),
            Constant::Number(-5.5),
        ],
        8,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 2) == 2)
assert(rt.read_reg(result.frame, 5) == 1.5)
assert(rt.read_reg(result.frame, 7) == 0.5)
"#,
    );
}

#[test]
fn lua_runtime_executes_pow() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Pow, 2, 0, 1),
            inst_bx(Opcode::LoadK, 3, 2),
            inst_bx(Opcode::LoadK, 4, 3),
            inst(Opcode::Pow, 5, 3, 4),
            return_none(),
        ],
        vec![
            Constant::Number(2.0),
            Constant::Number(10.0),
            Constant::Number(9.0),
            Constant::Number(0.5),
        ],
        6,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 2) == 1024)
assert(rt.read_reg(result.frame, 5) == 3)
"#,
    );
}

#[test]
fn lua_runtime_executes_concat_with_binary_strings_and_lua_number_formatting() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst_bx(Opcode::LoadK, 2, 2),
            inst(Opcode::Concat, 3, 0, 1),
            inst(Opcode::Concat, 4, 3, 2),
            inst_bx(Opcode::LoadK, 5, 3),
            inst_bx(Opcode::LoadK, 6, 4),
            inst(Opcode::Concat, 7, 5, 6),
            inst_bx(Opcode::LoadK, 8, 5),
            inst_bx(Opcode::LoadK, 9, 6),
            inst(Opcode::Concat, 10, 8, 9),
            return_none(),
        ],
        vec![
            Constant::String(b"n=".to_vec()),
            Constant::Number(1.5),
            Constant::String(b"!".to_vec()),
            Constant::Number(1e14),
            Constant::String(Vec::new()),
            Constant::String(b"a\0".to_vec()),
            Constant::String(b"b".to_vec()),
        ],
        11,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 4) == "n=1.5!")
assert(rt.read_reg(result.frame, 7) == "1e+014")
assert(rt.read_reg(result.frame, 10) == "a\0b")
"#,
    );
}

#[test]
fn lua_runtime_executes_eq_and_ne() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst_bx(Opcode::LoadK, 2, 2),
            inst_bx(Opcode::LoadK, 3, 3),
            inst_bx(Opcode::LoadK, 4, 4),
            inst(Opcode::Eq, 5, 1, 2),
            inst(Opcode::Eq, 6, 0, 0),
            inst(Opcode::Ne, 7, 0, 0),
            inst(Opcode::Eq, 8, 3, 4),
            inst(Opcode::Ne, 9, 3, 4),
            inst(Opcode::Eq, 10, 1, 4),
            return_none(),
        ],
        vec![
            Constant::Number(f64::NAN),
            Constant::Number(0.0),
            Constant::Number(-0.0),
            Constant::String(b"a".to_vec()),
            Constant::Number(1.0),
        ],
        11,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 5) == true)
assert(rt.read_reg(result.frame, 6) == false)
assert(rt.read_reg(result.frame, 7) == true)
assert(rt.read_reg(result.frame, 8) == false)
assert(rt.read_reg(result.frame, 9) == true)
assert(rt.read_reg(result.frame, 10) == false)
"#,
    );
}

#[test]
fn lua_runtime_executes_lt_and_le() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst_bx(Opcode::LoadK, 2, 2),
            inst_bx(Opcode::LoadK, 3, 3),
            inst_bx(Opcode::LoadK, 4, 4),
            inst_bx(Opcode::LoadK, 5, 5),
            inst(Opcode::Lt, 6, 0, 1),
            inst(Opcode::Le, 7, 1, 2),
            inst(Opcode::Lt, 8, 1, 0),
            inst(Opcode::Lt, 9, 3, 0),
            inst(Opcode::Le, 10, 0, 3),
            inst(Opcode::Lt, 11, 4, 5),
            inst(Opcode::Le, 12, 5, 4),
            return_none(),
        ],
        vec![
            Constant::Number(1.0),
            Constant::Number(2.0),
            Constant::Number(2.0),
            Constant::Number(f64::NAN),
            Constant::String(b"abc".to_vec()),
            Constant::String(b"abd".to_vec()),
        ],
        13,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 6) == true)
assert(rt.read_reg(result.frame, 7) == true)
assert(rt.read_reg(result.frame, 8) == false)
assert(rt.read_reg(result.frame, 9) == false)
assert(rt.read_reg(result.frame, 10) == false)
assert(rt.read_reg(result.frame, 11) == true)
assert(rt.read_reg(result.frame, 12) == false)
"#,
    );
}

#[test]
fn lua_runtime_executes_unm() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst_bx(Opcode::LoadK, 2, 2),
            inst(Opcode::Unm, 3, 0, 0),
            inst(Opcode::Unm, 4, 1, 0),
            inst(Opcode::Unm, 5, 2, 0),
            return_none(),
        ],
        vec![
            Constant::Number(2.5),
            Constant::String(b"7".to_vec()),
            Constant::Number(0.0),
        ],
        6,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 3) == -2.5)
assert(rt.read_reg(result.frame, 4) == -7)
local nz = rt.read_reg(result.frame, 5)
assert(nz == 0 and 1 / nz == -math.huge)
"#,
    );
}

#[test]
fn lua_runtime_executes_not_with_lua_truthiness() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst_bx(Opcode::LoadK, 2, 2),
            inst_bx(Opcode::LoadK, 3, 3),
            inst_bx(Opcode::LoadK, 4, 4),
            inst(Opcode::Not, 5, 0, 0),
            inst(Opcode::Not, 6, 1, 0),
            inst(Opcode::Not, 7, 2, 0),
            inst(Opcode::Not, 8, 3, 0),
            inst(Opcode::Not, 9, 4, 0),
            return_none(),
        ],
        vec![
            Constant::Nil,
            Constant::Boolean(false),
            Constant::Boolean(true),
            Constant::Number(0.0),
            Constant::String(Vec::new()),
        ],
        10,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 5) == true)
assert(rt.read_reg(result.frame, 6) == true)
assert(rt.read_reg(result.frame, 7) == false)
assert(rt.read_reg(result.frame, 8) == false)
assert(rt.read_reg(result.frame, 9) == false)
"#,
    );
}

#[test]
fn lua_runtime_executes_len_for_strings_and_environment_tables() {
    let module = Module::new(
        vec![
            Constant::String(b"a\0b".to_vec()),
            Constant::String(b"tbl".to_vec()),
        ],
        vec![Prototype {
            param_count: 0,
            is_vararg: false,
            max_registers: 3,
            upvalues: Vec::new(),
            code: vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst(Opcode::Len, 1, 0, 0),
                inst_bx(Opcode::GetGlobal, 2, 1),
                inst(Opcode::Len, 2, 2, 0),
                return_none(),
            ],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    );
    check_fixture(
        &module,
        "env.tbl = {10, 20, 30}",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 1) == 3)
assert(rt.read_reg(result.frame, 2) == 3)
"#,
    );
}

#[test]
fn lua_runtime_hl_arithmetic_and_comparison_metamethods() {
    let module = Module::new(
        vec![
            Constant::String(b"a".to_vec()),
            Constant::String(b"b".to_vec()),
        ],
        vec![Prototype {
            param_count: 0,
            is_vararg: false,
            max_registers: 5,
            upvalues: Vec::new(),
            code: vec![
                inst_bx(Opcode::GetGlobal, 0, 0),
                inst_bx(Opcode::GetGlobal, 1, 1),
                inst(Opcode::Add, 2, 0, 1),
                inst(Opcode::Lt, 3, 0, 1),
                inst(Opcode::Le, 4, 0, 1),
                return_none(),
            ],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    );
    let setup = r#"
local mt = {
  __add = function() return 42 end,
  __lt = function() return true end,
  __le = function() return false end,
}
env.a = setmetatable({}, mt)
env.b = setmetatable({}, mt)
"#;
    check_fixture(
        &module,
        setup,
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 2) == 42)
assert(rt.read_reg(result.frame, 3) == true)
assert(rt.read_reg(result.frame, 4) == false)
"#,
    );
}

#[test]
fn lua_runtime_propagates_errors_without_partial_instruction_commit() {
    let arithmetic = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst(Opcode::Add, 1, 0, 2),
            return_none(),
        ],
        vec![Constant::Number(1.0)],
        3,
    );
    check_fixture_error(&arithmetic, "", "", 0, "attempt to perform arithmetic", "");

    let concat = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst(Opcode::Concat, 1, 0, 2),
            return_none(),
        ],
        vec![Constant::String(b"x".to_vec())],
        3,
    );
    check_fixture_error(&concat, "", "", 0, "attempt to concatenate", "");

    let compare = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Lt, 2, 0, 1),
            return_none(),
        ],
        vec![Constant::String(b"a".to_vec()), Constant::Number(1.0)],
        3,
    );
    check_fixture_error(
        &compare,
        "",
        "",
        0,
        "attempt to compare string with number",
        "",
    );

    let len = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst(Opcode::Len, 1, 0, 0),
            return_none(),
        ],
        vec![Constant::Boolean(true)],
        2,
    );
    check_fixture_error(&len, "", "", 0, "attempt to get length", "");

    // A SETGLOBAL effect before a failing ADD remains observable in env.
    let effect = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 1),
            inst_bx(Opcode::SetGlobal, 0, 0),
            inst(Opcode::Add, 1, 0, 2),
            return_none(),
        ],
        vec![Constant::String(b"out".to_vec()), Constant::Number(5.0)],
        3,
    );
    check_fixture_error(
        &effect,
        "",
        "",
        0,
        "attempt to perform arithmetic",
        "assert(env.out == 5)",
    );
}

#[test]
fn lua_runtime_called_closure_executes_prefix_then_reports_unsupported_opcode() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::SetGlobal, 0, 1),
            return_none(),
        ],
        vec![Constant::Number(5.0), Constant::String(b"out".to_vec())],
        1,
    );
    let blob = encode_module(&module);
    let driver = r#"
local rt = __artex
local mod = rt.module()
local env = {}
local fn = rt.make(0, {}, env)
local ok, err = pcall(fn)
assert(not ok)
assert(env.out == 5, "supported prefix did not run through closure call")
assert(string.find(tostring(err), "artex vm: unsupported opcode 0x1C", 1, true), tostring(err))
assert(string.find(tostring(err), "pc 2", 1, true), tostring(err))
print("ok")
"#;
    assert_eq!(run_runtime_driver(&blob, driver).trim(), "ok");
}

#[test]
fn lua_runtime_frame_helpers_store_registers_spill_varargs_and_open_ranges() {
    let module = Module::new(
        vec![Constant::Number(3.0)],
        vec![Prototype {
            param_count: 1,
            is_vararg: true,
            max_registers: 2,
            upvalues: Vec::new(),
            code: vec![inst_bx(Opcode::LoadK, 1, 0), return_none()],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    );
    let blob = encode_module(&module);
    let driver = r#"
local rt = __artex
local mod = rt.module()
local env = {}
local fn = rt.make(0, {}, env)
local args = { [1] = 1, [3] = "x" }
local frame = rt.new_frame(mod, 0, fn, {}, args, 4)
assert(frame.pc == 0 and frame.open_base == 0 and frame.top == 0 and frame.open_valid == false)
assert(rt.read_reg(frame, 0) == 1)
assert(rt.read_reg(frame, 1) == nil)
assert(frame.nvarargs == 3)
assert(frame.varargs[1] == nil)
assert(frame.varargs[2] == "x")
assert(frame.varargs[3] == nil)
rt.write_reg(frame, 1, 9)
assert(rt.read_reg(frame, 1) == 9)
assert(rt.read_reg(frame, 0) == 1)

rt.write_addr(frame, 2, "a")
rt.write_addr(frame, 5, "b")
assert(rt.read_addr(frame, 2) == "a")
assert(rt.read_addr(frame, 3) == nil)
assert(rt.read_addr(frame, 4) == nil)
assert(rt.read_addr(frame, 5) == "b")
assert(rt.read_addr(frame, 6) == nil)
rt.write_addr(frame, 2, nil)
assert(rt.read_addr(frame, 2) == nil)
rt.write_addr(frame, 4, nil)

rt.write_addr(frame, 1, "static-tail")
rt.arm_open(frame, 1, 4)
assert(frame.open_valid == true and frame.open_base == 1 and frame.top == 5)
local count, values = rt.consume_open(frame, 1)
assert(count == 4)
assert(values[1] == "static-tail")
assert(values[2] == nil)
assert(values[3] == nil)
assert(values[4] == nil)
assert(frame.open_valid == false)
assert(rt.read_addr(frame, 5) == "b")

-- Zero-result and one-nil-result ranges are distinguishable by count.
rt.arm_open(frame, 2, 0)
local zero_count = rt.consume_open(frame, 2)
assert(zero_count == 0)
rt.arm_open(frame, 2, 1)
local one_count, one_values = rt.consume_open(frame, 2)
assert(one_count == 1 and one_values[1] == nil)

-- Guard order: active -> exact base -> underflow.
frame.pc = 9
local ok, err = pcall(rt.check_open, frame, 5)
assert(not ok and err == "artex vm: invalid bytecode: no active open range", tostring(err))
rt.arm_open(frame, 4, 1)
frame.top = 3
ok, err = pcall(rt.check_open, frame, 5)
assert(not ok and err == "artex vm: invalid bytecode: open range base mismatch", tostring(err))
assert(frame.open_valid == true and frame.open_base == 4 and frame.top == 3)
ok, err = pcall(rt.check_open, frame, 4)
assert(not ok and err == "artex vm: invalid bytecode: open range underflow", tostring(err))
assert(frame.open_valid == true and frame.open_base == 4 and frame.top == 3)
frame.top = 5
assert(rt.check_open(frame, 4) == true)
rt.expire_open(frame)
assert(frame.open_valid == false)
ok, err = pcall(rt.check_open, frame, 4)
assert(not ok and err == "artex vm: invalid bytecode: no active open range", tostring(err))

-- Empty range base mismatch and alias-free consumption.
rt.arm_open(frame, 3, 0)
ok, err = pcall(rt.check_open, frame, 2)
assert(not ok and err == "artex vm: invalid bytecode: open range base mismatch", tostring(err))
local c2, v2 = rt.consume_open(frame, 3)
assert(c2 == 0)
ok, err = pcall(rt.check_open, frame, 3)
assert(not ok and err == "artex vm: invalid bytecode: no active open range", tostring(err))

-- Out-of-window static register access is rejected.
ok, err = pcall(rt.read_reg, frame, 2)
assert(not ok and string.find(tostring(err), "artex vm: invalid bytecode:", 1, true))

-- An active range is expired by a non-consumer supported instruction.
rt.arm_open(frame, 1, 2)
local runner = rt.make(0, {}, env)
local result = rt.exec_root(mod, 0, runner, {}, {}, 0)
assert(result.status == "unsupported" and result.pc == 1)
assert(rt.read_reg(result.frame, 1) == 3)
assert(result.frame.open_valid == false)
print("ok")
"#;
    assert_eq!(run_runtime_driver(&blob, driver).trim(), "ok");
}

#[test]
fn lua_runtime_bootstrap_requires_every_documented_primitive() {
    let blob = encode_module(&tiny_arithmetic_module());
    let cases: &[(&str, &str)] = &[
        ("getfenv", "missing"),
        ("setfenv", "missing"),
        ("select", "missing"),
        ("unpack", "missing"),
        ("error", "missing"),
        ("type", "missing"),
        ("string.byte", "missing"),
        ("string.char", "missing"),
        ("string.sub", "missing"),
        ("math.floor", "missing"),
        ("getfenv", "wrong_type"),
        ("setfenv", "wrong_type"),
        ("select", "wrong_type"),
        ("unpack", "wrong_type"),
        ("string.byte", "wrong_type"),
        ("string.char", "wrong_type"),
        ("string.sub", "wrong_type"),
        ("math.floor", "wrong_type"),
        ("string", "missing"),
        ("string", "wrong_type"),
        ("math", "missing"),
        ("math", "wrong_type"),
    ];

    for (primitive, mode) in cases {
        let mutation = if *mode == "missing" {
            match *primitive {
                "getfenv" => "__env.getfenv = nil",
                "setfenv" => "__env.setfenv = nil",
                "select" => "__env.select = nil",
                "unpack" => "__env.unpack = nil",
                "error" => "__env.error = nil",
                "type" => "__env.type = nil",
                "string.byte" => "__env.string.byte = nil",
                "string.char" => "__env.string.char = nil",
                "string.sub" => "__env.string.sub = nil",
                "math.floor" => "__env.math.floor = nil",
                "string" => "__env.string = nil",
                "math" => "__env.math = nil",
                other => panic!("unknown primitive {other}"),
            }
        } else {
            match *primitive {
                "getfenv" => "__env.getfenv = 0",
                "setfenv" => "__env.setfenv = {}",
                "select" => "__env.select = false",
                "unpack" => "__env.unpack = 'nope'",
                "error" => "__env.error = 1",
                "type" => "__env.type = {}",
                "string.byte" => "__env.string.byte = 0",
                "string.char" => "__env.string.char = {}",
                "string.sub" => "__env.string.sub = false",
                "math.floor" => "__env.math.floor = 'no'",
                "string" => "__env.string = 42",
                "math" => "__env.math = 'math'",
                other => panic!("unknown primitive {other}"),
            }
        };
        let expected_name = if *primitive == "type" || *primitive == "error" {
            None // handled by the plain-error test below
        } else {
            Some(*primitive)
        };
        let prelude = format!("local __env = {}\n{mutation}", full_prerequisite_env_lua());
        let postlude = r#"
if __ok then
  print("unexpected_success")
else
  print(__artex_result)
end
"#;
        let output = run_lua(&wrapped_runtime_source(&blob, &prelude, postlude));
        let message = output.trim();
        match expected_name {
            Some(name) => {
                let expected = format!("artex vm: runtime prerequisite missing or invalid: {name}");
                assert_eq!(
                    message, expected,
                    "case {primitive} ({mode}) produced wrong bootstrap error"
                );
            }
            None => {
                // With `type` or `error` unusable, bootstrap raises a plain
                // Lua runtime error instead of a structured prerequisite error.
                assert!(
                    !message.contains("runtime prerequisite missing or invalid:"),
                    "case {primitive} ({mode}) should be a plain Lua error, got {message:?}"
                );
            }
        }
    }
}

#[test]
fn lua_runtime_bootstrap_requires_setmetatable_for_weak_registry() {
    let blob = encode_module(&tiny_arithmetic_module());
    for mutation in ["__env.setmetatable = nil", "__env.setmetatable = 5"] {
        let prelude = format!("local __env = {}\n{mutation}", full_prerequisite_env_lua());
        let postlude = r#"
if __ok then
  print("unexpected_success")
else
  print(__artex_result)
end
"#;
        let message = run_lua(&wrapped_runtime_source(&blob, &prelude, postlude));
        assert_eq!(
            message.trim(),
            "artex vm: runtime prerequisite missing or invalid: setmetatable"
        );
    }
}

#[test]
fn lua_runtime_runs_with_only_mandatory_primitives_and_no_globals_after_bootstrap() {
    let blob = encode_module(&tiny_arithmetic_module());
    let prelude = format!("local __env = {}", full_prerequisite_env_lua());
    let postlude = r#"
assert(__ok, tostring(__artex_result))
local rt = __artex_result

-- Erase every bootstrap name (and every other key) from the environment
-- shared by the runtime helper closures. Any later global read would yield
-- nil and break the fixture; the runtime must use only captured locals.
for key in pairs(__env) do
  __env[key] = nil
end

local mod = rt.module()
local env = {}
local fn = rt.make(0, {}, env)
local result = rt.exec_root(mod, 0, fn, {}, {}, 0)
assert(result.status == "unsupported" and result.opcode == 28)
assert(rt.read_reg(result.frame, 2) == 7)
print("ok")
"#;
    let source = wrapped_runtime_source(&blob, &prelude, postlude);
    // The restricted environment lacks every optional global (debug,
    // loadstring, pcall/xpcall, tonumber, tostring, pairs, ipairs, os, io,
    // _G, table, coroutine, package, require, rawget, rawset).
    assert_eq!(run_lua(&source).trim(), "ok");
}

#[test]
fn lua_runtime_bootstrap_does_not_depend_on_forbidden_globals_or_leak_partial_globals() {
    let blob = encode_module(&tiny_arithmetic_module());
    let prelude = r#"
local __env = {}
-- Poison every global that the runtime is forbidden to use/read; if the
-- template consulted any of them, bootstrap or execution would fail loudly.
local __forbidden = {
  "debug", "loadstring", "load", "loadfile", "dofile", "pcall", "xpcall",
  "tonumber", "tostring", "pairs", "ipairs", "rawget", "rawset", "rawequal",
  "os", "io", "_G", "require", "package", "coroutine", "table", "print",
}
for _, name in ipairs(__forbidden) do
  __env[name] = function() error("forbidden global used: " .. name) end
end
local base = {}
for _, name in ipairs({"getfenv","setfenv","select","unpack","error","type","setmetatable"}) do
  base[name] = _G[name]
end
for key, value in pairs(base) do __env[key] = value end
__env.string = { byte = string.byte, char = string.char, sub = string.sub }
__env.math = { floor = math.floor }
"#;
    let postlude = r#"
assert(__ok, tostring(__artex_result))
print("ok")
"#;
    assert_eq!(
        run_lua(&wrapped_runtime_source(&blob, prelude, postlude)).trim(),
        "ok"
    );
}

#[test]
fn lua_runtime_make_validates_root_index_captures_and_environment() {
    let mut module = tiny_arithmetic_module();
    // A second prototype carrying one upvalue, also exposed as root, so root
    // capture validation can be exercised.
    module.prototypes.push(Prototype {
        param_count: 0,
        is_vararg: false,
        max_registers: 1,
        upvalues: vec![UpvalueDescriptor {
            source: UpvalueSource::ParentRegister,
            index: 0,
        }],
        code: vec![return_none()],
    });
    module.roots.push(RootPrototype {
        proto_index: 1,
        capture_count: 1,
    });
    // Module::new fields are public; validate before encoding.
    module.validate().unwrap();
    let blob = encode_module(&module);
    let driver = r#"
local rt = __artex
local mod = rt.module()
local env = {}
local fn = rt.make(0, {}, env)
local ok, err = pcall(rt.make, 99, {}, env)
assert(not ok and string.find(tostring(err), "artex vm:", 1, true))
ok, err = pcall(rt.make, 2, {}, env)
assert(not ok and string.find(tostring(err), "artex vm:", 1, true))
ok, err = pcall(rt.make, -1, {}, env)
assert(not ok and string.find(tostring(err), "artex vm:", 1, true))
ok, err = pcall(rt.make, 1.5, {}, env)
assert(not ok and string.find(tostring(err), "artex vm:", 1, true))
ok, err = pcall(rt.make, 0, {}, 5)
assert(not ok and string.find(tostring(err), "artex vm:", 1, true))
ok, err = pcall(rt.make, 0, {}, nil)
assert(not ok and string.find(tostring(err), "artex vm:", 1, true))
ok, err = pcall(rt.make, 1, {}, env)
assert(not ok and string.find(tostring(err), "artex vm:", 1, true))
ok, err = pcall(rt.make, 1, { [1] = 5 }, env)
assert(not ok and string.find(tostring(err), "artex vm:", 1, true))
local cell = {}
local captured = rt.make(1, { [1] = cell }, env)
assert(type(captured) == "function")
assert(type(fn) == "function")
print("ok")
"#;
    assert_eq!(run_runtime_driver(&blob, driver).trim(), "ok");
}

/// Raw container builder used only for malformed-loader tests.
mod raw {
    pub fn section(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![kind, flags];
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    pub fn container(section_count: u16, payload: &[u8]) -> Vec<u8> {
        raw_container(section_count, payload)
    }

    fn raw_container(section_count: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"ARTX");
        out.push(1); // format major
        out.push(0); // format minor
        out.push(1); // dialect Lua 5.1
        out.push(0); // header flags
        out.extend_from_slice(&section_count.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    pub fn module_blob(
        constants_payload: &[u8],
        prototypes_payload: &[u8],
        entry_payload: &[u8],
    ) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&section(1, 0, constants_payload));
        payload.extend_from_slice(&section(2, 0, prototypes_payload));
        payload.extend_from_slice(&section(3, 0, entry_payload));
        container(3, &payload)
    }

    pub fn constants_payload(constants: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(constants.len() as u32).to_le_bytes());
        for (tag, body) in constants {
            out.push(*tag);
            out.extend_from_slice(body);
        }
        out
    }

    pub fn number_body(value: f64) -> Vec<u8> {
        value.to_bits().to_le_bytes().to_vec()
    }

    pub fn string_body(bytes: &[u8]) -> Vec<u8> {
        let mut out = (bytes.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(bytes);
        out
    }

    pub fn word(op: u8, a: u8, b: u8, c: u8) -> [u8; 4] {
        [op, a, b, c]
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prototype_record(
        param_count: u8,
        is_vararg: u8,
        max_registers: u8,
        upvalues: &[(u8, u16)],
        code_len: u32,
        words: &[[u8; 4]],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(param_count);
        out.push(is_vararg);
        out.push(max_registers);
        out.extend_from_slice(&(upvalues.len() as u16).to_le_bytes());
        for (source, index) in upvalues {
            out.push(*source);
            out.extend_from_slice(&index.to_le_bytes());
        }
        out.extend_from_slice(&code_len.to_le_bytes());
        for word in words {
            out.extend_from_slice(word);
        }
        out
    }

    pub fn prototypes_payload(records: &[Vec<u8>]) -> Vec<u8> {
        let mut out = (records.len() as u32).to_le_bytes().to_vec();
        for record in records {
            out.extend_from_slice(record);
        }
        out
    }

    pub fn entry_payload(roots: &[(u32, u16)]) -> Vec<u8> {
        let mut out = (roots.len() as u32).to_le_bytes().to_vec();
        for (proto_index, capture_count) in roots {
            out.extend_from_slice(&proto_index.to_le_bytes());
            out.extend_from_slice(&capture_count.to_le_bytes());
        }
        out
    }

    pub fn valid_parts() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let constants = constants_payload(&[(3, number_body(3.0))]);
        let words = [
            word(1, 0, 0, 0),  // LOADK R0 K0
            word(28, 0, 1, 0), // RETURN 0 1 0
        ];
        let record = prototype_record(0, 0, 1, &[], 2, &words);
        let prototypes = prototypes_payload(&[record]);
        let entry = entry_payload(&[(0, 0)]);
        (constants, prototypes, entry)
    }
}

fn assert_loader_rejects_rust_and_lua(name: &str, blob: &[u8]) {
    let rust_result = artex_vm::LoadedModule::decode(blob);
    assert!(
        rust_result.is_err(),
        "Rust loader unexpectedly accepted malformed case {name}"
    );
    let driver = format!(
        r#"
local rt = __artex
local case_name = {name}
local ok, err = pcall(rt.load, __artex_blob)
assert(not ok, "Lua loader unexpectedly accepted malformed container: " .. case_name)
assert(type(err) == "string", "loader error is not a string: " .. case_name)
assert(string.sub(err, 1, 27) == "artex vm: invalid bytecode:", "unexpected prefix (" .. case_name .. "): " .. tostring(err))
-- A failed load must leave no cached module and no executable closure.
local ok2, err2 = pcall(rt.load, __artex_blob)
assert(not ok2 and type(err2) == "string", "second load did not fail: " .. case_name)
print("rejected")
"#,
        name = lua_literal(name.as_bytes())
    );
    let output = run_runtime_driver(blob, &driver);
    assert_eq!(output.trim(), "rejected", "malformed case {name}");
}

#[test]
fn lua_runtime_loader_rejects_hostile_headers_sections_and_lengths() {
    let (constants, prototypes, entry) = raw::valid_parts();
    let valid = raw::module_blob(&constants, &prototypes, &entry);
    // Sanity: the raw builder's valid baseline is accepted by both loaders.
    artex_vm::LoadedModule::decode(&valid).unwrap();

    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
    cases.push(("empty", Vec::new()));
    cases.push(("short_header", valid[..15].to_vec()));

    for (name, mutate) in [
        (
            "bad_magic",
            (|b: &mut Vec<u8>| b[0] = b'X') as fn(&mut Vec<u8>),
        ),
        ("bad_major", |b| b[4] = 2),
        ("bad_minor", |b| b[5] = 1),
        ("bad_dialect", |b| b[6] = 2),
        ("bad_header_flags", |b| b[7] = 1),
        ("zero_sections", |b| {
            b[8] = 0;
            b[9] = 0;
        }),
        ("reserved_nonzero", |b| b[14] = 1),
        ("payload_length_too_large", |b| {
            b[10] = b[10].wrapping_add(1)
        }),
        ("payload_length_too_small", |b| {
            b[10] = b[10].wrapping_sub(1)
        }),
    ] {
        let mut blob = valid.clone();
        mutate(&mut blob);
        cases.push((name, blob));
    }
    let mut header_trailing = valid.clone();
    header_trailing.push(0);
    cases.push(("trailing_after_payload", header_trailing));

    // Section count bound with a 6-byte header assumption: 2 sections in 11
    // payload bytes (instead of 12) must be rejected before header parsing.
    cases.push((
        "section_count_exceeds_payload_div_6",
        raw::container(2, &[0u8; 11]),
    ));
    // 12 bytes admit two 6-byte headers but not complete required sections.
    cases.push((
        "two_six_byte_headers_without_payloads",
        raw::container(2, &[1, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0, 0]),
    ));
    cases.push((
        "short_second_section_header",
        raw::container(2, &[1, 0, 1, 0, 0, 0, 0xAA, 5, 1, 0, 0, 0]),
    ));

    // Individual malformed sections with otherwise valid payloads.
    let mut payload = raw::section(1, 0, &constants);
    payload.extend_from_slice(&raw::section(2, 0, &prototypes));
    payload.extend_from_slice(&raw::section(3, 0, &entry));
    let base_payload = payload.clone();

    let with = |extra: Vec<u8>| {
        let mut p = base_payload.clone();
        p.extend_from_slice(&extra);
        raw::container(4, &p)
    };
    // DEBUG (kind 4), optional or required, is always forbidden.
    cases.push(("debug_section_required", with(raw::section(4, 0, &[]))));
    cases.push(("debug_section_optional", with(raw::section(4, 1, &[1, 2]))));
    cases.push(("kind_zero", with(raw::section(0, 0, &[]))));
    cases.push(("unknown_required_section", with(raw::section(9, 0, &[]))));
    // Unknown optional sections are skipped by declared length, including
    // appearing between required sections, and are valid.
    let mut reordered = raw::section(9, 1, &[0xDE, 0xAD]);
    reordered.extend_from_slice(&raw::section(2, 0, &prototypes));
    reordered.extend_from_slice(&raw::section(1, 0, &constants));
    reordered.extend_from_slice(&raw::section(3, 0, &entry));
    let optional_valid = raw::container(4, &reordered);
    artex_vm::LoadedModule::decode(&optional_valid).unwrap();
    let driver = r#"
local rt = __artex
local mod = rt.load(__artex_blob)
assert(mod.nproto == 1 and mod.nroots == 1 and mod.nconst == 1)
print("ok")
"#;
    assert_eq!(run_runtime_driver(&optional_valid, driver).trim(), "ok");

    cases.push(("invalid_section_flags_bit1", {
        let mut p = base_payload.clone();
        p[1] = 2; // flags byte of the first 6-byte section header
        raw::container(3, &p)
    }));
    cases.push(("required_section_optional_flag", {
        let mut p = base_payload.clone();
        p[1] = 1; // required CONSTANTS section marked optional
        raw::container(3, &p)
    }));
    cases.push(("duplicate_constants", {
        let mut p = raw::section(1, 0, &constants);
        p.extend_from_slice(&raw::section(1, 0, &constants));
        p.extend_from_slice(&raw::section(2, 0, &prototypes));
        p.extend_from_slice(&raw::section(3, 0, &entry));
        raw::container(4, &p)
    }));
    cases.push(("duplicate_prototypes", {
        let mut p = raw::section(1, 0, &constants);
        p.extend_from_slice(&raw::section(2, 0, &prototypes));
        p.extend_from_slice(&raw::section(2, 0, &prototypes));
        p.extend_from_slice(&raw::section(3, 0, &entry));
        raw::container(4, &p)
    }));
    cases.push(("duplicate_entry", {
        let mut p = raw::section(1, 0, &constants);
        p.extend_from_slice(&raw::section(2, 0, &prototypes));
        p.extend_from_slice(&raw::section(3, 0, &entry));
        p.extend_from_slice(&raw::section(3, 0, &entry));
        raw::container(4, &p)
    }));
    cases.push(("missing_entry", {
        let mut p = raw::section(1, 0, &constants);
        p.extend_from_slice(&raw::section(2, 0, &prototypes));
        raw::container(2, &p)
    }));
    cases.push(("missing_constants", {
        let mut p = raw::section(2, 0, &prototypes);
        p.extend_from_slice(&raw::section(3, 0, &entry));
        raw::container(2, &p)
    }));
    cases.push(("missing_prototypes", {
        let mut p = raw::section(1, 0, &constants);
        p.extend_from_slice(&raw::section(3, 0, &entry));
        raw::container(2, &p)
    }));
    cases.push(("section_length_overflows_payload", {
        let mut p = raw::section(1, 0, &constants);
        // Append a header declaring more bytes than remain in the payload.
        let offset = p.len();
        p.extend_from_slice(&[2, 0, 0xFF, 0xFF, 0, 0]);
        let _ = offset;
        raw::container(2, &p)
    }));
    cases.push(("trailing_bytes_after_sections", {
        let mut p = base_payload.clone();
        p.push(0xEE);
        raw::container(3, &p)
    }));

    for (name, blob) in cases {
        assert_loader_rejects_rust_and_lua(name, &blob);
    }
}

#[test]
fn lua_runtime_loader_rejects_malformed_constants_and_prototypes() {
    let (valid_constants, valid_prototypes, valid_entry) = raw::valid_parts();
    let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
    let build = |constants: &[u8], prototypes: &[u8], entry: &[u8]| {
        raw::module_blob(constants, prototypes, entry)
    };

    // CONSTANTS section malformations.
    let mut short_constants_count = valid_constants.clone();
    short_constants_count.truncate(3);
    cases.push((
        "constants_count_truncated",
        build(&short_constants_count, &valid_prototypes, &valid_entry),
    ));
    let mut too_many_constants = 65537u32.to_le_bytes().to_vec();
    too_many_constants.extend_from_slice(&valid_constants[4..]);
    cases.push((
        "constants_count_exceeds_limit",
        build(&too_many_constants, &valid_prototypes, &valid_entry),
    ));
    cases.push((
        "constants_count_larger_than_payload",
        build(&[0xFF, 0x00, 0x00, 0x00], &valid_prototypes, &valid_entry),
    ));
    cases.push((
        "constant_invalid_tag",
        build(
            &raw::constants_payload(&[(9, Vec::new())]),
            &valid_prototypes,
            &valid_entry,
        ),
    ));
    cases.push((
        "constant_truncated_number",
        build(
            &{
                let mut c = 1u32.to_le_bytes().to_vec();
                c.push(3);
                c.extend_from_slice(&[0; 4]);
                c
            },
            &valid_prototypes,
            &valid_entry,
        ),
    ));
    cases.push((
        "constant_truncated_string_length",
        build(
            &{
                let mut c = 1u32.to_le_bytes().to_vec();
                c.push(4);
                c.extend_from_slice(&[1, 0]);
                c
            },
            &valid_prototypes,
            &valid_entry,
        ),
    ));
    cases.push((
        "constant_string_length_exceeds_payload",
        build(
            &{
                let mut c = 1u32.to_le_bytes().to_vec();
                c.push(4);
                c.extend_from_slice(&5u32.to_le_bytes());
                c.extend_from_slice(b"abc");
                c
            },
            &valid_prototypes,
            &valid_entry,
        ),
    ));
    cases.push((
        "constant_trailing_bytes",
        build(
            &{
                let mut c = raw::constants_payload(&[(3, raw::number_body(1.0))]);
                c.push(0);
                c
            },
            &valid_prototypes,
            &valid_entry,
        ),
    ));
    // Valid constants with NUL bytes and empty strings parse.
    let valid_strings = build(
        &raw::constants_payload(&[
            (4, raw::string_body(b"")),
            (4, raw::string_body(b"a\0b\xff")),
        ]),
        &{
            let words = [
                raw::word(1, 0, 0, 0),
                raw::word(1, 1, 1, 0),
                raw::word(28, 0, 1, 0),
            ];
            raw::prototypes_payload(&[raw::prototype_record(0, 0, 2, &[], 3, &words)])
        },
        &valid_entry,
    );
    let string_driver = r#"
local rt = __artex
local mod = rt.load(__artex_blob)
local fn = rt.make(0, {}, {})
local result = rt.exec_root(mod, 0, fn, {}, {}, 0)
assert(rt.read_reg(result.frame, 0) == "")
assert(rt.read_reg(result.frame, 1) == "a\0b\255")
print("ok")
"#;
    assert_eq!(
        run_runtime_driver(&valid_strings, string_driver).trim(),
        "ok"
    );

    // PROTOTYPES section malformations.
    let valid_record = {
        let words = [raw::word(1, 0, 0, 0), raw::word(28, 0, 1, 0)];
        raw::prototype_record(0, 0, 1, &[], 2, &words)
    };
    cases.push((
        "prototypes_count_truncated",
        build(&valid_constants, &[1, 0], &valid_entry),
    ));
    cases.push((
        "prototypes_zero_count",
        build(&valid_constants, &0u32.to_le_bytes(), &valid_entry),
    ));
    cases.push((
        "prototypes_count_exceeds_limit",
        build(&valid_constants, &65537u32.to_le_bytes(), &valid_entry),
    ));
    cases.push((
        "prototypes_count_exceeds_records_minimum",
        build(
            &valid_constants,
            &{
                let mut p = 2u32.to_le_bytes().to_vec();
                p.extend_from_slice(&valid_record);
                p
            },
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_invalid_vararg_flag",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[raw::prototype_record(
                0,
                2,
                1,
                &[],
                2,
                &[raw::word(1, 0, 0, 0), raw::word(28, 0, 1, 0)],
            )]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_zero_max_registers",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[raw::prototype_record(
                0,
                0,
                0,
                &[],
                2,
                &[raw::word(1, 0, 0, 0), raw::word(28, 0, 1, 0)],
            )]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_params_exceed_max_registers",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[raw::prototype_record(
                2,
                0,
                1,
                &[],
                2,
                &[raw::word(1, 0, 0, 0), raw::word(28, 0, 1, 0)],
            )]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_too_many_upvalues",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[{
                let mut r = vec![0, 0, 1];
                r.extend_from_slice(&201u16.to_le_bytes());
                r.extend_from_slice(&2u32.to_le_bytes());
                r.extend_from_slice(&raw::word(1, 0, 0, 0));
                r.extend_from_slice(&raw::word(28, 0, 1, 0));
                r
            }]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_invalid_upvalue_source",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[raw::prototype_record(
                0,
                0,
                1,
                &[(2, 0)],
                2,
                &[raw::word(1, 0, 0, 0), raw::word(28, 0, 1, 0)],
            )]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_register_upvalue_index_out_of_range",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[raw::prototype_record(
                0,
                0,
                1,
                &[(0, 256)],
                2,
                &[raw::word(1, 0, 0, 0), raw::word(28, 0, 1, 0)],
            )]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_parent_upvalue_index_out_of_range",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[raw::prototype_record(
                0,
                0,
                1,
                &[(1, 200)],
                2,
                &[raw::word(1, 0, 0, 0), raw::word(28, 0, 1, 0)],
            )]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_trailing_bytes_after_code",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[{
                let mut r = raw::prototype_record(
                    0,
                    0,
                    1,
                    &[],
                    2,
                    &[raw::word(1, 0, 0, 0), raw::word(28, 0, 1, 0)],
                );
                r.push(0xAA);
                r
            }]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototypes_code_len_zero",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[raw::prototype_record(0, 0, 1, &[], 0, &[])]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototypes_code_len_too_large",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[{
                let mut r = vec![0, 0, 1];
                r.extend_from_slice(&0u16.to_le_bytes());
                r.extend_from_slice(&65536u32.to_le_bytes());
                r
            }]),
            &valid_entry,
        ),
    ));
    cases.push((
        "prototype_code_truncated",
        build(
            &valid_constants,
            &raw::prototypes_payload(&[raw::prototype_record(
                0,
                0,
                1,
                &[],
                2,
                &[raw::word(1, 0, 0, 0)],
            )]),
            &valid_entry,
        ),
    ));

    for (name, blob) in cases {
        assert_loader_rejects_rust_and_lua(name, &blob);
    }
}

#[test]
fn lua_runtime_loader_rejects_malformed_entry_and_module_validation_errors() {
    let (constants, prototypes, _entry) = raw::valid_parts();
    let build = |constants: &[u8], prototypes: &[u8], entry: &[u8]| {
        raw::module_blob(constants, prototypes, entry)
    };
    let mut cases: Vec<(&str, Vec<u8>)> = Vec::with_capacity(16);

    // ENTRY section malformations.
    cases.push((
        "entry_count_truncated",
        build(&constants, &prototypes, &[1, 0]),
    ));
    cases.push((
        "entry_count_exceeds_prototypes",
        build(
            &constants,
            &prototypes,
            &1u32.to_le_bytes()[..]
                .iter()
                .copied()
                .chain(1u32.to_le_bytes())
                .collect::<Vec<u8>>(),
        ),
    ));
    cases.push((
        "entry_record_count_larger_than_payload",
        build(&constants, &prototypes, &1u32.to_le_bytes()),
    ));
    cases.push((
        "entry_prototype_index_out_of_range",
        build(&constants, &prototypes, &raw::entry_payload(&[(1, 0)])),
    ));
    cases.push((
        "entry_capture_count_mismatch",
        build(&constants, &prototypes, &raw::entry_payload(&[(0, 1)])),
    ));
    cases.push((
        "entry_duplicate_root",
        build(
            &constants,
            &prototypes,
            &raw::entry_payload(&[(0, 0), (0, 0)]),
        ),
    ));
    cases.push((
        "entry_trailing_bytes",
        build(
            &constants,
            &prototypes,
            &raw::entry_payload(&[(0, 0), (0, 0)]),
        ),
    ));

    // Raw container helper lacks a direct trailing-byte entry helper:
    let mut trailing_entry = raw::entry_payload(&[(0, 0)]);
    trailing_entry.push(0xAA);
    cases.retain(|(name, _)| *name != "entry_trailing_bytes");
    cases.push((
        "entry_trailing_bytes",
        build(&constants, &prototypes, &trailing_entry),
    ));

    // Helper to build a single-prototype module with custom code/constants.
    let one_proto = |constants_payload: Vec<u8>,
                     max_registers: u8,
                     upvalues: &[(u8, u16)],
                     words: &[[u8; 4]],
                     roots: &[(u32, u16)]|
     -> Vec<u8> {
        let record =
            raw::prototype_record(0, 0, max_registers, upvalues, words.len() as u32, words);
        let prototypes = raw::prototypes_payload(&[record]);
        let entry = raw::entry_payload(roots);
        build(&constants_payload, &prototypes, &entry)
    };
    let valid_constants =
        raw::constants_payload(&[(3, raw::number_body(1.0)), (4, raw::string_body(b"g"))]);
    let ret0 = raw::word(28, 0, 1, 0);

    // Invalid opcode and non-canonical operand encodings.
    cases.push((
        "opcode_0x27_invalid",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(0x27, 0, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "opcode_0xff_invalid",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(0xFF, 0, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "move_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(0, 0, 0, 1), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "loadnil_zero_b",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(2, 0, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "loadnil_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(2, 0, 1, 1), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "loadbool_b_not_boolean",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(3, 0, 2, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "loadbool_c_not_boolean",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(3, 0, 0, 2), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "newtable_nonzero_b",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(4, 0, 1, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "jmp_nonzero_a",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(23, 1, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "unm_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(20, 0, 0, 1), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "not_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(21, 0, 0, 1), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "len_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(22, 0, 0, 1), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "setlist_violates_order_constraints",
        one_proto(
            valid_constants.clone(),
            3,
            &[],
            &[raw::word(38, 1, 1, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "return_b1_nonzero_a",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(28, 1, 1, 0)],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "tailcall_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(27, 0, 0, 1)],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "vararg_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(29, 0, 0, 1), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "getupval_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(31, 0, 0, 1), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "newcell_nonzero_b",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(33, 0, 1, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "getcell_nonzero_c",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(34, 0, 0, 1), ret0],
            &[(0, 0)],
        ),
    ));

    // Module-dependent static validation.
    cases.push((
        "register_operand_out_of_range",
        one_proto(
            valid_constants.clone(),
            1,
            &[],
            &[raw::word(1, 1, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "loadnil_range_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(2, 1, 2, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "constant_index_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(1, 0, 9, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "getglobal_non_string_constant",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(7, 0, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "setglobal_non_string_constant",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(8, 0, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "jump_target_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(23, 0, 5, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "jump_target_negative",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(23, 0, 0xFE, 0xFF), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "conditional_jump_at_last_instruction",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(24, 0, 0, 0)],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "loadbool_skip_without_fallthrough",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(3, 0, 0, 1)],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "call_open_argument_range_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(26, 1, 2, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "call_result_range_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(26, 1, 1, 3), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "return_result_range_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(28, 1, 3, 0)],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "vararg_fixed_range_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(29, 1, 3, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "forprep_range_out_of_range",
        one_proto(
            valid_constants.clone(),
            3,
            &[],
            &[raw::word(36, 1, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "getupval_index_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(31, 0, 0, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "closure_child_prototype_out_of_range",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(30, 0, 5, 0), ret0],
            &[(0, 0)],
        ),
    ));
    cases.push((
        "last_instruction_not_terminating",
        one_proto(
            valid_constants.clone(),
            2,
            &[],
            &[raw::word(0, 0, 0, 0)],
            &[(0, 0)],
        ),
    ));

    // Closure child descriptor parent-register index out of range.
    let parent_words = [raw::word(30, 0, 1, 0), ret0];
    let parent_record = raw::prototype_record(0, 0, 1, &[], 2, &parent_words);
    let child_record = raw::prototype_record(
        0,
        0,
        1,
        &[(0, 1)], // parent register 1 is outside parent max_registers=1
        1,
        &[ret0],
    );
    let prototypes_with_child = raw::prototypes_payload(&[parent_record.clone(), child_record]);
    cases.push((
        "closure_parent_register_descriptor_out_of_range",
        build(
            &valid_constants,
            &prototypes_with_child,
            &raw::entry_payload(&[(0, 0)]),
        ),
    ));
    // Closure child descriptor parent-upvalue index out of range.
    let child_upvalue_record = raw::prototype_record(0, 0, 1, &[(1, 0)], 1, &[ret0]);
    let prototypes_with_child_upvalue =
        raw::prototypes_payload(&[parent_record.clone(), child_upvalue_record]);
    cases.push((
        "closure_parent_upvalue_descriptor_out_of_range",
        build(
            &valid_constants,
            &prototypes_with_child_upvalue,
            &raw::entry_payload(&[(0, 0)]),
        ),
    ));

    // Root capture count mismatch: root prototype declares one upvalue cell.
    let rooted_record =
        raw::prototype_record(0, 0, 1, &[(0, 0)], 2, &[raw::word(1, 0, 0, 0), ret0]);
    let rooted_prototypes = raw::prototypes_payload(&[rooted_record]);
    cases.push((
        "root_capture_count_mismatch",
        build(
            &valid_constants,
            &rooted_prototypes,
            &raw::entry_payload(&[(0, 0)]),
        ),
    ));

    for (name, blob) in cases {
        assert_loader_rejects_rust_and_lua(name, &blob);
    }
}

#[test]
fn lua_runtime_loader_accepts_full_valid_isa_surface_and_predecodes_once() {
    // A valid module exercising all 39 opcodes structurally (execution stops
    // at the first unsupported opcode, but loading must accept the complete
    // structurally valid program and pre-decode every word).
    let mut words: Vec<[u8; 4]> = Vec::new();
    // Constants: 0 nil, 1 false, 2 true, 3 number, 4 string; 5 string "g".
    let constants = raw::constants_payload(&[
        (0, Vec::new()),
        (1, Vec::new()),
        (2, Vec::new()),
        (3, raw::number_body(1.5)),
        (4, raw::string_body(b"g")),
    ]);
    // Setup makes every milestone-4.4 instruction execute safely; execution
    // then stops at CALL (still unsupported in 4.4, milestone 4.5).
    words.push(raw::word(0, 0, 1, 0)); // MOVE R0 R1
    words.push(raw::word(1, 1, 3, 0)); // LOADK R1 K3 (1.5)
    words.push(raw::word(2, 0, 1, 0)); // LOADNIL R0 only
    words.push(raw::word(3, 0, 1, 0)); // LOADBOOL R0 true
    words.push(raw::word(4, 0, 0, 0)); // NEWTABLE R0
    words.push(raw::word(5, 2, 0, 1)); // GETTABLE R2 R0 R1 -> nil
    words.push(raw::word(6, 0, 1, 2)); // SETTABLE R0 R1 R2 -> t[1.5] = nil
    words.push(raw::word(7, 0, 4, 0)); // GETGLOBAL R0 K4 ("g") -> nil
    words.push(raw::word(8, 0, 4, 0)); // SETGLOBAL R0 K4 -> g = nil
    for op in 9u8..=14u8 {
        words.push(raw::word(op, 0, 1, 1)); // numeric binary arithmetic
    }
    words.push(raw::word(15, 3, 1, 1)); // CONCAT R3 = "1.5" (3 bytes)
    for op in 16u8..=19u8 {
        words.push(raw::word(op, 0, 1, 1)); // numeric comparisons
    }
    words.push(raw::word(20, 0, 1, 0)); // UNM R0 R1
    words.push(raw::word(21, 0, 1, 0)); // NOT R0 R1
    words.push(raw::word(22, 0, 3, 0)); // LEN R0 R3 -> 6 (truthy)
    words.push(raw::word(23, 0, 0, 0)); // JMP +0
    words.push(raw::word(24, 0, 0, 0)); // JMPIF R0 +0 (taken to next)
    words.push(raw::word(25, 0, 0, 0)); // JMPIFNOT R0 +0 (not taken)
    words.push(raw::word(23, 0, 0, 0)); // JMP +0
    words.push(raw::word(24, 0, 0, 0)); // JMPIF R0 +0
    words.push(raw::word(25, 0, 0, 0)); // JMPIFNOT R0 +0
    words.push(raw::word(26, 0, 0, 0)); // CALL R0 B=0 C=0
    words.push(raw::word(27, 0, 0, 0)); // TAILCALL R0 B=0
    words.push(raw::word(28, 0, 1, 0)); // RETURN zero
    words.push(raw::word(29, 0, 0, 0)); // VARARG R0 B=0
    words.push(raw::word(30, 0, 1, 0)); // CLOSURE R0 child proto 1
    words.push(raw::word(31, 0, 0, 0)); // GETUPVAL R0 U0
    words.push(raw::word(32, 0, 0, 0)); // SETUPVAL R0 U0
    words.push(raw::word(33, 0, 0, 0)); // NEWCELL R0
    words.push(raw::word(34, 0, 1, 0)); // GETCELL R0 R1
    words.push(raw::word(35, 0, 1, 0)); // SETCELL R0 R1
    words.push(raw::word(36, 0, 0, 0)); // FORPREP R0 +0
    words.push(raw::word(37, 0, 0, 0)); // FORLOOP R0 +0
    words.push(raw::word(38, 0, 1, 2)); // SETLIST R0 B=1? canonical A<B, C<B, A!=C
                                        // Fix SETLIST canonical operands: A=0, B=3, C=2 (0<3, 2<3, 0!=2).
    let last = words.len() - 1;
    words[last] = raw::word(38, 0, 3, 2);
    // Terminating instruction.
    words.push(raw::word(28, 0, 1, 0));
    // Parent max_registers=3 to cover register windows; upvalues=1 so
    // GETUPVAL/SETUPVAL U0 are valid and child can capture parent upvalue.
    let parent = raw::prototype_record(0, 0, 4, &[(0, 0)], words.len() as u32, &words);
    let child = raw::prototype_record(0, 0, 1, &[(1, 0)], 1, &[raw::word(28, 0, 1, 0)]);
    let prototypes = raw::prototypes_payload(&[parent, child]);
    let entry = raw::entry_payload(&[(0, 1)]);
    let blob = raw::module_blob(&constants, &prototypes, &entry);
    let loaded = artex_vm::LoadedModule::decode(&blob).unwrap();
    assert_eq!(loaded.prototypes.len(), 2);
    assert_eq!(loaded.prototypes[0].code.len(), words.len());
    assert_eq!(loaded.root_capture_count(0), Some(1));

    let driver = r#"
local rt = __artex
local mod = rt.load(__artex_blob)
assert(mod.nproto == 2 and mod.nroots == 1 and mod.nconst == 5)
assert(mod.prototypes[1].code_len == 43)
assert(mod.prototypes[1].ops[5] == 4)
assert(mod.prototypes[1].as[5] == 0)
assert(mod.prototypes[1].ops[6] == 5)
assert(mod.prototypes[2].ops[1] == 28)
-- Root 0 has one captured cell; the 4.4 instructions execute and execution
-- stops at CALL pc29 (milestone 4.5).
local cell = {}
local env = {}
local fn = rt.make(0, { [1] = cell }, env)
local result = rt.exec_root(mod, 0, fn, { [1] = cell }, {}, 0)
assert(result.status == "unsupported" and result.opcode == 26 and result.pc == 29)
assert(rt.read_reg(result.frame, 0) == 6)
assert(rt.read_reg(result.frame, 1) == 1.5)
assert(rt.read_reg(result.frame, 3) == "1.51.5")
print("ok")
"#;
    assert_eq!(run_runtime_driver(&blob, driver).trim(), "ok");
}

#[test]
fn lua_runtime_executes_newtable_gettable_and_settable() {
    let module = simple(
        vec![
            inst(Opcode::NewTable, 0, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0), // "key"
            inst_bx(Opcode::LoadK, 2, 1), // 7
            inst(Opcode::SetTable, 0, 1, 2),
            inst(Opcode::GetTable, 3, 0, 1),
            inst_bx(Opcode::LoadK, 4, 2), // "missing"
            inst(Opcode::GetTable, 5, 0, 4),
            inst_bx(Opcode::LoadK, 6, 3), // 1
            inst_bx(Opcode::LoadK, 7, 4), // 8
            inst(Opcode::SetTable, 0, 6, 7),
            inst(Opcode::GetTable, 8, 0, 6),
            return_none(),
        ],
        vec![
            Constant::String(b"key".to_vec()),
            Constant::Number(7.0),
            Constant::String(b"missing".to_vec()),
            Constant::Number(1.0),
            Constant::Number(8.0),
        ],
        9,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(result.pc == 11 and result.opcode == 28)
assert(type(rt.read_reg(result.frame, 0)) == "table")
assert(rt.read_reg(result.frame, 3) == 7)
assert(rt.read_reg(result.frame, 5) == nil)
assert(rt.read_reg(result.frame, 8) == 8)
local t = rt.read_reg(result.frame, 0)
assert(t.key == 7 and t[1] == 8 and t[2] == nil)
"#,
    );

    // Host indexing honors __index and __newindex, exactly like t[k]/t[k]=v.
    let proxy_module = simple(
        vec![
            inst_bx(Opcode::GetGlobal, 0, 0), // proxy
            inst_bx(Opcode::LoadK, 1, 1),     // "a"
            inst(Opcode::GetTable, 2, 0, 1),
            inst_bx(Opcode::LoadK, 3, 2), // 5
            inst(Opcode::SetTable, 0, 1, 3),
            inst(Opcode::GetTable, 4, 0, 1),
            inst_bx(Opcode::LoadK, 5, 3), // "absent"
            inst(Opcode::GetTable, 6, 0, 5),
            return_none(),
        ],
        vec![
            Constant::String(b"proxy".to_vec()),
            Constant::String(b"a".to_vec()),
            Constant::Number(5.0),
            Constant::String(b"absent".to_vec()),
        ],
        7,
    );
    check_fixture(
        &proxy_module,
        r#"
local sink = {}
local proxy = setmetatable({}, {
  __index = function(_, key)
    if key == "a" then return 11 end
  end,
  __newindex = function(_, key, value)
    sink[key] = value
  end,
})
env.proxy = proxy
"#,
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 2) == 11)
assert(sink.a == 5)
assert(rt.read_reg(result.frame, 4) == 11)
assert(rt.read_reg(result.frame, 6) == nil)
assert(rawget(proxy, "a") == nil)
"#,
    );

    let get_error = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::GetTable, 2, 0, 1),
            return_none(),
        ],
        vec![Constant::Number(1.0), Constant::String(b"k".to_vec())],
        3,
    );
    check_fixture_error(&get_error, "", "", 0, "attempt to index", "");
    let set_error = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::SetTable, 0, 1, 0),
            return_none(),
        ],
        vec![Constant::Number(1.0), Constant::String(b"k".to_vec())],
        2,
    );
    check_fixture_error(&set_error, "", "", 0, "attempt to index", "");
}

#[test]
fn lua_runtime_executes_jumps_conditionals_and_range_expiry() {
    let module = simple(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),     // false
            inst_sbx(Opcode::JmpIf, 0, 1),    // not taken
            inst_bx(Opcode::LoadK, 1, 1),     // R1 = 10
            inst_sbx(Opcode::JmpIfNot, 0, 1), // taken -> pc5
            inst_bx(Opcode::LoadK, 1, 3),     // skipped
            inst_bx(Opcode::LoadK, 2, 2),     // true
            inst_sbx(Opcode::JmpIf, 2, 1),    // taken -> pc8
            inst_bx(Opcode::LoadK, 3, 3),     // skipped
            inst_bx(Opcode::LoadK, 3, 4),     // 0 (truthy)
            inst_sbx(Opcode::JmpIfNot, 3, 1), // not taken
            inst_bx(Opcode::LoadK, 4, 1),     // R4 = 10
            inst_bx(Opcode::LoadK, 5, 5),     // "" (truthy)
            inst_sbx(Opcode::JmpIf, 5, 1),    // taken -> pc14
            inst_bx(Opcode::LoadK, 4, 3),     // skipped
            return_none(),
        ],
        vec![
            Constant::Boolean(false),
            Constant::Number(10.0),
            Constant::Boolean(true),
            Constant::Number(99.0),
            Constant::Number(0.0),
            Constant::String(Vec::new()),
        ],
        6,
    );
    check_fixture(
        &module,
        "",
        "",
        0,
        r#"
assert(result.pc == 14 and result.opcode == 28)
assert(rt.read_reg(result.frame, 1) == 10)
assert(rt.read_reg(result.frame, 2) == true)
assert(rt.read_reg(result.frame, 3) == 0)
assert(rt.read_reg(result.frame, 4) == 10)
assert(rt.read_reg(result.frame, 5) == "")
"#,
    );

    // Unconditional JMP skips the next instruction and expires an active range.
    let jump = simple(
        vec![
            inst_sbx(Opcode::Jmp, 0, 1),
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 0, 1),
            return_none(),
        ],
        vec![Constant::Number(99.0), Constant::Number(7.0)],
        2,
    );
    check_fixture(
        &jump,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 0) == 7)
"#,
    );

    // A jump between VARARG and SETLIST expires the producer range.
    for (condition, impulse) in [
        (Opcode::JmpIf, Constant::Boolean(true)),
        (Opcode::JmpIfNot, Constant::Boolean(false)),
    ] {
        let expired = vararg(
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0), // key = 1
                inst_bx(Opcode::LoadK, 3, 1), // jump condition
                inst(Opcode::Vararg, 2, 0, 0),
                inst_sbx(condition, 3, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            vec![Constant::Number(1.0), impulse],
            4,
        );
        check_fixture_error(
            &expired,
            "",
            "7",
            1,
            "artex vm: invalid bytecode: no active open range",
            "",
        );
    }
}

#[test]
fn lua_runtime_executes_numeric_for_and_converts_controls() {
    let cases: &[(Constant, Constant, Constant, f64, Option<f64>)] = &[
        (
            Constant::Number(1.0),
            Constant::Number(3.0),
            Constant::Number(1.0),
            6.0,
            Some(4.0),
        ),
        (
            Constant::Number(3.0),
            Constant::Number(1.0),
            Constant::Number(-1.0),
            6.0,
            Some(0.0),
        ),
        (
            Constant::Number(5.0),
            Constant::Number(1.0),
            Constant::Number(1.0),
            0.0,
            Some(5.0),
        ),
        (
            Constant::Number(1.0),
            Constant::Number(3.0),
            Constant::Number(0.0),
            0.0,
            Some(1.0),
        ),
        (
            Constant::Number(1.0),
            Constant::Number(3.0),
            Constant::Number(f64::NAN),
            0.0,
            Some(1.0),
        ),
        (
            Constant::Number(1.0),
            Constant::Number(1.0),
            Constant::Number(f64::INFINITY),
            1.0,
            Some(f64::INFINITY),
        ),
        (
            Constant::String(b" 1 ".to_vec()),
            Constant::String(b"3".to_vec()),
            Constant::String(b"0x1".to_vec()),
            6.0,
            Some(4.0),
        ),
    ];
    for (init, limit, step, sum, final_index) in cases {
        let module = numeric_for_module(init.clone(), limit.clone(), step.clone());
        let expected = final_index.expect("numeric-for case has final index");
        let index_expr = if expected.is_nan() {
            "local index = rt.read_reg(result.frame, 0); assert(index ~= index)".to_string()
        } else if expected.is_infinite() {
            "assert(rt.read_reg(result.frame, 0) == math.huge)".to_string()
        } else {
            format!("assert(rt.read_reg(result.frame, 0) == {expected})")
        };
        let checks = format!(
            r#"
assert(result.pc == 7 and result.opcode == 28)
assert(rt.read_reg(result.frame, 3) == {sum})
{index_expr}
"#
        );
        check_fixture(&module, "", "", 0, &checks);
    }

    // Converted controls are rewritten in place as numbers.
    let strings = numeric_for_module(
        Constant::String(b" 1 ".to_vec()),
        Constant::String(b"3".to_vec()),
        Constant::String(b"0x1".to_vec()),
    );
    check_fixture(
        &strings,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 0) == 4)
assert(rt.read_reg(result.frame, 1) == 3)
assert(rt.read_reg(result.frame, 2) == 1)
assert(rt.read_reg(result.frame, 3) == 6)
"#,
    );

    // String coercion preserves negative zero, as native tonumber does.
    let negative_zero = numeric_for_module(
        Constant::String(b" -0 ".to_vec()),
        Constant::String(b"-1".to_vec()),
        Constant::String(b"1".to_vec()),
    );
    check_fixture(
        &negative_zero,
        "",
        "",
        0,
        r#"
local index = rt.read_reg(result.frame, 0)
assert(index == 0 and 1 / index < 0)
assert(rt.read_reg(result.frame, 1) == -1)
assert(rt.read_reg(result.frame, 2) == 1)
assert(rt.read_reg(result.frame, 3) == 0)
"#,
    );
}

#[test]
fn lua_runtime_numeric_for_reports_conversion_errors_in_field_order() {
    let cases: &[(&str, Constant, Constant, Constant)] = &[
        (
            "initial value",
            Constant::Nil,
            Constant::Number(3.0),
            Constant::Number(1.0),
        ),
        (
            "limit",
            Constant::String(b"1".to_vec()),
            Constant::String(b"bad".to_vec()),
            Constant::Number(1.0),
        ),
        (
            "step",
            Constant::Number(1.0),
            Constant::Number(3.0),
            Constant::Boolean(true),
        ),
    ];
    for (field, init, limit, step) in cases {
        let module = numeric_for_module(init.clone(), limit.clone(), step.clone());
        let expected = format!("'for' {field} must be a number");
        check_fixture_error(&module, "", "", 0, &expected, "");
    }
}

#[test]
fn lua_runtime_executes_vararg_as_a_pure_producer() {
    let all = vararg(
        vec![inst(Opcode::Vararg, 1, 0, 0), return_none()],
        Vec::new(),
        2,
    );
    check_fixture(
        &all,
        "",
        r#"10, nil, "x", 40"#,
        4,
        r#"
assert(result.pc == 1 and result.opcode == 28)
assert(rt.read_reg(result.frame, 1) == 10)
assert(rt.read_addr(result.frame, 2) == nil)
assert(rt.read_addr(result.frame, 3) == "x")
assert(rt.read_addr(result.frame, 4) == 40)
assert(result.frame.nvarargs == 4)
assert(result.frame.open_valid == true)
assert(result.frame.open_base == 1)
assert(result.frame.top == 5)
"#,
    );

    // B=0 with zero varargs arms an active empty range.
    check_fixture(
        &all,
        "",
        "",
        0,
        r#"
assert(rt.read_reg(result.frame, 1) == nil)
assert(result.frame.open_valid == true)
assert(result.frame.open_base == 1 and result.frame.top == 1)
assert(result.frame.nvarargs == 0)
"#,
    );

    // B=1 arms zero values; B>=2 pads or truncates to exactly B-1 values.
    let zero = vararg(
        vec![inst(Opcode::Vararg, 0, 1, 0), return_none()],
        Vec::new(),
        1,
    );
    check_fixture(
        &zero,
        "",
        "9",
        1,
        r#"
assert(result.frame.open_valid == true)
assert(result.frame.open_base == 0 and result.frame.top == 0)
assert(rt.read_reg(result.frame, 0) == nil)
"#,
    );

    let padded = vararg(
        vec![inst(Opcode::Vararg, 0, 4, 0), return_none()],
        Vec::new(),
        3,
    );
    check_fixture(
        &padded,
        "",
        "10, 20",
        2,
        r#"
assert(rt.read_reg(result.frame, 0) == 10)
assert(rt.read_reg(result.frame, 1) == 20)
assert(rt.read_reg(result.frame, 2) == nil)
assert(result.frame.open_base == 0 and result.frame.top == 3)
assert(result.frame.open_valid == true)
"#,
    );

    let truncated = vararg(
        vec![inst(Opcode::Vararg, 0, 3, 0), return_none()],
        Vec::new(),
        2,
    );
    check_fixture(
        &truncated,
        "",
        "10, 20, 30",
        3,
        r#"
assert(rt.read_reg(result.frame, 0) == 10)
assert(rt.read_reg(result.frame, 1) == 20)
assert(result.frame.open_base == 0 and result.frame.top == 2)
assert(result.frame.open_valid == true)
"#,
    );
}

#[test]
fn lua_runtime_executes_setlist_with_nil_holes_and_large_spill() {
    let module = vararg(
        vec![
            inst(Opcode::NewTable, 0, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0), // starting key = 1
            inst(Opcode::Vararg, 2, 0, 0),
            inst(Opcode::SetList, 0, 2, 1),
            return_none(),
        ],
        vec![Constant::Number(1.0)],
        3,
    );
    check_fixture(
        &module,
        "",
        r#"10, nil, "x", 40"#,
        4,
        r#"
assert(result.pc == 4 and result.opcode == 28)
local t = rt.read_reg(result.frame, 0)
assert(t[1] == 10 and t[2] == nil and t[3] == "x" and t[4] == 40 and t[5] == nil)
assert(rt.read_reg(result.frame, 1) == 1)
assert(rt.read_reg(result.frame, 2) == nil)
assert(rt.read_addr(result.frame, 3) == nil)
assert(rt.read_addr(result.frame, 4) == nil)
assert(result.frame.top == 2)
assert(result.frame.open_valid == false)
"#,
    );

    // Zero values preserve existing table fields; one nil removes field 1.
    let zero_one = vararg(
        vec![
            inst(Opcode::NewTable, 0, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0),
            inst_bx(Opcode::LoadK, 3, 1),
            inst(Opcode::SetTable, 0, 1, 3),
            inst(Opcode::Vararg, 2, 0, 0),
            inst(Opcode::SetList, 0, 2, 1),
            return_none(),
        ],
        vec![Constant::Number(1.0), Constant::Number(10.0)],
        4,
    );
    let preserved = format!(
        "{}\n{}",
        "assert(rt.read_reg(result.frame, 0)[1] == 10)",
        "assert(result.frame.top == 2 and result.frame.open_valid == false)"
    );
    check_fixture(&zero_one, "", "", 0, &preserved);
    check_fixture(
        &zero_one,
        "",
        "nil",
        1,
        r#"
local t = rt.read_reg(result.frame, 0)
assert(t[1] == nil)
assert(result.frame.top == 2 and result.frame.open_valid == false)
"#,
    );

    // Large expansion beyond the 255 static-register cap clears all spill.
    let args = (1..=300)
        .map(|index| {
            if index == 5 || index == 150 || index == 300 {
                "nil".to_string()
            } else {
                index.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut checks = String::from(
        r#"
assert(result.pc == 4 and result.opcode == 28)
local t = rt.read_reg(result.frame, 0)
local count = 0
for _ in pairs(t) do count = count + 1 end
assert(count == 297)
"#,
    );
    for index in 1..=300usize {
        let expected = if index == 5 || index == 150 || index == 300 {
            "nil".to_string()
        } else {
            index.to_string()
        };
        checks.push_str(&format!("assert(t[{index}] == {expected})\n"));
    }
    checks.push_str(
        r#"
for addr = 2, 301 do
  assert(rt.read_addr(result.frame, addr) == nil)
end
assert(rt.read_reg(result.frame, 2) == nil)
assert(result.frame.top == 2 and result.frame.open_valid == false)
"#,
    );
    check_fixture(&module, "", &args, 300, &checks);
}

#[test]
fn lua_runtime_setlist_guard_order_keys_and_consumption() {
    let module = vararg(vec![return_none()], Vec::new(), 4);
    let blob = encode_module(&module);
    let driver = r#"
local rt = __artex
local mod = rt.module()
local env = {}
local fn = rt.make(0, {}, env)
local frame = rt.new_frame(mod, 0, fn, {}, {}, 0)
local table_value = {}
rt.write_reg(frame, 0, table_value)
rt.write_reg(frame, 1, "not-a-key")
rt.write_reg(frame, 2, 9)
rt.write_reg(frame, 3, 8)
frame.pc = 5

local function assert_untouched()
  assert(rt.read_reg(frame, 0) == table_value)
  assert(rt.read_reg(frame, 1) == "not-a-key")
  assert(rt.read_reg(frame, 2) == 9)
  assert(rt.read_reg(frame, 3) == 8)
  local count = 0
  for _ in pairs(table_value) do count = count + 1 end
  assert(count == 0)
end

-- Placement is checked first and precedes all guards/mutation.
for _, operands in ipairs({ {2, 2, 1}, {0, 2, 2}, {1, 2, 1} }) do
  local ok, err = pcall(rt.setlist, frame, operands[1], operands[2], operands[3])
  assert(not ok and err == "artex vm: invalid bytecode: SETLIST operands", tostring(err))
  assert_untouched()
end

-- Active guard precedes base mismatch, underflow and key validation.
local ok, err = pcall(rt.setlist, frame, 0, 2, 1)
assert(not ok and err == "artex vm: invalid bytecode: no active open range", tostring(err))
assert_untouched()

rt.arm_open(frame, 3, 1)
ok, err = pcall(rt.setlist, frame, 0, 2, 1)
assert(not ok and err == "artex vm: invalid bytecode: open range base mismatch", tostring(err))
assert_untouched()
assert(frame.open_valid == true and frame.open_base == 3 and frame.top == 4)

frame.open_valid = true
frame.open_base = 2
frame.top = 1
ok, err = pcall(rt.setlist, frame, 0, 2, 1)
assert(not ok and err == "artex vm: invalid bytecode: open range underflow", tostring(err))
assert_untouched()
assert(frame.open_valid == true and frame.open_base == 2 and frame.top == 1)

-- Invalid keys fail before any write/clear and leave the range active.
rt.arm_open(frame, 2, 2)
local invalid_keys = { "1", true, 0, -1, 1.5, math.huge, -math.huge, 0 / 0 }
for _, key in ipairs(invalid_keys) do
  rt.write_reg(frame, 1, key)
  ok, err = pcall(rt.setlist, frame, 0, 2, 1)
  assert(not ok and err == "artex vm: invalid bytecode: SETLIST base", tostring(err))
  local current_key = rt.read_reg(frame, 1)
  if key == key then
    assert(current_key == key)
  else
    assert(current_key ~= current_key)
  end
  assert(rt.read_reg(frame, 2) == 9 and rt.read_reg(frame, 3) == 8)
  local count = 0
  for _ in pairs(table_value) do count = count + 1 end
  assert(count == 0)
  assert(frame.open_valid == true and frame.top == 4)
end
rt.write_reg(frame, 1, nil)
ok, err = pcall(rt.setlist, frame, 0, 2, 1)
assert(not ok and err == "artex vm: invalid bytecode: SETLIST base", tostring(err))

-- A valid key consumes and clears the range, then reuse is rejected.
rt.write_reg(frame, 1, 1)
rt.setlist(frame, 0, 2, 1)
assert(table_value[1] == 9 and table_value[2] == 8)
assert(rt.read_reg(frame, 2) == nil and rt.read_reg(frame, 3) == nil)
assert(frame.top == 2 and frame.open_valid == false)
ok, err = pcall(rt.setlist, frame, 0, 2, 1)
assert(not ok and err == "artex vm: invalid bytecode: no active open range", tostring(err))
assert(table_value[1] == 9 and table_value[2] == 8)

-- An active empty range with a valid key is accepted and consumed.
rt.write_reg(frame, 1, 5)
rt.arm_open(frame, 2, 0)
rt.setlist(frame, 0, 2, 1)
assert(table_value[5] == nil)
assert(frame.top == 2 and frame.open_valid == false)
print("ok")
"#;
    assert_eq!(run_runtime_driver(&blob, driver).trim(), "ok");
}

#[test]
fn lua_runtime_setlist_program_error_paths() {
    let no_active = simple(
        vec![
            inst(Opcode::NewTable, 0, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0),
            inst(Opcode::SetList, 0, 2, 1),
            return_none(),
        ],
        vec![Constant::Number(1.0)],
        3,
    );
    check_fixture_error(
        &no_active,
        "",
        "",
        0,
        "artex vm: invalid bytecode: no active open range",
        "",
    );

    let base_mismatch = vararg(
        vec![
            inst(Opcode::NewTable, 0, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0),
            inst(Opcode::Vararg, 3, 0, 0),
            inst(Opcode::SetList, 0, 2, 1),
            return_none(),
        ],
        vec![Constant::Number(1.0)],
        4,
    );
    check_fixture_error(
        &base_mismatch,
        "",
        "5, 6",
        2,
        "artex vm: invalid bytecode: open range base mismatch",
        "",
    );

    let invalid_key = vararg(
        vec![
            inst(Opcode::NewTable, 0, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0), // key = 0
            inst(Opcode::Vararg, 2, 0, 0),
            inst(Opcode::SetList, 0, 2, 1),
            return_none(),
        ],
        vec![Constant::Number(0.0)],
        3,
    );
    check_fixture_error(
        &invalid_key,
        "",
        "5",
        1,
        "artex vm: invalid bytecode: SETLIST base",
        "",
    );

    let reuse = vararg(
        vec![
            inst(Opcode::NewTable, 0, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0),
            inst(Opcode::Vararg, 2, 0, 0),
            inst(Opcode::SetList, 0, 2, 1),
            inst(Opcode::SetList, 0, 2, 1),
            return_none(),
        ],
        vec![Constant::Number(1.0)],
        3,
    );
    check_fixture_error(
        &reuse,
        "",
        "7",
        1,
        "artex vm: invalid bytecode: no active open range",
        "",
    );

    let non_table = vararg(
        vec![
            inst_bx(Opcode::LoadK, 0, 0), // number destination
            inst_bx(Opcode::LoadK, 1, 1), // key = 1
            inst(Opcode::Vararg, 2, 0, 0),
            inst(Opcode::SetList, 0, 2, 1),
            return_none(),
        ],
        vec![Constant::Number(5.0), Constant::Number(1.0)],
        3,
    );
    check_fixture_error(
        &non_table,
        "",
        "7",
        1,
        "attempt to index a number value",
        "",
    );
}
