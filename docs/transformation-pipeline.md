# Artex Transformation Pipeline (Phase 3)

This document describes the transformation framework and the passes that make
up Phase 3. It reflects exactly what is implemented in
`crates/artex-transformations`; nothing here is planned or advertised ahead of
the code.

## 1. Framework

Every transformation is a module implementing `framework::TransformPass`:

```rust
pub trait TransformPass {
    fn metadata(&self) -> PassMetadata;
    fn run(&mut self, program: &mut Program, ctx: &mut PassContext)
        -> Result<PassOutcome, TransformError>;
}
```

`PassMetadata` declares:

| Field | Meaning |
| --- | --- |
| `id` | Stable identifier used in configuration, ordering and reports |
| `description` | Human-readable purpose |
| `dialects` | Supported dialect bitmask (`LUA_AND_LUAU` for all Phase 3 passes) |
| `requires` | Hard dependencies: the named passes must also be registered |
| `after` | Soft ordering constraints (stable topological order) |
| `intensity` | Informational protection intensity class |
| `performance` | Informational estimated runtime impact (`Low`/`Moderate`/`High`) |

The pipeline is assembled with `PipelineBuilder`:

1. Passes are registered explicitly (`add_pass`) or from a resolved
   `TransformConfig` via `Pipeline::from_config(dialect, seed, config)`.
2. Duplicate identifiers, cycles and unsatisfied `requires` are rejected with
   structured `TransformError` values.
3. Independent passes respect their `after` constraints; `preferred_order`
   resolves remaining ordering between independent passes. `rename` declares
   `after` every other pass, so renaming always observes the final AST.
4. `Pipeline::run(chunk)` builds a `Program` (chunk + refreshed semantic
   model), gives every pass a `PassContext` with the dialect, the build seed,
   the intensity, a per-pass RNG derived from `seed.derive(pass_id)` and a
   shared `SpanAlloc` for synthetic nodes, then calls each pass in order.
5. After every pass that reports `changed`, the semantic model is refreshed
   and checked; semantic errors abort the pipeline with a
   `TransformError::Semantic`.
6. Each pass returns a `PassOutcome` (`changed` flag + integer metrics). The
   pipeline records a `PassReport` with the pass id, duration, changed flag and
   metrics. `PipelineRun` carries the transformed program and all reports.

`SpanAlloc` allocates unique synthetic spans after the last original span, so
generated nodes never collide with source spans used by span-based semantic
resolution and renaming.

## 2. Pass catalog

Order shown is the default dependency order. `rename` is always last.

| Pass id | Enabled by | Requires / after | Function |
| --- | --- | --- | --- |
| `control_flow` | STANDARD, ADVANCED, MAXIMUM | — | Semantics-preserving structural rewrites driven by the CFG |
| `constant_protection` | STANDARD, ADVANCED, MAXIMUM | after `control_flow` | Numeric/boolean literal rewrites and per-block repeated string dedup |
| `string_protection` | LITE, STANDARD, ADVANCED, MAXIMUM | after `constant_protection`, `control_flow` | Encodes runtime string literals behind generated decoders |
| `rename` | LITE, STANDARD, ADVANCED, MAXIMUM | after all others | Semantic local identifier renaming |

All four passes support Lua 5.1 and Luau and never modify Luau type positions
(including `typeof(...)` expressions), globals, field names or method names.

### 2.1 String protection (`string_protection`)

- **Scope.** Every `ExprKind::String` in runtime expression position whose
  byte length is at least `strings.min_length` and non-empty. Empty strings
  are always left untouched. Literal text segments of Luau interpolated
  strings are left untouched; expressions embedded inside `{...}` are visited
  and protected normally. Type-level string literals are never touched.
- **Strategies.** `add`, `xor`, `affine` and `auto`. `auto` chooses one of the
  three per string using the pass RNG, so every build seed produces a
  different strategy mix. `add`: `encoded[i] = (byte[i] + key[i]) mod 256`.
  `xor`: arithmetic bit-by-bit XOR helper (no bitwise operators, portable to
  Lua 5.1). `affine`: `encoded[i] = (byte[i] * a + key[i]) mod 256` with odd
  `a` derived from the string and key and its modular inverse passed to the
  decoder.
