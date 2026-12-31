//! Differential tests comparing the Rust reference interpreter, the real
//! Lua 5.1 runtime template and native Lua 5.1.5.
//!
//! Every fixture is a hand-built v1 module (no AST lowering). The Rust engine
//! and the Lua runtime execute the same blob and must produce identical final
//! frame state and environment effects. Native Lua 5.1.5 runs source-level
//! equivalents of the same operations and must produce identical values and
//! error classes.

mod common;

use std::fmt::Write as _;

use artex_bytecode::{Constant, Opcode, Prototype, RootPrototype};
use artex_vm::{
    table_get, Frame, FunctionRef, Interpreter, LoadedModule, RunOutcome, Table, TableRef, Value,
};
use common::*;

// ---------------------------------------------------------------------------
// Canonical value encoding shared with the Lua drivers
// ---------------------------------------------------------------------------

/// Rust counterpart of C `printf("%.17g", x)` as implemented by the Lua 5.1.5
/// build used for the tests (three-digit exponent form on this platform).
fn format_g17(value: f64) -> String {
    debug_assert!(value.is_finite() && value != 0.0);
    let scientific = format!("{value:.16e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("scientific format");
    let exponent: i32 = exponent.parse().expect("exponent");
    let digits: String = mantissa
        .chars()
        .filter(|ch| *ch != '.' && *ch != '-')
        .collect();
    let trimmed = digits.trim_end_matches('0');
    let trimmed = if trimmed.is_empty() { "0" } else { trimmed };
    let negative = value.is_sign_negative();
    let mut out = String::new();
    if !(-4..17).contains(&exponent) {
        if negative {
            out.push('-');
        }
        out.push(trimmed.as_bytes()[0] as char);
        if trimmed.len() > 1 {
            out.push('.');
            out.push_str(&trimmed[1..]);
        }
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        let abs = exponent.abs();
        if abs < 10 {
            out.push_str("00");
        } else if abs < 100 {
            out.push('0');
        }
        let _ = write!(&mut out, "{abs}");
        out
    } else if exponent < 0 {
        if negative {
            out.push('-');
        }
        out.push_str("0.");
        for _ in 0..(-exponent - 1) {
            out.push('0');
        }
        out.push_str(trimmed);
        out
    } else {
        if negative {
            out.push('-');
        }
        let integer_digits = (exponent + 1) as usize;
        if integer_digits >= trimmed.len() {
            out.push_str(trimmed);
            for _ in 0..(integer_digits - trimmed.len()) {
                out.push('0');
            }
        } else {
            out.push_str(&trimmed[..integer_digits]);
            out.push('.');
            out.push_str(&trimmed[integer_digits..]);
        }
        out
    }
}

fn encode_number(value: f64) -> String {
    if value.is_nan() {
        "n:nan".to_string()
    } else if value == f64::INFINITY {
        "n:inf".to_string()
    } else if value == f64::NEG_INFINITY {
        "n:-inf".to_string()
    } else if value == 0.0 {
        if value.is_sign_negative() {
            "n:-0".to_string()
        } else {
            "n:0".to_string()
        }
    } else {
        format!("n:{}", format_g17(value))
    }
}

fn encode_value(value: &Value) -> String {
    match value {
        Value::Nil => "nil".to_string(),
        Value::Boolean(flag) => format!("b:{}", u8::from(*flag)),
        Value::Number(number) => encode_number(*number),
        Value::String(bytes) => {
            let mut out = String::from("s:");
            for byte in bytes.iter() {
                let _ = write!(&mut out, "{byte:02x}");
            }
            out
        }
        other => format!("t:{}", other.type_name()),
    }
}

/// Lua helper functions embedded in every driver. `enc` mirrors
/// `encode_value`; `classify` reduces host error messages to stable classes,
/// because Lua 5.1 variable-name annotations differ between native code and
/// table-slot accesses in the runtime.
const LUA_HELPERS: &str = r#"
local function enc(v)
  local t = type(v)
  if t == "nil" then
    return "nil"
  elseif t == "boolean" then
    if v then return "b:1" else return "b:0" end
  elseif t == "number" then
    if v ~= v then return "n:nan" end
    if v == math.huge then return "n:inf" end
    if v == -math.huge then return "n:-inf" end
    if v == 0 then
      if 1 / v < 0 then return "n:-0" else return "n:0" end
    end
    return "n:" .. string.format("%.17g", v)
  elseif t == "string" then
    local parts = {}
    for i = 1, #v do
      parts[i] = string.format("%02x", string.byte(v, i))
    end
    return "s:" .. table.concat(parts)
  else
    return "t:" .. t
  end
end

local function classify(msg)
  if string.find(msg, "attempt to perform arithmetic", 1, true) then
    return "arithmetic"
  elseif string.find(msg, "attempt to concatenate", 1, true) then
    return "concat"
  elseif string.find(msg, "attempt to compare", 1, true) then
    return "compare"
  elseif string.find(msg, "attempt to get length", 1, true) then
    return "length"
  elseif string.find(msg, "attempt to index", 1, true) then
    return "index"
  elseif string.find(msg, "'for' ", 1, true) and string.find(msg, "must be a number", 1, true) then
    return "for_number"
  else
    return "other"
  end
end
"#;

// ---------------------------------------------------------------------------
// Environments
// ---------------------------------------------------------------------------

fn setup_none(_env: &TableRef) {}

fn setup_plain_globals(env: &TableRef) {
    let mut table = env.borrow_mut();
    table
        .raw_set(Value::from_text("x"), Value::Number(10.0))
        .unwrap();
    table
        .raw_set(Value::from_text("name"), Value::from_text("abc"))
        .unwrap();
}

const SETUP_PLAIN_GLOBALS_LUA: &str = r#"
env.x = 10
env.name = "abc"
"#;

/// Environment whose `__index`/`__newindex` metamethods are Rust host
/// functions with semantics identical to the Lua setup below.
fn setup_metatable_globals(env: &TableRef) {
    let index = FunctionRef::host(|args| {
        let key = args.get(1).and_then(Value::as_bytes);
        let value = match key {
            Some(b"x") => Value::Number(41.0),
            Some(b"missing") => Value::from_text("fallback"),
            _ => Value::Nil,
        };
        Ok(vec![value])
    });
    let target = env.clone();
    let newindex = FunctionRef::host(move |args| {
        let key = args.get(1).cloned().unwrap_or(Value::Nil);
        let value = args.get(2).cloned().unwrap_or(Value::Nil);
        if let Some(bytes) = key.as_bytes() {
            let mut stored = b"stored_".to_vec();
            stored.extend_from_slice(bytes);
            target.borrow_mut().raw_set(Value::string(stored), value)?;
        }
        Ok(Vec::new())
    });
    let metatable = Table::new();
    {
        let mut table = metatable.borrow_mut();
        table
            .raw_set(Value::from_text("__index"), Value::Function(index))
            .unwrap();
        table
            .raw_set(Value::from_text("__newindex"), Value::Function(newindex))
            .unwrap();
    }
    env.borrow_mut().set_metatable(Some(metatable));
}

const SETUP_METATABLE_GLOBALS_LUA: &str = r#"
setmetatable(env, {
  __index = function(_, k)
    if k == "x" then
      return 41
    elseif k == "missing" then
      return "fallback"
    end
  end,
  __newindex = function(_, k, v)
    rawset(env, "stored_" .. k, v)
  end,
})
"#;

// ---------------------------------------------------------------------------
// Differential case description
// ---------------------------------------------------------------------------

struct DiffCase {
    name: &'static str,
    module: artex_bytecode::Module,
    max_registers: usize,
    setup_lua: &'static str,
    setup_rust: fn(&TableRef),
    env_keys: &'static [&'static str],
    args_lua: &'static str,
    args_rust: fn() -> Vec<Value>,
    native_prelude: &'static str,
    /// Lua expressions producing the native values for `check_registers`, in
    /// the same order.
    native_registers: &'static [&'static str],
    check_registers: &'static [usize],
}

