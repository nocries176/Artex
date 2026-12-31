#![allow(dead_code)]

use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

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

/// Canonical zero-result terminator (`RETURN`, B=1 requires A=0).
pub fn return_none() -> Instruction {
    inst(Opcode::Return, 0, 1, 0)
}

pub fn return_reg(a: u8) -> Instruction {
    inst(Opcode::Return, a, 2, 0)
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

pub fn simple_module(
    code: Vec<Instruction>,
    constants: Vec<Constant>,
    max_registers: u8,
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

pub fn module_with_prototypes(
    constants: Vec<Constant>,
    prototypes: Vec<Prototype>,
    roots: Vec<RootPrototype>,
) -> Module {
    Module::new(constants, prototypes, roots)
}

pub fn prototype_with_upvalues(
    param_count: u8,
    is_vararg: bool,
    max_registers: u8,
    upvalues: Vec<UpvalueDescriptor>,
    code: Vec<Instruction>,
) -> Prototype {
    Prototype {
        param_count,
        is_vararg,
        max_registers,
        upvalues,
        code,
    }
}

/// Build a root prototype whose fields are non-default.
pub fn root_prototype(
    param_count: u8,
    is_vararg: bool,
    max_registers: u8,
    code: Vec<Instruction>,
) -> Prototype {
    Prototype {
        param_count,
        is_vararg,
        max_registers,
        upvalues: Vec::new(),
        code,
    }
}

pub fn encode_module(module: &Module) -> Vec<u8> {
    module.encode().expect("fixture module must validate")
}

#[derive(Debug, Clone)]
pub struct LuaRun {
    pub success: bool,
    pub code: Option<i32>,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
}

impl LuaRun {
    pub fn combined(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn next_temp_path(extension: &str) -> PathBuf {
    let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("artex-vm-test-{pid}-{id}.{extension}"))
}

fn normalize_newlines(text: String) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn read_and_remove(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_default();
    let _ = fs::remove_file(path);
    normalize_newlines(String::from_utf8_lossy(&bytes).into_owned())
}

fn run_process(program: &Path, args: &[OsString], timeout: Duration) -> LuaRun {
    let stdout_path = next_temp_path("stdout");
    let stderr_path = next_temp_path("stderr");
    let stdout_file = fs::File::create(&stdout_path).expect("create stdout capture file");
    let stderr_file = fs::File::create(&stderr_path).expect("create stderr capture file");

    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_file(&stdout_path);
            let _ = fs::remove_file(&stderr_path);
            return LuaRun {
                success: false,
                code: None,
                timed_out: false,
                stdout: String::new(),
                stderr: format!("failed to spawn {}: {error}", program.display()),
            };
        }
    };

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&stdout_path);
                let _ = fs::remove_file(&stderr_path);
                return LuaRun {
                    success: false,
                    code: None,
                    timed_out: false,
                    stdout: String::new(),
                    stderr: format!("failed to wait for {}: {error}", program.display()),
                };
            }
        }
    };

    let stdout = read_and_remove(&stdout_path);
    let stderr = read_and_remove(&stderr_path);
    LuaRun {
        success: !timed_out && status.is_some_and(|status| status.success()),
        code: status.and_then(|status| status.code()),
        timed_out,
        stdout,
        stderr,
    }
}

fn candidate_programs() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("ARTEX_LUA515") {
        candidates.push(PathBuf::from(path));
    }
    if let Some(dev) = std::env::var_os("LUA_DEV") {
        candidates.push(PathBuf::from(dev).join("lua.exe"));
    }
    candidates.push(PathBuf::from(r"C:\Program Files (x86)\Lua\5.1\lua.exe"));
    candidates.push(PathBuf::from(r"C:\Program Files\Lua\5.1\lua.exe"));
    candidates.push(PathBuf::from("lua"));
    candidates
}

