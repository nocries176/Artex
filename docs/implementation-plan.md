# Artex Implementation Plan

This plan follows the phases in the project README. Phases are implemented
sequentially and a phase is only marked complete when its exit criteria are
verified by tests and a manual execution check.

## Phase 1 — Foundation (COMPLETE)

### Goals

- Initialize Rust workspace and architecture.
- Lexer, parser, AST and semantic analysis for Lua 5.1 and Luau.
- Basic CLI.

### Implemented

- `artex-diagnostics`: dialects, spans, diagnostics, line/column rendering.
- `artex-lexer`: keywords, identifiers, decimal/hex (and Luau binary/underscore)
  numbers, short/long strings, escapes, comments, multi-character symbols,
  Luau interpolated strings, shebang, malformed token diagnostics.
- `artex-ast`: full Lua 5.1 + Luau node set with spans, including types,
  generics/type packs, if-expressions, compound assignment, interpolated
  strings and type aliases.
- `artex-parser`: recursive-descent statements, Pratt expressions with fixed
  left/right associativity, error recovery, nesting guard, dialect detection
  and explicit rejection of unsupported dialect syntax.
- `artex-semantic`: scope graph, symbol table, shadowing, references,
  transitive upvalues, implicit `self`, `typeof(...)` references, vararg and
  loop control diagnostics.
- `artex-cli`: `build`, `inspect`, `validate`, `version`, help; quiet,
  verbose, JSON, batch builds; `inspect` statistics and AST dump.

### Exit criteria verification

- Source files parse and syntax errors report accurate locations.
- Scope/symbol/reference/upvalue information is available and unit tested.
- Integration tests pass (`cargo test --workspace`).
- Deep-nesting guard prevents stack overflow on adversarial input.
- Left-associative operators group correctly (`a - b - c == (a - b) - c`).

### Notes fixed during verification

- Luau generic type packs (`T...`) now have a distinct AST node and parse in
  parameter/return tuples.
- Corrected precedence climbing so left-associative operators use
  `right_prec = left_prec + 1`.
- Corrected/expanded parser/semantic tests and reduced `MAX_NESTING` to a
  debug-build-safe limit on Windows.

## Phase 2 — Basic Obfuscation (COMPLETE)

### Implemented

- `artex-transformations`: semantic-driven local identifier renaming across
  declarations, references, parameters, loop variables, local functions,
  closures/upvalues and `typeof(...)` references. Globals, fields, methods,
  strings and implicit `self` are preserved. Fresh names avoid every
  identifier in the source and all keywords/contextual keywords.
- `artex-codegen`: minified generator preserving precedence/associativity,
  parentheses with multiple-return semantics, call/method sugar normalization,
  Luau types/generics/interpolation, directive-free comment-free output.
- Literal normalization: canonical numbers with round-trip precision checks;
  binary-safe deterministic string escaping; long-string normalization.
- `artex-cli build` runs parse -> semantic analysis -> rename -> codegen ->
  footer assembly -> reparse/reanalyze validation before writing.
- Every artifact ends with `--[[ Artex vVERSION ]]` on its own last line.
- CLI reports the actual transformations applied and warns in verbose mode
  that preset-specific profiles await Phase 3.
- Unit tests for codegen, renamer, parser precedence and generic type packs.
- CLI integration tests: footer placement, Lua/Luau builds, error handling,
  JSON output, inspect, batch builds, and differential execution of original
  vs obfuscated scripts with a Lua interpreter when available.

### Exit criteria verification

- Generated code executes with identical observable output in differential
  execution test.
- Scope validity: re-parsed/re-analyzed generated programs are clean; shadowed
  and captured locals resolve correctly.
- Strings/comments: comments are removed; string bytes (including `--[[...]]`
  and long string content) are preserved via escaping.
- Regression tests pass.

### Known limitations (intentionally deferred)

- String protection encoding, constant protection, control-flow
  transformations, build variation and real per-preset pipelines are Phase 3.
- Only the `Lua 5.1` and `Luau` front ends exist; Lua 5.2/5.3/5.4/LuaJIT
  targets are Phase 7.
