//! Phase 3 end-to-end tests for the `artex` CLI.
//!
//! Covers: real differences between the four presets, deterministic and
//! random-seed builds, TOML configuration + CLI overrides + clear validation
//! errors, `--no-*` switches, `config init`, `benchmark --json`, and
//! differential execution of every preset against the available Lua runtimes.
//!
//! Limitation: no Luau interpreter is installed in this environment, so Luau
//! artifacts are validated statically (reparse + semantic analysis) but not
//! executed here.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const FOOTER: &str = concat!("--[[ Artex v", env!("CARGO_PKG_VERSION"), " ]]");
const BASE_TRANSFORMATIONS: &str =
    "identifier_renaming,comment_removal,minification,literal_normalization";

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("artex_p3_{}_{}_{}", std::process::id(), id, tag));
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

/// Extract a JSON string value for `"key":"..."` (the CLI only emits flat,
/// escaped strings or numbers, so a full parser is unnecessary here).
fn json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\":\"", key);
    let start = json.find(&needle)? + needle.len();
    let mut value = String::new();
    let mut chars = json[start..].chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    value.push(next);
                }
            }
            '"' => return Some(value),
            other => value.push(other),
        }
    }
    None
}

/// Extract a JSON unsigned integer value for `"key":123`.
fn json_u64(json: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{}\":", key);
    let start = json.find(&needle)? + needle.len();
    let digits: String = json[start..]
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn json_bool(json: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{}\":", key);
    let start = json.find(&needle)? + needle.len();
    let rest = &json[start..];
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Source that exercises strings (short and long, repeated), numeric and
/// boolean constants, if/else conditionals and a while loop.
const PROBE_SOURCE: &str = r#"local function compute(flag, value)
  local label_short = "ab"
  local label_long = "this is a long repeated label value"
  local other_long = "this is a long repeated label value"
  if flag then
    value = value + 10
  else
    value = value - 3
  end
  while value > 0 do
    value = value - 1
  end
  return label_short .. label_long .. other_long .. tostring(value)
end
print(compute(true, 5))
"#;

/// Cross-dialect-compatible program (Lua 5.1, Lua 5.4 and Luau) covering
/// closures, upvalues, loops, conditionals, repeated strings, numeric
/// constants, tables and string formatting.
const DIFFERENTIAL_SOURCE: &str = r#"local function make_counter(start)
  local value = start
  return function(step)
    value = value + step
    return value
  end
end