fn validate_lua_515(program: &Path) -> Result<(), String> {
    if !program.exists() && program.components().count() > 1 {
        return Err(format!("{} does not exist", program.display()));
    }
    let version_probe = run_process(
        program,
        &[OsString::from("-e"), OsString::from("io.write(_VERSION)")],
        Duration::from_secs(5),
    );
    if !version_probe.success {
        return Err(format!(
            "version probe failed: {}",
            version_probe.combined().trim()
        ));
    }
    if version_probe.stdout.trim() != "Lua 5.1" {
        return Err(format!(
            "_VERSION is {:?}, expected \"Lua 5.1\"",
            version_probe.stdout.trim()
        ));
    }
    let banner = run_process(program, &[OsString::from("-v")], Duration::from_secs(5));
    let banner_text = banner.combined();
    if !banner.success || !banner_text.contains("Lua 5.1.5") {
        return Err(format!(
            "version banner is not Lua 5.1.5: {:?}",
            banner_text.trim()
        ));
    }
    Ok(())
}

/// Locate and verify a real Lua 5.1.5 interpreter (`_VERSION == "Lua 5.1"`
/// and `lua -v` reporting 5.1.5, so a Lua 5.4/Luau `lua` is never used).
pub fn lua_executable() -> &'static PathBuf {
    static LUA: OnceLock<PathBuf> = OnceLock::new();
    LUA.get_or_init(|| {
        let mut failures = Vec::new();
        for candidate in candidate_programs() {
            match validate_lua_515(&candidate) {
                Ok(()) => return candidate,
                Err(reason) => failures.push(format!("{}: {reason}", candidate.display())),
            }
        }
        panic!(
            "Lua 5.1.5 is required for artex-vm runtime/differential tests; no candidate passed:\n{}",
            failures.join("\n")
        );
    })
}

/// Execute a Lua source string in a fresh subprocess with a hard timeout.
pub fn run_lua_script_with_timeout(source: &str, timeout: Duration) -> LuaRun {
    let script_path = next_temp_path("lua");
    {
        let mut file = fs::File::create(&script_path).expect("create Lua script file");
        file.write_all(source.as_bytes())
            .expect("write Lua script file");
    }
    let result = run_process(
        lua_executable(),
        &[OsString::from(script_path.as_os_str())],
        timeout,
    );
    let _ = fs::remove_file(&script_path);
    result
}

pub fn run_lua_script(source: &str) -> LuaRun {
    run_lua_script_with_timeout(source, Duration::from_secs(10))
}

/// Run a Lua script and assert it exits successfully without timing out.
pub fn run_lua(source: &str) -> String {
    let result = run_lua_script(source);
    assert!(
        !result.timed_out,
        "Lua subprocess timed out\nstdout:\n{}\nstderr:\n{}",
        result.stdout, result.stderr
    );
    assert!(
        result.success,
        "Lua subprocess failed (code {:?})\nstdout:\n{}\nstderr:\n{}",
        result.code, result.stdout, result.stderr
    );
    result.stdout
}

/// Compose the embedded-blob runtime template with a driver appended to the
/// same chunk (the driver can reference the template's local `__artex` and
/// `__artex_blob`).
pub fn run_runtime_driver(blob: &[u8], driver: &str) -> String {
    let source = artex_vm::compose_script(blob, driver);
    run_lua(&source)
}

/// Lua string literal for arbitrary bytes using three-digit decimal escapes.
pub fn lua_literal(bytes: &[u8]) -> String {
    format!("\"{}\"", artex_vm::escape_lua_string(bytes))
}

pub fn assert_lua_contains_line(stdout: &str, line: &str) {
    let normalized = normalize_newlines(stdout.to_string());
    assert!(
        normalized.lines().any(|candidate| candidate == line),
        "expected Lua output line {line:?}, got:\n{normalized}"
    );
}