- No VM, API, database or dashboard yet.
- The executable supports `lua5.4` differential tests locally; Lua 5.1
  runtime binary was not installed on the development machine, so
  differential execution uses the available Lua interpreter on
  Lua-5.1-compatible test scripts.

## Phase 3 — Advanced Transformations (COMPLETE)

Delivered in the README submilestones 3.1–3.8. See
[`phase3-audit.md`](phase3-audit.md), [`transformation-pipeline.md`](transformation-pipeline.md),
[`configuration.md`](configuration.md) and [`benchmarks.md`](benchmarks.md).

### Implemented

- **3.1 Audit and architecture:** workspace audit, baseline tests, documented
  compatibility constraints and the required changes before implementation.
- **3.2 Transformation framework:** `TransformPass` trait, `PassMetadata`
  (id, description, dialects, `requires`, `after`, intensity, performance
  impact), `PipelineBuilder` with dependency-aware stable ordering and cycle
  detection, `Pipeline::from_config`, per-pass derived RNG, semantic
  revalidation after every changed pass, per-pass reports with timings and
  metrics.
- **3.3 Configuration and presets:** `artex-config` strict TOML schema,
  range/combination validation with field-level errors, precedence
  CLI > file > preset, `config init` template. Real differentiated profiles:
  LITE (rename + add-encoded strings ≥ 20 bytes), STANDARD (+ constants,
  conditional rewrites, repeat→while, auto string strategies),
  ADVANCED (+ loop inversion, shorter dedup threshold, longer keys),
  MAXIMUM (+ double negation, longest keys). No virtualization claims.
- **3.4 String protection:** `add`, `xor`, `affine` and seeded `auto`
  strategies, per-string keys, generated portable decoders using only
  `string.byte`/`string.char`/`table.concat`/arithmetic (Lua 5.1 and Luau
  compatible), exact byte round-trip for binary data, escapes, UTF-8 and long
  strings; empty strings and strings below `min_length` untouched; type
  positions untouched; interpolated-string expressions protected.
- **3.5 Constant protection:** bit-exact numeric rewrites (only when the
  `f64` result and intermediates are proven identical; `-0.0`/NaN/infinity
  never rewritten), boolean comparison rewrites, per-block repeated string
  dedup that never crosses function boundaries and respects a per-function
  local budget (200-local limit), so no new upvalues or limit overflows are
  introduced.
- **3.6 Control-flow transformations:** CFG builder (`cfg.rs`) with basic
  blocks, loop/break/continue edges and scope info; guarded rewrites for
  conditional inversion, `==`/`~=` negation and De Morgan rewrites (NaN-safe:
  relational comparisons left alone), `while` inversion with shadowing
  guard, `repeat`→`while` with `continue`/tail-terminator/scope guards, and
  opt-in double negation. No junk code or dead-code insertion.
- **3.7 Seeds and build variation:** 64-bit fixed seeds, OS randomness via
  `getrandom`, per-pass derived streams; LITE/STANDARD default to seed 0,
  ADVANCED/MAXIMUM default to random; CLI prints the seed and JSON includes
  it. Reproducibility and variation tested.
- **3.8 Testing, benchmarks and docs:** unit tests per pass and config crate
  (including new dedup edge cases), framework ordering tests, 10 Phase 3 CLI
  integration tests (preset differences, determinism/variation, config +
  overrides, validation errors, `config init`, Luau builds, benchmark JSON,
  differential execution against Lua 5.1.5 and Lua 5.4.8, legacy regression
  guard). `artex benchmark` measures compile stages as medians, per-pass
  time, size, heap peak (counting allocator) and execution time/equivalence
  when an interpreter exists. Real measurements documented in
  `docs/benchmarks.md`.

### Exit criteria verification

1. Framework works: unit tests for ordering/cycles/duplicates/from_config;
   CLI runs configured pipelines and reports per-pass metrics.
2. TOML configuration works: config crate tests + CLI config/override/invalid
   config tests (exit codes 2/3, no artifact on error).
3. Presets differ observably: `presets_are_real_and_differ_observably` checks
   transformations, string protection thresholds, loop inversion and double
   negation across all four artifacts.
4. String protection implemented and tested: byte-level round-trip tests for
   every strategy/edge byte, AST protection tests, differential execution.
