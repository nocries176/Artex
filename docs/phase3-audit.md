# Phase 3 — Architecture Audit (Submilestone 3.1)

Date: 2026-12-30
Workspace: `crates/` (Rust workspace, edition 2021, MSRV 1.75)

## 1. Scope and baseline

The audit inspected every crate in the workspace before any Phase 3
integration work:

| Crate | Responsibility | State at audit |
| --- | --- | --- |
| `artex-diagnostics` | dialects, spans, diagnostics, source positions | stable (Phase 1) |
| `artex-lexer` | Lua 5.1 / Luau tokens and literal decoding | stable (Phase 1) |
| `artex-ast` | AST with spans, Luau types, if-expressions | stable (Phase 1) |
| `artex-parser` | recursive descent, dialect detection | stable (Phase 1) |
| `artex-semantic` | scopes, symbols, references, upvalues, `typeof` | stable (Phase 1) |
| `artex-codegen` | minified, precedence-safe source generation | stable (Phase 2) |
| `artex-transformations` | pipeline framework + passes | Phase 3 library passes present, not wired to CLI |
| `artex-config` | TOML configuration | **empty stub** |
| `artex-cli` | `build`, `inspect`, `validate`, `version` | still runs the Phase 2 pipeline only |

Baseline test command and result:

```text
cargo test --workspace
```

All existing tests passed before changes (unit tests per crate plus 7 CLI
integration tests, including the differential execution test against the
available Lua interpreter). The toolchain is `rustc 1.100.0` with `rustfmt`
and `clippy` installed.

## 2. Existing Phase 3 library passes

* `framework.rs` — `TransformPass` trait, `PassMetadata` (id, dialects,
  hard `requires`, soft `after`, intensity, performance impact),
  `PipelineBuilder` with stable topological ordering, semantic revalidation
  after every changed pass, per-pass timing/metrics (`PassReport`).
* `seed.rs` — 64-bit build seed, OS randomness via `getrandom`, SplitMix64
  `Rng`, per-pass derived streams (`seed.derive(pass_id)`).
* `strings.rs` — three byte-level encoders (`add`, `xor`, `affine`) plus
  `auto` strategy chosen per string. Encoded bytes and per-string key are
  emitted as Lua string literals; a portable Lua decoder generated from a
  parsed template is prepended to the chunk. Only `string.byte/char` and
  `table.concat` are used, so the output is valid Lua 5.1 and Luau.
* `constants.rs` — numeric literal rewrites proven bit-exact on `f64`,
  boolean rewrites via numeric comparisons, and repeated string hoisting.
* `control_flow.rs` + `cfg.rs` — CFG construction for statement blocks and
  safe structural rewrites: conditional inversion, `while` inversion,
  `repeat`/`while` rewrite guarded by `continue`/tail-terminator/scope
  analysis, and truthiness-preserving condition rewrites.
* `preset.rs` — four differentiated profiles (`lite`, `standard`,
  `advanced`, `maximum`) that never mention virtualization.
* `rename.rs` — semantic local renaming, constraint `after` all other passes.

## 3. Findings that required changes

1. **CLI not integrated.** `artex build` called `rename_locals` directly and
   reported that presets were "not differentiated yet". Phase 3 only existed
   as library code and was not reachable through the product.
2. **`artex-config` is an empty crate.** No TOML parsing, validation,
   preset/config merging or CLI override support existed.
3. **No pipeline constructor from configuration.** `Pipeline` could only be
   assembled manually; nothing translated a `TransformConfig` into passes.
4. **LITE profile vs. existing contract.** The LITE profile protected strings
   from 4 bytes, which conflicts with the existing CLI contract that the
   default build leaves short literals intact (tests assert literal content
   survives). LITE is a *lightweight* profile, so its string threshold is
   raised to 20 bytes; STANDARD/ADVANCED/MAXIMUM keep low thresholds.
5. **Chunk-level string hoisting can add upvalues to every closure.**
   `constants.rs` hoisted repeated strings to the top of the main chunk.
   Functions referencing those locals gain new upvalues, which risks
   exceeding Lua 5.1's 60-upvalue limit on already-large closures. Hoisting
   is therefore scoped per function region (root chunk or function body) and
   capped by the 200-local limit.
6. **Defaults for build variation were unspecified in the product.** The
   library says Advanced/Maximum use a random seed by default; the CLI must
   surface the chosen seed so builds can be reproduced, and accept
   `--seed`/`--random-seed` overrides.
7. **No benchmarks or Phase 3 documentation.** No command measured compile
   time, per-pass time, output size, execution time or memory.

## 4. Compatibility constraints to preserve

* Every artifact ends with `--[[ Artex vVERSION ]]` as its last line,
  regardless of preset or output options.
* Default invocation without `--preset`/`--config` stays behavior-compatible
  with the existing integration tests (short literals intact, exact legacy
  transformation list in JSON when no optional pass changed the AST).
* Luau type positions (including `typeof(...)`) are never rewritten by
  value-protection passes.
* Generated code must re-parse and pass semantic validation before writing.
* `unsafe` stays confined to the benchmark heap-counting allocator in the
  CLI (required to report real memory usage without extra dependencies).
* Lua 5.1 and Luau remain the only announced targets. No virtualization is
  advertised by any preset; that is Phase 4.

## 5. Planned changes

* `artex-transformations`: `Pipeline::from_config`, LITE threshold, safe
  per-function string dedup.
* `artex-config`: typed TOML schema with `deny_unknown_fields`, validation
  with field-level errors, preset resolution and CLI overrides.
* `artex-cli`: wire config + presets + seeds into `build`; add
  `--config`, `--seed`, `--random-seed`, `--intensity`, `--no-*`,
  `--no-validate`, `--order`; add `benchmark` and `config init` commands.
* Tests: config unit tests, framework tests, Phase 3 CLI integration tests,
  differential tests on every preset with the available Lua runtimes.
* Benchmarks: deterministic benchmark command reporting compile time,
  per-pass time, sizes, heap peak and execution time when a runtime exists.

## 8. Implementation status

All planned changes from section 7 were implemented in submilestones 3.2-3.8:
the transformation framework and `Pipeline::from_config`, strict TOML
configuration and CLI overrides, the four real presets, string/constant/
control-flow protection, deterministic and random seeds, Phase 3 CLI
integration tests (including differential execution on Lua 5.1.5 and Lua 5.4.8)
and the real `benchmark` command. See `docs/transformation-pipeline.md`,
`docs/configuration.md`, `docs/benchmarks.md` and `docs/implementation-plan.md`
for the final state and known limitations.