fn no_args() -> Vec<Value> {
    Vec::new()
}

fn lua_literal_string(bytes: &[u8]) -> String {
    lua_literal(bytes)
}

fn env_print_lua(keys: &[&str]) -> String {
    let mut out = String::new();
    for key in keys {
        let literal = lua_literal_string(key.as_bytes());
        let _ = writeln!(
            &mut out,
            "print(\"env:\" .. {literal} .. \"=\" .. enc(env[{literal}]))"
        );
    }
    out
}

fn args_table_lua(args_lua: &str) -> String {
    if args_lua.trim().is_empty() {
        "{}".to_string()
    } else {
        format!("{{{args_lua}}}")
    }
}

fn rust_trace(case: &DiffCase, env: &TableRef) -> String {
    let blob = encode_module(&case.module);
    let loaded = LoadedModule::decode(&blob).expect("differential fixture must load");
    let interpreter = Interpreter::new(loaded);
    let function = FunctionRef::root(0, env.clone());
    let args = (case.args_rust)();
    let outcome = interpreter
        .execute_function(&function, &args)
        .expect("supported differential fixture must run");
    let (opcode, pc) = match &outcome {
        RunOutcome::Unsupported { opcode, pc, .. } => (*opcode, *pc),
        RunOutcome::Error { error, .. } => {
            panic!("fixture {} failed in Rust: {error}", case.name)
        }
    };
    let snapshot = outcome.snapshot();
    assert_eq!(snapshot.pc, pc, "snapshot pc matches stopped pc");
    assert!(snapshot.spill.is_empty(), "fixtures do not use spill yet");
    let mut out = format!(
        "header:status=unsupported,pc={},opcode={},frame_pc={},open_valid={},open_base={},top={},nvarargs={}\n",
        pc,
        opcode.code(),
        snapshot.pc,
        snapshot.open_valid,
        snapshot.open_base,
        snapshot.top,
        snapshot.nvarargs
    );
    for (index, value) in snapshot.regs.iter().take(case.max_registers).enumerate() {
        let _ = writeln!(&mut out, "reg:{}={}", index, encode_value(value));
    }
    for key in case.env_keys {
        let value = table_get(env, &Value::from_text(key)).expect("environment read");
        let _ = writeln!(&mut out, "env:{}={}", key, encode_value(&value));
    }
    out
}

fn lua_runtime_trace(case: &DiffCase) -> String {
    let blob = encode_module(&case.module);
    let env_prints = env_print_lua(case.env_keys);
    let driver = format!(
        r#"
local rt = __artex
{helpers}
local mod = rt.module()
local env = {{}}
{setup}
local fn = rt.make(0, {{}}, env)
local result = rt.exec_root(mod, 0, fn, {{}}, {args_table}, {nargs})
assert(result.status == "unsupported", "unexpected status " .. tostring(result.status))
print("header:status=" .. result.status
  .. ",pc=" .. result.pc
  .. ",opcode=" .. result.opcode
  .. ",frame_pc=" .. result.frame.pc
  .. ",open_valid=" .. tostring(result.frame.open_valid)
  .. ",open_base=" .. result.frame.open_base
  .. ",top=" .. result.frame.top
  .. ",nvarargs=" .. result.frame.nvarargs)
for i = 0, {last_reg} do
  print("reg:" .. i .. "=" .. enc(rt.read_reg(result.frame, i)))
end
{env_prints}
"#,
        helpers = LUA_HELPERS,
        setup = case.setup_lua,
        args_table = args_table_lua(case.args_lua),
        nargs = (case.args_rust)().len(),
        last_reg = case.max_registers - 1,
        env_prints = env_prints,
    );
    run_runtime_driver(&blob, &driver)
}

fn native_trace(case: &DiffCase) -> String {
    let mut script = String::from(LUA_HELPERS);
    script.push_str("\nlocal env = {}\n");
    script.push_str(case.setup_lua);
    script.push('\n');
    script.push_str(case.native_prelude);
    script.push('\n');
    for key in case.env_keys {
        let literal = lua_literal_string(key.as_bytes());
        let _ = writeln!(
            &mut script,
            "print(\"env:\" .. {literal} .. \"=\" .. enc(env[{literal}]))"
        );
    }
    for expression in case.native_registers {
        let _ = writeln!(&mut script, "print(enc({expression}))");
    }
    run_lua(&script)
}

#[test]
fn lua_17g_number_format_matches_native_lua() {
    let values = [
        7.0,
        -3.0,
        0.25,
        1.5,
        10.0,
        1e14,
        f64::from_bits(1),
        123456789012345.0,
        1.0 / 3.0,
        6.02214076e23,
        0.1,
        1e-5,
        1e5,
        1e16,
        1e17,
        1e100,
        1e-100,
        f64::MAX,
    ];
    let mut script = String::from(LUA_HELPERS);
    script.push('\n');
    for value in values {
        let _ = writeln!(&mut script, "print(enc({:?}))", value);
    }
    let output = run_lua(&script);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), values.len());
    for (line, value) in lines.iter().zip(values.iter()) {
        assert_eq!(*line, encode_number(*value), "value {value:?}");
    }
}

