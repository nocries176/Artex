# Artex Configuration Reference

Artex reads optional TOML configuration files. The schema is strict:
unknown fields, unknown values and out-of-range numbers are rejected with an
error naming the offending key. Command-line flags override file values, and
file values override preset defaults.

## 1. Precedence

```text
command-line flags  >  TOML file  >  preset defaults
```

Generate a documented template with:

```text
artex config init [path]
```

Without a path the template is printed to stdout; with a path it is written
to that file (existing files are never overwritten).

## 2. Schema

```toml
[compiler]
target = "auto"        # auto | lua51 | luau
preset = "standard"    # lite | standard | advanced | maximum
intensity = "balanced" # low | balanced | high (optional override)

[protection]
rename = true
seed = 12345           # deterministic build seed (u64)
random_seed = false    # mutually exclusive with `seed`
order = ["control_flow", "constant_protection", "string_protection", "rename"]

[protection.strings]
enabled = true
strategy = "auto"      # auto | add | xor | affine
key_length = 8         # 1..=64
min_length = 2         # 0..=4096

[protection.constants]
enabled = true
numbers = true
booleans = true
deduplicate_strings = true
min_repetitions = 3    # 2..=64

[protection.control_flow]
enabled = true
invert_conditionals = true
rewrite_conditions = true
invert_loops = false
repeat_to_while = true
double_negation = false

[validation]
enabled = true
check_semantics = true

[output]
footer = true          # mandatory; false is rejected
directory = "dist"     # optional default output directory for `build`
```

Every key is optional. Missing keys inherit from the selected preset.

### Validation rules

| Rule | Error |
| --- | --- |
| Unknown fields at any level | TOML parse error naming the field |
| `compiler.target` not `auto`/`lua51`/`luau` | Parse error listing allowed values |
| `compiler.preset` not a known preset | Parse error listing allowed values |
| `compiler.intensity` not `low`/`balanced`/`high` | Parse error listing allowed values |
| `protection.strings.strategy` unknown | Parse error listing allowed values |
| `protection.strings.key_length` outside `1..=64` | `key_length must be between 1 and 64` |
| `protection.strings.min_length` above `4096` | `min_length must be between 0 and 4096` |
| `protection.constants.min_repetitions` outside `2..=64` | `min_repetitions must be between 2 and 64` |
| `protection.seed` with `random_seed = true` | `seed and random_seed = true cannot be combined; pick one` |
| `protection.order` with unknown id | `unknown pass '...' (expected one of: ...)` |
| `protection.order` with a disabled pass | `pass '...' is listed in the order but is not enabled in the resolved configuration` |
| `protection.order` with duplicate id | `pass '...' is listed more than once` |
| `output.footer = false` | `the Artex footer is mandatory and cannot be disabled` |
| `output.directory = ""` | `must be a non-empty path` |

A relative `output.directory` is resolved relative to the directory
containing the configuration file.

### `protection.order`

The value is a list of pass identifiers from `control_flow`,
`constant_protection`, `string_protection`, `rename`. Every listed pass must
be enabled in the resolved configuration. Hard dependencies
(`rename` after every other pass, `constant_protection` after `control_flow`)
are always enforced even if the list requests otherwise.

## 3. Seed resolution

1. `--seed <u64>` → fixed seed.
2. `--random-seed` → OS random seed for this build.
3. `[protection] random_seed = true` → OS random seed.
4. `[protection] seed = <u64>` → fixed seed.
5. `[protection] random_seed = false` → fixed seed 0.
6. Otherwise the preset default: LITE/STANDARD → fixed 0; ADVANCED/MAXIMUM →
   fresh OS random seed.

The chosen seed is always printed (and included in JSON) so any build can be
reproduced with `--seed`.

## 4. Command-line options

```text
artex build <input...> [OPTIONS]
  -o, --output <path>       Output file (or directory for multiple inputs)
  --config <path>           TOML configuration file
  --target <dialect>        auto | lua51 | luau
  --preset <name>           lite | standard | advanced | maximum
  --seed <u64>              Fixed seed for reproducible output
  --random-seed             Fresh OS random seed for this build
  --intensity <level>       low | balanced | high
  --no-rename               Disable local identifier renaming
  --no-strings              Disable string protection
  --no-constants            Disable constant protection
  --no-control-flow         Disable control-flow transformations
  --no-validate             Skip validation of the generated artifact
  --order <a,b,c>           Explicit pass order (dependencies still enforced)
  --json                    Machine-readable JSON output
  -q, --quiet               Suppress informational output
  -v, --verbose             Show per-pass timings and metrics
```

`build` requires either `-o <path>` or `output.directory` in the configuration
file. Multiple inputs require a directory (existing or created).

Example:

```text
artex build script.lua --config artex.toml --preset maximum --seed 42 \
  --no-control-flow -o dist/script.lua -v
```

### Other commands

```text
artex benchmark <input> [OPTIONS]   # --preset, --seed, --runs, --config, --target, --json
artex config init [path]
artex inspect <input> [--ast] [--target]
artex validate <input> [--target] [--json]
artex version
```

`benchmark` defaults to all four presets with seed 0 unless `--preset`,
`--seed` or a config file selects otherwise. `--runs` (default 3, 1..=1000)
controls the number of compile repetitions (timings are medians) and
execution repetitions (means).

## 5. Exit codes and error format

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Compilation error (syntax/semantic input error, transformation failure, failed benchmark) |
| 2 | Usage/configuration error (bad flags, invalid TOML, validation rules) |
| 3 | I/O error (unreadable input/config, unwritable output, existing file on `config init`) |

Errors are printed to stderr as `error: <message>` with the offending field
or path named. Output-validation failures report the diagnostics of the
generated artifact and never write it to disk.

## 6. Output and validation

- Every build artifact ends with `--[[ Artex v0.1.0 ]]` (or the current
  version) on its own last line. `output.footer = false` is rejected.
- By default the generated artifact is reparsed and semantically analyzed
  before being written. `[validation] enabled = false` or `--no-validate`
  skips this check; `[validation] check_semantics = false` limits it to a
  syntax reparse.
- JSON output for `build` keeps the existing keys (`input`, `output`,
  `dialect`, `source_bytes`, `output_bytes`, `preset`, `renamed_symbols`,
  `transformations`, `seed`, `footer`). `transformations` always starts with
  `identifier_renaming,comment_removal,minification,literal_normalization`
  and appends `control_flow`, `constant_protection`, `string_protection` only
  when those passes were enabled and actually changed the AST.