5. Constant protection implemented and tested: bit-exact numeric tests across
   seeds/edge values, boolean evaluator tests, dedup region/shadowing/budget
   tests.
6. Control-flow implemented and tested: CFG and guarded rewrite unit tests,
   differential execution of all presets on both Lua 5.1 and 5.4.
7. Seeds work: same seed byte-identical, different seeds differ, random seeds
   vary; tested in library and CLI.
8. Previous tests still pass: all Phase 1/2 unit and integration tests pass
   unchanged.
9. Benchmarks produce real results: `docs/benchmarks.md` records actual runs
   on the development machine.
10. Documentation matches implementation: architecture, pipeline,
    configuration and benchmark docs updated; no virtualization claimed.

### Known limitations after Phase 3

- No Luau runtime is installed on the development machine; Luau artifacts are
  validated with Artex's parser/semantic analyser but not executed. Lua 5.1.5
  and Lua 5.4.8 differential execution is performed for every preset.
- String decoding happens on every evaluation of a protected literal; this is
  measurable in `docs/benchmarks.md` and is the main runtime cost.
- Control-flow rewrites are intentionally conservative (no relational
  comparison negation, no dead-code/junk insertion, no loop unrolling).
- Only Lua 5.1 and Luau are announced targets; no VM/virtualization yet.
- Compile-time benchmark samples are single-machine medians and show typical
  run-to-run noise on the shared development machine.
- Tests do not include fuzzing/property suites for the parser/codegen (they
  were listed as a later testing item in the original plan; unit and
  integration coverage is extensive but not fuzzed).

## Phase 4 — Custom VM (in progress: Milestones 4.1–4.4 complete)

Specification: [`vm-design.md`](vm-design.md) (revision 4.4).

- **4.1 — Architecture audit & VM specification (COMPLETE):** revision 4.4
  freezes the v1 ISA, container format (DEBUG-free), dynamic per-frame
  `spill`, exclusive `top`, explicit `open_base`, `SETLIST = 0x26` placement
  and guard order, and the conservative whole-subtree fallback policy for
  fixed prefixes before open expansions (§5.3.3/§25).
- **4.2 — Bytecode representation and serialization (COMPLETE):**
  `artex-bytecode` crate (std only) with ISA encoding/decoding, v1 container
  codec, static validator, deterministic disassembler and fuzz tests.
- **4.3 — Runtime value model and execution engine (COMPLETE):** `artex-vm`
  crate (`artex-bytecode` only) with `value.rs`, `frame.rs`, `loader.rs`,
  `error.rs`, Rust reference interpreter and standalone `runtime.lua` for
  constants, moves, arithmetic/logic/comparisons and dynamic globals.
- **4.4 — Basic tables, control flow, numeric `for`, `VARARG`, `SETLIST` and
  isolated §5.3.3 predicate (COMPLETE):** adds `NEWTABLE`, `GETTABLE`,
  `SETTABLE`, `JMP`, `JMPIF`, `JMPIFNOT`, `FORPREP`, `FORLOOP`, `VARARG` and
  `SETLIST` in both the Rust interpreter and `runtime.lua`, plus
  `predicate.rs` (pure syntactic classifier with unit tests) and differential
  tests against native Lua 5.1.5. No AST lowering, selection, pipeline or CLI
  integration yet.
- **4.5–4.8 (PENDING):** `CALL`/`TAILCALL`/`RETURN`, explicit frames,
  prefix-free lowering and additive `artex-semantic` function inventory (4.5);
  closures/upvalues/cells (4.6); selective virtualization (4.7);
  pipeline/CLI/config integration (4.8).

## Phases 5–7 (later)

- Phase 5: bytecode/runtime integrity validation, performance work,
  benchmark automation.
- Phase 6: HTTP API, auth/API keys, PostgreSQL, job processing, TypeScript
  dashboard, commercial infrastructure, deployment documentation.
- Phase 7: Lua 5.2/5.3/5.4/LuaJIT targets, each with its own dialect tests
  and only announced after the suite passes.

## Verification commands

```bash
cargo test --workspace
cargo build --workspace
cargo run -p artex-cli -- build input.lua -o output.lua --target lua51 -v
cargo run -p artex-cli -- validate output.lua --target lua51
```