fn assert_case(case: &DiffCase) {
    let rust_env = Table::new();
    (case.setup_rust)(&rust_env);

    let rust = rust_trace(case, &rust_env);
    let lua = lua_runtime_trace(case);
    assert_eq!(
        rust, lua,
        "Rust vs Lua runtime trace mismatch for case {}",
        case.name
    );

    // Native Lua equivalence: environment lines followed by checked
    // registers, in canonical encoding.
    let native = native_trace(case);
    let native_lines: Vec<&str> = native.lines().collect();
    let mut expected_lines: Vec<String> = Vec::new();
    for key in case.env_keys {
        let value = table_get(&rust_env, &Value::from_text(key)).expect("environment read");
        expected_lines.push(format!("env:{key}={}", encode_value(&value)));
    }
    // Re-run Rust to obtain the register snapshot for the native comparison.
    let blob = encode_module(&case.module);
    let loaded = LoadedModule::decode(&blob).expect("fixture loads");
    let interpreter = Interpreter::new(loaded);
    let function = FunctionRef::root(0, rust_env.clone());
    let outcome = interpreter
        .execute_function(&function, &(case.args_rust)())
        .expect("fixture runs");
    let snapshot = outcome.snapshot();
    for index in case.check_registers {
        expected_lines.push(encode_value(&snapshot.regs[*index]));
    }
    assert_eq!(
        native_lines,
        expected_lines
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        "native Lua vs Rust values mismatch for case {}",
        case.name
    );
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn arithmetic_case() -> DiffCase {
    let module = simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0), // 7
            inst_bx(Opcode::LoadK, 1, 1), // 2
            inst_bx(Opcode::LoadK, 8, 2), // 10
            inst_bx(Opcode::LoadK, 9, 3), // -3
            inst(Opcode::Add, 2, 0, 1),
            inst(Opcode::Sub, 3, 0, 8),
            inst(Opcode::Mul, 4, 0, 9),
            inst(Opcode::Div, 5, 0, 1),
            inst(Opcode::Mod, 6, 0, 9),
            inst(Opcode::Pow, 7, 1, 8),
            inst(Opcode::Unm, 10, 9, 0),
            return_none(),
        ],
        vec![
            Constant::Number(7.0),
            Constant::Number(2.0),
            Constant::Number(10.0),
            Constant::Number(-3.0),
        ],
        11,
    );
    DiffCase {
        name: "arithmetic_unary",
        module,
        max_registers: 11,
        setup_lua: "",
        setup_rust: setup_none,
        env_keys: &[],
        args_lua: "",
        args_rust: no_args,
        native_prelude: r#"
local r2 = 7 + 2
local r3 = 7 - 10
local r4 = 7 * (-3)
local r5 = 7 / 2
local r6 = 7 % (-3)
local r7 = 2 ^ 10
local r10 = -(-3)
"#,
        native_registers: &["r2", "r3", "r4", "r5", "r6", "r7", "r10"],
        check_registers: &[2, 3, 4, 5, 6, 7, 10],
    }
}

fn logic_comparison_case() -> DiffCase {
    let module = simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),  // 1
            inst_bx(Opcode::LoadK, 1, 1),  // 2
            inst_bx(Opcode::LoadK, 2, 2),  // "1"
            inst_bx(Opcode::LoadK, 3, 3),  // true
            inst_bx(Opcode::LoadK, 4, 4),  // false
            inst(Opcode::Eq, 5, 0, 1),     // false
            inst(Opcode::Ne, 6, 0, 2),     // true
            inst(Opcode::Lt, 7, 0, 1),     // true
            inst(Opcode::Le, 8, 1, 1),     // true
            inst(Opcode::Eq, 9, 0, 2),     // false (number vs string)
            inst(Opcode::Not, 10, 4, 0),   // true
            inst(Opcode::Not, 11, 0, 0),   // false
            inst(Opcode::Eq, 12, 4, 4),    // true
            inst_bx(Opcode::LoadK, 13, 5), // "a"
            inst_bx(Opcode::LoadK, 14, 6), // "b"
            inst(Opcode::Lt, 15, 13, 14),  // true
            return_none(),
        ],
        vec![
            Constant::Number(1.0),
            Constant::Number(2.0),
            Constant::String(b"1".to_vec()),
            Constant::Boolean(true),
            Constant::Boolean(false),
            Constant::String(b"a".to_vec()),
            Constant::String(b"b".to_vec()),
        ],
        16,
    );
    DiffCase {
        name: "logic_comparisons",
        module,
        max_registers: 16,
        setup_lua: "",
        setup_rust: setup_none,
        env_keys: &[],
        args_lua: "",
        args_rust: no_args,
        native_prelude: r#"
local r5 = (1 == 2)
local r6 = (1 ~= "1")
local r7 = (1 < 2)
local r8 = (2 <= 2)
local r9 = (1 == "1")
local r10 = not false
local r11 = not 1
local r12 = (false == false)
local r15 = ("a" < "b")
"#,
        native_registers: &["r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r15"],
        check_registers: &[5, 6, 7, 8, 9, 10, 11, 12, 15],
    }
}

fn concat_case() -> DiffCase {
    let module = simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0), // "n="
            inst_bx(Opcode::LoadK, 1, 1), // 1.5
            inst_bx(Opcode::LoadK, 2, 2), // "!"
            inst(Opcode::Concat, 3, 0, 1),
            inst(Opcode::Concat, 4, 3, 2),
            inst_bx(Opcode::LoadK, 5, 3), // 1e14
            inst_bx(Opcode::LoadK, 6, 4), // ""
            inst(Opcode::Concat, 7, 5, 6),
            inst_bx(Opcode::LoadK, 8, 5), // "a\0"
            inst_bx(Opcode::LoadK, 9, 6), // "b"
            inst(Opcode::Concat, 10, 8, 9),
            inst_bx(Opcode::LoadK, 11, 7), // "x"
            inst_bx(Opcode::LoadK, 12, 8), // 42
            inst(Opcode::Concat, 13, 11, 12),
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
            Constant::String(b"x".to_vec()),
            Constant::Number(42.0),
        ],
        14,
    );
    DiffCase {
        name: "concat_formatting",
        module,
        max_registers: 14,
        setup_lua: "",
        setup_rust: setup_none,
        env_keys: &[],
        args_lua: "",
        args_rust: no_args,
        native_prelude: r#"
local r4 = "n=" .. 1.5 .. "!"
local r7 = 1e14 .. ""
local r10 = "a\0" .. "b"
local r13 = "x" .. 42
"#,
        native_registers: &["r4", "r7", "r10", "r13"],
        check_registers: &[4, 7, 10, 13],
    }
}