- **Output.** Each protected literal becomes a call to a generated decoder
  `f(encoded_literal, key_literal[, inverse])`. Only the decoders actually
  used by a build are prepended (parsed from internal templates, renumbered
  with synthetic spans and given fresh names). Decoders use only
  `string.byte`, `string.char`, `table.concat`, `#`, `%` and basic
  arithmetic, compatible with Lua 5.1 and Luau.
- **Correctness.** Encoding and decoding operate on bytes, so arbitrary
  binary data (NUL, 0xFF), Lua escape sequences, UTF-8 and long strings
  round-trip exactly. Unit tests compare decoded bytes against the original
  bytes for every strategy and edge byte values (`tests` in `strings.rs`).
- **Limitations.** Decoding happens every time the expression is evaluated;
  a literal inside a frequently called function is decoded on every call.
  This is a real runtime cost (see `docs/benchmarks.md`). Per-build string
  caching of decoded values or polymorphic decoders are not implemented in
  Phase 3.

### 2.2 Constant protection (`constant_protection`)

Three independent rewrites, each gated by configuration:

- **Repeated string deduplication** (`deduplicate_strings`,
  `min_repetitions >= 2`). String literals appearing at least
  `min_repetitions` times *directly inside the same block* are hoisted into
  fresh generated locals declared at the top of that block; the remaining
  occurrences become references to that local. Regions never cross a function
  boundary, so generated locals can never become upvalues of closures.
  Nested blocks and function bodies are processed as their own regions
  (inner first). Empty strings are never hoisted. A per-function local
  budget reserves 4 slots below the 200-local limit of Lua/Luau, counting
  existing locals, parameters and loop variables conservatively, so hoisting
  is skipped rather than produce uncompilable output when the budget is
  exhausted. When `string_protection` is also active, it later encodes the
  single hoisted literal.
- **Numeric constants** (`numbers`). Finite numeric literals are replaced by
  an equivalent arithmetic expression (`a + k`, `a - k`, `a * m`, `a / m`)
  only when the Rust `f64` result is bit-for-bit identical to the original
  value and every intermediate is finite. Integer-valued constants use only
  integral additive splits so they keep the integer subtype on runtimes that
  distinguish integers (Lua 5.4). `-0.0`, `NaN` and infinities are never
  rewritten.
- **Boolean constants** (`booleans`). `true`/`false` become comparisons
  between two equal seeded numeric literals (`k == k`, `k ~= k`, ...).
  Numeric comparison cannot trigger metamethods and always yields the
  original boolean.

All rewrites are selected with the per-pass deterministic RNG according to
the configured intensity (`low`: roughly half of eligible sites, `balanced`:
most, `high`: all). Different seeds produce different constants; equal seeds
reproduce identical output.

### 2.3 Control-flow transformations (`control_flow`)

`cfg.rs` constructs a control-flow graph for every statement block: basic
blocks, edges for `if`/`elseif`/`else`, `while`, `repeat`, numeric and generic
`for`, `break`, `continue` and terminal statements (`return`, `break`,
`continue`), plus scope metadata for names declared in each block. Guards in
`control_flow.rs` use the CFG and semantic model to rewrite only shapes whose
equivalence is locally provable:

| Option | Rewrite | Safety guard |
| --- | --- | --- |
| `invert_conditionals` | `if C then A else B end` → `if not C then B else A end`; `if C then A end` → `if not C then else A end` | Preserves branch evaluation order and scope; `not` on any truthy value is total in Lua |
| `rewrite_conditions` | `not (a == b)` → `a ~= b`, `not (a ~= b)` → `a == b`; De Morgan `not (a and b)` → `not a or not b`, `not (a or b)` → `not a and not b` | `==`/`~=` are exact negations in Lua even for NaN and metamethods. Relational comparisons (`<`, `<=`, `>`, `>=`) are deliberately left alone because `not (a < b)` is not equivalent to `a >= b` for NaN. De Morgan preserves short-circuit order and operand evaluation counts |
| `invert_loops` | `while C do B end` → `if C then repeat B until not C end` | Evaluates `C` the same number of times and in the same order as the original. Skipped when the body declares a top-level local whose name collides with a name referenced by `C` (the rewritten `until not C` would capture the body local instead of the outer name) |
| `repeat_to_while` | `repeat B until C` → `while true do B; if C then break end end` | Skipped when the body has a `continue` edge, a tail terminator, or top-level locals whose scope the condition needs (in Lua the condition sees body locals) |
| `double_negation` | condition `C` → `not not C` | Truthiness-preserving; opt-in (MAXIMUM only) |

Rewrites are applied to a fraction of eligible sites determined by intensity
and the per-pass RNG, never all-or-nothing garbage insertion. No dead code,
opaque predicates or junk instructions are added: every rewrite changes the
syntactic shape of an existing construct and keeps the CFG semantics
equivalent.

### 2.4 Identifier renaming (`rename`)

Semantic-driven local renaming (Phase 2) registered as the final pass. It
consumes the refreshed `SemanticModel`, renames locals, parameters, loop
variables, local functions and their references consistently (including
captured upvalues and `typeof(...)` references), and avoids globals, fields,
methods, `self`, keywords and every identifier already present in the AST
(including names generated by earlier passes).

## 3. Presets

Profiles are defined in `crates/artex-transformations/src/preset.rs` and
resolved by `artex-config`. Every field is real and observable in output.

| Setting | LITE | STANDARD | ADVANCED | MAXIMUM |
| --- | --- | --- | --- | --- |
| Intensity | `low` | `balanced` | `high` | `high` |
| Rename | yes | yes | yes | yes |
| String protection | yes | yes | yes | yes |
| String strategy | `add` | `auto` | `auto` | `auto` |
| String key length | 4 | 8 | 12 | 16 |
| String `min_length` | 20 | 2 | 1 | 1 |
| Constants | no | yes | yes | yes |
| String dedup `min_repetitions` | — | 3 | 2 | 2 |
| Control flow | no | yes | yes | yes |
| Invert conditionals / rewrite conditions | no | yes | yes | yes |
| Invert loops | no | no | yes | yes |
| `repeat` → `while` | no | yes | yes | yes |
| Double negation | no | no | no | yes |
| Default seed | fixed 0 | fixed 0 | fresh random | fresh random |

No preset claims virtualization, VM execution or any Phase 4 feature.

## 4. Seeds and build variation

`seed.rs` provides a 64-bit `Seed`:

- `Seed::from_u64(value)` for reproducible builds.
- `Seed::random()` using OS entropy (`getrandom`).
- `Seed::derive(pass_id)` derives an independent stream per pass, so adding
  or removing a pass does not shift the randomness seen by another pass.
- `Rng` is SplitMix64 with helpers for ranges, bytes and percentage chance.

Determinism contract: identical dialect, input, resolved configuration and
seed produce byte-identical artifacts. Different seeds vary string keys,
strategy selection, constant choices and control-flow selection. A fixed seed
is required to reproduce a build; the CLI prints the seed used, and the JSON
output includes it.

## 5. Limits and intentional non-goals

- No custom VM, bytecode, virtualization or anti-debugging in Phase 3.
- No opaque predicates, junk code or dead branches. Output growth comes only
  from real decoders, hoisted locals and equivalent rewrites.
- Control-flow rewrites are intentionally conservative; opportunities that
  cannot be locally proven safe are skipped.
- Luau execution tests are not possible without a Luau runtime on the
  development machine; Luau output is validated with Artex's parser and
  semantic analyser, and Lua 5.1 / 5.4 differential tests cover the shared
  runtime semantics.
- `unsafe` is limited to the CLI's counting global allocator used for
  benchmark heap measurements.
