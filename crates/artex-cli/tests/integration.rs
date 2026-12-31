//! End-to-end integration tests for the `artex` CLI.
//!
//! These tests run the compiled binary, verify the produced artifact and
//! footer, and (when a Lua interpreter is available) execute original and
//! obfuscated Lua programs to compare observable output.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const FOOTER: &str = concat!("--[[ Artex v", env!("CARGO_PKG_VERSION"), " ]]");

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("artex_it_{}_{}_{}", std::process::id(), id, tag));
        fs::create_dir_all(&path).expect("create temp dir");
        TempDir { path }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn artex(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_artex"))
        .args(args)
        .output()
        .expect("run artex binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn last_line(text: &str) -> &str {
    text.lines().last().unwrap_or("")
}

#[test]
fn build_obfuscates_lua_and_places_artex_footer_at_the_bottom() {
    let dir = TempDir::new("lua");
    let input = dir.path("input.lua");
    let output = dir.path("output.lua");
    let source = r#"-- SECRET_COMMENT_DO_NOT_KEEP
local secret_counter = 10
local label = "-- not a comment"
local function bump(step)
    secret_counter = secret_counter + step
    return label .. tostring(secret_counter)
end
print(bump(5))
print("long string marker:")
print([==[long -- content]==])
"#;
    fs::write(&input, source).unwrap();

    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
        "--target",
        "lua51",
        "-v",
    ]);
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let artifact = fs::read_to_string(&output).unwrap();

    // Footer always names Artex and the exact version and is the last line.
    assert_eq!(last_line(&artifact), FOOTER);
    assert!(FOOTER.contains("Artex"));
    assert!(FOOTER.contains(VERSION));
    assert!(artifact.ends_with(&format!("{}\n", FOOTER)));

    // Comments are removed, original local names are gone.
    assert!(!artifact.contains("SECRET_COMMENT"));
    assert!(!artifact.contains("secret_counter"));
    assert!(!artifact.contains("local function bump"));
    assert!(artifact.contains("print("));
    assert!(artifact.contains("tostring("));

    // String contents survive untouched.
    assert!(artifact.contains("\"-- not a comment\""));
    assert!(artifact.contains("\"long -- content\""));
    assert!(!artifact.contains("[==["));

    // Output is valid for our own validator and smaller than the source.
    let validate = artex(&["validate", output.to_str().unwrap(), "--target", "lua51"]);
    assert!(validate.status.success(), "stderr: {}", stderr(&validate));
    assert!(
        artifact.len() < source.len(),
        "expected minified output ({} bytes) < source ({} bytes)",
        artifact.len(),
        source.len()
    );

    // Verbose progress reports the implemented transformation honestly.
    let log = stdout(&result);
    assert!(log.contains("[INFO] Parsing completed"), "{log}");
    assert!(log.contains("[INFO] Semantic analysis completed"), "{log}");
    assert!(log.contains("[INFO] Identifier renaming:"), "{log}");
    assert!(!log.contains("Phase 1"), "{log}");
}

#[test]
fn build_luau_types_and_interpolated_strings() {
    let dir = TempDir::new("luau");
    let input = dir.path("input.luau");
    let output = dir.path("output.luau");
    let source = r#"--!strict
export type Point = { x: number, y: number }
type Mapper<T, U...> = <A>(T, U...) -> (A, U...)
local origin: Point = { x = 0, y = 0 }
local function distance(first: Point, second: Point): number
    return math.sqrt((first.x - second.x) ^ 2 + (first.y - second.y) ^ 2)
end
local function make_total(seed: number)
    local total = seed
    return function(delta: number): number
        total += delta
        return if total > 0 then total else -total
    end
end
local accumulate = make_total(5)
print(accumulate(2), accumulate(-1))
local name = "world"
print(`hello {name}, {distance(origin, { x = 3, y = 4 })}`)
"#;
    fs::write(&input, source).unwrap();

    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
        "--target",
        "luau",
    ]);
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let artifact = fs::read_to_string(&output).unwrap();
    assert_eq!(last_line(&artifact), FOOTER);
    assert!(!artifact.contains("origin"));
    assert!(!artifact.contains("accumulate"));
    assert!(artifact.contains("export type Point="));
    assert!(artifact.contains("type Mapper<T,U...>="));
    assert!(artifact.contains("`hello {"), "{artifact}");
    assert!(!artifact.contains("continue"));
    assert!(artifact.ends_with(&format!("{}\n", FOOTER)));

    let validate = artex(&["validate", output.to_str().unwrap(), "--target", "luau"]);
    assert!(validate.status.success(), "stderr: {}", stderr(&validate));
}

#[test]
fn build_reports_syntax_errors_with_locations_and_no_output() {
    let dir = TempDir::new("errors");
    let input = dir.path("bad.lua");
    let output = dir.path("bad.out.lua");
    fs::write(&input, "local x = 1\nif x then\n  print(x)\n").unwrap();

    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
    ]);
    assert_eq!(result.status.code(), Some(1));
    assert!(!output.exists());
    let message = stderr(&result);
    assert!(message.contains("'end' expected"), "{message}");
    assert!(message.contains("bad.lua:"), "{message}");
}