fn globals_plain_case() -> DiffCase {
    let module = simple_module(
        vec![
            inst_bx(Opcode::GetGlobal, 0, 0), // "x"
            inst_bx(Opcode::GetGlobal, 1, 1), // "name"
            inst(Opcode::Add, 2, 0, 0),
            inst_bx(Opcode::SetGlobal, 2, 2), // "out" = 20
            inst_bx(Opcode::GetGlobal, 3, 2), // "out"
            inst_bx(Opcode::SetGlobal, 1, 3), // "copy" = "abc"
            return_none(),
        ],
        vec![
            Constant::String(b"x".to_vec()),
            Constant::String(b"name".to_vec()),
            Constant::String(b"out".to_vec()),
            Constant::String(b"copy".to_vec()),
        ],
        4,
    );
    DiffCase {
        name: "globals_plain_dynamic",
        module,
        max_registers: 4,
        setup_lua: SETUP_PLAIN_GLOBALS_LUA,
        setup_rust: setup_plain_globals,
        env_keys: &["out", "copy"],
        args_lua: "",
        args_rust: no_args,
        native_prelude: r#"
local x = env.x
local name = env.name
local sum = x + x
env.out = sum
local out = env.out
env.copy = name
"#,
        native_registers: &["x", "name", "sum", "out"],
        check_registers: &[0, 1, 2, 3],
    }
}

fn globals_metatable_case() -> DiffCase {
    let module = simple_module(
        vec![
            inst_bx(Opcode::GetGlobal, 0, 0), // "x" -> __index 41
            inst_bx(Opcode::GetGlobal, 1, 1), // "missing" -> "fallback"
            inst_bx(Opcode::SetGlobal, 0, 2), // "answer" -> __newindex
            inst_bx(Opcode::GetGlobal, 2, 3), // "stored_answer" -> 41
            return_none(),
        ],
        vec![
            Constant::String(b"x".to_vec()),
            Constant::String(b"missing".to_vec()),
            Constant::String(b"answer".to_vec()),
            Constant::String(b"stored_answer".to_vec()),
        ],
        3,
    );
    DiffCase {
        name: "globals_metatable_dynamic",
        module,
        max_registers: 3,
        setup_lua: SETUP_METATABLE_GLOBALS_LUA,
        setup_rust: setup_metatable_globals,
        env_keys: &["answer", "stored_answer"],
        args_lua: "",
        args_rust: no_args,
        native_prelude: r#"
local x = env.x
local missing = env.missing
env.answer = x
local stored = env.stored_answer
"#,
        native_registers: &["x", "missing", "stored"],
        check_registers: &[0, 1, 2],
    }
}

fn special_numbers_case() -> DiffCase {
    let nan = f64::from_bits(0x7ff8_0000_0000_1234);
    let module = simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0), // -0.0
            inst_bx(Opcode::LoadK, 1, 1), // +inf
            inst_bx(Opcode::LoadK, 2, 2), // -inf
            inst_bx(Opcode::LoadK, 3, 3), // smallest subnormal
            inst_bx(Opcode::LoadK, 4, 4), // max finite
            inst_bx(Opcode::LoadK, 5, 5), // 0.0
            inst(Opcode::Div, 6, 5, 5),   // NaN
            inst_bx(Opcode::LoadK, 7, 6), // NaN constant
            return_none(),
        ],
        vec![
            Constant::Number(-0.0),
            Constant::Number(f64::INFINITY),
            Constant::Number(f64::NEG_INFINITY),
            Constant::Number(f64::from_bits(1)),
            Constant::Number(f64::MAX),
            Constant::Number(0.0),
            Constant::Number(nan),
        ],
        8,
    );
    DiffCase {
        name: "special_numbers",
        module,
        max_registers: 8,
        setup_lua: "",
        setup_rust: setup_none,
        env_keys: &[],
        args_lua: "",
        args_rust: no_args,
        native_prelude: r#"
local function negzero()
  local z = 0
  return -z
end
local r0 = negzero()
local r1 = 1 / 0
local r2 = -1 / 0
local r3 = 2 ^ -1074
local r4 = 1.7976931348623157e308
local r5 = 0
local r6 = 0 / 0
local r7 = 0 / 0
"#,
        native_registers: &["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7"],
        check_registers: &[0, 1, 2, 3, 4, 5, 6, 7],
    }
}