local function classify(n)
  local out = {}
  for i = 1, n do
    if i % 2 == 0 then
      out[#out + 1] = "even:" .. tostring(i)
    elseif i % 3 == 0 then
      out[#out + 1] = "three:" .. tostring(i)
    else
      out[#out + 1] = "odd:" .. tostring(i)
    end
  end
  return out
end

local counter = make_counter(10)
local values = { counter(1), counter(2), counter(4), counter(8) }
local labels = {
  "alpha-string-value-1234",
  "beta-string-value-5678",
  "gamma-string-value-9012",
  "alpha-string-value-1234",
}
print(table.concat(classify(9), "|"))
print(table.concat(values, ","))
print(table.concat(labels, ";"))
print(("nested %s %d"):format("closure", counter(0)))
local t = { a = 1, b = true, ["c d"] = "hello there" }
print(t.a, t.b, t["c d"], #labels)
local total = 0
repeat
  total = total + 1
until total >= 4
print("repeat total", total)
"#;

// ----------------------------------------------------------------------
// Presets
// ----------------------------------------------------------------------

#[test]
fn presets_are_real_and_differ_observably() {
    let dir = TempDir::new("presets");
    let input = dir.path("probe.lua");
    fs::write(&input, PROBE_SOURCE).unwrap();

    let mut artifacts: Vec<(String, String)> = Vec::new();
    let mut transformations: Vec<String> = Vec::new();
    for preset in ["lite", "standard", "advanced", "maximum"] {
        let output = dir.path(&format!("{preset}.lua"));
        let json = artex(&[
            "build",
            input.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--preset",
            preset,
            "--seed",
            "777",
            "--target",
            "lua51",
            "--json",
        ]);
        assert!(json.status.success(), "{}", stderr(&json));
        let text = stdout(&json);
        assert_eq!(json_string(&text, "preset").as_deref(), Some(preset));
        assert_eq!(json_u64(&text, "seed"), Some(777));
        assert_eq!(json_bool(&text, "ok"), Some(true));
        transformations.push(json_string(&text, "transformations").unwrap_or_default());
        let artifact = fs::read_to_string(&output).unwrap();
        assert!(
            artifact.ends_with(&format!("{}\n", FOOTER)),
            "{preset}: missing footer"
        );
        // Every artifact is uncommented and reparses as valid Lua.
        let validate = artex(&[
            "validate",
            output.to_str().unwrap(),
            "--target",
            "lua51",
            "--json",
        ]);
        assert!(validate.status.success(), "{}", stderr(&validate));
        artifacts.push((preset.to_string(), artifact));
    }

    // LITE runs only string protection (long literals only) + rename.
    assert_eq!(
        transformations[0],
        format!("{BASE_TRANSFORMATIONS},string_protection")
    );
    for (index, preset) in ["standard", "advanced", "maximum"].iter().enumerate() {
        let list = &transformations[index + 1];
        assert!(list.starts_with(BASE_TRANSFORMATIONS), "{preset}: {list}");
        for id in ["control_flow", "constant_protection", "string_protection"] {
            assert!(list.contains(id), "{preset}: missing {id} in {list}");
        }
    }

    // All four outputs are distinct.
    for i in 0..artifacts.len() {
        for j in (i + 1)..artifacts.len() {
            assert_ne!(
                artifacts[i].1, artifacts[j].1,
                "{} and {} produced identical artifacts",
                artifacts[i].0, artifacts[j].0
            );
        }
    }

    let text = |preset: &str| -> &str {
        &artifacts
            .iter()
            .find(|(name, _)| name == preset)
            .expect("preset artifact")
            .1
    };

    // LITE leaves short strings ("ab") as literals; the other presets encode
    // them.
    assert!(
        text("lite").contains("\"ab\""),
        "LITE artifact:\n{}",
        text("lite")
    );
    for preset in ["standard", "advanced", "maximum"] {
        assert!(
            !text(preset).contains("\"ab\""),
            "{preset} should protect short strings:\n{}",
            text(preset)
        );
    }

    // STANDARD enables conditional rewrites but not loop inversion: the
    // original `while` of the user program is still there. ADVANCED and
    // MAXIMUM invert it into `repeat`, and MAXIMUM additionally applies
    // double negation.
    assert!(
        text("lite").contains("while"),
        "LITE keeps the original loop"
    );
    assert!(
        text("standard").contains("while"),
        "STANDARD keeps while loops"
    );
    assert!(!text("standard").contains("repeat"));
    assert!(
        text("advanced").contains("repeat"),
        "ADVANCED inverts while loops"
    );
    assert!(!text("advanced").contains("not not"));
    assert!(text("maximum").contains("repeat"));
    assert!(
        text("maximum").contains("not not"),
        "MAXIMUM enables double negation"
    );

    // MAXIMUM is not larger only by accident: it must not advertise
    // virtualization (Phase 4) in its CLI output.
    let verbose = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        dir.path("verbose.lua").to_str().unwrap(),
        "--preset",
        "maximum",
        "--seed",
        "1",
        "--target",
        "lua51",
        "-v",
    ]);
    assert!(verbose.status.success(), "{}", stderr(&verbose));
    let log = stdout(&verbose);
    assert!(log.contains("Preset: MAXIMUM"), "{log}");
    assert!(log.contains("Seed:         1"), "{log}");
    for pass in [
        "control_flow",
        "constant_protection",
        "string_protection",
        "rename",
    ] {
        assert!(log.contains(&format!("[INFO] Pass {pass}:")), "{log}");
    }
    let lower = log.to_ascii_lowercase();
    assert!(
        !lower.contains("virtual"),
        "MAXIMUM must not claim virtualization:\n{log}"
    );
}

// ----------------------------------------------------------------------
// Determinism and seeds
// ----------------------------------------------------------------------

#[test]
fn same_seed_is_reproducible_and_different_seeds_vary() {
    let dir = TempDir::new("seeds");
    let input = dir.path("input.lua");
    fs::write(&input, PROBE_SOURCE).unwrap();

    let build = |name: &str, extra: &[&str]| -> String {
        let output = dir.path(name);
        let mut args: Vec<String> = vec![
            "build".into(),
            input.to_str().unwrap().into(),
            "-o".into(),
            output.to_str().unwrap().into(),
            "--preset".into(),
            "maximum".into(),
            "--target".into(),
            "lua51".into(),
        ];
        args.extend(extra.iter().map(|s| s.to_string()));
        let result = artex(&args.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(result.status.success(), "{}", stderr(&result));
        fs::read_to_string(&output).unwrap()
    };

    let a = build("a.lua", &["--seed", "123456789"]);
    let b = build("b.lua", &["--seed", "123456789"]);
    let c = build("c.lua", &["--seed", "987654321"]);
    assert_eq!(a, b, "same config and seed must be byte-identical");
    assert_ne!(a, c, "different seeds must vary the build");
    assert!(a.ends_with(&format!("{}\n", FOOTER)));
    assert!(c.ends_with(&format!("{}\n", FOOTER)));

    // ADVANCED and MAXIMUM default to fresh random seeds: two builds differ,
    // yet each still validates and runs.
    let r1 = build("r1.lua", &[]);
    let r2 = build("r2.lua", &[]);
    assert_ne!(r1, r2, "random-seed builds should vary");

    // Explicit `--random-seed` on LITE also varies across runs.
    let lite = |name: &str, extra: &[&str]| -> String {
        let output = dir.path(name);
        let mut args: Vec<String> = vec![
            "build".into(),
            input.to_str().unwrap().into(),
            "-o".into(),
            output.to_str().unwrap().into(),
            "--preset".into(),
            "lite".into(),
            "--target".into(),
            "lua51".into(),
        ];
        args.extend(extra.iter().map(|s| s.to_string()));
        let result = artex(&args.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(result.status.success(), "{}", stderr(&result));
        fs::read_to_string(&output).unwrap()
    };
    let f1 = lite("f1.lua", &["--seed", "5"]);
    let f2 = lite("f2.lua", &["--seed", "5"]);
    assert_eq!(f1, f2);
    let n1 = lite("n1.lua", &["--random-seed"]);
    let n2 = lite("n2.lua", &["--random-seed"]);
    assert_ne!(n1, n2);
}

// ----------------------------------------------------------------------
// TOML configuration and CLI overrides
// ----------------------------------------------------------------------

#[test]
fn config_file_drives_output_directory_and_cli_overrides() {
    let dir = TempDir::new("config");
    let input = dir.path("input.lua");
    fs::write(
        &input,
        "local secret_value = \"long string for protection test\"\nprint(secret_value)\n",
    )
    .unwrap();
    let config = dir.path("artex.toml");
    fs::write(
        &config,
        r#"[compiler]
target = "lua51"
preset = "standard"

[protection]
rename = false

[output]
directory = "dist"
"#,
    )
    .unwrap();

    // Output directory is resolved relative to the configuration file.
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "--config",
        config.to_str().unwrap(),
        "--seed",
        "9",
        "--json",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    let text = stdout(&result);
    assert_eq!(json_string(&text, "preset").as_deref(), Some("standard"));
    assert_eq!(json_u64(&text, "renamed_symbols"), Some(0));
    assert_eq!(json_u64(&text, "seed"), Some(9));
    let produced = dir.path("dist").join("input.lua");
    assert_eq!(
        json_string(&text, "output").as_deref(),
        Some(produced.to_string_lossy().as_ref())
    );
    let artifact = fs::read_to_string(&produced).unwrap();
    assert!(artifact.ends_with(&format!("{}\n", FOOTER)));
    // rename = false keeps the original local name.
    assert!(artifact.contains("secret_value"), "{artifact}");

    // CLI overrides the config: --preset maximum wins over preset = standard,
    // and --no-* disables passes even if the profile enables them.
    let override_out = dir.path("override.lua");
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        override_out.to_str().unwrap(),
        "--config",
        config.to_str().unwrap(),
        "--preset",
        "maximum",
        "--intensity",
        "high",
        "--seed",
        "9",
        "--no-rename",
        "--no-constants",
        "--no-control-flow",
        "--no-strings",
        "--json",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    let text = stdout(&result);
    assert_eq!(json_string(&text, "preset").as_deref(), Some("maximum"));
    assert_eq!(json_u64(&text, "renamed_symbols"), Some(0));
    assert_eq!(
        json_string(&text, "transformations").as_deref(),
        Some(BASE_TRANSFORMATIONS)
    );
    let artifact = fs::read_to_string(&override_out).unwrap();
    assert!(artifact.contains("secret_value"), "{artifact}");
    // No encoder helper was injected because every protection pass is off.
    assert!(!artifact.contains("string.char"), "{artifact}");

    // A config with `rename = true` disabled from the CLI via --no-rename.
    let no_rename = dir.path("no_rename.lua");
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        no_rename.to_str().unwrap(),
        "--preset",
        "standard",
        "--seed",
        "9",
        "--no-rename",
        "--json",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert_eq!(json_u64(&stdout(&result), "renamed_symbols"), Some(0));
    assert!(fs::read_to_string(&no_rename)
        .unwrap()
        .contains("secret_value"));
}

#[test]
fn config_file_seed_and_random_seed_rules() {
    let dir = TempDir::new("seedcfg");
    let input = dir.path("input.lua");
    fs::write(&input, PROBE_SOURCE).unwrap();

    // Config seed is used when the CLI does not pass --seed.
    let config = dir.path("seed.toml");
    fs::write(
        &config,
        "[compiler]\ntarget = \"lua51\"\npreset = \"maximum\"\n\n[protection]\nseed = 424242\n",
    )
    .unwrap();
    let out = dir.path("out.lua");
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "--config",
        config.to_str().unwrap(),
        "--json",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert_eq!(json_u64(&stdout(&result), "seed"), Some(424242));
    let from_config = fs::read_to_string(&out).unwrap();

    let out2 = dir.path("out2.lua");
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        out2.to_str().unwrap(),
        "--preset",
        "maximum",
        "--seed",
        "424242",
        "--target",
        "lua51",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert_eq!(from_config, fs::read_to_string(&out2).unwrap());

    // CLI --seed overrides the file seed.
    let out3 = dir.path("out3.lua");
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        out3.to_str().unwrap(),
        "--config",
        config.to_str().unwrap(),
        "--seed",
        "7",
        "--json",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert_eq!(json_u64(&stdout(&result), "seed"), Some(7));
    assert_ne!(from_config, fs::read_to_string(&out3).unwrap());

    // random_seed = true in the file conflicts with a file seed.
    let conflict = dir.path("conflict.toml");
    fs::write(&conflict, "[protection]\nseed = 1\nrandom_seed = true\n").unwrap();
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        dir.path("x.lua").to_str().unwrap(),
        "--config",
        conflict.to_str().unwrap(),
    ]);
    assert_eq!(result.status.code(), Some(2));
    assert!(stderr(&result).contains("seed"), "{}", stderr(&result));
}

#[test]
fn invalid_configurations_fail_with_clear_errors() {
    let dir = TempDir::new("badcfg");
    let input = dir.path("input.lua");
    fs::write(&input, "print('hi')\n").unwrap();
    let output = dir.path("out.lua");

    let cases: &[(&str, &str, &str)] = &[
        (
            "unknown-field.toml",
            "[compiler]\npreset = \"lite\"\nunknown_key = 1\n",
            "unknown_key",
        ),
        (
            "bad-preset.toml",
            "[compiler]\npreset = \"ultra\"\n",
            "ultra",
        ),
        (
            "bad-target.toml",
            "[compiler]\ntarget = \"lua54\"\n",
            "lua54",
        ),
        (
            "bad-intensity.toml",
            "[compiler]\nintensity = \"turbo\"\n",
            "turbo",
        ),
        ("footer.toml", "[output]\nfooter = false\n", "footer"),
        (
            "key-length.toml",
            "[protection.strings]\nkey_length = 0\n",
            "key_length",
        ),
        (
            "key-length-high.toml",
            "[protection.strings]\nkey_length = 65\n",
            "key_length",
        ),
        (
            "min-repetitions.toml",
            "[protection.constants]\nmin_repetitions = 1\n",
            "min_repetitions",
        ),
        (
            "unknown-order.toml",
            "[protection]\norder = [\"teleport\"]\n",
            "teleport",
        ),
        (
            "disabled-order.toml",
            "[compiler]\npreset = \"lite\"\n\n[protection]\norder = [\"constant_protection\"]\n",
            "constant_protection",
        ),
        ("syntax.toml", "[compiler\npreset = \"lite\"\n", "TOML"),
        (
            "bad-strategy.toml",
            "[protection.strings]\nstrategy = \"rot13\"\n",
            "rot13",
        ),
    ];

    for (name, body, expected) in cases {
        let config = dir.path(name);
        fs::write(&config, body).unwrap();
        let result = artex(&[
            "build",
            input.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--config",
            config.to_str().unwrap(),
        ]);
        assert_eq!(result.status.code(), Some(2), "{name}: {}", stderr(&result));
        let err = stderr(&result);
        assert!(
            err.to_ascii_lowercase()
                .contains(&expected.to_ascii_lowercase()),
            "{name}: expected error mentioning {expected:?}, got: {err}"
        );
        assert!(!err.trim().is_empty());
        assert!(!output.exists(), "{name} must not write an artifact");
    }

    // Missing configuration file is an I/O error (exit code 3).
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
        "--config",
        dir.path("does_not_exist.toml").to_str().unwrap(),
    ]);
    assert_eq!(result.status.code(), Some(3));
    assert!(stderr(&result).contains("does_not_exist.toml"));
}

