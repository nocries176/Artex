# Artex Architecture

Artex is a Lua 5.1 and Luau protection platform written in Rust. The
architecture follows a staged compiler pipeline where every stage is an
independently testable crate with no circular dependencies.

## Pipeline

```text
source text
  -> artex-lexer          tokens + lexical diagnostics
  -> artex-parser         AST + syntax diagnostics + dialect detection
  -> artex-semantic       scopes, symbols, references, upvalues
  -> artex-config         TOML schema, validation, presets, CLI overrides
  -> artex-transformations configurable pass pipeline with dependency-aware
                          ordering, per-pass deterministic RNG, semantic
                          revalidation and per-pass reporting
  -> artex-codegen        minified Lua/Luau source with normalized literals
  -> artex-cli            artifact assembly, Artex footer, output validation,
                          JSON/verbose reports, benchmarks
```

Every artifact emitted by `artex build` ends with a footer naming Artex and
its exact compiler version:

```lua
--[[ Artex v0.1.0 ]]
```

The footer is a Lua block comment, so it is valid in any Lua/Luau chunk and
does not affect execution. `output.footer = false` is rejected by the
configuration validator.

## Workspace crates

| Crate | Responsibility | Dependencies |
| --- | --- | --- |
| `artex-diagnostics` | `Dialect`, byte `Span`, `Diagnostic`, `SourceFile` line/column rendering | none (std only) |
| `artex-lexer` | Dialect-aware tokenizer: keywords, names, numbers, strings (including long strings and Luau interpolated strings), comments, operators, source locations, malformed token reporting | `artex-diagnostics` |
| `artex-ast` | Span-preserving AST for Lua 5.1 and Luau (types, generics, if-expressions, compound assignments, interpolated strings, type aliases) | `artex-diagnostics` |
| `artex-parser` | Recursive-descent statements + Pratt expressions, dialect validation, error recovery, deep-nesting guard, conservative dialect auto-detection | `artex-diagnostics`, `artex-lexer`, `artex-ast` |
| `artex-semantic` | Scope graph, symbol table, reference resolution, shadowing, upvalue capture (transitive), `typeof(...)` references, semantic checks (`break`/`continue`, varargs) | `artex-diagnostics`, `artex-ast` |
| `artex-transformations` | Extensible pass framework (`TransformPass`, `Pipeline`, `PassContext`, reports) and passes: string protection, constant protection, control-flow transforms over a CFG, semantic local renaming, presets and seeds | `artex-diagnostics`, `artex-ast`, `artex-parser`, `artex-semantic`, `getrandom` |
| `artex-config` | Strict TOML schema (`deny_unknown_fields`), range/combination validation with field-level errors, preset resolution, CLI override merging (`resolve`), output/validation settings | `artex-diagnostics`, `artex-transformations`, `serde`, `toml` |
| `artex-codegen` | Minified source generator, deterministic literal normalization, precedence/associativity-safe printing | `artex-diagnostics`, `artex-ast` |
| `artex-bytecode` | Frozen v1 VM ISA, binary container encoder/decoder, static validator, disassembler (Phase 4, Milestone 4.2) | none (std only) |
| `artex-vm` | Lua 5.1 VM value model, frame/spill/`top`/open-range engine, loader, Rust reference interpreter, standalone `runtime.lua` template, isolated §5.3.3/§25 fixed-prefix predicate (Phase 4, Milestones 4.3–4.4; no AST/semantic/parser deps) | `artex-bytecode` |
| `artex-cli` | `artex` binary: `build`, `benchmark`, `config init`, `inspect`, `validate`, `version`, help; presets/seeds/flags, JSON/quiet/verbose modes, batch builds, output re-validation, heap-counting allocator | all front-end/config/transformations/codegen crates |

## Design decisions

### Custom lexer and parser

The front end is implemented in-tree rather than adopting an external Lua
parser. Reasons:

1. **Dialect control.** Lua 5.1 and Luau must be separated explicitly and
   unsupported syntax must produce clear errors instead of being silently
   accepted or miscompiled.
2. **Span fidelity.** Every AST node, symbol and reference keeps source
   spans used by diagnostics, renaming and protection passes.
3. **Full ownership.** Luau-only nodes (type annotations, type aliases,
   generics and type packs, if-expressions, compound assignment,
   interpolated strings) and future VM lowering need complete AST control.
4. **Predictable dependencies.** Third-party dependencies are limited to
   small, widely used crates: `getrandom` for OS seed entropy, and
   `serde`/`toml` for the strict configuration schema. There is no
   third-party Lua parser dependency.

The custom parser is verified by unit and integration tests, including
operator precedence/associativity, error recovery, dialect rejection and
deep-nesting protection.

### Semantic first

Identifier renaming is never implemented as textual replacement. The
semantic analyzer resolves every identifier occurrence to a local symbol or
a global and records upvalue capture. The renaming pass consumes that model,
so:

- globals and external API names are preserved;
- shadowed locals in disjoint scopes receive distinct names;
- captured/upvalue locals are renamed consistently in declaration and all
  nested references;
- implicit method `self` is never renamed;
- fresh names avoid every identifier already in the program and all
  Lua/Luau keywords;
- `typeof(...)` expressions inside type annotations are rewritten.

The semantic model is also refreshed and checked after every transformation
pass that changes the AST, so protection passes cannot silently produce
invalid scopes.

### Transformations as a configurable framework