fn args_case() -> DiffCase {
    let module = module_with_prototypes(
        Vec::new(),
        vec![Prototype {
            param_count: 2,
            is_vararg: true,
            max_registers: 4,
            upvalues: Vec::new(),
            code: vec![inst(Opcode::Add, 2, 0, 1), return_none()],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    );
    DiffCase {
        name: "params_varargs",
        module,
        max_registers: 4,
        setup_lua: "",
        setup_rust: setup_none,
        env_keys: &[],
        args_lua: "10, 5, \"extra\", nil",
        args_rust: || {
            vec![
                Value::Number(10.0),
                Value::Number(5.0),
                Value::from_text("extra"),
                Value::Nil,
            ]
        },
        native_prelude: r#"
local r0 = 10
local r1 = 5
local r2 = r0 + r1
local r3 = nil
"#,
        native_registers: &["r0", "r1", "r2", "r3"],
        check_registers: &[0, 1, 2, 3],
    }
}

fn table_case() -> DiffCase {
    let module = simple_module(
        vec![
            inst(Opcode::NewTable, 0, 0, 0),
            inst_bx(Opcode::LoadK, 1, 0), // "a"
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
            Constant::String(b"a".to_vec()),
            Constant::Number(7.0),
            Constant::String(b"missing".to_vec()),
            Constant::Number(1.0),
            Constant::Number(8.0),
        ],
        9,
    );
    DiffCase {
        name: "table_get_set",
        module,
        max_registers: 9,
        setup_lua: "",
        setup_rust: setup_none,
        env_keys: &[],
        args_lua: "",
        args_rust: no_args,
        native_prelude: r#"
local r0 = {}
local r1 = "a"
local r2 = 7
r0[r1] = r2
local r3 = r0[r1]
local r4 = "missing"
local r5 = r0[r4]
local r6 = 1
local r7 = 8
r0[r6] = r7
local r8 = r0[r6]
"#,
        native_registers: &["r0", "r3", "r5", "r8"],
        check_registers: &[0, 3, 5, 8],
    }
}

fn control_flow_case() -> DiffCase {
    let module = simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0), // false
            inst_bx(Opcode::LoadK, 1, 1), // "left"
            inst(Opcode::Move, 2, 0, 0),
            inst_sbx(Opcode::JmpIfNot, 2, 1),
            inst(Opcode::Move, 2, 1, 0),
            inst_bx(Opcode::LoadK, 3, 2), // 0 (truthy)
            inst_bx(Opcode::LoadK, 4, 3), // "right"
            inst(Opcode::Move, 5, 3, 0),
            inst_sbx(Opcode::JmpIfNot, 5, 1),
            inst(Opcode::Move, 5, 4, 0),
            inst_bx(Opcode::LoadK, 6, 0), // false
            inst(Opcode::Move, 7, 6, 0),
            inst_sbx(Opcode::JmpIf, 7, 1),
            inst(Opcode::Move, 7, 4, 0),
            inst_bx(Opcode::LoadK, 8, 4), // true
            inst(Opcode::Move, 9, 8, 0),
            inst_sbx(Opcode::JmpIf, 9, 1),
            inst(Opcode::Move, 9, 4, 0),
            inst_sbx(Opcode::Jmp, 0, 1),
            inst_bx(Opcode::LoadK, 0, 3), // skipped
            return_none(),
        ],
        vec![
            Constant::Boolean(false),
            Constant::String(b"left".to_vec()),
            Constant::Number(0.0),
            Constant::String(b"right".to_vec()),
            Constant::Boolean(true),
        ],
        10,
    );
    DiffCase {
        name: "jumps_and_or",
        module,
        max_registers: 10,
        setup_lua: "",
        setup_rust: setup_none,
        env_keys: &[],
        args_lua: "",
        args_rust: no_args,
        native_prelude: r#"
local r0 = false
local r1 = "left"
local r2 = r0 and r1
local r3 = 0
local r4 = "right"
local r5 = r3 and r4
local r6 = false
local r7 = r6 or r4
local r8 = true
local r9 = r8 or r4
"#,
        native_registers: &["r0", "r2", "r5", "r7", "r9"],
        check_registers: &[0, 2, 5, 7, 9],
    }
}

fn numeric_for_case(
    name: &'static str,
    init: Constant,
    limit: Constant,
    step: Constant,
    native_prelude: &'static str,
) -> DiffCase {
    let module = simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst_bx(Opcode::LoadK, 2, 2),
            inst_bx(Opcode::LoadK, 3, 3),
            inst_sbx(Opcode::ForPrep, 0, 2),
            inst(Opcode::Add, 3, 3, 0),
            inst_sbx(Opcode::ForLoop, 0, -2),
            return_none(),
        ],
        vec![init, limit, step, Constant::Number(0.0)],
        4,
    );
    DiffCase {
        name,
        module,
        max_registers: 4,
        setup_lua: "",
        setup_rust: setup_none,
        env_keys: &[],
        args_lua: "",
        args_rust: no_args,
        native_prelude,
        native_registers: &["r3"],
        check_registers: &[3],
    }
}

#[test]
fn differential_rust_lua_runtime_and_native_lua_supported_fixtures() {
    let cases = [
        arithmetic_case(),
        logic_comparison_case(),
        concat_case(),
        globals_plain_case(),
        globals_metatable_case(),
        special_numbers_case(),
        args_case(),
        table_case(),
        control_flow_case(),
        numeric_for_case(
            "numeric_for_positive",
            Constant::Number(1.0),
            Constant::Number(3.0),
            Constant::Number(1.0),
            "local r3 = 0\nfor i = 1, 3, 1 do r3 = r3 + i end\n",
        ),
        numeric_for_case(
            "numeric_for_negative",
            Constant::Number(3.0),
            Constant::Number(1.0),
            Constant::Number(-1.0),
            "local r3 = 0\nfor i = 3, 1, -1 do r3 = r3 + i end\n",
        ),
        numeric_for_case(
            "numeric_for_zero_step",
            Constant::Number(1.0),
            Constant::Number(3.0),
            Constant::Number(0.0),
            "local r3 = 0\nfor i = 1, 3, 0 do r3 = r3 + i end\n",
        ),
        numeric_for_case(
            "numeric_for_strings",
            Constant::String(b" 1 ".to_vec()),
            Constant::String(b"3".to_vec()),
            Constant::String(b"0x1".to_vec()),
            "local r3 = 0\nfor i = \" 1 \", \"3\", \"0x1\" do r3 = r3 + i end\n",
        ),
    ];
    for case in &cases {
        assert_case(case);
    }
}

// ---------------------------------------------------------------------------
// Error differential cases
// ---------------------------------------------------------------------------

struct ErrorCase {
    name: &'static str,
    module: artex_bytecode::Module,
    setup_lua: &'static str,
    setup_rust: fn(&TableRef),
    env_keys: &'static [&'static str],
    native_body: &'static str,
}

fn classify_message(message: &str) -> &'static str {
    if message.contains("attempt to perform arithmetic") {
        "arithmetic"
    } else if message.contains("attempt to concatenate") {
        "concat"
    } else if message.contains("attempt to compare") {
        "compare"
    } else if message.contains("attempt to get length") {
        "length"
    } else if message.contains("attempt to index") {
        "index"
    } else if message.contains("'for' ") && message.contains("must be a number") {
        "for_number"
    } else {
        "other"
    }
}

fn rust_error_trace(case: &ErrorCase) -> String {
    let blob = encode_module(&case.module);
    let loaded = LoadedModule::decode(&blob).expect("error fixture loads");
    let interpreter = Interpreter::new(loaded);
    let env = Table::new();
    (case.setup_rust)(&env);
    let function = FunctionRef::root(0, env.clone());
    let outcome = interpreter
        .execute_function(&function, &[])
        .expect("error fixture executes");
    let RunOutcome::Error { error, snapshot } = outcome else {
        panic!("error fixture {} did not fail", case.name);
    };
    // The structured Rust class and the Lua/native message classifier must
    // agree for every error fixture.
    assert_eq!(
        error.class(),
        classify_message(&error.to_string()),
        "Rust error class disagrees with message for {}",
        case.name
    );
    let mut out = format!("class:{}\n", error.class());
    for key in case.env_keys {
        let value = table_get(&snapshot.environment, &Value::from_text(key)).expect("env read");
        let _ = writeln!(&mut out, "env:{}={}", key, encode_value(&value));
    }
    out
}