#[test]
fn config_init_writes_template_and_refuses_overwrite() {
    let dir = TempDir::new("init");
    // Without a path the template is printed to stdout.
    let printed = artex(&["config", "init"]);
    assert!(printed.status.success());
    let template = stdout(&printed);
    assert!(template.contains("[compiler]"));
    assert!(template.contains("[protection.strings]"));
    assert!(template.contains("footer = true"));

    let path = dir.path("artex.toml");
    let written = artex(&["config", "init", path.to_str().unwrap()]);
    assert!(written.status.success(), "{}", stderr(&written));
    assert_eq!(fs::read_to_string(&path).unwrap(), template);

    // The generated template must load and build.
    let input = dir.path("input.lua");
    fs::write(&input, PROBE_SOURCE).unwrap();
    let out = dir.path("out.lua");
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
        "--config",
        path.to_str().unwrap(),
        "--json",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    assert_eq!(
        json_string(&stdout(&result), "preset").as_deref(),
        Some("standard")
    );

    // Refuses to overwrite an existing file.
    let again = artex(&["config", "init", path.to_str().unwrap()]);
    assert_eq!(again.status.code(), Some(3));
    assert!(
        stderr(&again).contains("already exists"),
        "{}",
        stderr(&again)
    );
}

// ----------------------------------------------------------------------
// Luau target
// ----------------------------------------------------------------------