/// Build a Lua driver that loads prototype 0 as root 0, runs it through the
/// real runtime template, asserts it stopped at the trailing unsupported
/// terminator, and then runs the caller-supplied check snippet against
/// `result`, `rt`, `env`, and `mod`.
///
/// `setup` statements run before the closure is created and may populate
/// `env`. `args` is the Lua expression list for the call arguments (empty for
/// none) and `nargs` the explicit argument count (which may include trailing
/// nil positions).
pub fn fixture_driver(setup: &str, args: &str, nargs: usize, checks: &str) -> String {
    let args_table = if args.trim().is_empty() {
        "{}".to_string()
    } else {
        format!("{{{args}}}")
    };
    format!(
        r#"
local rt = __artex
local mod = rt.module()
local env = {{}}
{setup}
local fn = rt.make(0, {{}}, env)
local result = rt.exec_root(mod, 0, fn, {{}}, {args_table}, {nargs})
assert(result.status == "unsupported", "fixture unexpectedly stopped with " .. tostring(result.status))
{checks}
print("ok")
"#
    )
}

/// Run a fixture driver through the real Lua 5.1.5 subprocess and require the
/// scripted checks to pass.
pub fn check_fixture(
    module: &Module,
    setup: &str,
    args: &str,
    nargs: usize,
    checks: &str,
) -> String {
    let blob = encode_module(module);
    let driver = fixture_driver(setup, args, nargs, checks);
    let output = run_runtime_driver(&blob, &driver);
    assert_eq!(output.trim(), "ok", "Lua fixture output was not ok");
    output
}

/// Run a fixture expected to fail during execution; `post_checks` can inspect
/// side effects after `pcall` catches the error.
pub fn check_fixture_error(
    module: &Module,
    setup: &str,
    args: &str,
    nargs: usize,
    expected_substring: &str,
    post_checks: &str,
) -> String {
    let blob = encode_module(module);
    let args_table = if args.trim().is_empty() {
        "{}".to_string()
    } else {
        format!("{{{args}}}")
    };
    let driver = format!(
        r#"
local rt = __artex
local mod = rt.module()
local env = {{}}
{setup}
local fn = rt.make(0, {{}}, env)
local ok, err = pcall(function()
  return rt.exec_root(mod, 0, fn, {{}}, {args_table}, {nargs})
end)
assert(not ok, "fixture unexpectedly succeeded")
local message = tostring(err)
assert(string.find(message, {expected}, 1, true), "unexpected error: " .. message)
{post_checks}
print("ok")
"#,
        expected = lua_literal(expected_substring.as_bytes()),
        post_checks = post_checks
    );
    let output = run_runtime_driver(&blob, &driver);
    assert_eq!(output.trim(), "ok", "Lua error fixture output was not ok");
    output
}

/// Wrap the runtime template in a function so a test can install a custom
/// environment with `setfenv` before bootstrap runs. `prelude` normally builds
/// `__env`; `postlude` can inspect `__ok` and `__artex_result`.
pub fn wrapped_runtime_source(blob: &[u8], prelude: &str, postlude: &str) -> String {
    let runtime = artex_vm::compose_runtime_with_blob(blob);
    format!(
        r#"
local function __artex_runtime_wrapper()
{runtime}
return __artex
end
{prelude}
setfenv(__artex_runtime_wrapper, __env)
local __ok, __artex_result = pcall(__artex_runtime_wrapper)
{postlude}
"#
    )
}

/// Lua source for the unrestricted mandatory-primitive environment. The
/// runtime relies on no other names at bootstrap.
pub fn full_prerequisite_env_lua() -> &'static str {
    r#"{
  getfenv = getfenv,
  setfenv = setfenv,
  select = select,
  unpack = unpack,
  error = error,
  type = type,
  setmetatable = setmetatable,
  string = { byte = string.byte, char = string.char, sub = string.sub },
  math = { floor = math.floor },
}"#
}

/// A tiny valid fixture (LOADK 3; LOADK 4; ADD; RETURN) used by runtime
/// bootstrap/environment tests.
pub fn tiny_arithmetic_module() -> Module {
    simple_module(
        vec![
            inst_bx(Opcode::LoadK, 0, 0),
            inst_bx(Opcode::LoadK, 1, 1),
            inst(Opcode::Add, 2, 0, 1),
            return_none(),
        ],
        vec![Constant::Number(3.0), Constant::Number(4.0)],
        3,
    )
}