fn lua_runtime_error_trace(case: &ErrorCase) -> String {
    let blob = encode_module(&case.module);
    let env_prints = env_print_lua(case.env_keys);
    let driver = format!(
        r#"
local rt = __artex
{helpers}
local mod = rt.module()
local env = {{}}
{setup}
local fn = rt.make(0, {{}}, env)
local ok, err = pcall(function()
  return rt.exec_root(mod, 0, fn, {{}}, {{}}, 0)
end)
assert(not ok, "error fixture did not fail")
print("class:" .. classify(tostring(err)))
{env_prints}
"#,
        helpers = LUA_HELPERS,
        setup = case.setup_lua,
        env_prints = env_prints,
    );
    run_runtime_driver(&blob, &driver)
}

fn native_error_trace(case: &ErrorCase) -> String {
    let mut script = String::from(LUA_HELPERS);
    script.push_str("\nlocal env = {}\n");
    script.push_str(case.setup_lua);
    script.push_str("\nlocal ok, err = pcall(function()\n");
    script.push_str(case.native_body);
    script.push_str("\nend)\nassert(not ok, \"native fixture did not fail\")\nprint(\"class:\" .. classify(tostring(err)))\n");
    for key in case.env_keys {
        let literal = lua_literal_string(key.as_bytes());
        let _ = writeln!(
            &mut script,
            "print(\"env:\" .. {literal} .. \"=\" .. enc(env[{literal}]))"
        );
    }
    run_lua(&script)
}

#[test]
fn differential_rust_lua_runtime_and_native_lua_error_cases() {
    let cases = [
        ErrorCase {
            name: "arithmetic_nil",
            module: simple_module(
                vec![
                    inst_bx(Opcode::LoadK, 0, 0),
                    inst(Opcode::Add, 1, 0, 2),
                    return_none(),
                ],
                vec![Constant::Number(1.0)],
                3,
            ),
            setup_lua: "",
            setup_rust: setup_none,
            env_keys: &[],
            native_body: "local a = 1\nlocal b\nlocal c = a + b",
        },
        ErrorCase {
            name: "concat_nil",
            module: simple_module(
                vec![
                    inst_bx(Opcode::LoadK, 0, 0),
                    inst(Opcode::Concat, 1, 0, 2),
                    return_none(),
                ],
                vec![Constant::String(b"x".to_vec())],
                3,
            ),
            setup_lua: "",
            setup_rust: setup_none,
            env_keys: &[],
            native_body: "local a = \"x\"\nlocal b\nlocal c = a .. b",
        },
        ErrorCase {
            name: "compare_string_number",
            module: simple_module(
                vec![
                    inst_bx(Opcode::LoadK, 0, 0),
                    inst_bx(Opcode::LoadK, 1, 1),
                    inst(Opcode::Lt, 2, 0, 1),
                    return_none(),
                ],
                vec![Constant::String(b"a".to_vec()), Constant::Number(1.0)],
                3,
            ),
            setup_lua: "",
            setup_rust: setup_none,
            env_keys: &[],
            native_body: "local a = \"a\"\nlocal b = 1\nlocal c = a < b",
        },
        ErrorCase {
            name: "length_boolean",
            module: simple_module(
                vec![
                    inst_bx(Opcode::LoadK, 0, 0),
                    inst(Opcode::Len, 1, 0, 0),
                    return_none(),
                ],
                vec![Constant::Boolean(true)],
                2,
            ),
            setup_lua: "",
            setup_rust: setup_none,
            env_keys: &[],
            native_body: "local a = true\nlocal c = #a",
        },
        ErrorCase {
            name: "arithmetic_after_setglobal",
            module: simple_module(
                vec![
                    inst_bx(Opcode::LoadK, 0, 0),
                    inst_bx(Opcode::SetGlobal, 0, 1),
                    inst(Opcode::Add, 1, 0, 2),
                    return_none(),
                ],
                vec![Constant::Number(5.0), Constant::String(b"out".to_vec())],
                3,
            ),
            setup_lua: "",
            setup_rust: setup_none,
            env_keys: &["out"],
            native_body: "local a = 5\nenv.out = a\nlocal b\nlocal c = a + b",
        },
        ErrorCase {
            name: "gettable_number",
            module: simple_module(
                vec![
                    inst_bx(Opcode::LoadK, 0, 0),
                    inst_bx(Opcode::LoadK, 1, 1),
                    inst(Opcode::GetTable, 2, 0, 1),
                    return_none(),
                ],
                vec![Constant::Number(1.0), Constant::String(b"k".to_vec())],
                3,
            ),
            setup_lua: "",
            setup_rust: setup_none,
            env_keys: &[],
            native_body: "local a = 1\nlocal b = \"k\"\nlocal c = a[b]",
        },
        ErrorCase {
            name: "settable_number",
            module: simple_module(
                vec![
                    inst_bx(Opcode::LoadK, 0, 0),
                    inst_bx(Opcode::LoadK, 1, 1),
                    inst(Opcode::SetTable, 0, 1, 0),
                    return_none(),
                ],
                vec![Constant::Number(1.0), Constant::String(b"k".to_vec())],
                2,
            ),
            setup_lua: "",
            setup_rust: setup_none,
            env_keys: &[],
            native_body: "local a = 1\nlocal b = \"k\"\na[b] = a",
        },
        ErrorCase {
            name: "numeric_for_initial_nil",
            module: simple_module(
                vec![
                    inst_bx(Opcode::LoadK, 1, 0),
                    inst_bx(Opcode::LoadK, 2, 1),
                    inst_sbx(Opcode::ForPrep, 0, 0),
                    return_none(),
                ],
                vec![Constant::Number(3.0), Constant::Number(1.0)],
                3,
            ),
            setup_lua: "",
            setup_rust: setup_none,
            env_keys: &[],
            native_body: "local sum = 0\nfor i = nil, 3, 1 do sum = sum + i end",
        },
    ];
    for case in &cases {
        let rust = rust_error_trace(case);
        let lua = lua_runtime_error_trace(case);
        let native = native_error_trace(case);
        assert_eq!(rust, lua, "Rust vs Lua runtime error trace ({})", case.name);
        assert_eq!(
            native, lua,
            "native Lua vs Lua runtime error trace ({})",
            case.name
        );
    }
}

// ---------------------------------------------------------------------------
// Execution state: open-range expiry and error without partial commit
// ---------------------------------------------------------------------------