#[test]
fn luau_sources_build_for_luau_with_every_preset() {
    let dir = TempDir::new("luau");
    let source = r#"type Pair = { a: number, b: number }
local function describe(p: Pair, flag: boolean): string
    local tag: string = `pair-{p.a}-{p.b}`
    if flag then
        return tag .. " is a long luau string that will be protected"
    else
        return tag
    end
end
local p: Pair = { a = 1, b = 2 }
print(describe(p, true), typeof(p), 123456789 + 0.5)
"#;
    let input = dir.path("demo.luau");
    fs::write(&input, source).unwrap();

    let mut artifacts = Vec::new();
    for preset in ["lite", "standard", "advanced", "maximum"] {
        let output = dir.path(&format!("{preset}.luau"));
        let result = artex(&[
            "build",
            input.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--preset",
            preset,
            "--seed",
            "31",
            "--target",
            "luau",
            "--json",
        ]);
        assert!(result.status.success(), "{preset}: {}", stderr(&result));
        let text = stdout(&result);
        assert_eq!(json_string(&text, "dialect").as_deref(), Some("luau"));
        let artifact = fs::read_to_string(&output).unwrap();
        assert!(artifact.ends_with(&format!("{}\n", FOOTER)));
        // The artifact is valid Luau according to Artex's own parser and
        // semantic analyser (the CLI validates it before writing by default).
        let validate = artex(&[
            "validate",
            output.to_str().unwrap(),
            "--target",
            "luau",
            "--json",
        ]);
        assert!(validate.status.success(), "{preset}: {}", stderr(&validate));
        artifacts.push(artifact);
    }
    for i in 0..artifacts.len() {
        for j in (i + 1)..artifacts.len() {
            assert_ne!(
                artifacts[i], artifacts[j],
                "Luau preset outputs must differ"
            );
        }
    }
}