Every protection is a `TransformPass` with metadata (stable id, description,
dialects, hard `requires`, soft `after`, intensity, performance impact) and a
structured `PassOutcome` (changed flag + metrics). `PipelineBuilder` resolves
ordering (including optional `preferred_order`) and rejects missing
dependencies, duplicates and cycles before running. `Pipeline::from_config`
turns a resolved `TransformConfig` into a pipeline. Each pass receives a
deterministic RNG stream derived from the build seed and its own id, so build
variation is reproducible and isolated per pass. See
[`transformation-pipeline.md`](transformation-pipeline.md) for pass
semantics, guards and limitations.

### Configuration and presets

`artex-config` owns the TOML schema, validation and merge precedence
(CLI > file > preset). Unknown fields, unknown enum values, out-of-range
numbers, contradictory seed settings, invalid pass orders and disabled
footers are rejected with errors naming the offending key. The four presets
(LITE, STANDARD, ADVANCED, MAXIMUM) are real profiles with observable
differences: pass enablement, intensity, string strategy/key length/threshold,
constant dedup threshold, loop inversion and double negation. None of them
claims or implements virtualization. See [`configuration.md`](configuration.md).

### Correctness before output complexity

Code generation preserves parenthesis nodes as parsed because Lua
parentheses can affect multiple-return adjustment. Operator precedence and
associativity are encoded in the generator's binding-power table so output
re-parses to the same grouping. Every artifact generated by the CLI is
parsed and (by default) semantically analyzed again before it is written to
disk.

### Literal normalization

- Numbers are emitted from their parsed `f64` value in canonical decimal
  form; overflowing non-finite literals keep their original text so runtime
  conversion behavior is not invented.
- Strings are re-escaped from decoded bytes, producing binary-safe output
  that handles control bytes, non-ASCII bytes, quotes and backslashes.
- Long strings are normalized to ordinary quoted strings.
- Luau interpolated strings keep interpolation semantics and escape literal
  braces/backticks/control bytes.

### Error handling and safety

- Lexer/parser/semantic errors carry spans; CLI renders `file:line:column`,
  the source line and a caret.
- Configuration errors distinguish usage/validation (exit code 2) from I/O
  (exit code 3) and compilation errors (exit code 1).
- The parser has a nesting limit (`MAX_NESTING = 100`) to prevent stack
  exhaustion on adversarial input.
- `unsafe` Rust is confined to the CLI's counting global allocator
  (`crates/artex-cli/src/alloc.rs`), required to report real heap usage in
  benchmarks with `std` only.
- The CLI reports the pipeline it actually ran and the transformations that
  actually changed the AST; it does not claim features that are not
  implemented.

## Current implementation status

- **Phase 1 (Foundation): complete.**
  - Workspace, diagnostics, lexer, AST, parser, semantic analysis, CLI,
    architecture/plan docs, integration tests.
  - Lua 5.1 and Luau syntax front ends.
- **Phase 2 (Basic obfuscation): complete.**
  - Local identifier renaming, comment removal, minification, literal
    normalization, initial code generation, footer, output validation,
    differential execution test against a reference Lua interpreter.
- **Phase 3 (Advanced transformations): complete.**
  - Transformation framework with metadata, dependency ordering, per-pass
    RNG, semantic revalidation, timing and metrics.
  - String protection with `add`/`xor`/`affine`/`auto` strategies and
    portable generated decoders.
  - Constant protection: bit-exact numeric rewrites, boolean rewrites,
    scope-safe per-block repeated string dedup with a local-variable budget.
  - Control-flow transformations over a CFG with conservative equivalence
    guards.
  - Real LITE/STANDARD/ADVANCED/MAXIMUM presets, deterministic and random
    seeds, TOML configuration with strict validation and CLI overrides.
  - `benchmark` command measuring compile stages, per-pass time, size, heap
    peak and execution equivalence/time when an interpreter is available.
  - Unit, integration, differential (Lua 5.1 and 5.4) and reproducibility
    tests; Luau validated statically because no Luau runtime is installed.
  - See [`benchmarks.md`](benchmarks.md) for actual measurements and
    [`configuration.md`](configuration.md) for the CLI/config reference.
- **Phase 4 (Custom VM): in progress (Milestones 4.1–4.4 complete).**
  - **4.1 (design):** specification frozen at revision 4.4 in
    [`vm-design.md`](vm-design.md) (no DEBUG section in v1, `SETLIST = 0x26`,
    conservative whole-subtree fallback for fixed prefixes before open
    expansions).
  - **4.2 (`artex-bytecode`):** ISA, binary container codec, static validator,
    disassembler and mutation fuzz tests.
  - **4.3–4.4 (`artex-vm`):** value model, frame/spill/`top`/`open_base`
    engine, loader, Rust reference interpreter and `runtime.lua` for the
    30-opcode basic subset (constants, moves, arithmetic/logic/comparisons,
    globals with dynamic environments, `NEWTABLE`/`GETTABLE`/`SETTABLE`,
    `JMP`/`JMPIF`/`JMPIFNOT`, `FORPREP`/`FORLOOP`, `VARARG`, `SETLIST`),
    isolated §5.3.3/§25 predicate in `predicate.rs`, and differential tests
    against native Lua 5.1.5.
  - Not yet implemented: `CALL`/`TAILCALL`/`RETURN`, closures/upvalues/cells,
    generic `for`, AST lowering, selection, pipeline/CLI/config integration
    (Milestones 4.5–4.8). The CLI does not claim virtualization.
  - Later phases (API/dashboard, additional dialect targets) remain planned in
    [`implementation-plan.md`](implementation-plan.md).