#[test]
fn differential_supported_instruction_expires_active_open_range_and_error_is_atomic() {
    // The first supported instruction (ADD) must expire an armed open range in
    // both engines before executing. Lua exposes the frame via exec_root only
    // for fresh frames, so the active-range state is compared through each
    // engine's frame/helper API using the same prepared frame state.
    let module = simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst(Opcode::Add, 1, 0, 0),
            return_none(),
        ],
        vec![Constant::Number(6.0)],
        3,
    );
    let blob = encode_module(&module);

    // Rust: prepare a frame, arm an open range, and run.
    let loaded = LoadedModule::decode(&blob).unwrap();
    let interpreter = Interpreter::new(loaded);
    let env = Table::new();
    let function = FunctionRef::root(0, env.clone());
    let mut frame = Frame::new(0, 3, 0, false, function, &[]);
    frame.arm_open_range(1, 3).unwrap();
    let outcome = interpreter.run_frame(&mut frame);
    let snapshot = outcome.snapshot();
    assert!(matches!(outcome, RunOutcome::Unsupported { pc: 2, .. }));
    assert!(!snapshot.open_valid);
    assert_eq!(snapshot.open_base, 1);
    assert_eq!(snapshot.top, 4);

    // Lua: verify helper arming/expiry, real exec_root range expiry when ADD
    // intervenes between VARARG and SETLIST, and final execution snapshot of
    // the same module.
    let driver = r#"
local rt = __artex
local mod = rt.module()
local env = {}
local fn = rt.make(0, {}, env)
local frame = rt.new_frame(mod, 0, fn, {}, {}, 0)
rt.arm_open(frame, 1, 3)
assert(frame.open_valid == true and frame.open_base == 1 and frame.top == 4)
rt.expire_open(frame)
assert(frame.open_valid == false and frame.open_base == 1 and frame.top == 4)
local result = rt.exec_root(mod, 0, fn, {}, {}, 0)
assert(result.status == "unsupported" and result.pc == 2 and result.opcode == 28)
assert(result.frame.open_valid == false and result.frame.open_base == 0 and result.frame.top == 0)
assert(rt.read_reg(result.frame, 1) == 12)
print("ok")
"#;
    assert_eq!(run_runtime_driver(&blob, driver).trim(), "ok");

    // Real open-range expiry inside runtime.lua: NEWTABLE -> LOADK -> VARARG
    // -> ADD (non-consumer expires active range) -> SETLIST must fail with
    // "no active open range" without mutating the destination table.
    let expiry_module = module_with_prototypes(
        vec![Constant::Number(1.0)],
        vec![Prototype {
            param_count: 0,
            is_vararg: true,
            max_registers: 4,
            upvalues: Vec::new(),
            code: vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::Add, 3, 1, 1),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    );
    let expiry_blob = encode_module(&expiry_module);
    let loaded_expiry = LoadedModule::decode(&expiry_blob).unwrap();
    let rust_expiry = Interpreter::new(loaded_expiry)
        .execute_function(
            &FunctionRef::root(0, Table::new()),
            &[Value::Number(7.0), Value::Number(8.0)],
        )
        .unwrap();
    match rust_expiry {
        RunOutcome::Error { error, snapshot } => {
            assert_eq!(
                error.to_string(),
                "artex vm: invalid bytecode: no active open range"
            );
            assert_eq!(snapshot.pc, 4);
            assert!(!snapshot.open_valid);
            let Value::Table(table) = &snapshot.regs[0] else {
                panic!("expected table in R0");
            };
            assert_eq!(table.borrow().raw_len(), 0);
            assert_eq!(snapshot.regs[3], Value::Number(2.0));
        }
        _ => panic!("expected open-range expiry error in Rust"),
    }
    let expiry_driver = r#"
local rt = __artex
local mod = rt.module()
local env = {}
local fn = rt.make(0, {}, env)
local ok, err = pcall(function()
  rt.exec_root(mod, 0, fn, {}, { 7, 8 }, 2)
end)
assert(not ok)
assert(err == "artex vm: invalid bytecode: no active open range", tostring(err))
print("ok")
"#;
    assert_eq!(run_runtime_driver(&expiry_blob, expiry_driver).trim(), "ok");

    // Error atomicity: a failing ADD must leave its destination untouched and
    // stop at the failing pc in Rust; the real Lua runtime propagates the same
    // error class and leaves prior observable environment writes intact while
    // never committing the failing instruction.
    let error_module = simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::SetGlobal, 0, 1),
            inst(Opcode::Add, 1, 0, 2),
            return_none(),
        ],
        vec![Constant::Number(9.0), Constant::String(b"before".to_vec())],
        3,
    );
    let error_blob = encode_module(&error_module);
    let loaded = LoadedModule::decode(&error_blob).unwrap();
    let interpreter = Interpreter::new(loaded);
    let env = Table::new();
    let function = FunctionRef::root(0, env.clone());
    let outcome = interpreter.execute_function(&function, &[]).unwrap();
    let rust_class = match outcome {
        RunOutcome::Error { error, snapshot } => {
            let class = classify_message(&error.to_string());
            assert_eq!(class, "arithmetic");
            assert_eq!(snapshot.pc, 2);
            assert_eq!(snapshot.regs[0], Value::Number(9.0));
            assert_eq!(snapshot.regs[1], Value::Nil);
            assert_eq!(snapshot.regs[2], Value::Nil);
            assert_eq!(
                env.borrow().raw_get(&Value::from_text("before")),
                Value::Number(9.0)
            );
            class
        }
        _ => panic!("expected an arithmetic error"),
    };
    let error_driver = r#"
local rt = __artex
local mod = rt.module()
local env = {}
local fn = rt.make(0, {}, env)
local ok, err = pcall(function()
  rt.exec_root(mod, 0, fn, {}, {}, 0)
end)
assert(not ok)
assert(env.before == 9)
print(tostring(err))
"#;
    let lua_err = run_runtime_driver(&error_blob, error_driver);
    assert_eq!(classify_message(lua_err.trim()), rust_class);
}

// ---------------------------------------------------------------------------
// Milestone 4.4: VARARG / SETLIST differential state and expansion cases
// ---------------------------------------------------------------------------

fn vararg_table_module() -> artex_bytecode::Module {
    module_with_prototypes(
        vec![Constant::Number(1.0)],
        vec![Prototype {
            param_count: 0,
            is_vararg: true,
            max_registers: 3,
            upvalues: Vec::new(),
            code: vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0), // starting key = 1
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 0,
        }],
    )
}