// ----------------------------------------------------------------------
// Benchmark command
// ----------------------------------------------------------------------

#[test]
fn benchmark_json_reports_real_measurements_for_all_presets() {
    let dir = TempDir::new("bench");
    let input = dir.path("input.lua");
    fs::write(&input, PROBE_SOURCE).unwrap();

    let result = artex(&[
        "benchmark",
        input.to_str().unwrap(),
        "--target",
        "lua51",
        "--seed",
        "11",
        "--runs",
        "1",
        "--json",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    let text = stdout(&result);
    assert_eq!(json_string(&text, "dialect").as_deref(), Some("lua51"));
    assert_eq!(json_u64(&text, "seed"), Some(11));
    let source_bytes = PROBE_SOURCE.len() as u64;
    for preset in ["lite", "standard", "advanced", "maximum"] {
        // Isolate this preset's JSON object: from its marker up to the next
        // preset object (or the end of the array).
        let marker = format!("{{\"preset\":\"{preset}\"");
        let position = text
            .find(&marker)
            .unwrap_or_else(|| panic!("missing {preset} in benchmark JSON: {text}"));
        let after = &text[position + marker.len()..];
        let segment_len = after.find("{\"preset\":").unwrap_or(after.len());
        let segment = &after[..segment_len];
        assert!(
            json_u64(segment, "source_bytes") == Some(source_bytes),
            "{preset}: wrong source size"
        );
        let output_bytes = json_u64(segment, "output_bytes").expect("output_bytes");
        assert!(output_bytes > 0, "{preset}: output size must be measured");
        assert!(
            json_u64(segment, "total_us").is_some(),
            "{preset}: total_us"
        );
        assert!(
            json_u64(segment, "heap_peak_bytes").is_some(),
            "{preset}: heap"
        );
        assert!(
            json_u64(segment, "heap_peak_bytes").unwrap() > 0,
            "{preset}: heap peak should be a real positive measurement"
        );
        assert!(segment.contains("\"passes\":["), "{preset}: pass list");
        // LITE has two passes, the others have four.
        if preset == "lite" {
            assert!(segment.contains("\"id\":\"string_protection\""), "{preset}");
            assert!(
                !segment.contains("\"id\":\"constant_protection\""),
                "{preset}"
            );
        } else {
            assert!(segment.contains("\"id\":\"control_flow\""), "{preset}");
            assert!(
                segment.contains("\"id\":\"constant_protection\""),
                "{preset}"
            );
            assert!(segment.contains("\"id\":\"string_protection\""), "{preset}");
        }
    }

    // A single preset can be selected for benchmarking.
    let single = artex(&[
        "benchmark",
        input.to_str().unwrap(),
        "--target",
        "lua51",
        "--preset",
        "standard",
        "--runs",
        "1",
        "--json",
    ]);
    assert!(single.status.success(), "{}", stderr(&single));
    let single_text = stdout(&single);
    assert!(single_text.contains("\"preset\":\"standard\""));
    assert!(!single_text.contains("\"preset\":\"maximum\""));
}

// ----------------------------------------------------------------------
// Differential execution against installed Lua runtimes
// ----------------------------------------------------------------------

fn interpreter_available(name: &str) -> bool {
    Command::new(name)
        .arg("-v")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn run_lua(interpreter: &str, script: &Path) -> Output {
    Command::new(interpreter)
        .arg(script)
        .output()
        .expect("run Lua interpreter")
}

#[test]
fn differential_execution_matches_original_for_all_presets_and_runtimes() {
    let dir = TempDir::new("diff");
    let input = dir.path("program.lua");
    fs::write(&input, DIFFERENTIAL_SOURCE).unwrap();

    // `lua5.4` is explicit; `lua` is the Lua 5.1 interpreter on this machine.
    let interpreters: Vec<&str> = ["lua5.4", "lua"]
        .into_iter()
        .filter(|name| interpreter_available(name))
        .collect();
    if interpreters.is_empty() {
        eprintln!("SKIP differential execution: neither lua5.4 nor lua is on PATH");
        return;
    }

    for preset in ["lite", "standard", "advanced", "maximum"] {
        let output = dir.path(&format!("{preset}.lua"));
        let build = artex(&[
            "build",
            input.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--preset",
            preset,
            "--seed",
            "20240607",
            "--target",
            "lua51",
            "--json",
        ]);
        assert!(build.status.success(), "{preset}: {}", stderr(&build));

        for interpreter in &interpreters {
            let expected = run_lua(interpreter, &input);
            assert!(
                expected.status.success(),
                "original failed under {interpreter}: {}",
                stderr(&expected)
            );
            let actual = run_lua(interpreter, &output);
            assert!(
                actual.status.success(),
                "{preset} artifact failed under {interpreter}: {}\n--- artifact ---\n{}",
                stderr(&actual),
                fs::read_to_string(&output).unwrap_or_default()
            );
            assert_eq!(
                stdout(&actual),
                stdout(&expected),
                "{preset} output mismatch under {interpreter}"
            );
            assert_eq!(actual.status.code(), expected.status.code());
        }
    }
}

#[test]
fn lite_build_still_matches_legacy_behavior_without_long_strings() {
    // Regression guard: with no string of `min_length` or more, LITE does not
    // append any extra pass to the JSON transformation list, preserving the
    // exact legacy string asserted by `tests/integration.rs`.
    let dir = TempDir::new("legacy");
    let input = dir.path("input.lua");
    fs::write(&input, "local value = 1\nprint(\"short-string\", value)\n").unwrap();
    let output = dir.path("out.lua");
    let result = artex(&[
        "build",
        input.to_str().unwrap(),
        "-o",
        output.to_str().unwrap(),
        "--json",
    ]);
    assert!(result.status.success(), "{}", stderr(&result));
    let text = stdout(&result);
    assert_eq!(
        json_string(&text, "transformations").as_deref(),
        Some(BASE_TRANSFORMATIONS)
    );
    assert!(json_string(&text, "footer").unwrap().contains(VERSION));
    assert!(json_string(&text, "output").is_some());
}