#[test]
fn build_json_mode_reports_transformations_and_footer() {
    let dir = TempDir::new("json");
    let input = dir.path("in.lua");
    let output = dir.path("out.lua");
    fs::write(&input, "local value = 1\nprint(value)\n").unwrap();

    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
        "--json",
    ]);
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let json = stdout(&result);
    assert!(json.contains("\"ok\":true"), "{json}");
    assert!(
        json.contains("\"transformations\":\"identifier_renaming,comment_removal,minification,literal_normalization\""),
        "{json}"
    );
    assert!(json.contains("\"renamed_symbols\":1"), "{json}");
    assert!(
        json.contains("\"footer\":\"--[[ Artex v0.1.0 ]]\""),
        "{json}"
    );
    assert_eq!(last_line(&fs::read_to_string(&output).unwrap()), FOOTER);
}

#[test]
fn inspect_reports_symbol_and_scope_information() {
    let dir = TempDir::new("inspect");
    let input = dir.path("inspect.lua");
    fs::write(
        &input,
        "local outer = 1\nlocal function f(x)\n  return outer + x\nend\nprint(f(2))\n",
    )
    .unwrap();
    let result = artex(&["inspect", input.to_str().unwrap(), "--json"]);
    // `artex inspect` prints the detected dialect; check exit status and
    // fields without depending on JSON key order.
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    let json = stdout(&result);
    assert!(json.contains("\"dialect\":\"lua51\""), "{json}");
    assert!(json.contains("\"functions\":1"), "{json}");
    assert!(json.contains("\"symbols\":3"), "{json}");
    assert!(json.contains("\"captured\":1"), "{json}");
    assert!(json.contains("\"upvalues\":1"), "{json}");
    assert!(json.contains("\"print\""), "{json}");
}

#[test]
fn build_batch_multiple_inputs_into_directory() {
    let dir = TempDir::new("batch");
    let first = dir.path("first.lua");
    let second = dir.path("second.lua");
    let out_dir = dir.path("out");
    fs::write(&first, "local a = 1\nprint(a)\n").unwrap();
    fs::write(&second, "local b = 2\nprint(b)\n").unwrap();

    let result = artex(&[
        "build",
        first.to_str().unwrap(),
        second.to_str().unwrap(),
        "-o",
        out_dir.to_str().unwrap(),
        "--quiet",
    ]);
    assert!(result.status.success(), "stderr: {}", stderr(&result));
    for name in ["first.lua", "second.lua"] {
        let artifact = fs::read_to_string(out_dir.join(name)).unwrap();
        assert_eq!(last_line(&artifact), FOOTER);
        assert!(artifact.contains("print("));
    }
}

fn find_lua() -> Option<String> {
    for candidate in ["lua5.4", "lua5.3", "lua", "lua5.1"] {
        if Command::new(candidate).arg("-v").output().is_ok() {
            return Some(candidate.to_string());
        }
    }
    None
}

fn run_lua(interpreter: &str, script: &Path) -> Output {
    Command::new(interpreter)
        .arg(script)
        .output()
        .expect("run Lua interpreter")
}

#[test]
fn differential_execution_original_vs_obfuscated() {
    let Some(lua) = find_lua() else {
        eprintln!("skipping differential execution test: no Lua interpreter found");
        return;
    };
    let dir = TempDir::new("differential");
    let input = dir.path("program.lua");
    let output = dir.path("program.obf.lua");
    let source = r##"
-- recursive fibonacci with closures and upvalues
local function make_sequence(start)
    local current = start
    local cache = {}
    return function(index, ...)
        local extra = 0
        for i = 1, select("#", ...) do
            extra = extra + select(i, ...)
        end
        if cache[index] then
            return cache[index] + extra
        end
        local a, b = 0, 1
        for i = 1, index do
            a, b = b, a + b
        end
        current = current + 1
        cache[index] = a + current
        return cache[index] + extra
    end
end
local seq = make_sequence(3)
print(seq(5), seq(5, 1, 2), seq(1))
print(1 .. 2, - -5, "a\tb\nc", [[long -- text]])
local obj = { base = 10 }
function obj:compute(step, ...)
    local total = self.base + step
    local args = { ... }
    for i = 1, #args do
        total = total + args[i]
    end
    return total
end
print(obj:compute(2, 3, 4, 5))
local t = {}
for i = 1, 4 do
    t[i] = i * i
end
local sum = 0
for index, value in ipairs(t) do
    sum = sum + index * value
end
print(sum)
local i = 0
while i < 3 do
    i = i + 1
end
repeat
    i = i - 1
until i == 0
print(i, tostring(nil), type(t))
print(("hello"):upper(), ({ 10, 20 })[2])
local ok, err = pcall(function()
    error("boom")
end)
print(ok, type(err), string.find(err, "boom", 1, true) ~= nil)
"##;
    fs::write(&input, source).unwrap();

    let build = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
        "--target",
        "lua51",
        "--quiet",
    ]);
    assert!(build.status.success(), "stderr: {}", stderr(&build));

    let original = run_lua(&lua, &input);
    let obfuscated = run_lua(&lua, &output);
    assert!(
        original.status.success(),
        "original failed: {}",
        String::from_utf8_lossy(&original.stderr)
    );
    assert!(
        obfuscated.status.success(),
        "obfuscated failed: {}",
        String::from_utf8_lossy(&obfuscated.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&original.stdout),
        String::from_utf8_lossy(&obfuscated.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&original.stderr),
        String::from_utf8_lossy(&obfuscated.stderr)
    );
}