fn lua_value_literal(value: &Value) -> String {
    match value {
        Value::Nil => "nil".to_string(),
        Value::Boolean(true) => "true".to_string(),
        Value::Boolean(false) => "false".to_string(),
        Value::Number(number) if number.is_finite() => format!("{number:?}"),
        Value::Number(number) if number.is_infinite() && number.is_sign_positive() => {
            "math.huge".to_string()
        }
        Value::Number(number) if number.is_infinite() => "(-math.huge)".to_string(),
        Value::Number(_) => "(0/0)".to_string(),
        Value::String(bytes) => lua_literal(bytes),
        other => panic!("unsupported differential argument literal: {other:?}"),
    }
}

fn lua_table_literal(values: &[Value]) -> String {
    let items: Vec<String> = values.iter().map(lua_value_literal).collect();
    format!("{{{}}}", items.join(", "))
}

fn table_lines_for(table: &TableRef, max_index: usize) -> String {
    let borrowed = table.borrow();
    let mut out = format!("table_non_nil={}\n", borrowed.raw_len());
    for index in 1..=max_index {
        let _ = writeln!(
            &mut out,
            "field:{index}={}",
            encode_value(&borrowed.raw_get(&Value::Number(index as f64)))
        );
    }
    out
}

fn rust_vararg_setlist_trace(args: &[Value]) -> String {
    let blob = encode_module(&vararg_table_module());
    let loaded = LoadedModule::decode(&blob).expect("vararg fixture loads");
    let interpreter = Interpreter::new(loaded);
    let env = Table::new();
    let function = FunctionRef::root(0, env);
    let outcome = interpreter
        .execute_function(&function, args)
        .expect("vararg fixture executes");
    let RunOutcome::Unsupported {
        opcode,
        pc,
        snapshot,
    } = outcome
    else {
        panic!("vararg fixture must stop at RETURN");
    };
    assert_eq!((opcode, pc), (Opcode::Return, 4));
    let mut out = format!(
        "header:status=unsupported,pc={pc},opcode={},open_valid={},top={},nvarargs={}\n",
        opcode.code(),
        snapshot.open_valid,
        snapshot.top,
        snapshot.nvarargs
    );
    for (index, value) in snapshot.regs.iter().enumerate() {
        let _ = writeln!(&mut out, "reg:{index}={}", encode_value(value));
    }
    let spill_non_nil = snapshot
        .spill
        .iter()
        .filter(|value| **value != Value::Nil)
        .count();
    let _ = writeln!(&mut out, "spill_non_nil={spill_non_nil}");
    let Value::Table(table) = &snapshot.regs[0] else {
        panic!("newtable must populate R0");
    };
    out.push_str(&table_lines_for(table, args.len() + 1));
    out
}

fn lua_runtime_vararg_setlist_trace(args: &[Value]) -> String {
    let blob = encode_module(&vararg_table_module());
    let args_literal = lua_table_literal(args);
    let max_index = args.len() + 1;
    let driver = format!(
        r#"
local rt = __artex
{helpers}
local mod = rt.module()
local env = {{}}
local fn = rt.make(0, {{}}, env)
local result = rt.exec_root(mod, 0, fn, {{}}, {args_literal}, {nargs})
assert(result.status == "unsupported")
print("header:status=" .. result.status
  .. ",pc=" .. result.pc
  .. ",opcode=" .. result.opcode
  .. ",open_valid=" .. tostring(result.frame.open_valid)
  .. ",top=" .. result.frame.top
  .. ",nvarargs=" .. result.frame.nvarargs)
for i = 0, 2 do
  print("reg:" .. i .. "=" .. enc(rt.read_reg(result.frame, i)))
end
local spill_non_nil = 0
for _ in pairs(result.frame.spill) do spill_non_nil = spill_non_nil + 1 end
print("spill_non_nil=" .. spill_non_nil)
local t = rt.read_reg(result.frame, 0)
local table_non_nil = 0
for _ in pairs(t) do table_non_nil = table_non_nil + 1 end
print("table_non_nil=" .. table_non_nil)
for i = 1, {max_index} do
  print("field:" .. i .. "=" .. enc(t[i]))
end
"#,
        helpers = LUA_HELPERS,
        args_literal = args_literal,
        nargs = args.len(),
        max_index = max_index,
    );
    run_runtime_driver(&blob, &driver)
}

fn native_vararg_table_trace(args: &[Value]) -> String {
    let mut script = String::from(LUA_HELPERS);
    script.push_str("\nlocal function build(...)\n  local t = { ... }\n  return t\nend\n");
    script.push_str("local source = {}\n");
    for (offset, value) in args.iter().enumerate() {
        if *value != Value::Nil {
            let _ = writeln!(
                &mut script,
                "source[{}] = {}",
                offset + 1,
                lua_value_literal(value)
            );
        }
    }
    if args.is_empty() {
        script.push_str("local t = build()\n");
    } else {
        let _ = writeln!(
            &mut script,
            "local t = build(unpack(source, 1, {}))",
            args.len()
        );
    }
    script.push_str(
        r#"local table_non_nil = 0
for _ in pairs(t) do table_non_nil = table_non_nil + 1 end
print("table_non_nil=" .. table_non_nil)
"#,
    );
    for index in 1..=args.len() + 1 {
        let _ = writeln!(
            &mut script,
            "print(\"field:\" .. {index} .. \"=\" .. enc(t[{index}]))"
        );
    }
    run_lua(&script)
}

fn table_section(trace: &str) -> String {
    trace
        .lines()
        .skip_while(|line| !line.starts_with("table_non_nil="))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn differential_vararg_setlist_zero_one_nil_and_large_expansion() {
    let mut large = Vec::new();
    for index in 1..=300 {
        if index == 5 || index == 150 || index == 300 {
            large.push(Value::Nil);
        } else {
            large.push(Value::Number(index as f64));
        }
    }
    let cases: Vec<(&str, Vec<Value>)> = vec![
        ("zero_values", Vec::new()),
        ("one_nil", vec![Value::Nil]),
        (
            "holes_and_string",
            vec![
                Value::Number(10.0),
                Value::Nil,
                Value::from_text("x"),
                Value::Number(40.0),
            ],
        ),
        ("large_300_with_nils", large),
    ];

    for (name, args) in cases {
        let rust = rust_vararg_setlist_trace(&args);
        let lua = lua_runtime_vararg_setlist_trace(&args);
        assert_eq!(
            rust, lua,
            "Rust vs Lua runtime vararg/SETLIST trace mismatch for {name}"
        );
        let native = native_vararg_table_trace(&args);
        assert_eq!(
            table_section(&rust).trim(),
            native.trim(),
            "Rust vs native Lua table trace mismatch for {name}"
        );
        assert_eq!(
            table_section(&lua).trim(),
            native.trim(),
            "Lua runtime vs native Lua table trace mismatch for {name}"
        );
    }
}
