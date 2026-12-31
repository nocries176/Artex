# Artex Custom VM — Architecture and Implementation Plan

Status: **Milestones 4.1–4.4 implemented (revision 4.4 frozen for v1).**
`artex-bytecode` (4.2) and `artex-vm` (4.3–4.4) implement the frozen v1 ISA,
container format, validator, Rust reference interpreter, Lua 5.1 runtime
template, isolated §5.3.3/§25 fixed-prefix predicate and differential tests
against native Lua 5.1.5. No AST lowering, selection, pipeline, CLI or preset
integration exists yet; nothing in the product CLI claims virtualization.
Milestones 4.5–4.8 remain pending.

Date: 2026-12-31

## 1. Scope

This document specifies the Phase 4 custom bytecode VM for Artex:

- what the current codebase can and cannot support;
- the execution model and value representation;
- the instruction set and bytecode format (with versioning);
- closures, upvalues and hybrid coexistence with native Lua;
- selective virtualization, fallback and configuration;
- compatibility boundaries between Lua 5.1 and Luau;
- testing, performance, protection and risk plans;
- the incremental roadmap for milestones 4.2–4.10.

The target of Phase 4 is a **real execution engine**: bytecode is produced
from the AST, validated, serialized, embedded in the artifact, decoded at
runtime and executed by an interpreter with Lua 5.1 semantics for the
supported subset. Unsupported functions are preserved as native transformed
Lua with an explicit, observable fallback reason.

## 2. Current architecture audit

### 2.1 Workspace state

The workspace has nine crates and no intermediate representation, bytecode or
VM crate:

| Crate | Relevant capability for the VM | Gap |
| --- | --- | --- |
| `artex-diagnostics` | `Dialect` (`Lua51`, `Luau`), byte `Span`, structured `Diagnostic` | none |
| `artex-lexer` | dialect-aware tokens, binary-safe string decoding, numeric literals | none |
| `artex-ast` | span-preserving AST for Lua 5.1 and Luau: statements, expressions, functions, varargs, multiple assignment/returns, tables, method calls, Luau types/interpolation/compound ops | no node IDs or parent links; VM lowering must walk the tree and map spans to semantic data |
| `artex-parser` | recursive descent + Pratt expressions, dialect detection, nesting guard, error recovery | none expected; runtime templates are parsed with this parser |
| `artex-semantic` | scope graph, symbol table, references (read/write/read-write, local/global), transitive upvalue capture, implicit `self`, `typeof(...)` references, `break`/`continue`/vararg diagnostics | no function inventory keyed by AST node, no direct mapping from a `FunctionBody` to its `ScopeId`/child functions; lowering needs these (additive extension proposed in §14) |
| `artex-codegen` | minified, precedence-safe Lua/Luau source generation; binary-safe string escaping; `generate_with_footer` | no changes expected; binary bytecode can be emitted as an `ExprKind::String(Vec<u8>)` literal |
| `artex-transformations` | `TransformPass` framework, dependency-ordered pipeline, per-pass seeded RNG, semantic revalidation after every changed pass, reports/metrics, string/constant/control-flow/rename passes, real presets | no IR or VM pass; presets explicitly do not enable virtualization yet |
| `artex-config` | strict TOML schema (`deny_unknown_fields`), validation with field errors, precedence CLI > file > preset, `resolve`, default template | no virtualization section yet (added only when the feature exists, in 4.8) |
| `artex-cli` | `build`, `benchmark`, `config init`, `inspect`, `validate`; presets/seeds/flags; JSON/quiet/verbose; output re-parse/re-analysis validation; counting allocator for compile heap peak | no VM diagnostics/reporting or VM benchmark stages yet |

Baseline verified before this design: `cargo test --workspace` passes 184
tests, `cargo clippy --workspace --all-targets` is clean, `cargo fmt --all --
--check` is clean. The only `unsafe` in the workspace is the CLI's counting
global allocator.

### 2.2 Pipeline and how a VM fits

Today `artex build` does:

```text
source -> parse -> semantic analysis -> Pipeline::from_config(...).run(chunk)
       -> artex_codegen::generate -> footer -> re-parse + re-analyze validation -> file
```

The transformation pipeline runs `control_flow` -> `constant_protection` ->
`string_protection` -> `rename` (with dependencies enforced by
`PipelineBuilder`). Each pass mutates the AST in place, the semantic model is
refreshed after every change and errors abort the pipeline.

A VM cannot be a separate code generator replacing `artex-codegen`: the
artifact must still be valid Lua 5.1/Luau source that runs on the user's
existing interpreter. The natural integration point is therefore an AST
transformation pass that:

1. selects eligible functions from the transformed AST + semantic model;
2. lowers each selected function subtree to bytecode;
3. replaces the selected function expression/declaration body with a call to
   an injected VM runtime that creates a VM closure from the embedded
   bytecode;
4. leaves every non-selected function as native generated Lua.

This is the hybrid model required by the README (§5.4): native, virtualized
and mixed output in one artifact, with explicit fallback.

### 2.3 Constraints discovered during the audit

1. **No IR exists.** The AST is the only intermediate representation. Phase 4
   needs a lowering stage from AST to a VM-oriented instruction stream; the
   existing `cfg.rs` is statement-level and lacks expression trees, register
   assignment, call/return/multi-return modeling and per-function prototypes,
   so it can inform control-flow structure but is not sufficient as the VM
   IR.
2. **The semantic model is span-keyed.** Symbols/references are looked up by
   `Span` and scopes carry the function body span. This is enough to resolve
   names during lowering, but a function inventory (node -> scope, parent,
   children, upvalue descriptors) should be added as an additive API in
   `artex-semantic` so lowering and selection do not re-derive scope
   relationships heuristically.
3. **Phase 3 string protection emits decoders as AST statements prepended to
   the chunk.** If a function is virtualized *after* string protection, the
   encoded strings and decoder calls are inside the bytecode, so plaintext
   string literals do not reappear in the VM constant pool. Running
   virtualization after the Phase 3 protection passes and before `rename` is
   the correct order (§10).
4. **`rename` must remain last.** Generated runtime code and VM closure
   creation expressions are parsed/AST-injected with fresh reserved names and
   synthetic spans, then re-analyzed; `rename` can safely rename remaining
   native locals, including boxed cell variables (§8.3).
5. **The output validator re-parses and re-analyzes the whole artifact.** The
   injected runtime snippet must itself be valid Lua 5.1 and pass semantic
   analysis (no `break`/`continue`/vararg errors), exactly like the Phase 3
   decoder templates.
6. **Luau has no reference runtime on the development machine.** Phase 3
   already validates Luau statically only. Phase 4 must not claim Luau
   virtualization without a real Luau runtime test environment.
7. **Generated artifacts end with `--[[ Artex vVERSION ]]`.** This remains
   mandatory and unaffected by virtualization.

## 3. Design goals and non-goals

Goals, in priority order:

1. **Semantic correctness** for the supported Lua 5.1 subset, verified by
   differential execution against Lua 5.1.5.
2. **Real execution**: instructions, registers, frames, calls, closures,
   upvalues, constants and error propagation are genuinely executed by the
   emitted interpreter; no source wrapping, no renamed-instruction facade.
3. **Honest selective virtualization**: unsupported or unprofitable functions
   stay native with a recorded reason; failures are never silent.
4. **Hybrid coexistence**: native code calls VM closures and VM closures call
   native Lua functions, tables, metamethods and globals transparently.
5. **Measured performance and size**: no fabricated claims; every milestone
   adds real measurements.
6. **Modularity**: bytecode format, lowering, runtime template, selection and
   pipeline integration are separate crates/modules with explicit boundaries.

Non-goals for the first implementation:

- Full Lua 5.1 or Luau language coverage.
- Luau virtualization (separate dialect support, deferred until a Luau
  runtime can be tested against).
- Anti-debugging, anti-tamper gimmicks or malware-style evasion; hardening is
  limited to real integrity/encoding measures in 4.9/Phase 5.
- A native (Rust) VM used as the shipped runtime: see §4.
- Virtualizing the main chunk in the first subset (§9.5).

## 4. Runtime placement: Rust compiler + Lua-hosted runtime

A protected artifact is executed by the user's Lua 5.1 or Luau interpreter,
where no Rust code is running. Therefore:

- **Rust side (compile time):** `artex-bytecode` owns the ISA definitions,
  bytecode container format, encoder, decoder and static validator;
  `artex-vm` owns AST lowering, prototype building, the selection policy and
  a **reference interpreter** used for tests and cross-checking; the
  transformation pass emits the runtime + bytecode into the AST.
- **Artifact side (run time):** a compact, portable **Lua 5.1 runtime
  template** is injected once per artifact (only when at least one function
  is virtualized), parsed by Artex's parser with synthetic spans and fresh
  identifiers, just like Phase 3's decoder templates. It decodes the embedded
  bytecode container and executes prototypes in an interpreter loop.

The Rust reference interpreter is not shipped to users; it is an oracle that
lets every instruction, prototype and edge case be unit-tested in Rust and
compared against the Lua-hosted runtime and against Lua 5.1.5.

The runtime template must use only Lua 5.1-portable constructs, Lua 5.1
operators, and the exact captured primitive set and classification specified
in §5.9 (mandatory: `getfenv`, `setfenv`, `select`, `unpack`, `error`,
`type`, `string.byte`/`char`/`sub`, and `math.floor`; conditionally required:
`setmetatable` for the default template's weak closure registry). It must not
use `debug`, `loadstring`, `coroutine` creation, or `pcall`/`xpcall` on the
execution path, and any non-portable extension is forbidden. In particular, there is
no protected-call wrapper around VM execution: Lua 5.1 cannot yield across
`pcall`, and the runtime must not add such a boundary (§5.6). Protected calls
are confined to test harnesses and never appear in the emitted runtime
template. Runtime-internal code uses its captured locals, not the current
main-chunk globals, and initialization has the explicit environment
precondition in §5.9.

## 5. Execution model

### 5.1 Register-based VM (choice and justification)

The VM is **register-based**: each function prototype has a fixed register
window (`R[0..max_registers-1]`), and instructions address registers directly
with 8-bit indices. Values that can be arbitrarily long — open call
arguments/results, incoming varargs, return lists and final expanded table
fields — are not confined to that 255-slot window; they live in the frame's
dynamically sized spill area with an explicit `open_base`, exclusive-end
`top` and one-instruction `open_valid` (§5.3–§5.4).

Alternatives considered:

- **Stack-based VM.** Simpler operand encoding, but every expression needs
  push/pop instructions and an explicit operand stack; typical arithmetic
  sequences take roughly twice as many dispatches as a register form, and
  local variables require load/store pairs. In a Lua-hosted interpreter each
  dispatch is a Lua loop iteration with table accesses and control-flow
  checks, so instruction count dominates runtime cost.
- **AST-walking interpreter.** Would require embedding an AST encoder and
  interpreter; dispatch on node kind and tree traversal per evaluation is
  slower and provides no compact bytecode representation to harden later.

A register machine matches Lua's own execution model (Lua 5.1 and Luau are
register-based), maps lexical locals directly to registers, makes temporaries
explicit for lowering, and keeps instruction count close to native Lua. It
also fits a 32-bit fixed-width instruction word with four 8-bit fields. The
cost is a small register allocator and explicit temporary management in
lowering, which is contained in `artex-vm` and testable independently.

### 5.2 Runtime values

Registers and constants hold **native host Lua values**: `nil`, boolean,
number (IEEE-754 double), string, table, function, userdata, thread. Values
are never boxed or copied by the VM. Consequences:

- Table identity, metatables, weak tables, userdata and host functions pass
  through unchanged.
- All operations are performed by the runtime using host Lua operators and
  library calls, so metamethods (`__add`, `__index`, `__newindex`, `__call`,
  `__eq`, `__lt`, `__le`, `__concat`, `__len`, `__unm`, ...), numeric string
  coercion, comparison rules and error raising follow the host interpreter's
  Lua 5.1 semantics automatically.
- Truthiness is host truthiness: only `nil` and `false` are falsy.
- Numbers in the constant pool are decoded from IEEE-754 bits (§7.3), not
  from decimal text, preserving exact doubles including `-0.0`, subnormals
  and infinities. NaN is preserved as NaN; NaN payload/sign bits are not
  guaranteed to survive host arithmetic (Lua does not expose them).

### 5.3 Registers, frames, spill area and `top`

Every logical VM function call is represented by a `Frame` table. A root
invocation from the host Lua stack allocates one **execution context**
`{ frames = {}, depth = 0 }` local to that host call; ordinary VM-to-VM calls
push frames onto that same stack without a new host Lua call or a new host
frame. A `Frame` contains:

- `proto`: the executing prototype (decoded code, constants indices,
  parameter/vararg flags, upvalue descriptors, `max_registers`);
- `fn`: the host Lua closure value that represents this VM function (its
  environment carrier, §5.7);
- `regs`: an array for the fixed static register window
  `R[0..max_registers-1]`, pre-sized to `max_registers`;
- `spill`: a dynamically sized Lua array for conceptual register addresses
  `>= max_registers`. Logical address `i >= max_registers` is stored at
  `spill[i - max_registers + 1]` (1-based). It grows on demand and may
  contain holes because values can be `nil`; the length operator `#` is
  never used to determine a count;
- `pc`: program counter (index into the decoded instruction arrays);
- `open_base`: integer conceptual register address of the **first** value
  written by the active range producer (§5.3.1); meaningful only when
  `open_valid` is true; dead and unusable to authorize any read when
  `open_valid` is false;
- `top`: the **exclusive** end of the active open value range
  `[open_base, top)` when `open_valid` is true (§5.3.1); while `open_valid`
  is false it is not a usable range end;
- `open_valid`: boolean one-instruction validity flag for an open range;
  `false` on frame entry, set `true` by a range producer together with
  `open_base = A` and `top = A + value_count` for the immediately following
  instruction only, cleared before any non-consumer instruction executes, and
  set `false` (with `top = B` and `open_base` dead) when `SETLIST` consumes
  its range (§5.3.1–§5.3.2);
- `cells`: the closure's upvalue cells (array of single-slot tables, §8);
- `varargs`: for vararg prototypes, a packed 1-based Lua array containing
  all extra arguments in order, with an explicit integer count `nvarargs`
  stored alongside it (for example `f.varargs`, `f.nvarargs`); `nil` and
  trailing `nil` arguments are represented by the count, not by `#`.
  Non-vararg prototypes receive no `varargs` array.

#### 5.3.1 Conceptual register file and the exclusive `top`

The VM distinguishes two things that revision 3 conflated:

1. **Statically addressable registers:** the fixed window
   `R[0..max_registers-1]` (`1 <= max_registers <= 255`). Every instruction
   register operand (`A`, `B`, `C` used as a register) must be in this range;
   the static validator enforces this. Locals, parameters, temporaries and the
   base registers of open operations live here. They consume at most 255
   static slots, as before.
2. **Dynamically sized open sequences:** argument lists, result lists,
   incoming varargs, return lists and final expanded table-constructor array
   fields may have any length the host Lua runtime can produce. They are
   represented by values in the **conceptual register file** at addresses
   starting at a static base register and extending upward. Addresses
   `0..max_registers-1` alias `regs`; addresses `max_registers..top-1` alias
   `spill[1..top-max_registers]`. These sequences are therefore unbounded by
   the 8-bit operand limit and are never truncated to 255 values.

`open_base` and `top` are integers `>= 0` and `open_valid` is a boolean.
Together they define the open-range state:

- When `open_valid == true`, an active open range exists and is **exactly**
  `[open_base, top)`: `open_base` is the first conceptual address written by
  the producer, `top` is the exclusive end, `top >= open_base`, and the count
  is `top - open_base`. The range is live only for the single instruction
  boundary immediately after its producer (§5.3.1).
- When `open_valid == false`, **no open range is active**. `open_base` and
  `top` are dead metadata: no instruction may interpret `[open_base, top)` or
  `[consumer_base, top)` as an argument, return, vararg, or
  table-constructor sequence. The canonical closed state after `SETLIST`
  consumption at base `B` is `open_valid = false`, `top = B`, and dead
  `open_base`; after an expired/abandoned range both `open_base` and `top`
  are dead.
- A valid base, sufficient `top`, or `open_valid` alone is never sufficient
  authorization for an open consumer. A consumer reads only if
  `open_valid == true`, it immediately follows the producer in dynamic
  execution order, its expected base **exactly equals** `open_base`, and
  `top >= open_base` (§5.3.1). It never selects a different starting address.

Consequences:

- Zero values at producer address `A` are represented by
  `open_base = A`, `top = A` (never a negative index or `A - 1`).
- One `nil` at `A` is represented by `open_base = A`, `top = A + 1`; the
  slot at `A` reads as `nil` but the count is 1. Zero values and one `nil`
  are always distinguishable.
- Values within the static window are read/written through `regs`; values at
  addresses `>= max_registers` are read/written through `spill` at
  `spill[i - max_registers + 1]`. A missing spill slot reads as `nil`. Range
  operations iterate from `open_base` up to `top-1`, never by `#`.
- Addresses outside `[open_base, top)` are outside the active open range;
  stale values there are never observed by a range consumer. A range
  producer that is not consumed by the immediately next instruction loses
  its `open_valid` state (and `open_base` becomes dead) before that
  instruction runs, so an intervening write can never modify a range that a
  later open consumer is allowed to read (§5.3.1). Clearing dead slots is
  part of `SETLIST` consumption (§5.3.2); clearing other dead slots is an
  optional memory optimization.
- `top` has no 255 or `max_registers` upper bound. Its only bound is the
  host Lua runtime's own limit on the number of values it can produce or
  consume; exceeding that is the same host error native Lua raises.

On frame entry `open_base = 0`, `top = 0` and `open_valid = false`; no open
range is active. Address `A` below is always a static register
`< max_registers`. The normative lifetime and exact-base rule is:

**One-instruction lifetime and exact-base invariant.** An active open range
`[open_base, top)` may be read only by the instruction immediately following
its producer in dynamic execution order, and only by a consumer whose
expected base exactly equals `open_base`. There must be no intervening
executed instruction and no control-flow transition (branch, conditional
branch, jump, `LOADBOOL` skip or loop instruction). At each instruction
dispatch:

- If the instruction is an **open consumer** (`CALL`/`TAILCALL B=0`,
  `RETURN B=0`, `SETLIST`), it first requires `open_valid == true`, then
  requires that its expected base exactly equals `open_base`, then requires
  `top >= open_base`. Only after those checks may it consume/capture the
  range, and it must capture/validate before making any register, spill,
  frame or table change. A base mismatch raises the deterministic malformed-
  bytecode error below.
- If the instruction is **anything else**, any active range from the
  preceding instruction expires before this instruction executes:
  `open_valid` is cleared to `false`, and `open_base` and `top` become dead.
  The instruction then executes normally. If it is itself a range producer
  (`CALL` with `B != 0`, or any `VARARG`), it sets its own
  `open_base = A`, `top = A + value_count`, `open_valid = true` for its own
  immediately following instruction.

Expected consumer bases and the deterministic errors (checked in this order;
details in §5.3.2 and §7.5):

| Consumer | Expected base | Range read |
| --- | --- | --- |
| `CALL`/`TAILCALL B=0` at `A` | `A + 1` | `[A+1, top)` |
| `RETURN B=0` at `A` | `A` | `[A, top)` |
| `SETLIST` with source base `B` | `B` | `[B, top)` |

Producers, consumers and fixed forms are therefore:

- **Range producers (set `open_base = A`, `top = A + value_count`, and
  `open_valid = true` for the next instruction):**
  - `CALL` with `C == 0` at `A`: after the call returns `n` results
    (including embedded/trailing nils), write addresses `A..A+n-1` and set
    `open_base = A`, `top = A + n`, `open_valid = true`. If `B == 0`, the
    call first also consumes the preceding range using expected base `A+1`
    (next bullet), then replaces the state with its own result range at `A`.
  - `CALL` with `C >= 1` at `A`: write exactly `C-1` values (padding with
    `nil` or truncating) at `A..A+C-2` and set `open_base = A`,
    `top = A + C - 1`, `open_valid = true`. In particular `C == 1` writes no
    values and establishes the active empty range `open_base = A`,
    `top = A`. If `B == 0`, the call first also consumes the preceding range;
    if `B != 0`, any older range expires before the call executes and this
    new state is armed for its successor.
  - `VARARG` with `B == 0` at `A`: copy all `nvarargs` values to
    `A..A+nvarargs-1` and set `open_base = A`, `top = A + nvarargs`,
    `open_valid = true`. `VARARG` is a pure producer: it does not consume
    the preceding range; any preceding active state expires before it
    executes.
  - `VARARG` with `B >= 1` at `A`: copy exactly `B-1` values (padding with
    `nil` or truncating) to `A..A+B-2` and set `open_base = A`,
    `top = A + B - 1`, `open_valid = true`; `B == 1` copies no values and
    establishes the active empty range `open_base = A`, `top = A`. As with
    every `VARARG`, it is a pure producer and does not consume a preceding
    range.
- **Open consumers (require the immediately preceding producer's
  `open_valid == true`, expected base `== open_base`, and `top >= open_base`;
  mismatch is `open range base mismatch`):**
  - `CALL`/`TAILCALL` with `B == 0` at `A`: require `open_base == A + 1`;
    consume arguments from `[A+1, top)` with count `top - A - 1`. The runtime
    captures/materializes arguments before results overwrite registers or
    the frame is replaced. `CALL` then applies its `C` rule above and
    finishes as a producer with `open_base = A` armed for its own successor;
    `TAILCALL` replaces/ends the frame, and a VM callee frame starts with
    `open_base = 0`, `top = 0`, `open_valid = false` (or the native call
    returns).
  - `RETURN` with `B == 0` at `A`: require `open_base == A`; return
    `[A, top)` with count `top - A`, after capturing the range, and
    terminate the frame.
  - `SETLIST A B C`: require its canonical operand placement
    (`A < B`, `C < B`, `A != C`, §6.2), `open_base == B` and
    `top >= open_base`; capture the table and key, consume `[B, top)`, and
    close the range as specified in §5.3.2.
- **Fixed-range and other instructions:**
  `CALL`/`TAILCALL` with `B == 1` consume zero arguments and `B >= 2`
  consume the static range `A+1..A+B-1`; they do not read or require
  `open_valid` for arguments, and any preceding active range expires before
  they execute (`open_valid = false`, `open_base`/`top` dead). `CALL` still
  produces results and sets `open_base = A`, `top`, `open_valid = true` per
  its `C` rule for its successor. `RETURN` with `B >= 1` returns the static
  range `A..A+B-2` (`B == 1` returns zero values) without reading
  `open_valid`, and terminates the frame. Every remaining instruction
  (moves, loads, arithmetic, table/global/cell operations, branches, jumps,
  loop operations, etc.) is neither an open consumer nor a producer: it
  expires any preceding active range before executing and leaves
  `open_valid = false`.

Guard order for every open consumer is: `open_valid == true` (else
`artex vm: invalid bytecode: no active open range`), then expected base
`== open_base` (else `artex vm: invalid bytecode: open range base mismatch`),
then `top >= open_base` (else `artex vm: invalid bytecode: open range
underflow`). A mismatch is detected before reading arguments/values, invoking
a callee, writing a table or returning, and before modifying any register or
spill slot. `SETLIST` additionally checks its canonical operand placement
before these range guards (§5.3.2).

Consequences of the lifetime and exact-base invariant:

- A valid producer→open-consumer pair is adjacent in the executed instruction
  stream (the consumer is the next instruction word at `pc+1`, with no jump,
  branch, skip or other instruction between) **and** the consumer's expected
  base equals the producer's output base `A`. Any intervening instruction,
  even one that does not write the range or one that writes only a static or
  only a spill slot, expires the range. An unconditional/conditional branch,
  jump, `LOADBOOL C=1` skip or `FORPREP`/`FORLOOP` executed as the next
  instruction also expires it, whether or not the branch falls through to a
  consumer; a later consumer raises
  `artex vm: invalid bytecode: no active open range`.
- An adjacent consumer with the wrong expected base is rejected with
  `open range base mismatch` even when `open_valid == true` and `top` is large
  enough. For example, a producer at `A=2` followed by `RETURN A=1 B=0`
  expects base 1 and cannot return the range at base 2; a producer at `A=3`
  followed by `SETLIST T=0 B=2 C=1` expects base 2 and cannot append the
  range at base 3. A consumer never selects a different starting address or
  falls back to another base.
- A matching-base active empty range is readable: producer at `A=2` with
  `open_base=2, top=2` followed by `RETURN A=2 B=0` accepts and returns zero
  values, and followed by `CALL A=1 B=0` accepts and passes zero arguments.
  A mismatched-base active empty range (for example `open_base=3, top=3`
  followed by `RETURN A=2 B=0`) still raises `open range base mismatch`;
  `open_valid == true` and `top` alone do not authorize it.
- A producer whose values are used only through fixed static registers or
  fixed counts needs no open consumer: the next ordinary instruction simply
  expires its unconsumed `open_valid` state (and dead `open_base`) without
  error, and the values remain in their registers/spill slots. This is what
  allows ordinary fixed-result `CALL`s and fixed-count writes. It does not
  authorize a later open consumer to read that expired range.
- Because only the immediately following instruction with the exact expected
  base can observe the range, no intervening instruction can overwrite a
  source static register or spill address before an open consumer reads it,
  and no consumer can accidentally read a different base's stale slots. The
  consumer itself must capture values before its own writes: `CALL B=0`
  snapshots/materializes arguments before storing results at `A..`;
  `TAILCALL B=0` copies arguments before frame replacement; `RETURN B=0`
  copies before returning; `SETLIST` validates its placement and base,
  captures the table/key, and validates them before clearing its source
  slots, and its `A < B`, `C < B`, `A != C` operands keep table and key
  outside `[B, top)` for every result count, including spill.
- `CALL B=0` is both a consumer of the preceding range and a producer of the
  next: it verifies `open_base == A+1` for its arguments, consumes/materializes
  those arguments, then writes results starting at `A` and sets
  `open_base = A`, `top`, `open_valid = true` for its immediate successor. A
  chain such as `g()`→outer `CALL B=0`→`CALL B=0` is valid only when each
  consumer is the immediate next instruction after the previous producer and
  each producer's output base matches the next expected base. Reusing the old
  argument range after `CALL B=0` is impossible; a later consumer sees the
  new result range only if adjacent, base-matched and otherwise fails with
  `no active open range` or `open range base mismatch`. This entire-range
  property is only for a **prefix-free** list: `CALL`/`TAILCALL B=0` passes
  exactly `[A+1, top)` and no static argument before it, and `RETURN B=0`
  returns exactly `[A, top)` and no static return value before it. Source
  expression lists that place fixed values before a final open expansion are
  not lowered to these forms and fall back under §5.3.3.
- A fixed-result `CALL` (`C >= 1`) or fixed-count `VARARG` (`B >= 1`) used
  as the final expression of a **prefix-free** argument or return list can
  feed an open consumer only if that consumer is emitted immediately after it
  **and** the producer's output base equals the consumer's expected base; the
  consumer then sees exactly `C-1`/`B-1` values. Lowering places the producer
  output at that expected base. If the count is not statically fixed, lowering
  uses `C=0`/`B=0`. Fixed results adjusted to fixed destinations have no open
  consumer and simply expire as above. A source list with a fixed prefix
  before that final expansion is excluded by §5.3.3, so it is never a
  `C>=1`/`B>=1` producer fed to an open consumer either.

Worked `open_base`/`top`/`open_valid` and lifetime examples (exclusive
convention):

```text
fresh frame (open_valid=false, open_base=0/dead, top=0)
    -> any open consumer                 : invalid bytecode: no active open range
call g at A=3 C=0 returns 0 results      -> active empty range: open_base=3, top=3, open_valid=true, [3,3) count 0
    call outer at A=2 B=0 immediately next -> expects base 3 (A+1); args [3,3) count 0; then arms outer range open_base=2
call g at A=3 C=0 returns 1 nil          -> active range [3,4) count 1 (R3 = nil); next matching consumer sees one nil
call g at A=3 C=0 returns 3 values       -> active range [3,6) count 3, open_base=3
    call outer at A=2 B=0 immediately next -> expects base 3; args [3,6) count 3 (spilling if max<6)
call outer at A=0 B=0 with active open_base=1, top=1 -> args [1,1) count 0 (active empty range)
call outer at A=0 B=0 with active open_base=1, top=2 and R1=nil -> args [1,2) count 1 (one nil)
call outer at A=0 B=0 with active open_base=1, top=5 -> args [1,5) count 4 (R1..R4, spilling if max<5)
vararg A=2 B=0 with nvarargs=0           -> active empty range: open_base=2, top=2, [2,2) count 0
vararg A=2 B=0 with nvarargs=3 (x,nil,z) -> active range [2,5) count 3, open_base=2 (address 4 in spill if max=4)
producer at A=1 returns 0 values         -> active empty range open_base=1, top=1; RETURN A=1 B=0 accepts, returns 0
producer at A=1 returns 3 values         -> open_base=1, top=4; RETURN A=1 B=0 returns count 3
producer at A=2 returns 2 values -> immediate RETURN A=1 B=0
    -> expected base 1 != open_base 2    : invalid bytecode: open range base mismatch; no values returned
call C=1 at A=3                          -> zero results; active empty range open_base=3, top=3, open_valid=true
    immediate next matching consumer     -> expects base 3; sees count 0
call C=2 at A=3                          -> one result (possibly nil); active range [3,4), open_base=3
    immediate CALL B=0 at A=2            -> expects base 3; args [3,4) count 1
call g at A=3 C=0 -> MOVE R4,R0 -> CALL outer A=2 B=0
    MOVE is not an open consumer         -> expires range before executing; CALL outer fails
                                            invalid bytecode: no active open range
call g at A=3 C=0 -> CALL outer A=2 B=0 C=0 -> RETURN A=2 B=0
    CALL outer consumes g's [3,top) args only because open_base=3 equals A_outer+1,
    then produces new range open_base=2, top=...; RETURN A=2 expects base 2 and consumes
    outer's results, never g's old arguments
vararg A=2 B=0 (x,nil,z) -> SETLIST T=0 B=2 C=1 immediately next
    -> open_base=2 matches B=2; SETLIST writes keys 1..3, clears addresses 2,3,4,
       sets top=2, open_valid=false (open_base dead)
    -> any following consumer without an immediately preceding producer fails no active open range
call g at A=3 C=0 -> SETLIST T=0 B=2 C=1 immediately next
    -> canonical SETLIST operands are valid, but open_base=3 != B=2:
       invalid bytecode: open range base mismatch; no table write or slot clear
vararg A=2 B=0 -> JMP target_consumer
    -> JMP is not an open consumer and expires the range before branching;
       the target consumer fails invalid bytecode: no active open range
```

### 5.3.2 `SETLIST` consumption invariant

`SETLIST A B C` is the only instruction that consumes an open range without
terminating or replacing the frame. Its canonical v1 operand placement is
part of the instruction format:

```text
A < B,   C < B,   A != C
```

`A` is the destination table register, `B` the expanded source base and `C`
the initial integer-key register, so both `R[A]` and `R[C]` lie strictly
below the source range `[open_base, top)` (with `open_base == B`) regardless
of how many values are produced (including values in `spill`). The static
validator and runtime loader reject any word violating these constraints
(§6.2, §7.5); the interpreter also defensively rechecks them before touching
the table, key or source slots.

As an open consumer it must also be the instruction immediately after its
producer in dynamic execution order (§5.3.1) and the producer's `open_base`
must equal `B` exactly. There is no instruction between the producer and
`SETLIST`, and table/key setup therefore happens before the producer. The
complete runtime rule is:

1. Defensively require the canonical placement above (`SETLIST operands`),
   then `open_valid == true` (`no active open range`), then
   `open_base == B` (`open range base mismatch`), then `top >= open_base`
   (`open range underflow`); otherwise raise the guard below before touching
   the table, key, range values or any slot. Capture the table value `R[A]`
   and the starting key `R[C]`, validate that the key is an integral number
   `>= 1`, and only then perform writes.
2. For `j = 0 .. top-B-1` in ascending order: let `v` be the value at
   conceptual address `B+j`; assign `table[start_key+j] = v` (assigning
   `nil` means the key is absent), then clear address `B+j` to `nil` (in
   `regs` or `spill`, whichever holds it).
3. Set `top = B` and `open_valid = false`; `open_base` becomes dead. This
   happens even when the consumed range was empty (`top == B`, zero values):
   the old active state is closed, not left reusable.

Invariant after `SETLIST`: the consumed values no longer exist in the frame's
register/spill slots and no open range is active. A subsequent `SETLIST` must
be immediately preceded by a fresh producer; calling `SETLIST` again directly
fails with `no active open range` instead of re-writing the old sequence (or
silently writing zero values). A subsequent `CALL`/`TAILCALL B=0` or
`RETURN B=0` likewise fails until a fresh producer has run immediately before
it. A fresh `CALL` (any `C`) or `VARARG` (any `B`) establishes a new range
with `open_base = A`, its own `top` and `open_valid = true`; that state lives
for the immediately following instruction only, so a consumer sees it only if
adjacent, base-matched (expected base `== open_base`) and otherwise raises
`no active open range` or `open range base mismatch`. Because consumed slots
are cleared and `open_valid` is false with `top = B`, old values cannot be
read even if a later producer establishes a range at a higher base and a
consumer's base spans the previously consumed addresses: those cleared slots
read as `nil`, never as the old values. `VARARG` is always a fresh producer
and is allowed immediately after `SETLIST` when the following consumer is
adjacent and base-matched; it does not depend on the previous range.

Runtime range guards (also in §7.5), checked in this order after the
`SETLIST` canonical-placement recheck:

1. Every open consumer (`CALL`/`TAILCALL B=0`, `RETURN B=0`, `SETLIST`)
   requires `open_valid == true`, which by the lifetime invariant means it
   immediately follows a producer; otherwise raise
   `error("artex vm: invalid bytecode: no active open range", 0)`.
2. Then exact base equality: `CALL`/`TAILCALL B=0` require
   `open_base == A+1`; `RETURN B=0` requires `open_base == A`; `SETLIST`
   requires `open_base == B`. Failure raises
   `error("artex vm: invalid bytecode: open range base mismatch", 0)`
   without reading arguments/values, invoking a callee, writing a table,
   returning or modifying registers/spill. A merely sufficient `top` value is
   never accepted as a substitute for exact base equality.
3. Then range bounds: every case accepts only `top >= open_base`; failure
   raises `error("artex vm: invalid bytecode: open range underflow", 0)`
   without clamping or silently reinterpreting `top`. (After exact base
   equality, `top >= open_base` is equivalent to `top >= A+1`,
   `top >= A` and `top >= B` for the three consumer forms respectively.)
4. `SETLIST` then checks that `R[C]` is an integral number `>= 1`; failure
   raises `error("artex vm: invalid bytecode: SETLIST base", 0)` before any
   table write or slot clear.

For `SETLIST`, a malformed placement that bypasses loader validation is
rejected by the interpreter's defensive recheck with
`error("artex vm: invalid bytecode: SETLIST operands", 0)` before the range
guards and before any table/register/spill access. Valid code cannot reach
that branch because the loader rejects the instruction during static
validation; a valid placement with a base mismatch still fails with
`invalid bytecode: open range base mismatch` before any table/register/spill
mutation.

No fixed-count or validated static range is allowed to exceed its static
register bounds; only open ranges may extend into `spill`.

`max_registers` is validated to be `<= 255`. Registers `0..param_count-1`
receive fixed parameters; missing arguments are filled with `nil` (registers
start as `nil`). For a vararg prototype, arguments at positions
`param_count+1..nargs` are copied into `varargs[1..nvarargs]` with explicit
`nvarargs = nargs - param_count`; for a non-vararg prototype extra arguments
are ignored. Parameters, locals and temporaries live in the static window;
temporaries are allocated by the lowering stack discipline (§9.4), and only
the *base register* of an open operation must be a static slot. An open
sequence can extend beyond `max_registers` in `spill` without the function
falling back for `too_many_registers`.

### 5.3.3 Fixed prefix before an open expansion (v1 policy)

Revision 4.4 resolves a boundary of the revision-4.3 whole-range model:
fixed values followed by a final open expansion, such as
`sink("prefix", g())`, `return "prefix", g()`, `return x, ...` or
`object:method("prefix", g())`. In each case the fixed prefix (including a
method call's implicit receiver `self`) occupies the registers immediately
after the callee/before the return base, while the final call or `...` wants
to write an arbitrary number of suffix values starting at that same expected
base. A single `[open_base, top)` range cannot contain both the fixed prefix
and an unbounded suffix without overwriting the prefix or violating exact-base
equality.

**Decision: conservative fallback (Approach B) in v1.** No separate prefix
staging is added. A source function containing any affected expression list
falls back **whole-subtree** to native transformed Lua with the explicit
reason `fixed_prefix_before_open_expansion` (§9.1, §9.6). This preserves
ordinary native Lua semantics for every affected pattern, including
evaluation order, zero/one-`nil`/embedded/trailing-`nil` results and counts
above 255. A virtualized function may still call native or VM callees
normally; only the affected candidate's body is not lowered to VM bytecode.

Approach A (separate prefix staging) was evaluated and is deferred. It would
need an explicit prefix buffer distinct from `[open_base, top)`, an exact
prefix count preserving `nil`, a way to mark/capture fixed prefix values
without changing left-to-right evaluation, consumer assembly concatenating
prefix and suffix for `CALL`/`TAILCALL`/`RETURN`, invalidation on every
expiry/error/yield, and validation for prefix bounds and spill. The current
v1 ISA has no instruction or operand that designates such a staging capture,
so Approach A would require a new instruction/operand form or additional
frame state and guards, plus format and differential-test surface. That
complexity is disproportionate for the first subset; it can be designed as
a future format-major change only if measurements/tests justify it.

**v1 supported and excluded expression lists.** In the table, "open final"
means the last expression is an **unparenthesized** function/method call or
`...` (so Lua expands it to zero or more values). Parentheses force exactly
one value and are fixed, not open.

| Context | Supported in v1 VM | Excluded → whole-subtree fallback |
| --- | --- | --- |
| Ordinary call, no fixed prefix | `sink(g())`, `sink(...)`, `sink(obj:m())` when the inner call itself has no open final argument | `sink("p", g())`, `sink(f1, f2, g())`, `sink("p", ...)`, `sink(g1(), g2())` |
| Tail call, no fixed prefix | `return g()`, `return ...` | `return sink("p", g())` (the argument list has a fixed prefix) |
| Method call | `obj:m()`, `obj:m(x, y)` (no open final argument) | `obj:m(g())`, `obj:m("p", g())`, `obj:m(...)` (implicit receiver `self` is always a prefix before an open final argument) |
| Return list | `return g()`, `return ...` (one open expression, zero prefix) | `return "p", g()`, `return f1, f2, ...`, `return x, g()` |
| Parenthesized final expression | `sink("p", (g()))`, `return "p", (g())` — fixed one value, no unbounded suffix | none due to parentheses |
| Table constructor final array field | `{1, 2, g()}`, `{1, 2, ...}` — fixed fields already in the table, `SETLIST` appends the open suffix | none |
| Fixed-destination adjustment | `local a,b = x, g()`, `a,b = x, g()`, generic-`for` explist, fixed-arity assignments — adjusted to a static destination count, no open suffix consumer | none |

The fallback predicate is syntactic and local to each affected list:

1. In a call argument list (ordinary or method call, including the argument
   list of an outer tail call), the final argument is open and there is at
   least one preceding argument value. For a method call the implicit receiver
   `self` always counts as a preceding value, even with no explicit prefix
   argument. (An ordinary call with zero preceding arguments is supported.)
2. In a `return` expression list, the final expression is open and there is
   at least one preceding return expression value.
3. Parenthesized calls/varargs are not open; a list whose final expression is
   not an unparenthesized call or `...` is fixed and unaffected.
4. Table constructors use `SETLIST` (§5.3.2) with fixed fields stored in the
   table already; they are not a fixed register prefix over an open range and
   remain supported. Assignments, local declarations and generic-`for`
   expression lists adjust to a statically known number of destinations and
   use fixed-count forms; they are not affected.

This is a lowering/eligibility policy, not a new bytecode rule. The VM frame
has **no** prefix fields: `open_base`, `top` and `open_valid` retain exactly
their revision-4.3 meanings, and an open consumer still reads only its whole
`[open_base, top)` range with exact base equality. The runtime cannot and does
not attempt to infer whether lower registers hold a source-level prefix;
hand-written bytecode that has fixed values below a valid matching range is
simply an open list whose fixed values are not arguments/returns. The
compiler invariant is that supported source lists lower to either a fully
fixed list or a prefix-free open list; affected source lists never emit an
open consumer and fall back instead. Consequently no new malformed-bytecode
error or validation case is introduced by revision 4.4, and `CALL`/`TAILCALL
B=0`, `RETURN B=0`, `SETLIST`, spill and all revision-4.3 guards are unchanged.

The execution context (frames, their `regs`, `spill`, `varargs`, `open_base`,
`top`, `open_valid` and cells references) is deliberately **not** stored in a global, module or
per-coroutine registry. It lives only on the suspended host Lua stack while
the VM runs (including across a yield), and is discarded by normal garbage
collection when the host frame returns or unwinds after an error. This is
what makes error recovery require no `pcall` cleanup and gives independent
coroutines independent execution state (§5.5–§5.6).

### 5.4 Calls, returns, frames and tail calls

Function calls use Lua's exact adjustment rules, implemented explicitly over
the static window and spill area of §5.3. Every active open range is exactly
`[open_base, top)` with count `top - open_base`. An open consumer is allowed
only when its expected base equals `open_base` exactly (§5.3.1); a value at an
address `>= max_registers` is read from or written to `spill`. In v1 an open
call/return range is always the complete argument or return list
(prefix-free); a list with fixed values before its final open expansion is
not represented by combining static prefix slots with an open suffix and falls
back as specified in §5.3.3.

- **Call arguments:** `CALL A B C` calls `R[A]` (a static register).
  `B == 1` passes zero arguments. `B >= 2` passes the `B-1` static values
  `R[A+1 .. A+B-1]` (validated inside the window) and expires any preceding
  open range before executing. `B == 0` passes the open range `[A+1, top)`,
  i.e. `top - A - 1` arguments, requires `open_valid == true`, exact
  `open_base == A+1`, and `top >= A+1`; it is valid only when the producer of
  that range was the immediately preceding executed instruction and wrote its
  output starting at `A+1` (§5.3.1). Arguments are captured/materialized
  before results overwrite `A..` or the frame changes. This whole-range form
  is **prefix-free**: `R[A]` is the callee and every argument comes from
  `[A+1, top)`; there are no static fixed arguments before the open suffix.
  When the last argument expression is a call or `...` and expands to zero
  values, `open_base = A+1` and `top == A+1` (zero arguments are passed); one
  `nil` result has `open_base = A+1` and `top == A+2` and passes one `nil`
  argument. A producer used as the final expression of a prefix-free argument
  list (including a fixed-result `CALL C>=1` or fixed `VARARG B>=1` when the
  exact count is statically represented) must write its output starting at
  `A+1` and be immediately followed by this consuming `CALL`/`TAILCALL B=0`;
  no argument/callee/setup/rebasing instruction may be inserted between them.
  An argument list with any fixed argument before an open final call/`...`, or
  any method call whose final explicit argument is an open call/`...` (its
  implicit receiver is a fixed prefix), must not be lowered to `CALL`/`TAILCALL
  B=0`; the whole candidate falls back under §5.3.3. If the final expression
  is parenthesized, it is one fixed argument and uses the fixed `B` form, not
  this open form.
- **Results:** Every `CALL` form sets `open_base = A` and arms its result
  range for the immediately following instruction only (§5.3.1). `C == 0`
  stores all results starting at `R[A]`, including results beyond the static
  window (they go to `spill`), and sets `open_base = A`,
  `top = A + nresults`; the callee value and all arguments are captured
  before results overwrite registers starting at `A`. `C == 1` writes no
  results and sets `open_base = A`, `top = A` (active empty range).
  `C >= 2` stores exactly `C-1` static results `R[A .. A+C-2]`, padding with
  `nil` or truncating, and sets `open_base = A`, `top = A + C - 1`
  (fixed-result producer; a following open consumer must be adjacent and
  base-matched). The runtime packs host results with an explicit count
  (`n = select('#', ...)`) so embedded and trailing `nil` values survive and
  are counted.
- **Returns:** `B == 1` returns zero values (canonical `A == 0`) and expires
  any preceding active range. `B >= 2` returns the `B-1` static values
  `R[A .. A+B-2]` and expires any preceding active range. `B == 0` returns
  the open range `[A, top)`, i.e. `top - A` values, requires
  `open_valid == true`, exact `open_base == A`, and `top >= A`; it requires
  the range to come from the immediately preceding producer, and captures the
  range only after those checks and before returning. `B == 0` is also
  **prefix-free**: every return value comes from `[A, top)` and there is no
  fixed return value before the open suffix. Zero values is
  `open_base == A, top == A`, and one `nil` is `open_base == A, top == A+1`
  with `R[A]` reading `nil`. A source return list with one or more fixed
  expressions before an open final call/`...` (for example `return "p", g()`
  or `return x, ...`) is not lowered to `RETURN B=0` and instead falls back
  with the whole candidate (§5.3.3); a parenthesized final call is one fixed
  value and uses a static `B >= 2` return. For a root return, the runtime
  copies the exact count from static registers and `spill` into a compact
  1-based return array and returns `unpack(out, 1, n)` (or bare `return` when
  `n == 0`). For a return to a VM caller, values are copied directly into the
  caller's result slots with the caller's `C` adjustment, possibly spilling.
- **Varargs:** `VARARG A B` is a pure producer: it expires any preceding
  active range before executing (it never consumes it), then sets its own
  `open_base = A` and range for the immediately following instruction only.
  `B == 0` copies all `nvarargs` incoming varargs to addresses
  `A .. A+nvarargs-1` (spilling if needed) and sets `open_base = A`,
  `top = A + nvarargs`. `B == 1` copies zero values and sets `open_base = A`,
  `top = A` (active empty range). `B >= 2` copies exactly `B-1` static values
  from `varargs`, padding with `nil` or truncating, and sets
  `open_base = A`, `top = A + B - 1`. The frame's `varargs[1..nvarargs]`
  array is never changed by `VARARG`.
- **VM-to-VM calls do not recurse on the host stack.** Every VM closure is a
  host Lua closure so it can be called, stored and have its environment
  changed externally. A weak-key/weak-value registry, private to the runtime,
  maps each such function value to its VM descriptor. On `CALL`/`TAILCALL`,
  the interpreter checks that registry: if the callee is a VM closure it
  pushes a new `Frame` (or replaces the top frame for `TAILCALL`) on the
  current execution context and continues the same interpreter loop. It does
  not call the callee's host closure. Call arguments are materialized with
  their exact count (spill included) and copied into the callee's parameter
  registers and `varargs` array; return values are copied back with the
  caller's `C`-result adjustment. The weak registry does not keep functions
  or descriptors alive (`__mode = "kv"`); the function's own closure/upvalue
  cycle is ordinary collectable Lua state.
- **Native, C and callable targets use one host call path.** For every other
  callee (native Lua function, standard-library/C function, table with
  `__call`), the runtime first flattens the argument sequence (static
  registers plus spill, exact count `n`, including embedded/trailing `nil`)
  into a contiguous 1-based array `argbuf[1..n]`. It then executes
  `pack(callee(unpack(argbuf, 1, n)))` for `n > 0`, or `pack(callee())` for
  `n == 0`, and copies the packed results by the caller's `C` rule. The
  packed result table carries `n = select('#', ...)`; holes and trailing
  `nil`s are read by index `1..n`, never by `#`. This is the only path for
  host calls, so native functions, C functions, callable tables and VM
  closures called through a native wrapper all use Lua 5.1 call semantics.
  A standard-library function or user table is never copied; tables and
  metatables are the host objects, so `__index`, `__newindex`, `__call`,
  arithmetic/comparison metamethods and shared table state behave identically
  across the native↔VM boundary. The number of arguments/results is not
  capped at 255 or at `max_registers`; the host Lua runtime's own limits on
  calls, `unpack`, stack and memory apply exactly as they do to native Lua.
- **Host interop:** a VM closure is an ordinary Lua function value (a host
  closure returned by `__vm_make`). Native Lua code can call it, store it in
  tables/upvalues, pass it to `pairs`/`ipairs`, standard library functions,
  C functions, metamethods or `pcall`/`xpcall`. Its host environment is its
  function environment (§5.7); globals are therefore per-function, not a
  single runtime-wide `_G`.
- **`pcall`/`xpcall`:** calls to them inside VM code are ordinary `CALL`s to
  the host functions. The runtime adds no protected-call wrapper and does not
  rewrite error objects, so `pcall(vm_fn)` returns the same
  `false, error_object` that native Lua would for table/number/string error
  objects; errors raised by host operations propagate directly. As in native
  Lua, `xpcall` runs its handler before unwinding; tracebacks still show VM
  runtime frames rather than original virtualized source lines (§5.8).

Execution context, frame stack and tail-call rules:

- Each external call into a VM closure creates one execution context with an
  empty frame stack and pushes the root frame (`depth = 1`). The incoming
  host arguments are all captured: fixed parameters into `regs` and (for a
  vararg prototype) all extra arguments into `varargs` with `nvarargs`;
  non-vararg extra arguments are ignored. It runs directly inside that host
  Lua closure (or a Lua-only helper called from it), never behind
  `pcall`/`xpcall` and never behind a C function.
- A `CALL` to a VM closure materializes the argument list and pushes a frame;
  a `RETURN` pops it and writes the adjusted results into the caller frame's
  registers/spill. At depth zero the root host closure returns those results
  to its native/host caller with their exact count.
- A `TAILCALL` to a VM closure replaces the current frame in place:
  prototype, registers, cells, varargs, function value, `open_base`, `top`,
  `open_valid` and `pc` are replaced with those of the callee (callee starts
  `open_base=0`, `top=0`, `open_valid=false`), while the caller frame below
  (if any) and the depth value are unchanged. The interpreter
  copies/materializes the tail-call arguments (which may include the
  caller's spill) before overwriting the frame fields, so overlapping source
  and destination slots are safe. Tail recursion between VM closures
  therefore neither grows the host stack nor increases logical depth.
- A `TAILCALL` to a native/C/callable target materializes and flattens its
  arguments first, performs the host call, and then returns its results from
  the current VM function. If the current frame is the root frame, the host
  call can be placed in return position; if it is nested, results are
  delivered to the caller frame after the call returns with the caller's
  result adjustment (possibly spilling). Chains of tail calls that cross
  native functions can still consume host stack; this is a documented
  difference from native Lua's proper tail calls and is covered by depth
  tests (§15).
- `CALL`/`TAILCALL` with `B == 0`, `RETURN` with `B == 0` and `SETLIST`
  enforce the runtime open-range lifetime, exact-base and guard rules of
  §5.3. Before any non-open-consumer instruction, a preceding active range
  expires (`open_valid=false`, `open_base`/`top` dead). An open consumer
  requires the immediately preceding producer's `open_valid == true`
  (otherwise `artex vm: invalid bytecode: no active open range`), then exact
  `open_base == A+1` (`CALL`/`TAILCALL B=0`), `open_base == A` (`RETURN
  B=0`) or `open_base == B` (`SETLIST`) (otherwise `artex vm: invalid
  bytecode: open range base mismatch`), then `top >= open_base` (otherwise
  `open range underflow`). It never clamps `top` to `max_registers` and never
  chooses a base different from `open_base`. `SETLIST` additionally requires
  canonical `A < B`, `C < B`, `A != C` (loader-enforced; defensively
  rechecked), consumes its range only when `open_base == B` as specified in
  §5.3.2 (clears the consumed slots, sets `top = B`, `open_valid = false`,
  `open_base` dead), so subsequent open consumers require an immediately
  preceding fresh producer with matching base. Fixed-count writes and
  fixed-range reads are statically validated to stay inside the static
  window; only open ranges may extend into `spill`.
- `CALL B=0` is both consumer and producer: it verifies `open_base == A+1`
  and consumes/materializes the immediately preceding range before writing
  results starting at `A`, then sets `open_base = A` and arms its own result
  range per `C` for its immediate successor. If that successor is not an open
  consumer, the new range expires without error; old argument values are
  never re-exposed as the new range, and a successor expecting a different
  base raises `open range base mismatch`.

### 5.5 Error handling, call depth and host-stack safety

Error propagation and cleanup:

- Errors from host operations (arithmetic on nil, calling a non-function,
  metamethod errors, `error(...)`, failed `assert`, a depth-guard error) are
  ordinary Lua errors and propagate through the host stack. A VM closure can
  be wrapped in `pcall`/`xpcall` by external code; a `pcall` inside
  virtualized code is an ordinary call to the host `pcall`.
- There is no protected call, no `finally` block and no shared mutable depth
  counter on the VM execution path. If an error unwinds a VM invocation, the
  host Lua stack discards the interpreter's local execution context, frame
  stack, registers, spill areas, varargs, open counts and pc; they become
  unreachable and are collected. No runtime state needs to be decremented or
  repaired, so a later call after
  `pcall` catches the error starts from a clean context. Cells/tables that
  remain referenced by user closures survive exactly as Lua values normally
  would.
- Calls made through host `pcall`/`xpcall` (for example `pcall(vm_fn, ...)` or
  `pcall(native_callback, ...)`) enter a new root execution context for each
  VM closure invocation. Errors are caught by the host `pcall` itself and
  its returned error object is the original Lua error value (a table stays
  the same table; a string is the host-generated string). No VM wrapper
  intercepts, clones or rethrows it.
- The runtime raises its own errors with `error("artex vm: <reason>", 0)`
  for malformed bytecode, unknown/out-of-range operands, call-depth overflow
  and guarded unsupported operations. These are internal/defensive errors: a
  valid compiled artifact never triggers the bytecode ones; malformed
  embedded bytecode is rejected cleanly before execution.
- Source line/name information is not preserved in runtime error strings or
  tracebacks. Errors raised by host operations inside virtualized code carry
  runtime-template source positions, and tracebacks show runtime frames, not
  original virtualized function lines. Error occurrence, error object
  identity for non-string objects and `pcall` status are preserved; this
  limitation is part of the reflection contract (§5.8).

Logical call depth and host stack:

1. **Logical VM depth** is the number of frames in the current execution
   context. `max_call_depth` bounds that number; the root frame counts as 1.
   A `CALL` to a VM closure checks `depth < max_call_depth` before pushing;
   `TAILCALL` reuses the frame and never increases it. On reaching the limit,
   the runtime raises `error("artex vm: call depth exceeded", 0)` before
   allocating the new frame. `RETURN`/frame replacement simply pops or
   replaces entries, so normal return requires no counter cleanup.
2. **Actual Lua host-stack depth** is not proportional to VM-to-VM calls:
   those are explicit frames in one interpreter loop. Host stack growth comes
   from native/Lua function calls and from reentrant entries (native code or
   a C callback calling a VM closure). Those boundaries are subject to the
   host interpreter's own stack guard. Lua 5.1.5 on this machine raises a
   clean `stack overflow` for deep Lua recursion (the probe found the
   boundary near 19,994 frames) rather than crashing; C-stack recursion has
   its own host guard. The VM test suite must verify the exact boundary and
   that the error is catchable and leaves no VM state behind (§15).
3. **Native-to-VM callback nesting** and **VM-to-native-to-VM reentrancy**
   each start a new execution context for the entered VM closure. Contexts
   are independent and have no parent pointer or shared depth counter (which
   would require cleanup on unwind). The per-context guard therefore limits
   logical frames within each context; alternating host callbacks are bounded
   by the host stack guard, not by the VM counter. Tests cover a native
   callback that calls a VM closure, a VM function that calls native code
   that calls back into VM, errors caught at several levels, and a coroutine
   resumed after failure.
4. **Tail-call execution** replaces a VM frame (no host or logical growth).
   A tail call to a native function may place the post-call return in the
   current host frame; native chains still use host stack (and are tested as
   the documented limitation).
5. **Independent coroutines** have independent contexts because each host
   call allocates its own context table on the coroutine stack. Suspending and
   resuming preserves that table and its frame stack; two coroutines calling
   the same VM closure never share frames or a depth counter. Shared cells
   and tables remain shared Lua values, as they would be for native closures.

`max_call_depth` design values: range `1..=10000`, default `10000`. The default
equals the hard maximum because explicit frames do not consume host stack;
lower values are an explicit user resource choice. The hard maximum is a
design target that milestone 4.5 must justify with repeatable Lua 5.1.5 tests
at the boundary (`N-1`, `N`, `N+1`), for direct and mutual recursion, tail
recursion beyond 100,000 calls, callbacks/reentrancy, error recovery, peak
memory and coroutine separation. If measurements contradict 10,000, the
design and default are revised before the limit is frozen; no implementation
may silently accept a larger value.

### 5.6 Coroutines and yield semantics (Approach A: yield-compatible VM)

The VM chooses **Approach A — yield-compatible execution** — rather than
excluding coroutines. The internal `pcall` wrapper from revision 2 is removed
from the execution path. The design relies on three properties:

1. The interpreter loop runs directly in a host **Lua** function; it is not
   entered through a C function or a protected call. Host Lua calls from VM
   code are ordinary Lua call sites.
2. VM-to-VM calls are explicit frames in the same loop (§5.4), not recursive
   host calls. The only host frames added on a normal VM call path are those
   of the initial closure and any genuine native Lua functions the program
   itself calls.
3. Errors need no cleanup handler: execution contexts, frames and registers
   are local Lua values that the host stack unwinding makes unreachable
   (§5.5). There is no depth counter or per-coroutine mutable state to
   restore.

Consequences and exact contract:

- **Suspension/resumption.** A call to `coroutine.yield` from VM code (or from
  a native Lua function it calls through ordinary Lua frames) suspends the
  whole host Lua frame that runs the interpreter loop. Its local context,
  frame stack, registers, spill areas, open counts, `pc`, cells and packed
  varargs remain alive on the coroutine stack. Yield arguments are returned
  to the resumer; resume arguments become the results of the `yield` call;
  execution resumes at the next VM instruction. No special save/restore code
  is needed and no value is lost, including embedded/trailing `nil`s; yield
  and resume lists use ordinary host Lua call semantics and are not capped at
  255 values by the VM.
- **Direct and aliased yields.** `coroutine.yield` is an ordinary global
  function value (per-function environment, §5.7). A local alias such as
  `local pause = coroutine.yield` is an ordinary value and works identically;
  the VM does not search for an identifier or require static yield
  analysis.
- **Callbacks.** A native Lua function that calls a VM callback adds an
  ordinary Lua frame; yielding from the callback works exactly as it does
  through native Lua, because Lua 5.1 permits yields across Lua call frames.
  A callback invoked by a C function (`pcall`, `xpcall`, `table.sort`,
  `string.gsub` callbacks, etc.) still cannot yield across that C boundary;
  the host raises its usual `attempt to yield across metamethod/C-call
  boundary` error. The VM neither adds nor removes such a boundary.
- **`coroutine.create`/`resume`/`wrap`/`status`** work as native host
  functions. `coroutine.wrap(vm_fn)` invokes the same closure; yields and
  propagated errors behave as for a wrapped native Lua function. There is no
  first-subset exclusion of `coroutine`.
- **Metamethods and iterators.** Arithmetic, indexing, comparison and call
  metamethods are executed by the host; if Lua 5.1 refuses a yield in a
  metamethod or C iterator, the same error occurs natively and in the VM.
  Pure-Lua iterators and callbacks can yield through their ordinary Lua
  frames.
- **Tail calls across yields.** A yield inside a tail-called VM closure
  suspends the same interpreter frame (the tail call replaced its frame in
  place). A tail call to a native yielding function is an ordinary host call
  with the usual Lua yield rules.
- **Reentrancy.** A native callback that enters a VM closure creates a fresh
  context on the coroutine/host stack. If it does not cross a C boundary, a
  yield inside that reentrant call suspends the coroutine with both contexts
  alive; resume returns to the innermost active host frame. Each context has
  its own frame stack and depth limit.
- **Errors/yield interaction.** A coroutine that dies from an error discards
  its context with the coroutine stack. A coroutine that yields and is later
  resumed after an error caught by external `pcall` (outside the VM) starts
  subsequent calls with a new context. No global "current VM" or depth flag is
  left set.

Required examples (all must match native Lua 5.1.5 output):

```lua
local function task()
    local value = coroutine.yield("paused")
    return value
end
local co = coroutine.create(task)
print(coroutine.resume(co))     -- true  paused
print(coroutine.resume(co, 42)) -- true  42
```

```lua
local pause = coroutine.yield
local function task()
    return pause("paused")
end
local co = coroutine.create(task)
print(coroutine.resume(co))     -- true  paused
print(coroutine.resume(co, 7))  -- true  7
```

Nested calls (`outer` → `inner` → `yield`), a callback invoked through a
native Lua function, `coroutine.wrap`, multiple yields, `nil`/multi-value
yield and resume lists, and a yield attempt through `pcall`/`table.sort`
(which must fail with the same host error as native Lua) are differential
tests (§15). The supported contract is "same as Lua 5.1.5's own yield
boundaries"; the VM claims no yield through C boundaries that native Lua
itself rejects.

### 5.7 Per-function environments

Lua 5.1 attaches one environment table to every Lua function. A nested
function inherits its creator's environment when it is created, but each
function's environment can then be changed independently. The VM preserves
this by making the **host Lua closure's own function environment** the single
source of truth for each VM closure. There is no separate `env` field in the
frame or descriptor that could diverge from what host `getfenv`/`setfenv`
observe.

Representation and access:

- Every VM function value is a host Lua closure created by the runtime
  factory. That closure is returned by `__vm_make` (root functions) or
  `CLOSURE` (nested prototypes) and is registered in the runtime's weak
  function→descriptor registry. The closure's host environment is its VM
  function environment.
- **Root creation from native code.** A creation site inside a native
  function passes the creator's current environment explicitly:
  `__vm_make(proto_index, captures, __rt_getfenv(1))`, where `__rt_getfenv` is
  the original host `getfenv` captured when the runtime was installed. Called
  directly from the creation-site function, `getfenv(1)` returns that
  function's current environment, exactly as a Lua closure literal would
  inherit it. The helper `__vm_make` calls `setfenv` on the new closure with
  that table, so it does not inherit the helper's own environment.
  `__rt_getfenv` is the captured original host `getfenv` from §5.9, not a
  lookup of the user's current global `getfenv`. This environment contract
  assumes the runtime initialized successfully under the §5.9 primitive
  precondition.
- **Nested creation from VM code.** `CLOSURE A Bx` creates the child host
  closure, reads the parent frame's environment at that instant with
  `getfenv(parent.fn)`, and applies `setfenv(child, env)` before returning the
  function value. This is the same inheritance rule as native Lua closure
  creation. A subsequent `setfenv(parent.fn, new_env)` does not retroactively
  change an already-created child.
- **Globals are dynamic per access.** `GETGLOBAL` computes
  `local env = getfenv(frame.fn)` and reads `env[K[Bx]]` on every execution;
  `SETGLOBAL` computes it and writes `env[K[Bx]] = R[A]`. The environment is
  **not cached** at closure creation, at root entry, or in the frame. An
  external `setfenv(vm_fn, env2)` (or `debug.setfenv(vm_fn, env2)`) takes
  effect on the next global access, including a change made by a callback
  while the VM function is running. Dynamic lookup is mandatory because
  `setfenv` can be called from arbitrary native code and from another
  coroutine operating on a shared function value.
- **External `getfenv`/`setfenv`.** Because `vm_fn` is an ordinary Lua
  closure, externally calling `getfenv(vm_fn)` returns its current
  environment and `setfenv(vm_fn, env2)` changes it. `debug.getfenv` and
  `debug.setfenv` operate on the same host environment and are preserved for
  function/thread targets outside virtualized code (§5.8). A VM call that is
  inlined as an explicit frame still uses `frame.fn`, so external changes are
  visible even when no host call boundary is crossed.
- **Metatables.** The environment table is used directly with ordinary host
  indexing (`env[key]`, `env[key] = value`), never copied, wrapped or
  `rawget`/`rawset`. `__index` and `__newindex` on an environment therefore
  fire exactly as in native Lua, including chains and errors. `setfenv`
  receives the table unchanged and raises the host's usual error if it is not
  a table.
- **Closures created before/after changes.** `factory` in `envA` creates a
  child whose environment is `envA`. After `setfenv(factory, envB)`, a new
  child inherits `envB`; the earlier child still has `envA` and can be changed
  independently with `setfenv(child, envC)`. Changing a child's environment
  does not change its siblings or parent. This is tested both for native
  parents creating virtualized children and for VM parents creating VM
  children.
- **Thread environment and `setfenv(0, env)`.** Setting thread 0's
  environment changes the running thread's environment, not the environment
  of existing functions. VM global access follows the executing closure's
  function environment, not `getfenv(0)`, so an existing VM closure is
  unaffected by `setfenv(0, env)` unless that closure's own environment is
  changed. New closures inherit the environment of their creating function
  (which may itself have been changed earlier); this matches Lua 5.1 closure
  inheritance. `loadstring`/`load` chunks loaded while the thread environment
  is changed keep native Lua 5.1 behavior; if such a chunk creates VM
  functions, the creation site inherits the chunk's current environment.
  `getfenv(0)` called externally is the unchanged host thread environment;
  coroutine threads have their own thread environment and independent VM
  execution contexts.
- **Stack-level calls inside virtualized code.** Direct references to
  `getfenv`/`setfenv` in a candidate make the whole candidate subtree fall
  back to native (§9.1), because numeric stack-level calls would observe VM
  runtime frames rather than original Lua frames and cannot be emulated
  reliably. If the standard host `getfenv`/`setfenv` is nevertheless reached
  indirectly from VM code (for example via an alias or a callback parameter),
  the runtime guards the known C function identity: a stack-level form
  (`getfenv()`/`getfenv(number)`, or `setfenv(number, ...)`) raises
  `artex vm: stack-level environment access is unsupported inside virtualized
  code` instead of returning runtime-local data. Function-target forms (if
  invoked via such an alias) operate on the real host environment and agree
  with §5.7. Wrappers around the standard functions cannot be recognized;
  that is a documented limitation, not a claimed static guarantee.

Concrete Lua 5.1 example (works with `factory` and the nested function both
virtualized):

```lua
local envA = {marker = "A", value = 1}
local envB = {marker = "B", value = 2}

local function factory()
    return function() return marker, value end
end

setfenv(factory, envA)
local childA = factory()            -- inherits envA
setfenv(factory, envB)
local childB = factory()            -- inherits envB
print(childA())                     -- A  1
print(childB())                     -- B  2
print(getfenv(childA) == envA, getfenv(childB) == envB) -- true true
setfenv(childA, envB)
print(childA())                     -- B  2
```

For `childA()` the VM executes `GETGLOBAL` for `marker` and `value` using
`getfenv(childA)` each time, so the external `setfenv(childA, envB)` is seen
immediately. The runtime's own helper code never uses the user's global
environment for VM globals.

### 5.8 Debug library and reflection compatibility contract

A VM closure is an ordinary host Lua closure, and VM execution uses the host
Lua stack. Exact source-level debug behavior (original locals, upvalues,
line numbers, stack levels, hooks on original instructions) is impossible
without fabricating data. The VM **does not** override `debug`, install fake
debug functions, or return invented source names/locals. The contract is
explicit in three categories:

1. **Preserved (and tested):**
   - `debug.getfenv(fn)` / `debug.setfenv(fn, env)` on a VM closure operate on
     its host function environment and agree with `getfenv`/`setfenv`
     (§5.7). `debug.getfenv(thread)` / `debug.setfenv(thread, env)` keep
     host thread-environment semantics externally.
   - `getfenv(vm_fn)` / `setfenv(vm_fn, env)` and `debug.getinfo(vm_fn, "f")`
     see the actual host function value (identity is stable).
   - `pcall`/`xpcall` status and non-string error object identity are
     preserved; `error` propagation does not depend on debug information.
2. **Requires fallback (static):**
   - Any candidate whose subtree directly references the global `debug`
     (including `local d = debug`, `debug.getlocal`, `debug.sethook`, etc.)
     falls back to native with reason `excluded_global: debug`.
   - Any candidate that directly references `getfenv` or `setfenv` falls back
     with `excluded_global: getfenv` / `excluded_global: setfenv`; this keeps
     stack-level environment reflection native. Aliases created inside the
     candidate still require a reference to the global, so they are caught;
     aliases passed in from native code are handled only by the best-effort
     runtime guard in §5.7.
   - These are whole-subtree fallbacks: if the root candidate contains the
     reference, none of its nested functions is virtualized.
3. **Explicitly unsupported by virtualization:**
   - `debug.getinfo` on active VM code sees runtime-template host functions,
     source names, line numbers and argument counts, not the original
     function; explicit VM frames do not appear as source stack levels.
     `debug.getinfo(vm_fn, "Snu")` is not source-compatible.
   - `debug.getlocal` / `debug.setlocal` on runtime frames see interpreter
     locals (`frames`, `regs`, `pc`, ...), not source locals. Modifying them
     through `setlocal` is unsupported and can corrupt execution; the runtime
     makes no promise for that case.
   - `debug.getupvalue` / `debug.setupvalue` on a VM closure expose the host
     closure's implementation upvalues (descriptor/runtime state), not the
     original lexical upvalues (which live in the cells table, §8).
     `setupvalue` is unsupported and can corrupt a VM closure.
   - `debug.traceback` and runtime error strings show interpreter frames and
     template positions, never original virtualized source lines. The
     traceback still reports a valid host stack and pcall error handling
     still works, but line-level fidelity is not claimed.
   - `debug.sethook` hooks fire for the runtime template's Lua execution, not
     for original VM bytecode instructions; line/count/call events do not
     correspond to original source. External hooks installed while a VM runs
     may slow it down and observe runtime frames. Source-level hook semantics
     are unsupported.
   - Boxed captured locals (§8.3) appear as cell tables only inside VM
     internals; no debug helper translates them back to source names.

Static analysis cannot detect every alias or every caller. Passing `debug`,
one of its methods, or a wrapper of them as a parameter/upvalue from native
code, or a separate native function inspecting a VM closure or active stack,
is outside what the candidate's source scan can see. The VM does not claim
otherwise.

As a best-effort safety net, `CALL` compares a native target with the captured
identities of the standard `debug.getinfo`, `debug.getlocal`,
`debug.setlocal`, `debug.getupvalue`, `debug.setupvalue`, `debug.traceback`
and `debug.sethook` functions. If one is invoked directly from virtualized
code (for example through an alias), the runtime raises
`artex vm: debug reflection is unsupported inside virtualized code` rather
than silently returning misleading runtime data. `debug.getfenv`/
`debug.setfenv` and standard `getfenv`/`setfenv` are handled as described in
§5.7. This identity check cannot recognize user wrappers, sandbox copies or
host-side inspection; those remain explicit limitations.

When exact reflection compatibility is required, virtualization can be
disabled completely: configuration `enabled = false` (and, once 4.8 ships the
CLI flag, `--no-virtualization`) leaves every function native and produces the
Phase 3 artifact; presets may also leave virtualization off. Automatic
whole-subtree fallback for direct `debug`/`getfenv`/`setfenv` references is
the per-function safety net. There is no "partial debug emulation" mode.
These runtime/reflection limits do not prohibit compiler-side development
debugging metadata (source spans, names, line/instruction maps, disassembly
listings, test diagnostics or development-only sidecars); that metadata is
kept outside the v1 artifact as described in §7.1.

### 5.9 Runtime primitive dependencies and initialization preconditions

The injected runtime prefix is ordinary Lua code at the top of the main
chunk. It initializes once, before any user statement of the chunk and before
any VM closure can be created. Its task is to obtain every host primitive it
needs and store the references in locals (upvalues of the runtime helper
functions). Runtime-internal code after initialization must use only those
captured locals, language operators, and local/parameter values; it must not
read any global through its own function environment.

**Primitive classification.** The runtime template depends on these Lua 5.1
standard-library names and no others. Each is **mandatory** (required by
every runtime template and validated on every artifact startup) or
**conditionally required** (required only when the template uses one
specific implementation detail; when the emitted template uses that detail,
it must capture and validate the primitive before user code exactly like a
mandatory one):

| Dependency | Class | Used for |
| --- | --- | --- |
| `getfenv`, `setfenv` | Mandatory | Reading/writing function environments in `__vm_make`, `CLOSURE`, `GETGLOBAL`/`SETGLOBAL`; `getfenv(1)` at creation sites through the captured reference |
| `select` | Mandatory | Counting varargs/results (`select('#', ...)`) and copying explicit counts |
| `unpack` | Mandatory | Passing materialized argument/return arrays to the host (`unpack(argbuf, 1, n)`, `unpack(out, 1, n)`) |
| `error` | Mandatory | Raising runtime errors (`artex vm: ...`, prefix 0 when supported) |
| `type` | Mandatory | Defensive validation of bytecode structures, captures, environments and dependencies |
| `setmetatable` | Conditional (default-template detail) | Creating the runtime's weak closure registry (`__mode = "kv"`) in the default template. It is **not** required by the bytecode execution model itself; it is required whenever the template implements closure-to-descriptor lookup with a metatable-based weak table, which the v1 default template does. A template variant that does not use a metatable-based weak registry may omit `setmetatable` only after that variant is specified and passes the registry/no-leak tests; until then the default template validates it at startup |
| `string.byte`, `string.char`, `string.sub` | Mandatory | Byte-level container/constant/IEEE-754 decoding |
| `math.floor` | Mandatory | Integer checks and numeric decoder/loop bookkeeping |

The mandatory set is fixed. The bootstrap validates **every mandatory
dependency** before any user statement runs or any VM closure is returned,
and it also validates every conditional dependency required by the emitted
template (`setmetatable` for the default v1 template) in the same startup
pass. Validation is never lazy on first use: a missing or wrong-typed
mandatory primitive, or a missing/wrong-typed `setmetatable` when the
default template uses the weak registry, aborts initialization before user
code. If a runtime variant changes which primitives it uses, this table,
the variant's precondition and §15.17 must be updated and tested before it
ships.

Operators (`+ - * / % ^ .. == ~= < <= and or not # ...`) and numeric
for-loop syntax are language features, not library dependencies. The runtime
must not require `debug`, `loadstring`/`load`, `pcall`/`xpcall`, `coroutine`
creation, `os`, `io`, `table.concat`, `tonumber`, `tostring`,
`rawget`/`rawset`, `pairs`/`ipairs`, or `_G`. If implementation work shows
that an additional library primitive is necessary, this section and the
precondition tests must be updated before that primitive is used; the list
must not silently grow.

**How references are obtained.** At the start of the runtime prefix, the
template reads the names above once from the main chunk's current function
environment into fresh local variables (`local __rt_getfenv = getfenv`, and
so on; for `string`/`math` it captures the library table, checks it is a
table, then captures the required fields). It then validates every mandatory
captured reference, plus `setmetatable` when the emitted template uses the
metatable-based weak registry (the default template), before defining/using
the loader or closure factory. Because `type` or `error` itself may be
missing, validation is ordered so that: when both `type` and `error` are
usable functions, a missing or wrong-typed dependency raises
`error("artex vm: runtime prerequisite missing or invalid: <name>", 0)`
(including `<name> = setmetatable` when the default template requires it);
when `error` or `type` is itself missing, the bootstrap raises a plain Lua
runtime error (for example by calling a nil local) rather than silently
continuing. In either case no VM closure is returned and no user statement
runs. The runtime never searches `_G`, the registry, `package.loaded` or the
debug library for a replacement.

The captured `__rt_getfenv` is also the reference used by native creation
sites (`__rt_getfenv(1)`) and by runtime helpers. It is the host `getfenv`
captured at initialization, not the user's current global name. User global
access inside virtualized functions still calls the captured `getfenv` on
`frame.fn` every time (§5.7); it never uses the main chunk's environment
directly.

**Supported precondition and limitations.** The runtime is initialized
successfully only when the main chunk's function environment **at the time
the runtime prefix runs** provides every mandatory dependency above, plus
every conditional dependency required by the emitted template
(`setmetatable` for the default template's weak registry), under its
standard name with Lua 5.1 behavior. Because the prefix is prepended,
validation runs when the chunk starts whenever the artifact contains any
virtualized
function, even if no VM closure is invoked later. This applies equally when
the host loads the artifact with a custom environment
(`setfenv(loadstring(artifact), env)`, `load` with an environment in a later
dialect, sandbox loaders, etc.): `env` must include every mandatory
primitive and any conditional primitive the emitted template uses
(`setmetatable` for the default template), or wrappers with equivalent
Lua 5.1 semantics. Required behavior includes:

- Environment compatibility with an arbitrary custom main-chunk environment
  is **not claimed** when the initialization environment omits a required
  primitive or replaces it with a non-function/incompatible function.
  Missing/non-callable dependencies fail closed at initialization as above;
  a callable replacement with different semantics is not detected and is
  outside the supported contract.
- A host/sandbox that strips mandatory primitives (`getfenv`, `setfenv`,
  `unpack`, `select`, `error`, `type`, `math`, `string`) or, for the default
  template, the conditional `setmetatable` must either supply compatible
  implementations or build with virtualization disabled (`enabled = false`;
  `--no-virtualization` from 4.8), in which case the artifact is plain
  Phase 3 Lua with no runtime prefix and no such precondition.
- Once initialization has succeeded, later removal or replacement of these
  names in the main chunk's environment (or in user function environments)
  does not change the runtime's captured locals; runtime internals continue
  to use the captured functions. User-level code/VM globals follow their own
  function environments under §5.7. A creation site's `__rt_getfenv(1)`
  still observes the creator function's environment at creation time, as
  required for closure inheritance.
- The runtime helpers themselves are host closures created in the main
  chunk's initialization environment, but they perform no global lookups;
  all host operations go through captured locals. This is what isolates them
  from user redefinition of globals after startup.
- `debug`/reflection and source-level environment tricks cannot be used to
  bypass these prerequisites; the runtime does not override or emulate
  missing standard libraries.

The custom-environment contract is tested explicitly in §15.17. The
function-target environment compatibility of §5.7 is conditional on this
initialization precondition; it is not a claim that arbitrary sandboxed
main-chunk environments can run a virtualized artifact.

## 6. Instruction set

### 6.1 Encoding

Every instruction is one fixed 32-bit word. There are no variable-length
instructions and no instruction prefixes. Bits are numbered from 0 (least
significant). The abstract word is:

```text
 31          24 23          16 15           8 7             0
+--------------+--------------+--------------+---------------+
|      C       |      B       |      A       |    opcode     |
+--------------+--------------+--------------+---------------+
  8 bits         8 bits         8 bits         8 bits
```

On disk/wire the word is serialized **little-endian**, so the four bytes in
file order are:

```text
byte 0 = opcode = word[7:0]      = word & 0xFF
byte 1 = A      = word[15:8]     = (word >> 8) & 0xFF
byte 2 = B      = word[23:16]    = (word >> 16) & 0xFF
byte 3 = C      = word[31:24]    = (word >> 24) & 0xFF
```

Equivalently, `word = opcode | (A << 8) | (B << 16) | (C << 24)`. The
opcode is always an unsigned 8-bit value; `A`, `B`, `C` are always unsigned
8-bit values when interpreted individually. There are no unused/reserved
bits inside the 32-bit word: every bit belongs to one of the four fields or
to the 16-bit operand formed from `B` and `C`.

Derived operands (only the ones named by an opcode's layout exist for that
instruction):

- **ABC:** `A`, `B`, `C` are three independent 8-bit operands. A field not
  used by the opcode is a "must be zero" field (§6.2), not a reserved value.
- **ABx:** `A` is 8 bits and `Bx` is the 16-bit unsigned value
  `Bx = B | (C << 8)`. `B` is the low byte of `Bx`; `C` is the high byte.
  `Bx` range is `0..=65535`. Constant and prototype indices are `u16` and
  are carried in `Bx`.
- **AsBx:** `A` (when present) is 8 bits and `sBx` is the 16-bit **two's
  complement** value of the same 16-bit field: `Bx = B | (C << 8)`;
  `sBx = Bx` for `Bx < 0x8000`, otherwise `sBx = Bx - 0x10000`. Its range is
  `-32768..=32767`. Encoding a signed jump writes `Bx = sBx & 0xFFFF`, then
  `B = Bx & 0xFF`, `C = (Bx >> 8) & 0xFF`.
- **AB:** `A` and `B` are independent; `C` must be zero.
- **A:** `A` is the only field; `B` and `C` must be zero. (`JMP` has no `A`
  operand: it uses the AsBx layout with `A` required to be zero.)

Jump target calculation is always `target = pc + 1 + sBx`, where `pc` is the
zero-based instruction index of the jump itself and `pc + 1` is the following
instruction (matching Lua's convention). Because instructions are fixed
4-byte words, every target in `0..=code_len-1` is an instruction boundary.
A target outside that interval is invalid; there is no byte-level branch.

Layout tags used in §6.2 are exactly: `ABC`, `ABx`, `AsBx`, `AB`, and `A`.
The opcode table is part of format major version 1; it is not legal to
reinterpret bits under a different layout for the same opcode.

Worked encoding examples:

1. **`ADD R5, R2, R7`** — opcode `0x09`, `A=5`, `B=2`, `C=7`.
   `word = 0x09 | (5 << 8) | (2 << 16) | (7 << 24) = 0x07020509`;
   bytes `09 05 02 07`. Decoding: opcode `0x09` (ABC), `A=0x05`, `B=0x02`,
   `C=0x07`.
2. **`LOADK R3, K[258]`** — opcode `0x01`, layout ABx, `A=3`,
   `Bx=258=0x0102`, so `B=0x02`, `C=0x01`.
   `word = 0x01020301`; bytes `01 03 02 01`. Decoding:
   `Bx = 0x02 | (0x01 << 8) = 0x0102 = 258`.
3. **`JMP` at `pc=10` with `sBx=-2`** — opcode `0x17`, layout AsBx, `A=0`,
   `sBx=-2` encodes as `Bx=0xFFFE`, `B=0xFE`, `C=0xFF`.
   `word = 0xFFFE0017`; bytes `17 00 FE FF`. Decoding:
   `Bx=0xFFFE`, `sBx=0xFFFE-0x10000=-2`, `target=10+1-2=9`.
4. **`JMPIF R4, +3` at `pc=20`** — opcode `0x18`, layout AsBx, `A=4`,
   `sBx=3` (`Bx=0x0003`, `B=0x03`, `C=0x00`).
   `word = 0x00030418`; bytes `18 04 03 00`. Decoding: `A=4`,
   `sBx=3`, `target=20+1+3=24`.
5. **`SETLIST R1, R3, R2`** — opcode `0x26`, layout ABC, `A=1` (table),
   `B=3` (source base), `C=2` (integer key), satisfying canonical
   `A < B`, `C < B`, `A != C`. `word = 0x26 | (1 << 8) | (3 << 16) | (2 << 24)
   = 0x02030126`; bytes `26 01 03 02`. The immediately preceding producer must
   have written its results starting at `R3` (`open_base=3`), which exactly
   equals `B=3`. It appends the open range `[open_base, top)` = `[R3, top)`
   to the table in `R1`, starting at the integer key held in `R2` (both
   table and key lie below the source base and cannot be overwritten by an
   arbitrarily long expansion), clears the consumed source slots, and closes
   the range (`top=R3`, `open_valid=false`, `open_base` dead; §5.3.2,
   §6.2).

Encoding is canonical and unique: for each opcode, every operand that is not
part of its layout (and every "must be zero" field) is zero, and
`LOADBOOL`'s boolean fields are restricted to `{0,1}`. The encoder writes
only canonical words; the decoder/validator rejects any non-canonical word
before execution. There are no alternate encodings of the same instruction.

### 6.2 Opcode table (format version 1)

`K` is the module constant pool; `R` is the static register window
(`R[0..max-1]`) plus the frame's logical addresses in `spill` when an open
range extends beyond `max-1` (§5.3); `U` is the current closure's upvalue cell
array. `max` below means the executing prototype's `max_registers`,
`nconst`/`nproto` the module counts and `nupval` the prototype's upvalue
count. "reg" means a static register operand in `0..=max-1`; an 8-bit
operand can never directly name a spill address. When `open_valid` is true
an active open range exists with `open_base` (the first address written by
the producer) and `top` as its exclusive end, so the range is exactly
`[open_base, top)`. Every open consumer (`CALL`/`TAILCALL`/`RETURN` with
`B=0`, and `SETLIST`) requires `open_valid=true`, its expected base exactly
equal to `open_base`, and `top >= open_base` (§5.3). That state is valid only
from the immediately preceding producer: an open consumer must be the next
executed instruction after its producer, with no intervening instruction or
control-flow transition (§5.3.1). All arithmetic/
comparison/concat/length operations execute with host Lua operators inside
the runtime, so metamethods and errors behave like the host interpreter.
Operand constraints are part of the format: a word that violates its row is
non-canonical/invalid and is rejected before execution, not repaired. Open
ranges are checked at runtime against `open_valid`, lifetime adjacency,
exact `open_base` equality and `top` as specified in §5.3 and §7.5; a base
mismatch raises `invalid bytecode: open range base mismatch` before any read
or mutation. An open argument/return range is the complete list, with no
fixed prefix appended before it; fixed-prefix open expression lists are not
lowered to these instructions and fall back before encoding (§5.3.3).

| Hex | Mnemonic | Layout | Valid operands and constraints | Semantics |
| --- | --- | --- | --- | --- |
| 00 | `MOVE` | AB | `A`,`B` reg; `C=0` | `R[A] = R[B]` |
| 01 | `LOADK` | ABx | `A` reg; `Bx < nconst` | `R[A] = K[Bx]` |
| 02 | `LOADNIL` | AB | `A` reg; `B>=1`; `A+B-1 < max`; `C=0` | `R[A] .. R[A+B-1] = nil` |
| 03 | `LOADBOOL` | ABC | `A` reg; `B in {0,1}`; `C in {0,1}`; if `C=1`, `pc+2 < code_len` | `R[A] = (B==1)`; if `C==1` skip the next instruction |
| 04 | `NEWTABLE` | A | `A` reg; `B=C=0` | `R[A] = {}` (no size hints in v1) |
| 05 | `GETTABLE` | ABC | `A`,`B`,`C` reg | `R[A] = R[B][R[C]]` |
| 06 | `SETTABLE` | ABC | `A`,`B`,`C` reg | `R[A][R[B]] = R[C]` |
| 07 | `GETGLOBAL` | ABx | `A` reg; `Bx < nconst`; `K[Bx]` is a string constant | `R[A] = getfenv(frame.fn)[K[Bx]]` (dynamic, §5.7) |
| 08 | `SETGLOBAL` | ABx | `A` reg; `Bx < nconst`; `K[Bx]` is a string constant | `getfenv(frame.fn)[K[Bx]] = R[A]` (dynamic, §5.7) |
| 09 | `ADD` | ABC | `A`,`B`,`C` reg | `R[A] = R[B] + R[C]` |
| 0A | `SUB` | ABC | `A`,`B`,`C` reg | `R[A] = R[B] - R[C]` |
| 0B | `MUL` | ABC | `A`,`B`,`C` reg | `R[A] = R[B] * R[C]` |
| 0C | `DIV` | ABC | `A`,`B`,`C` reg | `R[A] = R[B] / R[C]` |
| 0D | `MOD` | ABC | `A`,`B`,`C` reg | `R[A] = R[B] % R[C]` |
| 0E | `POW` | ABC | `A`,`B`,`C` reg | `R[A] = R[B] ^ R[C]` |
| 0F | `CONCAT` | ABC | `A`,`B`,`C` reg | `R[A] = R[B] .. R[C]`; lowering preserves Lua's right-associative grouping |
| 10 | `EQ` | ABC | `A`,`B`,`C` reg | `R[A] = (R[B] == R[C])` |
| 11 | `NE` | ABC | `A`,`B`,`C` reg | `R[A] = (R[B] ~= R[C])` |
| 12 | `LT` | ABC | `A`,`B`,`C` reg | `R[A] = (R[B] < R[C])` |
| 13 | `LE` | ABC | `A`,`B`,`C` reg | `R[A] = (R[B] <= R[C])` |
| 14 | `UNM` | AB | `A`,`B` reg; `C=0` | `R[A] = -R[B]` |
| 15 | `NOT` | AB | `A`,`B` reg; `C=0` | `R[A] = not R[B]` |
| 16 | `LEN` | AB | `A`,`B` reg; `C=0` | `R[A] = #R[B]` |
| 17 | `JMP` | AsBx | `A=0`; target `pc+1+sBx` in `0..=code_len-1` | `pc = pc + 1 + sBx` |
| 18 | `JMPIF` | AsBx | `A` reg; target valid; `pc+1 < code_len` | if truthy(`R[A]`) then `pc = pc + 1 + sBx` |
| 19 | `JMPIFNOT` | AsBx | `A` reg; target valid; `pc+1 < code_len` | if falsy(`R[A]`) then `pc = pc + 1 + sBx` |
| 1A | `CALL` | ABC | `A` reg; `B=0` or (`B>=1` and `A+B-1 < max`); `C=0` or (`C>=1` and (`C==1` or `A+C-2 < max`)) | call `R[A]`; `B=1`: no args, `B>=2`: static `R[A+1..A+B-1]`, `B=0`: open args `[A+1,top)` requiring immediately preceding producer, `open_valid=true`, exact `open_base=A+1` and `top>=open_base` (else base mismatch/underflow); arguments captured before result writes and before any mutation; results: `C=1` none, `C>=2`: exactly `C-1` static at `R[A..A+C-2]`, `C=0`: all results at `R[A..]` including `spill`; every `C` sets `open_base=A`, `top=A+nresults` (`nresults` is `0`, `C-1` or dynamic `n`) and `open_valid=true` for the immediately following instruction only; `B>=1` expires any preceding active range first |
| 1B | `TAILCALL` | AB | `A` reg; `B=0` or (`B>=1` and `A+B-1 < max`); `C=0` | tail-call `R[A]`; args as `CALL` (`B=1` none, `B>=2` static and expire any preceding range, `B=0` open `[A+1,top)` requiring immediately preceding producer, `open_valid=true`, exact `open_base=A+1` and `top>=open_base`; args materialized before frame changes); VM target reuses the frame after materializing/validating args, callee starts `open_base=0, top=0, open_valid=false` |
| 1C | `RETURN` | AB | `B=1` requires `A=0`; `B=0` requires `A<max`; `B>=2` requires `A+B-2 < max`; `C=0` | return values; `B=1`: none and expires any preceding range; `B>=2`: static `R[A..A+B-2]` and expires any preceding range; `B=0`: open `[A,top)` including `spill` requiring immediately preceding producer, `open_valid=true`, exact `open_base=A` and `top>=open_base` (count `top-A`), captured only after checks and before return; terminates frame |
| 1D | `VARARG` | AB | `A` reg; `B=0` or (`B>=1` and (`B==1` or `A+B-2 < max`)); `C=0` | copy varargs to `R[A..]`; `B=1`: zero values, `B>=2`: exactly `B-1` static varargs adjusted with nil/truncation, `B=0`: all `nvarargs` values including `spill`; every `B` expires any preceding range, then sets `open_base=A`, `top=A+nvalues` (`0`, `B-1` or `nvarargs`) and `open_valid=true` for the immediately following instruction only; pure producer |
| 1E | `CLOSURE` | ABx | `A` reg; `Bx < nproto`; descriptor bounds checked against the current frame | `R[A] = closure(P[Bx], cells from descriptor; env inherited from frame.fn)` |
| 1F | `GETUPVAL` | AB | `A` reg; `B < nupval`; `C=0` | `R[A] = U[B][1]` |
| 20 | `SETUPVAL` | AB | `A` reg; `B < nupval`; `C=0` | `U[B][1] = R[A]` |
| 21 | `NEWCELL` | A | `A` reg; `B=C=0` | `R[A] = {nil}` (fresh single-slot cell) |
| 22 | `GETCELL` | AB | `A`,`B` reg; `C=0` | `R[A] = R[B][1]` (`R[B]` is a cell table) |
| 23 | `SETCELL` | AB | `A`,`B` reg; `C=0` | `R[B][1] = R[A]` (`R[B]` is a cell table) |
| 24 | `FORPREP` | AsBx | `A+2 < max`; target valid; `pc+1 < code_len`; step-sign conversion rules of §9.3 | convert `R[A]` (init), `R[A+1]` (limit), `R[A+2]` (step); if initial test succeeds fall through, else jump to `pc+1+sBx` (exit) |
| 25 | `FORLOOP` | AsBx | `A+2 < max`; target valid; `pc+1 < code_len` | `R[A] = R[A] + R[A+2]`; if test succeeds jump to `pc+1+sBx` (body), else fall through to exit |
| 26 | `SETLIST` | ABC | `A`,`B`,`C` reg; canonical placement `A < B`, `C < B`, `A != C`; runtime requires immediately preceding producer, `open_valid=true`, exact `open_base=B`, `top >= open_base`, and `R[C]` an integral number `>= 1` | capture table `R[A]` and key `R[C]` (both below source base `B`); for `j = 0 .. top-B-1` in order, `table[key+j] = address(B+j)` (spilling as needed; `nil` writes as absent key) and clear address `B+j` to `nil`; then set `top = B`, `open_valid = false`, `open_base` dead (consumes and closes the range; §5.3.2) |

For `CALL`/`TAILCALL`, `B=1` means zero arguments, `B>=2` means exactly
`B-1` static arguments, and `B=0` means the open argument range
`[open_base, top)` with count `top-A-1`; it requires exact `open_base=A+1`
in addition to the immediately preceding producer's `open_valid=true` and
`top >= open_base` (a different `open_base` raises
`invalid bytecode: open range base mismatch`). For `CALL`, `C=1` means zero
results, `C>=2` means exactly `C-1` static results, and `C=0` means all
results including any beyond the static window; every `CALL` sets
`open_base=A`, updates `top` to `A + nresults`, and sets `open_valid=true`
for the immediately following instruction only (result writes/top follow
§5.3). `RETURN` with `B=0` returns `[A, top)` (count `top-A`, including
`spill`) only when the immediately preceding producer has `open_valid=true`,
exact `open_base=A` and `top >= open_base`; `B=1` returns no values (and `A`
is canonically zero); `B>=2` returns the static range `[A, A+B-1)`. `VARARG`
with `B=0` expands all varargs into `[A, A+nvarargs)` (including `spill`),
`B=1` writes zero values, and `B>=2` writes exactly `B-1` static values with
nil padding or truncation; every `VARARG` expires any preceding range first,
then sets `open_base=A`, updates `top`, and sets `open_valid=true` as a fresh
producer for the immediately following instruction. An open producer and its
intended open consumer must be consecutive executed instructions **and** the
consumer's expected base must exactly equal `open_base`; any intervening
instruction or control-flow transition expires the range and any base
mismatch is rejected before reading/mutating (§5.3.1). These open forms are
prefix-free: `CALL`/`TAILCALL B=0` has no fixed argument before `[A+1, top)`,
and `RETURN B=0` has no fixed return before `[A, top)`. A fixed-result `CALL`
(`C>=1`) or fixed-count `VARARG` (`B>=1`) used as the final expression of a
prefix-free open argument/return list must likewise write its results starting
at the consumer's expected base and be followed immediately by the consuming
`CALL`/`TAILCALL B=0`/`RETURN B=0` when that form is semantically exact; if
its values are used only through fixed registers, no consumer is needed and
the armed state simply expires. A source call/tail-call argument list with a
fixed prefix before an open final call/`...`, a method call with an implicit
receiver before an open final call/`...`, or a return list with a fixed prefix
before an open final call/`...` is excluded from lowering and falls back whole-
subtree (§5.3.3), so it never produces a `B=0` instruction with a hidden
prefix.

`SETLIST` is the only instruction that bulk-writes an unbounded open sequence
into a table; all three of its operands are always register numbers (`B=0`
names `R[0]`, not zero arguments), with canonical placement `A < B`,
`C < B`, `A != C`. The compiler allocates the table and key registers below
the source base, emits the range producer with output base exactly `S=B`, and
emits `SETLIST` for a final expanded array field in a table constructor
(§9.3) immediately after that producer. `SETLIST` rejects `open_base != B`
with `invalid bytecode: open range base mismatch` before any table write or
slot clear. It is also the only non-terminating consumer: it clears the
source slots and leaves `top = B`, `open_valid = false`, `open_base` dead, so
a later open consumer must follow an immediately preceding fresh producer
with matching base (§5.3.2).

`SETLIST` (`0x26`) is added in revision 4, leaving all revision-3 opcode
assignments `0x00..0x25` unchanged. It is necessary because a final array
field such as `{..., g()}` or `{..., ...}` may expand to an unbounded number
of values that cannot be addressed by 8-bit register operands or written with
a fixed sequence of `SETTABLE` instructions. Opcodes `0x27..0xFF` are invalid
in format version 1 and rejected by both the compile-time validator and the
runtime loader. There is deliberately no `CLOSE` instruction: cells are
ordinary GC-managed tables, so closing over a scope is just dropping
registers; captured cells stay alive through closure references and are
collected when unreachable (§8).

`FORPREP`/`FORLOOP` exist because Lua 5.1 numeric `for` does not use ordinary
comparison coercion: it converts the three control values with its internal
number conversion (numeric strings are accepted) and uses step-sign-specific
bounds. Emulating it with generic `<`/`<=` instructions would change behavior
for numeric strings, invalid values, `step == 0` and NaN/infinity edges.
The runtime executes the exact coerced logic, pinned by differential tests
against Lua 5.1.5. The lowered register triple `R[A], R[A+1], R[A+2]` is
internal; the user-visible loop variable is a separate local register (or a
fresh cell per iteration when captured), assigned from `R[A]` at each body
entry.

Rationale for non-obvious omissions in v1:

- No fused compare-and-jump or field-access instructions: separate
  `EQ`/`JMPIFNOT` and `LOADK`/`GETTABLE` keep the ISA small and easy to
  validate. Fused variants can only be added in a future major format
  version (they would change the opcode set) and only if measurements
  justify them.
- No `AND`/`OR` instructions: `a and b` / `a or b` must return the operand
  value and short-circuit, so lowering uses `JMPIF`/`JMPIFNOT` over the
  actual value (§9.3).
- No bitwise ops: Lua 5.1 has none.
- No `GETFIELD`/`SETFIELD`: use `LOADK` + `GETTABLE`/`SETTABLE` in v1.

### 6.3 Runtime dispatch representation

The runtime loader decodes each prototype's code words once into per-prototype
arrays (`ops`, `as`, `bs`, `cs`) or equivalent decoded structures. The
interpreter then fetches `op, a, b, c` with plain table indexing instead of
repeated byte extraction on every dispatch. Dispatch itself starts as a clear
per-opcode implementation (if/elseif chain or handler table) and is tuned in
4.9 using real benchmarks; the bytecode format does not depend on the
dispatch implementation.

## 7. Bytecode container format and versioning

### 7.1 Container layout

The bytecode is a binary blob embedded in the artifact as a Lua string
literal (`ExprKind::String(Vec<u8>)`, escaped binary-safely by codegen).

```text
Header (16 bytes, little-endian):
  magic[4]          = "ARTX" (0x41 0x52 0x54 0x58)
  format_major u8   = 1
  format_minor u8   = 0
  dialect u8        = 1 (Lua 5.1); 2 reserved for Luau, never emitted in Phase 4 initial
  flags u8          = 0 in v1 (bit0 would mean DEBUG present; DEBUG is excluded from v1; bits 1..7 forbidden)
  section_count u16
  payload_len u32   = total bytes of all sections that follow
  reserved u16      = 0

Repeated section_count times:
  kind u8           = 1 CONSTANTS, 2 PROTOTYPES, 3 ENTRY; 4 forbidden (was draft DEBUG); 5..=255 unknown
  section_flags u8  = bit0: optional (unknown kinds 5..=255 only; must be 0 for kinds 1..3; bits 1..7 must be 0)
  length u32        = payload length in bytes
  payload[length]
```

Sections (format version 1):

- **CONSTANTS (required, non-optional):** `count u32`, then `count` entries.
  Each entry: `tag u8` (`0` = nil, `1` = false, `2` = true, `3` = number,
  `4` = string); number = 8 bytes IEEE-754 binary64 little-endian; string =
  `len u32` + raw bytes (binary-safe, may contain NUL).
- **PROTOTYPES (required, non-optional):** `count u32` (valid range
  `1..=65536`), then prototypes. Each prototype:
  - `param_count u8`, `is_vararg u8` (0/1), `max_registers u8` (`1..=255`;
    valid register indices are `0..=max_registers-1`, so index 255 is never
    valid because `max_registers` cannot encode 256);
  - `upvalue_count u16` (valid range `0..=200`), then `upvalue_count`
    descriptors: `source u8` (`0` = captured from parent register, `1` =
    parent upvalue) + `index u16`;
  - `code_len u32` (valid range `1..=65535`), then `code_len` 4-byte
    instructions. The prototype record ends after these code words; there is
    no `line_count` or other line/local-name field in format version 1.
- **ENTRY (required, non-optional):** `root_count u32` (≤ prototype count),
  then for each root prototype that can be instantiated from native code:
  `proto_index u32` (`< prototype count`, unique across roots),
  `capture_count u16` (must equal the referenced prototype's
  `upvalue_count`). Root prototypes have no parent frame; each of their
  upvalues is supplied by the creation-site capture table in upvalue order,
  and their descriptors are not used by `CLOSURE`.
- **DEBUG is excluded from format version 1.** Kind `4` is forbidden in v1
  and must be rejected even if its optional flag is set. There are no
  source-line, prototype-name or local-name tables in v1 artifacts. A future
  format version may define kind `4` and the semantic meaning of header flag
  bit 0; v1 neither emits nor accepts either.

Section optionality rules: kinds `1`, `2` and `3` are known required
sections and **must not** be marked optional; a section record with one of
those kinds and `section_flags` bit 0 set is invalid even when the section is
present and well-formed. Kind `4` is forbidden entirely in v1 (both with and
without the optional flag). An unknown kind `5..=255` is accepted only when
its optional flag is set, in which case its payload is skipped by `length`
without interpretation; an unknown kind without the optional flag is
rejected. No known required section may be omitted, duplicated or skipped via
the optional flag.

**Development debugging metadata.** Excluding the serialized `DEBUG` section
from format version 1 does not prohibit debugging metadata during
development (the README §5.2 requirement for "debugging metadata during
development" remains satisfied). Compiler-internal Rust data structures may
retain source spans, original function/prototype names, prototype ids,
line/instruction mappings, local and register names, control-flow/disassembly
annotations and lowering decisions for diagnostics, the disassembler, test
assertions and failure reports. Test and fuzz diagnostics may print decoded
instructions, prototype indices and container-rule violations using that
metadata. Development builds or tools may also emit development-only
sidecar files outside the artifact (for example JSON or disassembly listings
keyed by prototype index) and omit them from release output. None of this
metadata is serialized into the v1 blob, required at runtime, read by the
loader/interpreter, or exposed through `debug.*`; it may be stripped from
release artifacts. A future format version may add a serialized `DEBUG`
section under §7.2; v1 neither emits nor accepts one.

### 7.2 Versioning strategy

- `format_major` changes for any incompatible container or instruction-set
  change: instruction layouts, operand meanings, opcode assignments, the
  opcode set itself, minimum required semantics or header layout. The decoder
  rejects any major it does not implement with a structured error.
- `format_minor` changes only for backward-compatible additions that do not
  alter the meaning of existing fields, opcodes or semantics (for example a
  future optional section). Optional additions require the section's
  optional flag or a header flag the runtime explicitly knows how to
  reject/skip; unknown optional sections are skipped by length. Unknown
  required sections, unknown header flags, unknown opcodes and unknown layout
  constraints are rejected. Adding DEBUG in a future format version is such
  an extension, not part of v1. Compiler-side development debugging metadata
  and optional development-only sidecars outside the blob (§7.1) do not
  affect container or instruction format versioning.
- There are **no reserved opcode slots** in v1: `0x27..0xFF` are invalid, not
  "future". `0x26` is `SETLIST` (revision 4). Adding or fusing any further
  opcode (including a compare-and-jump variant), changing a layout, or
  changing an operand rule requires `format_major = 2` and a new
  decoder/runtime; it cannot be done as a minor revision.
- The dialect byte is validated: v1 runtime only accepts dialect `1`
  (Lua 5.1). A Luau VM would be a separate runtime and dialect value, not a
  reinterpretation of Lua 5.1 bytecode.
- The compiler writes `format_major = 1`, `format_minor = 0` throughout
  Phase 4 unless an extension is explicitly introduced and tested. The
  Rust decoder and the Lua runtime loader must accept the same version set;
  a mismatch is a build/test failure. `format_minor` comparison is `<=
  runtime_max_minor`, never an exact-match-only rule that would break future
  optional sections; `format_major` must match exactly. The v1 runtime's
  `runtime_max_minor` is `0`, so v1 accepts `format_minor == 0` only and
  rejects unknown minor versions cleanly; unknown optional sections are
  skipped only by a runtime that accepts the containing format version.

### 7.3 Number constants

Numbers are stored as raw IEEE-754 binary64 bits and reconstructed in the
runtime without `string.unpack` (not available in Lua 5.1): sign, biased
exponent and mantissa are read from bytes and combined with exact power-of-two
scaling (multiplying/dividing by 2 repeatedly, which is exact for
representable results). This reproduces finite values, `-0.0`, subnormals
and infinities bit-exactly. NaN is reconstructed as a quiet NaN; payload bits
are not guaranteed. Differential tests compare `1/x` sign behavior for
`-0.0` and `x ~= x` for NaN.

### 7.4 Determinism

Serialization is deterministic: constants are interned in first-use order
using ordered vectors (no hash-map iteration in output), prototypes are
emitted in stable source order, and no timestamps or paths are embedded.
The same source, configuration and seed must produce byte-identical
artifacts; tests assert this at both the container level and the CLI level.

### 7.5 Runtime loader validation before execution

The Lua runtime loader treats the embedded blob as untrusted bytes. It uses a
two-phase process: **complete structural load + static validation of every
prototype**, then (only if everything passed) closure creation/execution. No
instruction executes and no user bytecode runs until the whole module has been
accepted. The loader performs bounds checks before every read and never relies
on `pcall` to recover from a malformed blob.

Phase A — container and section bounds:

1. Blob length `>= 16`; header readable. Reject wrong magic, `major != 1`,
   `minor != 0` (v1 runtime maximum is 0), `dialect != 1`, `flags != 0`
   (this rejects both header bit 0 "DEBUG present" and any bit 1..7),
   `reserved != 0`, and `section_count == 0`. No debug section is accepted
   in v1, so any non-zero header flag is an error regardless of section
   contents.
2. `blob_len == 16 + payload_len` exactly (no truncation, no trailing bytes).
   `section_count` is bounded by `payload_len / 6` (each section needs at
   least a 6-byte header: `kind u8`, `flags u8`, `length u32`) before looping.
3. For every section header: check `offset + 6 <= payload_end`; read `kind`,
   `flags`, `length`; reject any flag bit other than bit 0; check
   `offset + 6 + length <= payload_end` before reading payload. `kind == 4`
   (`DEBUG`) is forbidden in v1 and is rejected whether or not its optional
   flag is set. Kinds `1..=3` are the known required sections: their optional
   flag (bit 0) must be zero, and they must be parsed as below. Unknown kinds
   `5..=255` are accepted only with the optional flag set, in which case the
   payload is skipped by `length` without interpretation; unknown kinds
   without the optional flag are rejected. After all sections,
   `offset == payload_end` exactly (section lengths must account for the whole
   payload).
4. Required sections `CONSTANTS` (1), `PROTOTYPES` (2), `ENTRY` (3) must each
   appear exactly once and be non-optional. A duplicate required section, a
   missing required section, a required section marked optional, any section
   of forbidden kind `4`, or an unknown required section is rejected.
   Header-flag/section consistency is therefore strict: `flags == 0` and no
   kind-4 section; a debug flag with no section or a kind-4 section with the
   flag clear are both rejected (as are both present).

Phase B — section contents (all counts/lengths checked against the remaining
section bytes *before* reading elements, using the minimum encoded element
size to reject count-driven allocation or loop bombs):

5. `CONSTANTS`: `count <= 65536`. Tags only `0..=4`; numbers consume exactly 8
   bytes; strings read `len u32` then `len` bytes after checking `len` against
   remaining bytes; no trailing bytes after `count` entries. Constant strings
   are not validated as UTF-8 (they are arbitrary bytes).
6. `PROTOTYPES`: `count` in `1..=65536`. Per prototype: `is_vararg` in
   `{0,1}`; `max_registers` in `1..=255`; `param_count <= max_registers`;
   `upvalue_count <= 200`; each upvalue descriptor `source` in `{0,1}`,
   `index` `< 256` for `source == 0` and `< 200` for `source == 1` (the exact
   parent-frame bound is checked again at `CLOSURE` time because a prototype
   does not store its parent); `code_len` in `1..=65535`; enough bytes remain
   for `code_len * 4`; no `line_count` field exists in v1, so the prototype
   record ends after the code words; no trailing bytes inside the section.
7. `ENTRY`: `root_count <= prototype_count`; each `proto_index <
   prototype_count`, unique; `capture_count == prototypes[proto_index]
   .upvalue_count`; no trailing bytes.
8. There is no `DEBUG` section in v1 to validate or skip. Any `line_count` /
   line-table bytes after code words are trailing bytes and rejected; any
   kind-4 section is rejected in Phase A even when marked optional.

Phase C — static instruction validation for every prototype (all before any
call to `make` returns a closure):

9. Decode each word by its opcode layout (§6.1); opcode must be in the v1
   set `0x00..=0x26`. Every field that the layout says must be zero is zero;
   `LOADBOOL` `B` and `C` are each in `{0,1}`; `NEWTABLE` has `B=C=0`;
   `JMP` has `A=0`; `TAILCALL`/`RETURN`/`VARARG` and all AB/A layouts have
   their required `C=0`/`B=0` zero. `SETLIST` (`0x26`, ABC) is canonical only
   with all three operands as valid static register operands (`A,B,C <
   max_registers`) **and** the placement constraints `A < B`, `C < B`,
   `A != C`; any overlap (`A >= B`, `C >= B` or `A == C`) is rejected as an
   invalid instruction, never accepted and repaired. Non-canonical words are
   rejected.
10. Register operands follow the exact per-opcode constraints in §6.2.
    In particular: `LOADNIL` requires `B>=1` and `A+B-1 < max_registers`;
    `VARARG` requires `A < max_registers`, `B=0` or (`B=1` writes none) or
    `A+B-2 < max_registers` for `B>=2`; `RETURN` with `B=0` requires
    `A < max_registers`, with `B=1` requires `A=0`, with `B>=2` requires
    `A+B-2 < max_registers`; `CALL` checks callee, argument range for
    `B=0` or `B>=1`, and result range for `C=0`, `C=1` (no writes) or
    `A+C-2 < max_registers` for `C>=2`; `TAILCALL` checks callee and
    arguments only; `SETLIST` requires `A,B,C < max_registers`, `A < B`,
    `C < B`, `A != C`; `FORPREP`/`FORLOOP` require `A+2 < max_registers`.
    Static validation does not impose an upper bound on open value counts
    and does not require `C=0`/`B=0` ranges to fit in `max_registers`.
    `open_base`, `top`, `open_valid` and open-range lifetime are dynamic
    runtime state and are not statically validated: the loader cannot know
    whether a producer's range is intended for open consumption or what base
    its adjacent consumer expects (ordinary fixed-result `CALL`s and fixed
    `VARARG`s follow the same instruction forms, and dynamic control flow is
    not executed by the loader). At runtime, before any instruction that is
    not an open consumer executes, a preceding active range expires
    (`open_valid=false`, `open_base` and `top` dead). Every open consumer
    requires the immediately preceding producer's `open_valid == true` first
    (else `no active open range`), then exact base equality between
    `open_base` and the consumer's expected base — `A+1` for
    `CALL`/`TAILCALL B=0`, `A` for `RETURN B=0`, `B` for `SETLIST` (else
    `open range base mismatch`) — then `top >= open_base` (else
    `open range underflow`). `SETLIST` defensively requires `R[C]` to be an
    integral number `>= 1` (else `SETLIST base`). All failures raise
    `artex vm: invalid bytecode: ...` before reading range values, invoking a
    callee, writing a table, returning or mutating registers/spill, never
    clamping `top`, truncating values, selecting a different starting address
    or reusing a consumed/expired range. Successful `SETLIST` clears its
    consumed source slots and sets `top = B`, `open_valid = false`, with
    `open_base` dead (§5.3.2). `open_base` and `top` are not statically
    bounded by `max_registers`; values at addresses `>= max_registers` use
    `spill` (§5.3). Revision 4.4 adds no bytecode validation rule for fixed
    prefixes: the loader has no source-level expression-list information and
    cannot infer that registers below a valid open range were intended as
    arguments or returns. The guarantee is a **lowering invariant**: source
    lists with a fixed prefix before an open final call/`...` (including a
    method receiver prefix) never emit `CALL`/`TAILCALL B=0` or `RETURN B=0`;
    the candidate falls back whole-subtree with
    `fixed_prefix_before_open_expansion` (§5.3.3, §9.1, §9.6). A hand-assembled
    matching-base `B=0` instruction remains well-defined: it consumes exactly
    its open range and ignores any unrelated lower registers. Prefix-free
    `CALL`/`TAILCALL B=0` and `RETURN B=0` retain the exact `open_base` and
    one-instruction checks above, with no new runtime error or state field.
11. Constant references: `LOADK`/`GETGLOBAL`/`SETGLOBAL` indices must be
    `< constant_count`; global-key constants must have string tag.
12. Prototype references: `CLOSURE Bx` index must be `< prototype_count`.
    Its upvalue descriptors are also statically checked against the current
    prototype: `source == 0` requires `index < max_registers` and
    `source == 1` requires `index < upvalue_count` (the runtime repeats the
    check defensively).
13. Upvalue references: `GETUPVAL`/`SETUPVAL B` must be `< upvalue_count`.
14. Control-flow and target bounds: for `JMP`/`JMPIF`/`JMPIFNOT`/`FORPREP`/
    `FORLOOP`, `target = pc + 1 + sBx` must satisfy
    `0 <= target < code_len` (every target is a 4-byte instruction boundary
    because words are fixed size). `JMPIF`/`JMPIFNOT`/`FORPREP`/`FORLOOP`
    require `pc+1 < code_len` for fallthrough. `LOADBOOL` with `C=1`
    requires `pc+2 < code_len` so the skipped landing stays in code. The
    last instruction (`pc == code_len - 1`) must be control-flow
    terminating: `RETURN`, `TAILCALL` or `JMP` (conditional jumps,
    `LOADBOOL` skip, `FORPREP`/`FORLOOP`, calls and arithmetic at the end
    are rejected because they could fall off the code).
15. Structural limits are rechecked (`max_registers <= 255`,
    `upvalue_count <= 200`, `code_len <= 65535`, `constant_count <= 65536`,
    `prototype_count <= 65536`).

Defensive runtime checks that remain even after validation:

- `CLOSURE` checks each descriptor against the *current frame*: `source == 0`
  requires `index < max_registers` of the executing prototype; `source == 1`
  requires `index < upvalue_count` of the executing prototype. A violation
  raises `error("artex vm: invalid bytecode: upvalue descriptor", 0)`.
- `make(proto_index, captures, env)` checks the root index, that `captures`
  is a table with exactly the root's `upvalue_count` cells, that every cell
  is a table, and that `env` is a table (the host `setfenv` contract);
  violations raise `error("artex vm: invalid bytecode: ...", 0)` before any
  closure is returned. `env` is the creation-site function environment, not
  bytecode data (§5.7).
- The interpreter loop includes an out-of-range `pc` guard (unreachable for
  validated code), the one-instruction open-range lifetime and exact-base
  rules, and the open-range guards for `CALL`/`TAILCALL` (`B=0`), `RETURN`
  (`B=0`) and `SETLIST`: before dispatching any non-open-consumer
  instruction, clear a preceding `open_valid` to `false` and treat
  `open_base`/`top` as dead; for each open consumer require
  `open_valid == true` (else `no active open range`, which covers a missing,
  expired or already-consumed range), then exact base equality
  `open_base == A+1` (`CALL`/`TAILCALL B=0`), `open_base == A` (`RETURN
  B=0`) or `open_base == B` (`SETLIST`) (else `open range base mismatch`),
  then `top >= open_base` (else `open range underflow`). Open consumers
  capture/validate the range/arguments only after all guards pass and before
  mutating registers, spill or the frame. `SETLIST` additionally defensively
  rechecks `A < B`, `C < B`, `A != C` first (else `invalid bytecode: SETLIST
  operands`), then checks `open_valid`, exact `open_base == B`, and
  `top >= open_base`, captures the table and key, checks the key register
  holds an integral number `>= 1`, clears each consumed source slot to `nil`,
  and leaves `top = B`, `open_valid = false`, with `open_base` dead. The
  call-depth guard is also present. `top` is intentionally not clamped to
  `max_registers`; open ranges use `spill`. No protected call is used for
  these guards.
- Register slots not yet written read as `nil` (Lua table indexing), so
  malformed/uninitialized reads cannot crash the host; the compiler still
  initializes every local it reads as required by Lua semantics.

The loader raises a single structured error on the first violation
(`error("artex vm: invalid bytecode: <detail>", 0)`) and returns no module;
tests wrap both loading and closure creation in `pcall` and assert a clean
`false, message` result without partial execution or hang.

## 8. Closures and upvalues

### 8.1 Cells (boxed captured locals)

Lua closures share mutable variables, not copies. The VM represents every
local that is captured by any nested function as a **cell**: a one-slot Lua
table `{value}`.

- A captured local's register holds the cell table, not the value directly.
  Reads use `GETCELL`, writes use `SETCELL`, and `NEWCELL` creates a fresh
  cell.
- Non-captured locals stay as plain values in registers for speed.
- A closure's upvalue array `cells` holds references to the cell tables it
  captures. `GETUPVAL`/`SETUPVAL` read/write `cells[i][1]`.
- Closing a scope is automatic: cells are ordinary GC objects. A cell stays
  alive while any closure references it and is collected with its closure;
  no explicit `CLOSE` instruction or open-upvalue linked list is needed.
- Loop variables captured by closures get a **fresh cell per iteration**
  (`NEWCELL` inside the loop preheader/iteration), matching Lua 5.1's fresh
  loop-variable binding per iteration. `repeat ... until` locals visible in
  the condition remain in scope through the condition check.

### 8.2 Upvalue descriptors

Each prototype lists its upvalues in a stable order derived from the
semantic model's per-function upvalue list. Each descriptor is either:

- `from parent register r` — parent register `r` holds a cell created for a
  local declared in the parent function; or
- `from parent upvalue u` — the parent passes through its own upvalue cell
  (transitive capture through an intermediate VM function).

`CLOSURE A Bx` reads the child prototype's descriptors and builds a new
`cells` array from the current frame's registers and upvalue array, then
creates a VM closure whose host function environment is inherited from
`getfenv(frame.fn)` at creation time (§5.7). Root prototypes instantiated
from native code receive their cells and creator environment as explicit
creation-site arguments (§10.2).

### 8.3 Captured locals in native code (upvalue boxing)

A virtualized function often captures a local declared in a native outer
function (including top-level chunk locals). Consider this Lua 5.1 program,
where `get` stays native and `bump` is selected for virtualization:

```lua
local function main()
    local counter = 0
    local function get()
        return counter
    end
    local function bump(n)          -- virtualized
        counter = counter + n
        return counter
    end
    bump(2)
    local before = get()            -- 2
    return bump(3), before, get()   -- 5, 2, 5
end
print(main())                       -- Lua 5.1 prints: 5  2  5
```

`counter` is captured by both `get` (native) and `bump` (virtualized), so it
must become one shared mutable cell. After the virtualization pass (runtime
helpers shown as `__vm_*` for clarity; real names are fresh and reserved):

```lua
local function main()
    local counter = {0}                                   -- boxed local: one cell
    local function get()
        return counter[1]                                 -- native read of the cell
    end
    local bump = __vm_make(<proto_bump>, {counter}, __rt_getfenv(1))
                                                  -- same cell; inherits main's env
    bump(2)
    local before = get()
    return bump(3), before, get()
end
```

Inside `bump`'s prototype, upvalue 0 is the cell table from `captures[1]`:

```text
; R0 = parameter n; U0 = counter cell
GETUPVAL R1, 0      ; R1 = U0[1]        (counter value)
ADD      R1, R1, R0 ; R1 = counter + n
SETUPVAL R1, 0      ; U0[1] = R1        (native and VM see the new value)
GETUPVAL R2, 0      ; R2 = U0[1]        (fresh read after the write)
RETURN   R2, 2      ; return one value: R2
```

Both execution paths dereference the same host Lua table `counter` at slot
`[1]`: native `get` reads `counter[1]`, the VM reads/writes `U0[1]` where
`U0` is the identical table reference passed in `{counter}`. Mutations are
therefore shared in both directions, and a closure created later still sees
the same cell because cell identity is the table identity.

Precise boxing rules (driven by semantic symbol IDs and reference spans, never
textual name matching):

- **Which symbols are boxed:** every symbol declared in native code that is
  captured, directly or transitively through native closures, by at least one
  virtualized function. Symbols only used by native code are untouched.
- **Declarations:** `local x = e` becomes `local x = {e}`. For a multi-name
  declaration `local a, x, b = exprs` where some names are boxed, RHS values
  are first adjusted to the original name count into fresh temporaries
  (`local a, t_x, b = exprs` in the same declaration) and each boxed name is
  then bound in source order (`local x = {t_x}`); this preserves multiple-
  return adjustment, duplicate-name shadowing order and evaluation-before-
  binding (`local x = x` reads the outer `x` before the new local exists). If
  the added temporaries would exceed the native function's Lua 5.1 local
  budget, the candidate is not boxed and falls back (§9.7).
- **Parameters:** a boxed parameter gets a cell shadow at function entry
  (`local p = {p}`), which captures the parameter value and becomes the
  symbol all body/nested references use. Method `self` is not virtualized in
  the first cut.
- **Recursive `local function f`:** when `f` itself is boxed, it is lowered
  to `local f; f = {function(...) ... end}` with body references to `f`
  rewritten to `f[1]`; if `f` is also virtualized, it becomes
  `local f = {}; f[1] = __vm_make(<proto_f>, {f}, __rt_getfenv(1))` so the
  closure captures its own cell and current creator environment before the
  cell is filled.
- **Reads/writes:** every native reference to a boxed symbol becomes
  `x[1]` read or `x[1] = value` write. Multi-target assignments keep Lua's
  adjustment and assignment order; indexing the fresh plain cell table has
  no metamethod side effects. References in intermediate native closures are
  rewritten the same way, so those closures capture the cell table instead of
  the original value.
- **Closure creation sites:** each selected function expression is replaced
  in place by `__vm_make(proto_index, {cell_1, ..., cell_n},
  __rt_getfenv(1))` (an empty table `{}` when it has no captures), evaluated
  exactly where the original function expression was evaluated. The third
  argument is the creator's *current* function environment at that creation
  site, not a captured global environment; the runtime applies it to the new
  VM closure with `setfenv` (§5.7). Function declarations become the
  equivalent assignment. Evaluating it in a loop creates a new VM closure per
  iteration sharing the current cells and inheriting the environment current
  at that iteration, matching Lua semantics.
- **Cells created inside VM code:** declared locals captured by nested VM
  functions use `NEWCELL` at their declaration (fresh `NEWCELL` per loop
  iteration for captured loop variables). Cells are ordinary plain tables
  with no metatable; the VM only uses `[1]`.
- **Safety checks:** after boxing, semantic analysis is re-run; any symbol
  resolution or local/upvalue budget change that cannot be guaranteed is
  rejected and the candidate falls back to native. `rename` runs afterwards
  and renames `counter` cells like any other local.

Differential tests cover shared mutation native→VM and VM→native, multiple
closures sharing one cell, transitive capture through a native wrapper,
loop-variable capture, boxed parameters, recursive local functions, and
shadowed same-named symbols in different scopes.

### 8.4 Avoiding Lua 5.1's upvalue limit

A VM closure must not capture one Lua upvalue per VM upvalue (Lua 5.1 limits
a function to 60 upvalues). Instead, `make(proto_id, captures, env)` receives
one Lua table holding the root prototype's cell tables (one field per
upvalue, at most 200) and returns a host closure capturing only the module
runtime, the prototype/cells/descriptor data and its own function value for
registry/identity purposes; all VM upvalues live inside that captured cell
array. The new closure's function environment is set to `env` with host
`setfenv`, so the environment is not stored as one more VM upvalue and host
`getfenv`/`setfenv` remain authoritative. A prototype may therefore have up
to 200 VM upvalues without hitting the host upvalue limit. The creation-site
capture table is a single table constructor argument, never a variadic Lua
call argument list, so a function with many captured locals cannot hit Lua
5.1's call-argument/register limits.

## 9. Lowering, supported constructs and fallback

### 9.1 First supported subset (Lua 5.1 only)

The first implementation targets **Lua 5.1 semantics only**. A function is a
candidate for virtualization when it is a nested function (function
expression, local function or function declaration) and its **entire nested
function subtree** is eligible and within limits. The main chunk stays native
in the first subset.

Supported statements:

- `local` declarations (single and multiple names; RHS list adjusted with
  Lua's multiple-value rules);
- assignments with one target (local/global name, or table field/index);
  multiple-assignment statements where all targets are local/global names;
  multiple assignment with table/index targets is excluded until evaluation
  order is pinned by differential tests (see §9.3);
- function calls as statements;
- `do ... end` blocks and lexical scopes/shadowing;
- `if`/`elseif`/`else` (including nested);
- `while`, `repeat ... until`, numeric `for`, generic `for` (lowered with
  explicit iterator calls and loop-variable scoping);
- `return` (including multiple values, no-value return and tail calls);
- `break`;
- plain function declarations (`function f() ... end`, `function a.b() ... end`)
  and `local function` declarations; method declarations (`function a:b()`)
  are excluded in the first cut and added after dedicated `self` tests;
- Lua 5.1 vararg expressions `...` in vararg functions.

Supported expressions:

- `nil`, booleans, numbers, strings, interpolated? (Luau-only, excluded);
- local and global names, `self` where it is an ordinary parameter;
- tables (`{ ... }` array, named and indexed fields, with Lua's evaluation
  and multiple-value expansion rules);
- all Lua 5.1 binary operators (`or and < > <= >= == ~= + - * / % ^ ..`),
  with short-circuit lowering for `and`/`or`;
- unary operators (`-`, `not`, `#`);
- parentheses preserving multiple-return adjustment (`(f())` truncates to one
  value);
- function expressions (compiled as nested VM prototypes when the enclosing
  function is virtualized);
- function calls, method calls `obj:m(args)` (evaluating `obj` once and
  passing it as the first argument);
- field access `obj.name` (as `obj["name"]`), index access `obj[key]`;
- varargs `...` (including in call arguments and returns).

Variable-length values are not limited to 255 by the static register window:
a virtualized vararg function receives all extra arguments, calls/returns
preserve all results, final call arguments/varargs and final table-constructor
array fields expand all values using the frame `spill` area and exclusive
`top` (§5.3–§5.4, §9.3). A function is never excluded with a "too many
arguments/results/varargs" reason; only static registers, not dynamic value
counts, are capped by `max_registers`. Open argument/return expansion is
prefix-free in v1: fixed values before an open final call/`...` (including a
method call's implicit receiver) are excluded by §5.3.3 instead of being
combined with an open suffix.

Unsupported in the first subset (function falls back to native, whole
subtree):

- **Luau target** and any Luau-only construct (`//`, compound assignment,
  if-expressions, interpolated strings, `continue`, type assertions/type
  aliases with runtime `typeof` effects, generalized iteration);
- method declarations (`function a:b()`) in the first cut;
- **fixed-prefix open expansions** (`fixed_prefix_before_open_expansion`,
  §5.3.3): any call/tail-call argument list with at least one fixed argument
  before an unparenthesized final call/`...` (for example
  `sink("prefix", g())`, `sink(f1, f2, g())`, `sink("prefix", ...)`,
  `return sink("prefix", g())`); any method call whose final explicit argument
  is an unparenthesized call/`...` (for example `obj:m(g())`,
  `obj:m("prefix", g())`, `obj:m(...)`), because the implicit receiver `self`
  is a fixed prefix; and any `return` list with at least one fixed expression
  before an unparenthesized final call/`...` (for example
  `return "prefix", g()`, `return f1, f2, ...`). The whole candidate subtree
  falls back. Prefix-free `sink(g())`, `return g()`, `return ...` and fixed
  `obj:m("x")` remain supported; parenthesized final expressions, table
  constructors with `SETLIST`, and fixed-destination adjustments are not
  excluded. The exact predicate is in §5.3.3;
- multiple assignment with table/index targets (until evaluation order tests
  land), and any assignment whose target expression cannot be lowered
  without duplicating side effects;
- functions referencing `arg` as an implicit Lua 5.1 vararg table (the
  current semantic analyzer treats `arg` as a global; no implicit `arg`
  support in v1);
- functions directly referencing any of `debug`, `getfenv` or `setfenv`
  (whole-subtree fallback with `excluded_global: <name>`). `debug`
  reflection cannot match source-level behavior, and stack-level
  environment calls cannot observe original virtualized frames (§5.7–§5.8).
  `coroutine` is **not** excluded: coroutine/yield behavior is supported by
  the yield-compatible execution model (§5.6). Aliases/callbacks passed in
  from native code are limited by the runtime guards and the documented
  reflection/environment limitations, not by a static claim;
- functions exceeding any limit in §9.7 (registers, constants, prototypes,
  upvalues, instruction count, jump range, artifact payload, boxed-local
  budget, configured `max_function_instructions`);
- functions that lower to unsupported instruction forms or fail validation
  (treated as fallback with a diagnostic reason; internal compiler bugs are
  reported as errors, not hidden as fallback).

This subset is intentionally conservative and grows only with differential
tests. No claim of "Lua 5.1 compatible virtualization" will be made beyond
the tested subset.

### 9.2 Lowering pipeline

For each selected function subtree:

1. Walk the AST with the semantic model; map each function body to its
   function scope and symbol table; determine which locals are captured.
2. Assign registers with a stack-discipline allocator (§9.4), lowering
   statements and expressions to instructions.
3. Intern constants into the module constant pool in deterministic
   first-use order.
4. Build prototypes for the root function and every nested function; record
   upvalue descriptors from semantic upvalue lists.
5. Run the static validator (operand ranges, register bounds, constant and
   prototype indices, jump targets inside code and on instruction boundaries,
   call/return conventions, upvalue descriptor bounds, reachable end-of-code
   check).
6. Encode the module container deterministically.
7. Replace the AST function node with a VM closure creation expression and
   inject the runtime + bytecode blob once per chunk (§10.2).
8. Re-run semantic analysis; if anything fails, abort compilation with a
   structured error rather than writing broken output.

### 9.3 Semantic correctness rules for lowering

These are the normative lowering rules for the supported subset. Each rule
has dedicated differential tests against Lua 5.1.5; any rule that cannot be
implemented exactly makes the candidate fall back to native.

- **Multiple return values and multi-value adjustment.** A function with no
  `return` and `return` with no expressions produce zero values; `return f()`
  and `return ...` preserve every returned value. In any expression list only
  the last expression expands if it is a call or `...`; every earlier
  expression is adjusted to exactly one value (truncating extra results and
  padding a call with zero results to `nil`). Assignment, local declarations,
  `return`, call arguments and table constructors use this same adjustment.
  Lowering uses the open-range state (`open_base`, exclusive `top`,
  `open_valid`, §5.3) for `CALL`/`TAILCALL`/`RETURN`/`VARARG` and `SETLIST`:
  the range is exactly `[open_base, top)`; `B=0`/`C=0` carry the dynamic count
  through `top`, while `C > 0` and `B > 0` lower to explicit adjusted static
  counts. Every producer writes its output at operand `A` and sets
  `open_base=A`, `top=A+value_count`, `open_valid=true` (including empty
  sequences). Every open consumer must be immediately preceded by that
  producer and must have its expected base exactly equal to `open_base`:
  `CALL`/`TAILCALL B=0` expect `A+1`, `RETURN B=0` expects `A`, and `SETLIST`
  expects `B`. Lowering therefore allocates/places each producer's output at
  the consumer's required base; a consumer can never re-base or read from a
  different starting address. The open range may extend beyond
  `max_registers` into `spill`; there is no 255-value truncation or fallback
  for a large argument, result, vararg or expanded table-field list.
  `(f())` is represented by `Paren` in the AST and always truncates to one
  value; it is not treated as an open call. Zero values
  (`open_base == top`) and one `nil` (`top == open_base + 1`) are distinct in
  every producer and consumer. Every producer arms `open_valid=true` for the
  immediately following instruction only, including zero-result calls and
  zero-value vararg expansions (an active empty range with a meaningful
  `open_base=A`). Every open consumer requires the immediately preceding
  producer's `open_valid=true` and exact base match; a mismatch raises
  `invalid bytecode: open range base mismatch` without reading or mutating,
  and any intervening instruction or control-flow transition expires the
  range (§5.3.1). Lowering therefore emits an open producer and the consumer
  of its range as consecutive executed instructions (adjacent words with no
  branch, jump, `LOADBOOL` skip, label/setup instruction or unrelated
  operation between), places producer output at the expected base, and
  prepares the callee (and, for `SETLIST`, the table/key registers) **before**
  the producer. For `CALL`/`TAILCALL B=0` there are no fixed arguments before
  the range: the caller slot is `A`, every argument is in `[A+1, top)`, and
  the producer's output base is `A+1`. For `RETURN B=0` there are no fixed
  return values before the range: every return value is in `[A, top)`, and the
  producer's output base is `A`. A source list with fixed values before an
  open final expansion — including an ordinary call/tail call with a fixed
  argument prefix, a return list with a fixed prefix, or any method call with
  an implicit receiver before an open final call/`...` — is never lowered by
  combining those fixed values with an open suffix; the whole candidate falls
  back with `fixed_prefix_before_open_expansion` (§5.3.3). This is the
  **prefix-free open-list invariant** of lowering. `SETLIST` consumes and
  closes its range (§5.3.2), so subsequent open consumers
  (`CALL`/`TAILCALL`/`RETURN` with `B=0`, `SETLIST`) must follow their own
  immediately preceding fresh producer with matching base and never reuse the
  consumed sequence. A fixed-result `CALL` (`C>=1`) or fixed-count `VARARG`
  (`B>=1`) used as the final expanded expression of a prefix-free
  call/return list is a producer like any other: when the exact fixed count is
  what the consumer should receive, the producer is placed at the consumer's
  expected base and the consuming `CALL`/`TAILCALL B=0`/`RETURN B=0` is
  emitted immediately after it; otherwise the producer uses `C=0`/`B=0` for
  the dynamic list. Fixed results consumed only through static registers need
  no open consumer; the next instruction simply expires the armed state.
- **Preserving `nil` inside argument and return lists.** The runtime never
  uses `#` on a result table or on `spill`/`varargs` (holes make `#`
  unreliable). Calls are counted with
  `pack(...) = { n = select('#', ...), ... }` and read by index `1..n`.
  For a host call the runtime materializes the argument sequence (including
  spill and trailing nils) into a contiguous 1-based `argbuf[1..n]`, then
  calls `callee(unpack(argbuf, 1, n))` (or `callee()` for `n == 0`). It
  copies exactly `n` values when `C == 0` (setting `open_base = A`,
  `top = A + n`, `open_valid = true`), or `C-1` slots padding with
  `nil`/truncating when `C > 0` (setting `open_base = A`,
  `top = A + C - 1`, `open_valid = true`). `RETURN` copies or returns the
  range `[open_base, top)` for `B == 0` only when `open_base == A`, with
  explicit count `top - A`, or the static range for `B >= 2`; a root return
  is assembled into
  `out[1..n]` and returned with `unpack(out, 1, n)` (zero values use bare
  `return`). A range containing `nil` therefore still carries the exact
  number of values. Fixed-arity calls with zero results pad `nil` exactly
  once per expected slot. Functions called through `pcall`/`xpcall` use the
  same packing, so `false, nil`, zero results and large multiple results
  survive identically.
- **`and` / `or` short-circuit.** The left operand is evaluated into a
  temporary; `JMPIF` (`or`) or `JMPIFNOT` (`and`) jumps past the right operand
  while leaving the left value in that temporary; otherwise the right operand
  is evaluated into the same temporary. The result is the actual operand
  value, not a boolean conversion, and the right operand is not evaluated
  when short-circuited. Truthiness is the host's (only `nil`/`false` are
  falsy). `and`/`or` inside conditions compose through the same temporary and
  branch logic. `if`/`while`/`repeat` conditions evaluate to a temporary and
  branch with `JMPIFNOT`/`JMPIF`.
- **Table constructors and evaluation order.** Fields are lowered in source
  order using `NEWTABLE`, `LOADK` for constant keys, and `SETTABLE` with
  integer array keys starting at 1. Fixed array fields are assigned sequential
  integer keys; non-final fields truncate a call/`...` to one value and pad
  `nil` if needed. A **final array field** that is a call or `...` is lowered
  by allocating the table register `T`, the next array-key register `K`, and
  then the source base register `S` with the canonical placement
  `T < S`, `K < S`, `T != K`; creating the table in `T` and loading the next
  array key into `K` **before** the producer executes; producing the open
  range with its output base exactly `S` (`open_base=S`; `CALL S ... C=0` for
  a dynamic call result list, or `VARARG S 0` for `...`; a
  fixed-result/fixed-count producer is equivalent only when the exact count is
  what the field semantics require); and emitting `SETLIST T S K` as the
  **immediately following instruction**, with no register, spill or
  control-flow instruction between producer and consumer. Because `B=S` and
  `A=T`, `C=K` are both below source base `B=S` and distinct, the producer's
  results (which may expand arbitrarily from `S` into `spill`) and `SETLIST`'s
  clearing of `[S, top)` can never overwrite the table or key register; no
  spill save/restore of `T` or `K` is needed. `SETLIST` requires and
  defensively verifies `open_base=S`; a producer whose output base differs is
  rejected with `open range base mismatch` before any table write, key read or
  slot clear. `SETLIST` captures the table and key and writes `[S, top)` in
  ascending key order, so an expansion of any length (including zero values
  and embedded/trailing `nil`s) becomes consecutive array entries; `nil` values
  store as absent keys, matching Lua table semantics. `SETLIST` then consumes
  the range: each source slot is cleared to `nil` and the frame state is
  closed to `top = S`, `open_valid = false`, with `open_base` dead (§5.3.2).
  The lowering never reuses those consumed slots as a later open sequence; any
  following open consumer is preceded by its own fresh producer. Fixed array
  fields before the final expanded field are already table entries and are
  **not** a register prefix over an open range; `SETLIST`'s starting key `K`
  records the next array index, so `{1, 2, g()}` and `{1, 2, ...}` remain
  supported under the revision-4.4 prefix policy (§5.3.3). Named fields
  use a string constant key;
  indexed fields evaluate the key expression and then the value expression at
  that field's position. Evaluation of field expressions (including repeated
  keys) is left-to-right in source order as observed in Lua 5.1.5;
  differential tests pin this order before the lowering is accepted.
- **Metamethod behavior.** All value operations are host Lua operations in
  the runtime, never reimplemented in Rust: `ADD`/`SUB`/`MUL`/`DIV`/`MOD`/
  `POW`/`CONCAT`/`UNM`/`LEN` invoke host arithmetic/concat/length metamethods
  (`__add`, ..., `__concat`, `__unm`, `__len`); `GETTABLE`/`SETTABLE` invoke
  `__index`/`__newindex` exactly as `t[k]`/`t[k] = v`; `CALL`/`TAILCALL`
  invoke `__call` on non-function callees through the host call expression;
  `EQ`/`NE`/`LT`/`LE` use host `==`/`~=`/`<`/`<=` so `__eq`, `__lt`, `__le`,
  the Lua 5.1 "both operands same type and same metamethod" rules, and
  comparison errors match the host. `a > b` and `a >= b` first evaluate `a`
  then `b` left-to-right into temporaries (preserving side-effect order),
  then use `LT`/`LE` with swapped operands, matching Lua 5.1 lowering and
  metamethod argument order. `a .. b .. c` follows the parser's
  right-associative AST and host `..` association. The VM never sets
  metatables on user values and exposes native tables/metatables unchanged.
- **Per-function environments.** `GETGLOBAL`/`SETGLOBAL` lower exactly as in
  §6.2: every execution obtains `getfenv(frame.fn)` dynamically and indexes
  or assigns that environment table with the string constant key. The result
  is never cached in a frame; environment-table metatables are honored by the
  host indexing operation. Root creation passes the creator's current
  environment; `CLOSURE` captures the parent's current environment and gives
  the child its own function environment (§5.7). Direct `getfenv`/`setfenv`
  references in the candidate cause whole-subtree fallback.
- **Coroutines and yields.** `CALL` to host `coroutine.yield` (directly or
  through an alias/callback) is an ordinary host call with no `pcall`
  wrapper around VM execution, so Lua 5.1 suspends the interpreter frame and
  resumes it with the resume arguments; packed `nil`/multi-values are
  preserved by the same host call semantics (§5.6). The VM adds no C-boundary
  or protected-call restriction beyond those Lua 5.1 itself imposes.
- **Numeric `for`.** Lowering evaluates the start, limit and step expressions
  once, left-to-right, into the internal triple `R[A], R[A+1], R[A+2]` (step
  defaults to literal `1` when omitted), then runs `FORPREP A exit` /
  `FORLOOP A body`. `FORPREP` applies Lua 5.1 numeric-`for` conversion rules
  (numeric strings accepted, invalid values raise the host-compatible
  error), checks the initial value against the limit according to step sign
  before entering the body (so `for i=5,1 do` executes zero times), and jumps
  to the exit when the test fails. `FORLOOP` adds step and jumps back to the
  body while the loop test holds. Exact edge behavior for `step == 0`, NaN,
  ±infinity, negative steps and boundary precision is pinned by differential
  tests on Lua 5.1.5 (e.g. Lua 5.1.5 executes zero iterations for
  `for i=1,3,0 do`). The user-visible loop variable is a separate register (or
  fresh cell per iteration when captured) copied from `R[A]` at each body
  entry; `break` jumps to the exit; no extra iteration runs after `break`.
- **Generic `for`.** The iterator expression list is adjusted to exactly three
  values into internal registers (iterator, state, control). Each iteration
  calls the iterator with `(state, control)` using `CALL` with two arguments
  and all results (`C = 0`); the result list is adjusted to the loop-variable
  count. Termination tests whether the **first result is `nil`** (an equality
  test against `nil`, not truthiness: `false` is a valid first value and the
  loop continues), storing the first result back as the new control value.
  Loop variables are fresh locals per iteration and fresh cells if captured;
  an explicit `break` jumps to the exit without updating/continuing.
- **Varargs.** `...` is legal only in vararg functions (already checked by
  semantic analysis). The frame stores every incoming extra argument in
  `varargs[1..nvarargs]` with an explicit count, including embedded and
  trailing `nil`s and counts greater than 255. `VARARG A 0` copies all
  `nvarargs` values to `[A, A+nvarargs)` (using `spill` beyond the window) and
  sets `open_base=A`, `top=A+nvarargs`, `open_valid=true`; `VARARG A B` with
  `B>=2` copies exactly `B-1` adjusted values and sets `open_base=A`,
  `top=A+B-1`; `VARARG A 1` sets `open_base=A`, `top=A` (active empty range);
  every `VARARG` expires any preceding active range before executing and then
  arms itself as a fresh producer with `open_base=A` for its immediately
  following instruction. It does not consume any previous range, so a
  `VARARG` immediately after `SETLIST` is valid provided its own consumer
  follows immediately after the `VARARG` and expects base `A`. `...` in the
  middle of an expression list truncates to its first value (or `nil` if
  empty) through a fixed-count form; as the last argument/return it expands
  all values through `[open_base, top)` by placing the `VARARG` base at the
  consumer's expected base (`CALL`/`TAILCALL` `A+1` or `RETURN` `A`) and its
  immediately following instruction is the consuming
  `CALL`/`TAILCALL`/`RETURN` with `B=0` **only when that call/return list is
  prefix-free**; `sink("prefix", ...)`, `return prefix, ...` and
  `object:method("prefix", ...)` are excluded by §5.3.3 and fall back rather
  than being emitted with incomplete lists. In a table constructor as the
  final array field it is placed at `S`, consumed by the immediately following
  `SETLIST T S K` with `open_base=S=B`, which clears the consumed slots and
  closes the range, and expands all values; `{1, 2, ...}` is supported because
  the fixed fields are already in the table, not in the source range. No
  setup instruction may be inserted between the `VARARG` producer and its open
  consumer. The implicit
  Lua 5.1 `arg` compatibility table is excluded (§9.1) and causes fallback.
- **Tail calls.** A `return` with exactly one expression that is an
  unparenthesized call/method call lowers to `TAILCALL` (arguments adjusted
  like `CALL`, including unbounded open arguments through `top` and `spill`).
  When the final argument is an open range, lowering requires the argument
  list to be prefix-free: a plain call with no preceding fixed argument (for
  example `return g(h())` or `return g(...)`, not `return g("p", h())` and not
  a method call with an implicit receiver before the open final argument).
  The producer writes starting at `A+1` (so `open_base=A+1`), the `TAILCALL
  B=0` immediately follows it with no intervening instruction or branch,
  verifies exact `open_base=A+1`, and captures the range before frame
  replacement; a fixed-result/fixed-count producer is likewise placed at
  `A+1` and immediately followed by `TAILCALL B=0` when its exact count is
  consumed. Any fixed argument or method receiver before an open final
  argument causes whole-subtree fallback under §5.3.3. If the target is a VM closure, the
  interpreter materializes/copies the argument sequence and replaces the
  current frame in the current execution context (prototype, registers,
  spill, cells, varargs, function value, `open_base`, `top`, `open_valid` and
  pc), with the callee frame starting at `open_base=0`, `top=0`,
  `open_valid=false`, instead of growing either the host stack or the frame
  stack;
  differential depth tests verify that tail recursion between VM closures
  succeeds beyond the ordinary recursion limit and far beyond
  `max_call_depth`. If the target is a native function, C function or
  callable table, the runtime materializes the arguments, performs the host
  call and returns its values; if the current frame is nested, results are
  delivered to the caller frame afterwards with the caller's adjustment.
  Parenthesized calls (`return (f())`), calls
  in expression lists with other values, and returns of non-call expressions
  are not tail calls; when eligible they use `CALL`/`RETURN`, while a return
  list with a fixed prefix before an open final call/`...` falls back under
  §5.3.3. Chains of tail calls through
  native functions may consume host stack (documented difference from native
  Lua; tests cover VM-to-VM tail recursion and record the native-chain
  limitation). A yield inside a tail-called VM target suspends the same
  interpreter frame and resumes normally.
- **Calls and method calls.** `obj:m(args)` evaluates `obj` once into a
  temporary, looks up `"m"` once (one `GETTABLE`), then calls with `obj` as
  the first argument; arguments follow the same multiple-value adjustment
  rules. The implicit receiver `self` is a fixed argument prefix: a method
  call whose final explicit argument is an unparenthesized call/`...`
  (`obj:m(g())`, `obj:m("p", g())`, `obj:m(...)`) therefore falls back under
  §5.3.3 rather than overwriting `self` with the open producer. Method calls
  with only fixed arguments (`obj:m()`, `obj:m("p")`) remain supported, and
  `obj.m(g())` has no implicit receiver prefix and is supported like any
  plain function call.
- **Assignment evaluation order.** Lua 5.1 reference behavior (confirmed by
  probing Lua 5.1.5) evaluates table/index LHS prefix expressions
  left-to-right before RHS expressions and performs the writes in reverse
  order. Single-target assignments lower straightforwardly. Multi-target
  assignments with table/index targets remain excluded until a differential
  test suite pins the observable evaluation order; then they are enabled with
  that test as a guard. Multi-target assignments to locals/globals evaluate
  RHS first and then write the targets as needed (no target side effects).

### 9.4 Register allocation

Lowering uses a stack-discipline allocator over the function's lexical
scopes:

- fixed parameters occupy the first registers;
- each declared local occupies a register from its declaration to the end of
  its lexical scope (including `repeat` condition scope and loop bodies);
- expression temporaries are allocated above live locals and released at
  statement boundaries;
- captured locals hold cell tables in their registers; cells are created at
  declaration (or per loop iteration);
- open-range producers/consumers reserve only their **static base register**
  (the callee slot `A`, the producer output base `A`, the source base
  `S`/`B`, and `SETLIST`'s table/key registers) in the static window. For an
  open producer/consumer pair the producer and consumer are allocated as a
  consecutive instruction pair with **matching base**: the producer's output
  operand `A` must equal the consumer's expected base — `CALL`/`TAILCALL B=0`
  expects `A_consumer+1`, `RETURN B=0` expects `A_return`, and `SETLIST`
  expects `B=S`. The pair is **prefix-free**: for `CALL`/`TAILCALL B=0` the
  callee is prepared at `A_consumer` before the producer and there are no
  fixed arguments before the open range; for `RETURN B=0` there are no fixed
  return values before the open range; for `SETLIST` the table and key are
  prepared below the source base and fixed table fields are already in the
  table. The consumer must not need any intervening register write, and
  lowering never re-bases an open range by copying it into another slot. A
  fixed-prefix source list is excluded before allocation and falls back under
  §5.3.3, so the allocator never stages a fixed argument/return prefix beside
  an open suffix. For `SETLIST T S K`, the allocator reserves `T`, `K`
  and `S` so that `T < S`, `K < S`, `T != K`, i.e. table and key are below the
  source base and survive any result expansion; the producer's output base
  must be `S`. Fixed calls (`CALL`/`TAILCALL B>=1`) and fixed returns
  (`RETURN B>=2`) allocate their static values normally and do not use an open
  prefix. The dynamic values of an open range do not count toward static
  register pressure: they extend from `open_base` into `spill` at run time as
  needed, so a large argument/result/vararg/expanded table field does not by
  itself cause fallback;
- the peak **static** register count becomes `max_registers`; exceeding 255
  static registers marks the function ineligible (`too_many_registers`),
  never silently truncating. The compiler never counts or caps the dynamic
  length of open sequences at compile time; a function that accepts or
  produces large lists still needs only its fixed locals/temporaries and
  static base registers to fit in 255. The one-instruction lifetime invariant,
  exact base matching (`producer.A == consumer expected base`), prefix-free
  open-list invariant, and `SETLIST` operand placement are checked during
  lowering as compiler invariants: wrong base placement, violating `SETLIST`
  placement, emitting an open consumer without its immediately preceding
  base-matched producer, or emitting `CALL`/`TAILCALL`/`RETURN B=0` for a
  source list with a fixed prefix is an internal lowering error (or candidate
  rejection; fixed-prefix lists are normally rejected by eligibility with
  `fixed_prefix_before_open_expansion`), never silently accepted.

This is deterministic and simple to verify; a later optimization (4.9) may
reuse registers across non-overlapping scopes if measurements justify it.

### 9.5 Main chunk

The top-level chunk is not virtualized in the first subset. It is a vararg
function with environment semantics and typically small; keeping it native
avoids changing top-level `...`, `setfenv`/environment behavior and chunk
return values. Nested functions selected from the chunk are virtualized and
their captured top-level locals are boxed (§8.3). Chunk virtualization can be
evaluated later with dedicated tests.

### 9.6 Selective virtualization policy

Selection runs in the transformation pass before lowering:

1. Collect every function node (span, parent, subtree size, complexity,
   nested functions) from the AST + semantic function inventory.
2. Compute a deterministic **complexity score** from the lowered instruction
   count (or an equivalent AST weight before lowering), number of call
   sites, loops and branches. The exact formula is fixed and documented when
   implemented in 4.7; it is used only for selection/ordering, never for
   security claims.
3. Check eligibility recursively: dialect Lua 5.1, supported constructs
   (including rejection of fixed-prefix open expansions with
   `fixed_prefix_before_open_expansion`, §5.3.3), exclusion globals, subtree
   all-eligible, limits.
4. Apply `min_complexity`: functions below it stay native (overhead of
   entering the VM is not worth it for tiny accessors).
5. Apply `max_ratio` (0–100): cap the share of eligible functions (or
   eligible lowered instructions; the metric is fixed and reported) that may
   be virtualized, ordered deterministically by complexity descending, then
   source position, with seed-derived tie-breaking only among equal scores.
6. Lower and validate each selected subtree. If a selected function fails
   validation, fall back to native and record the reason; an internal error
   (compiler invariant violation) aborts the build with a structured error.

Every non-selected candidate produces a structured reason (e.g.
`unsupported_construct: method_declaration`, `excluded_global: debug`,
`excluded_global: getfenv`, `excluded_global: setfenv`,
`fixed_prefix_before_open_expansion`, `below_min_complexity`, `ratio_limit`,
`too_many_registers`, `luau_not_supported`). The fixed-prefix reason is
reported for every candidate whose own body (or required nested subtree)
contains a pattern excluded by §5.3.3; an enclosing candidate also stays
native under the existing all-eligible-subtree rule, with the descendant's
reason visible in the aggregate report, and is never replaced by silent
native lowering. Reasons are aggregated in pass metrics/reports and
shown in verbose/JSON output. The README requirement "fallback must be
explicit and observable in compiler diagnostics" is satisfied by this report;
no function is silently skipped.

Configuration options (to be added to the TOML schema **only when
implemented in 4.8**, not before):

```toml
[protection.virtualization]
enabled = false            # no preset enables this until 4.8 ships and is tested
mode = "selective"         # selective | aggressive (same eligibility rules; aggressive lowers default thresholds)
min_complexity = 8         # functions below this score stay native
max_ratio = 50             # 0..=100, share of eligible functions virtualized
max_function_instructions = 2000  # per-function bytecode instruction cap
max_call_depth = 10000     # explicit VM frames per invocation; range 1..=10000
```

`verify_bytecode` is always on at compile time (the validator is mandatory,
not an option). Presets: LITE and STANDARD keep virtualization disabled;
ADVANCED and MAXIMUM enable selective/aggressive virtualization only after
4.8 implements and tests it, and the preset tables/docs are updated at that
point. Until then every preset reports no virtualization.

### 9.7 Limits, overflow behavior and fallback guarantee

All limits are checked during lowering/encoding *before* any bytecode is
emitted. Exceeding a limit is a normal **fallback** for the candidate root
subtree (leave that function and its nested subtree native, record a precise
reason); it never truncates registers, wraps indices, emits an invalid jump
or produces a partial artifact. Internal invariant failures that are not
limit-related abort the build with a structured error instead of being hidden
as fallback.

| Limit | Hard format / runtime value | Compiler rule and fallback reason |
| --- | --- | --- |
| Registers per prototype | `max_registers` u8 in `1..=255`; valid indices `0..=max_registers-1` | Peak **static** stack-discipline register count (locals, temporaries and open-operation base registers) is computed first; if it exceeds 255, fallback `too_many_registers` (never cap or reuse silently) |
| Open value sequence length | No VM/format `255` limit. Runtime `top` and `spill`/`varargs` are dynamic; counts are integers carried explicitly. Host Lua's own argument/result/stack/memory limits apply | Compiler never counts dynamic argument/result/vararg/expanded-table lengths and never falls back for them solely because of size. It must not emit 8-bit count truncation; prefix-free `B=0`/`C=0`/`SETLIST` and explicit copy loops carry exact counts. Runtime guards reject only malformed `top` underflow (§5.3, §7.5) |
| Fixed prefix before open expansion | No VM/format representation in v1: `CALL`/`TAILCALL B=0` and `RETURN B=0` ranges are prefix-free | Source call/tail-call argument lists or return lists with fixed values before an unparenthesized final call/`...`, and method calls with an implicit receiver before such a final argument, fall back whole-subtree with `fixed_prefix_before_open_expansion` (§5.3.3); prefix-free open lists, `SETLIST` table fields, parenthesized fixed expressions and fixed-destination adjustments are unaffected |
| Fixed parameters | `param_count <= max_registers` (u8) | Checked during lowering; violation `invalid_parameter_list` (defensive; parser/semantic already limits) |
| Upvalues per prototype | u16 field, valid invariant `0..=200` | If captured upvalue list exceeds 200, fallback `too_many_upvalues`; root capture table has at most 200 entries |
| Constants per module | count u32, invariant `0..=65536`; instruction index u16 | Constant interning is transactional per root prototype; if merging would exceed 65536 constants, fallback the offending root with `too_many_constants` |
| Prototypes per module | count u32, invariant `1..=65536`; `CLOSURE` index u16 | Each root subtree is lowered into its own temporary module first; if merging would exceed 65536 prototypes, fallback that root with `too_many_prototypes` |
| Instructions per prototype | `code_len` u32, invariant `1..=65535`; configured `max_function_instructions` in `1..=65535` (default 2000) | If lowered instruction count exceeds the configured cap, fallback `function_too_large`; if it exceeds 65535, fallback `too_many_instructions` |
| Jump distance | signed 16-bit `sBx` in `-32768..=32767`, relative to `pc + 1`; target must be in `[0, code_len-1]` | Lowering emits jumps to symbolic labels and resolves them after code size is known; if any resolved offset does not fit `sBx`, fallback `jump_out_of_range` (no relax/long-jump rewriting in v1) |
| Constant/string/container bytes | section lengths and `payload_len` u32; string `len` u32 | If the encoded container would exceed `u32::MAX` (`payload_len`) or a section length would overflow u32, fallback the offending root with `module_too_large` |
| Native boxing budget | Lua 5.1 per-function local limit 200; same reservation policy as Phase 3 (`LOCAL_LIMIT_RESERVE` kept free) | Boxing rewrite counts added cell/value locals and fresh temporaries; if the outer native function would exceed its budget, fallback the candidate with `boxing_local_budget_exceeded` |
| Runtime logical call depth | configured `max_call_depth` in `1..=10000` (default `10000`); counts explicit VM frames in one execution context, root = 1; tail calls do not increment | Compile-time value validation; runtime checks before pushing and raises `artex vm: call depth exceeded` as a clean Lua error. Native/reentrant callback nesting is a separate host-stack boundary; milestone 4.5 must verify the 10,000 design maximum and default with Lua 5.1.5 boundary/memory tests (§5.5, §15) |

Transactional lowering and final validation:

1. Each candidate root subtree is lowered in isolation into a fresh temporary
   module (registers allocated, constants interned, prototypes built, labels
   resolved, all limits checked).
2. A fallback at any step discards that temporary module completely; no AST
   edit has been applied yet, so native code remains intact.
3. Accepted temporary modules are merged deterministically into the artifact
   module; a merge that exceeds module-wide constants/prototypes/payload
   falls back that root and retries the merge without it.
4. The complete merged container is encoded, then decoded and validated once
   more by the same validator used for loading. The AST is modified only
   after this final validation passes. A validator failure on compiler output
   is an internal compiler error (abort, no file written), not a silent
   fallback.
5. If zero roots survive, no runtime snippet is injected and the artifact is
   byte-identical to the Phase 3 native output.

## 10. Pipeline, CLI and configuration integration

### 10.1 Pass ordering

The virtualization pass (`virtualization`, metadata: Lua 5.1 only, requires
nothing hard, soft `after` all content protection passes and `before` rename)
runs after Phase 3 protection and before renaming:

```text
control_flow -> constant_protection -> string_protection -> virtualization -> rename
```

Why this order:

- Running `string_protection` and `constant_protection` first means
  virtualized function bodies contain the already-encoded strings/decoders
  and constant rewrites; plaintext string literals are not left in the VM
  constant pool by Phase 4's initial implementation. (VM-level constant
  encoding and integrity are separate hardening work in 4.9/Phase 5.)
- `rename` stays last so it renames remaining native code and the generated
  closure/cell expressions consistently after the semantic model is
  refreshed.
- If virtualization is disabled or no function is selected, the pass is a
  no-op and the artifact is identical to Phase 3 output.

### 10.2 Runtime injection

When at least one function is virtualized, the pass injects one runtime
prefix per chunk, similar to Phase 3 decoder injection:

- Reserve all identifiers used by user code, generated runtime and keywords;
  allocate fresh names for the module/runtime locals and helper functions.
- Parse the runtime template (a Lua 5.1 snippet defining the primitive
  bootstrap/checks, loader, prototype tables, closure factory, explicit-frame
  interpreter loop, spill/open-range/`open_base`/`open_valid` helpers
  including one-instruction lifetime expiration and exact-base matching, and
  `SETLIST` support including canonical operand-placement checks and range
  consumption) with
  `artex_parser::parse(..., Dialect::Lua51)`; replace the bytecode string
  placeholder with `ExprKind::String(bytes)`; renumber all spans via
  `SpanAlloc`; prepend to `chunk.block.stmts`. The template contains no DEBUG
  metadata and does not read or install debug functions.
- The template maintains **no prefix-staging buffer or prefix fields**: a
  `B=0` call/return materializes only its whole prefix-free `[open_base, top)`
  range, while fixed calls/returns use static values under their normal `B`
  forms. Source lists with a fixed prefix before an open expansion are
  already excluded at compile time by §5.3.3 and remain native; the runtime
  does not attempt native fallback or silent prefix assembly.
- Each selected function is replaced by a creation-site expression:
  `__vm_make(proto_index, {cell_1, ..., cell_n}, __rt_getfenv(1))` (an empty
  table `{}` when there are no captures), where the cells are the boxed
  variables from §8.3 in upvalue order. Captures are passed as one table
  constructor argument, not as a variadic call argument list, so many
  captures cannot hit Lua 5.1 call-argument or register limits. The third
  argument is evaluated at the creation site and is the creator function's
  current environment; the runtime applies it to the returned host closure
  with `setfenv` (§5.7). The runtime returns a normal Lua closure whose
  function environment is that table and that, when called, runs the
  interpreter loop for that prototype.
- The runtime template captures the §5.9 **mandatory** primitives
  (`getfenv`, `setfenv`, `select`, `unpack`, `error`, `type`,
  `string.byte`/`char`/`sub`, `math.floor`) and, for the default template's
  metatable-based weak closure registry, the **conditionally required**
  `setmetatable`. It validates all mandatory primitives plus every
  conditional primitive the emitted template uses (the default template
  validates `setmetatable`) before any user statement or VM closure, and
  stores them in locals/helper upvalues. Runtime-internal code uses only
  those captured locals/operators and never reads globals from its own
  environment. VM bytecode/host calls resolve globals dynamically against
  each frame's function environment, not against the runtime's own captured
  globals.
- The main chunk environment in effect when this prefix initializes is the
  §5.9 precondition: it must supply every mandatory primitive and the
  conditional `setmetatable` required by the default template, with Lua 5.1
  semantics (including when the artifact is loaded under a custom
  environment). A missing or wrong-typed dependency aborts initialization
  with a clean error before any user statement or VM closure; a callable
  replacement with different semantics is outside the supported contract.
  Later removal/replacement of those globals after successful initialization
  does not change the captured runtime primitives.
- The template must not insert a `pcall`/`xpcall` wrapper around entries,
  VM-to-VM calls or returns (§5.6); test code may use protected calls, the
  emitted runtime may not.
- `rename` and the output validator see only ordinary AST nodes and valid
  Lua 5.1 code; the bytecode bytes are opaque string data.

### 10.3 CLI and reporting (implemented in 4.8)

- Build/verbose/JSON output reports virtualized function count, total
  selected/eligible counts, bytecode bytes and aggregated fallback reasons;
  it never reports a "protection score".
- `artex benchmark` gains VM stages (lowering/encode time, runtime decode,
  VM execution time vs native/Phase 3, output size, compile heap peak);
  runtime memory can be probed from the Lua harness with
  `collectgarbage("count")`.
- `artex validate` still re-parses/re-analyzes output; the runtime template
  must be semantically clean.
- New CLI flags only for options that exist in the schema; nothing advertised
  before implementation.

## 11. Lua 5.1 vs Luau compatibility constraints

Phase 4 initial virtualization is **Lua 5.1 only**. Luau support is
explicitly separated and not claimed.

| Aspect | Lua 5.1 (Phase 4 target) | Luau (separate, deferred) |
| --- | --- | --- |
| Number model | double (`f64`); no integer subtype | double; no integer subtype |
| Operators | `+ - * / % ^ ..`, comparisons, `and/or/not`, `#`, unary `-` | adds `//`, compound assignments, if-expressions, interpolated strings, `continue`, generalized iteration |
| Varargs | `...`; standard Lua 5.1 builds may also expose implicit `arg` table | `...` only; no implicit `arg` |
| Environment | `getfenv`/`setfenv` exist; globals via function environment | no standard `setfenv`; Roblox `getfenv` differs; no `_ENV` (5.2+) |
| Unpack | `unpack` global | `table.unpack` (and `unpack` in some environments) |
| `loadstring` | exists | `loadstring` deprecated/absent in places; `load` differs |
| Error/debug | `debug` library, `pcall`/`xpcall` | `debug` differs; Roblox sandbox restrictions |
| Tail calls | proper tail calls in native Lua | Luau has no proper tail calls (stack growth) |
| Type syntax | none | type annotations/aliases erased at runtime; `typeof(...)` is a runtime type query |
| Runtime availability | Lua 5.1.5 installed on dev machine; differential tests possible | no Luau runtime on dev machine; static validation only |

Consequences:

- The emitted runtime uses only Lua 5.1 syntax and portable library calls;
  it must never rely on Luau-only syntax if a future Luau build could share
  it.
- Global access uses each VM closure's host function environment, looked up
  dynamically with `getfenv(frame.fn)`; there is no runtime-wide captured
  `_G` for VM globals. External `getfenv`/`setfenv` on VM closures and
  inheritance by nested closures are supported (§5.7). Only stack-level
  `getfenv`/`setfenv` references inside virtualized source are excluded and
  cause fallback; the runtime guard protects standard alias calls (§5.7).
- Coroutines/yields are supported by the no-`pcall` explicit-frame design
  with Lua 5.1's native C-boundary restrictions (§5.6). `debug` reflection is
  limited and direct `debug` references cause fallback (§5.8).
- `unpack` resolution is Lua 5.1-specific (`unpack`); a Luau runtime port
  would need its own tested template and would be a separate dialect value
  in the bytecode header.
- Luau functions fall back to native transformed Luau with explicit reason
  `luau_not_supported` until a real Luau runtime is available for
  differential testing; only then will Luau virtualization be announced.

### 11.1 Lua 5.1 VM v1 compatibility matrix

"Supported" means this design contains a concrete implementation strategy and
named differential tests in §15; it is not a claim that code exists today.

| Feature | Lua 5.1 native | Lua 5.1 VM v1 | Strategy and required tests |
| --- | --- | --- | --- |
| Per-function environments | Supported | Supported (function-target/external) under the §5.9 initialization precondition; stack-level in-VM forms fallback or guarded | Host closure environment is authoritative; root site passes `__rt_getfenv(1)`, `CLOSURE` inherits `getfenv(parent.fn)`, `GETGLOBAL`/`SETGLOBAL` look up `getfenv(frame.fn)` each time; env metatables preserved. Tests §15.11 |
| Custom main-chunk environment / runtime prerequisites | Supported (native Lua) | Supported only when initialization environment supplies all §5.9 mandatory primitives plus the template-required conditional `setmetatable` (default template) with Lua 5.1 semantics; missing/wrong-typed fails closed; incompatible callable replacements unsupported | Bootstrap captures/validates every mandatory primitive and each conditional primitive used by the emitted template before user code, runtime uses captured locals; no `_G`/debug fallback; disable virtualization for sandboxed chunks without primitives. Tests §15.17 |
| Nested closures | Supported | Supported | Shared cells; `CLOSURE` descriptor/cells; environment captured at creation; tests §15.5, §15.11 |
| `getfenv` / `setfenv` | Supported | External function-target forms supported; direct in-VM references fallback; numeric stack-level forms guarded/unsupported | Host environment ownership; static whole-subtree exclusion for direct refs; runtime identity guard for aliases. Tests §15.11, §15.14 |
| Coroutines / `yield` | Supported (Lua 5.1 C-boundary limits) | Supported, yield-compatible; no VM-added C boundary | No `pcall`/protected wrapper, explicit VM frame stack, local context preserved across suspend/resume. Tests §15.12 including direct/alias/nested/callback/wrap and C-boundary failures |
| Debug reflection | Supported | Partially preserved / explicitly limited; direct `debug` references fallback | `getfenv`/`setfenv`-equivalent environment ops preserved; `getinfo/getlocal/setlocal/getupvalue/setupvalue/traceback/sethook` see runtime frames/locals/upvalues and are not source-compatible; no fake data; runtime guard for standard identities; disable virtualization when required. Compiler-side development metadata (disassembler, test diagnostics, optional dev-only sidecars) remains allowed outside the v1 blob (§7.1). Tests §15.14 |
| Metamethods | Supported | Supported | All value operations use host Lua operators/indexing/calls; never reimplemented or copied. Tests §15.1, §15.3 |
| Native callbacks / native interop | Supported | Supported | Every VM closure is a host closure; `CALL` to non-VM target is a host call; callback reentry creates an independent context; host stack guard is the limit for reentrant chains. Tests §15.3, §15.13 |
| Tail calls | Supported (proper tail calls) | VM→VM proper: frame reuse, no depth/host growth; tail calls through native chains can consume host stack | Explicit frame replacement for VM targets; native targets use host call and documented limitation. Tests §15.13 |
| Standard library / C functions | Supported | Supported | Ordinary host globals/calls; no copied tables; C-boundary yield behavior matches native. Tests §15.3, §15.12 |
| Tables / metatables | Supported | Supported | Shared host objects; environment and table metatables invoked by host indexing/operators; `SETLIST` bulk-appends final expanded array fields at any length with canonical table/key registers below the source base (`A<B`, `C<B`, `A!=C`) and exact `open_base=B` matching the immediately preceding producer. Tests §15.3, §15.11, §15.16 |
| `pcall` / `xpcall` | Supported | Supported | Ordinary host calls; no runtime wrapper/error rewriting; VM error unwinds local context with no cleanup state. Tests §15.6 |
| Multiple returns / nil / varargs / `for` loops | Supported (unbounded up to host limits) | Supported for the tested subset, with no 255-value semantic cap; fixed values before an open final call/`...` in call arguments, method calls or return lists fall back whole-subtree (`fixed_prefix_before_open_expansion`), while prefix-free open lists, `SETLIST` table fields and fixed-destination adjustments remain virtualizable | Static 8-bit registers plus dynamic `spill`, explicit `open_base`, exclusive `top`, and one-instruction `open_valid` lifetime (open producer and its consumer must be consecutive executed instructions with exact `open_base` equal to the consumer's expected base; intervening instructions expire the range and base mismatches raise `open range base mismatch` before any read/mutation); open argument/return ranges are prefix-free (no static fixed argument/return before `[open_base, top)`; method receiver prefix excluded); explicit `select('#',...)` counts, assembled `unpack` buffers, `VARARG`/`CALL`/`RETURN` open ranges, `SETLIST` for final expanded table fields with `T,K` below source base, exact source base match, consumption/clearing and no stale reuse, `FORPREP`/`FORLOOP`, generic-for nil test. Tests §15.1, §15.3, §15.4, §15.16, §15.18 |

## 12. Protection and hardening plan

Hardening is Phase 4.9/Phase 5 work and must never compromise correctness or
portability:

- **Bytecode integrity (4.9/5):** container checksum over payload, validated
  by the runtime loader; malformed/tampered blobs raise a clean Lua error.
  This is an integrity check, not anti-debugging.
- **Instruction encoding variation (4.9):** optional per-build opcode
  permutation or XOR-masked instruction words controlled by the build seed;
  the runtime loader de-permutes/masks into canonical decoded arrays. Format
  versioning keeps a canonical encoding for validation/tests; variation must
  be fully round-trip tested.
- **Constant encoding (4.9/5):** encode constant pool bytes with a seeded
  stream cipher (same portable byte-arithmetic family as Phase 3 string
  protection) decoded once by the runtime loader; this hides constants from
  naive `strings` inspection but is not claimed as cryptographic security.
- **Runtime validation (4.9/5):** keep loader bounds/opcode checks always on;
  optional deeper structural validation flag for development builds.
- **No fake mechanisms:** no anti-debug checks, no OS/network probing, no
  environment fingerprinting, no junk instructions that only inflate size.
  Lua-hosted interpreters can always be instrumented by a determined analyst;
  the documentation must state this honestly rather than claim "unbreakable"
  protection.

## 13. Performance expectations and measurement

Virtualization is for protection, not speed; overhead is expected and must
be measured honestly, never hidden.

Compile-time costs:

- AST walking + semantic lookups + register allocation + bytecode
  serialization + validation are linear in the virtualized AST size. They
  add one pipeline pass (`virtualization`) whose duration is reported by
  `PassReport` and measured by `artex benchmark`.
- The injected runtime template is parsed once per build (cached parse tree
  can be cloned) and prepended once per artifact; its cost is independent of
  program size.

Output size:

- Fixed runtime stub (loader + interpreter, estimated a few KB of minified
  Lua; exact size measured in 4.3/4.10) plus ~4 bytes per instruction,
  constant pool bytes, prototype metadata and closure creation sites.
- For small scripts the runtime stub dominates and the artifact will be
  larger than native Phase 3 output. For large programs, bytecode replaces
  source syntax and may be comparable or smaller. These are expectations to
  verify, not claims; `docs/benchmarks.md` will get measured numbers per
  preset and workload once the VM exists.

Runtime costs:

- Each VM instruction executes a Lua loop iteration with table lookups,
  operand extraction and a branch (or handler call); a virtualized program is
  expected to run slower than native Lua, potentially by a large factor
  depending on dispatch implementation. The benchmark must report the actual
  ratio for original, Phase 3 protected and VM execution.
- Phase 3's per-evaluation string decoding cost remains inside virtualized
  functions (decoders run as VM or native calls); 4.9 should measure whether
  constant-pool string caching reduces it without changing semantics.
- Memory: decoded prototype tables are loaded once per artifact; each root
  invocation allocates one local execution context, each logical call a frame
  and register window (VM-to-VM calls do not allocate host frames), and
  captured locals allocate one small table per cell (only for captured
  locals). Open sequences allocate `spill` slots and temporary `argbuf`/
  result/return arrays proportional to their actual value counts; large
  >255-argument/result/vararg lists therefore cost host memory like native
  Lua's own stacks, not a fixed 255-slot window. Open-range expiration and
  exact-base checks are O(1) (`open_valid`, integer `open_base` comparison;
  clearing `open_valid` kills the range), and the canonical `SETLIST`
  placement keeps table/key registers below the source base so they never
  need spill copies. Prefix-free open lists need no prefix-staging buffer;
  fixed-prefix source lists stay native under §5.3.3 and therefore add no VM
  assembly memory cost.
  `SETLIST` consumption clears
  each consumed slot to `nil` in the same pass as the table writes, so a
  large consumed sequence costs O(n) writes and releases its value references
  (spill capacity may remain allocated). Because there is no
  descriptor-to-closure strong retention, the weak closure registry does not
  keep dead closures alive. Benchmark and depth tests report compile heap
  peak via the existing counting allocator and Lua-side memory via
  `collectgarbage("count")`, including large-argument/result and `SETLIST`
  consumption cases.

## 14. Crates and files to add or modify

New crates (added to the workspace in 4.2/4.3):

- `crates/artex-bytecode` — no AST dependency:
  - `isa.rs`: opcode enum, operand layouts, instruction encode/decode,
    disassembler for tests/diagnostics; compiler-side development metadata
    (source spans/names/line maps/prototype ids) and optional development-only
    sidecar dumps are kept outside the serialized blob, never read by the
    runtime (§7.1);
  - `format.rs`: container sections, version constants (v1 has no DEBUG
    section and header `flags` must be 0; kinds 1–3 required/non-optional,
    kind 4 rejected, unknown optional kinds skipped), number/string encoding,
    deterministic serializer;
  - `validate.rs`: static validator with structured errors, including
    `SETLIST` canonical placement (`A < B`, `C < B`, `A != C` rejected when
    overlapped), open-range constraints and container DEBUG/optionality
    rules;
  - `lib.rs`: public API.
  - Tests: every instruction round-trip (including canonical `SETLIST R1, R3,
    R2`), rejection of overlapping `SETLIST` operands, container
    round-trip, invalid containers (debug flag/section mismatch, optional
    required sections, trailing prototype bytes), seeded mutation fuzz tests
    for the decoder.
- `crates/artex-vm` — depends on `artex-ast`, `artex-semantic`,
  `artex-diagnostics`, `artex-parser`, `artex-bytecode`:
  - `lower.rs`: AST -> prototypes/instructions, register allocation,
    multi-return/vararg lowering with prefix-free open argument/return lists,
    adjacency of open producers and their consumers and exact
    producer/consumer base matching (`open_base` equals consumer expected
    base), `SETLIST` allocation (`T`, `K` below `S`, distinct, producer base
    `S`, fixed array fields already stored in the table) and closure/upvalue
    descriptors, cell boxing metadata; it never emits a static fixed prefix
    combined with an open suffix (fixed-prefix lists are rejected before
    lowering by eligibility);
  - `select.rs`: eligibility checks including the fixed-prefix open-expansion
    predicate (§5.3.3), complexity score, ratio policy, structured fallback
    reasons including `fixed_prefix_before_open_expansion`;
  - `interp.rs`: Rust reference interpreter (test oracle, no I/O) with the
    same explicit frame/context model, explicit `open_base`, exclusive `top`,
    one-instruction `open_valid` lifetime/expiration, exact-base guards,
    `spill`/varargs, canonical `SETLIST` placement and consumption/clearing
    and per-function environment rules as the Lua runtime; it has no prefix
    buffer and a `B=0` consumer reads only its whole open range;
  - `runtime.lua` or template module: Lua 5.1 runtime source (primitive
    bootstrap and §5.9 validation of every mandatory primitive plus each
    conditional primitive required by the template, loader, closure factory,
    weak VM-closure registry, environment helpers,
    spill/open-range/`open_base`/`open_valid` helpers (including
    one-instruction lifetime expiry and exact-base mismatch guards) with no
    prefix-staging buffer or prefix fields,
    explicit-frame interpreter loop with canonical `SETLIST` validation and
    consumption, no `pcall` wrapper, no DEBUG reader) parsed at compile
    time;
  - `report.rs`: virtualization report/metrics (compiler-side diagnostic
    data such as prototype/span maps may be used development-only; it is
    never serialized into the blob);
  - tests: instruction semantics, unbounded multiple-value/spill behavior,
    `SETLIST` canonical placement/no-reuse consumption, open-range
    lifetime/write-safety and exact-base matrix, fixed-prefix open-expansion
    fallback predicate/differential matrix (§15.18), closures/upvalues/
    environments, explicit
    frames, coroutine/yield behavior, call-depth/host-stack boundaries,
    debug/reflection fallbacks, runtime primitive/custom-environment checks
    (mandatory vs conditional dependency classification), container debug
    rejection, errors, reference interpreter vs Lua runtime differential
    harness helpers.

Modified existing crates:

- `Cargo.toml` — workspace members for the two new crates.
- `crates/artex-semantic/src/lib.rs` — additive function inventory API:
  `FunctionId`, `FunctionInfo { span, scope, parent, children,
  upvalues }`, helper to map a `FunctionBody` span to its function scope,
  and declaration/scope lookup helpers needed by lowering. Existing fields
  and behavior stay unchanged.
- `crates/artex-transformations`:
  - new `src/virtualization.rs` implementing `TransformPass` (metadata:
    id `virtualization`, dialects `[Dialect::Lua51]`, soft `after`
    `string_protection`/`constant_protection`/`control_flow`, `before`
    rename via rename's existing `after` list);
  - `framework.rs` — register pass in `Pipeline::from_config` when
    configured;
  - `preset.rs` — `VirtualizationConfig` with defaults disabled; presets
    updated only in 4.8;
  - `lib.rs` — exports;
  - `Cargo.toml` — add `artex-bytecode`/`artex-vm` dependencies;
  - `docs/transformation-pipeline.md` pass catalog updated when shipped.
- `crates/artex-config/src/lib.rs` — `[protection.virtualization]` strict
  schema (`deny_unknown_fields`), range validation, `PASS_IDS` addition,
  `order` validation, override merging, `DEFAULT_TEMPLATE` (only in 4.8);
  `crates/artex-config` tests for invalid ranges/unknown fields.
- `crates/artex-cli/src/main.rs` — pass integration via `Pipeline::from_config`
  (already generic), JSON/verbose reporting of virtualization metrics and
  fallback reasons, `--no-virtualization` and config flags only when schema
  exists (4.8), version/help text unchanged until then.
- `crates/artex-cli/src/benchmark.rs` — VM pass timing/bytecode size and
  VM execution benchmarks (4.9/4.10).
- `crates/artex-cli/tests/phase4.rs` — integration, differential, fallback,
  determinism, fuzz/robustness and regression tests; existing
  `integration.rs`/`phase3.rs` must keep passing unchanged.
- `docs/`: this file plus updates to `architecture.md`,
  `implementation-plan.md`, `transformation-pipeline.md`,
  `configuration.md`, `benchmarks.md` as each milestone ships.
- `examples/` and `benchmarks/`: Lua 5.1 VM differential corpus and a VM
  benchmark workload.

No changes expected in `artex-diagnostics`, `artex-lexer`, `artex-parser`
(except if runtime template parsing exposes a bug) or `artex-codegen`.

## 15. Testing strategy

1. **Instruction unit tests (4.3/4.4/4.5):** every opcode executed through
   the Rust reference interpreter and through the Lua-hosted runtime with
   expected values; edge cases: nil/false truthiness, NaN comparisons,
   `-0.0`, metamethod arithmetic/comparison/index/call, multiple returns with
   embedded/trailing nils, zero vs one-`nil` results, unbounded spill ranges,
   varargs, `SETLIST`, register/constant bounds. The two engines are tested
   against the **same bytecode fixtures** and expected results, not against
   each other's output only.
2. **Bytecode round-trip and decoder fuzzing (4.2):** encode -> decode ->
   equal instructions/prototypes/constants for every instruction form
   (including `SETLIST`); deterministic seeded mutation fuzzing of arbitrary
   bytes into the Rust decoder (must return structured errors, never panic)
   and malformed blobs into the Lua loader (must raise a clean Lua error,
   never execute invalid opcodes or hang); truncated/oversized length fields,
   bad magic, unknown major/minor/flags, bad opcodes, bad jump targets, bad
   register/prototype/constant indices, invalid upvalue descriptors. Container
   negative cases: header `flags` with bit 0 set (debug present), any other
   flag bit set, a kind-4 `DEBUG` section (with or without optional flag), a
   required section (`CONSTANTS`/`PROTOTYPES`/`ENTRY`) marked optional,
   trailing bytes/conditional `line_count` data after a prototype's code
   words, unknown required section, duplicate/missing required sections.
3. **Runtime execution and differential tests (4.4–4.10):** for each
   supported construct, run the original script, the Phase 3 native-protected
   artifact and the VM artifact on **Lua 5.1.5** and compare stdout, return
   values, pcall status/results and side effects. Interpreter detection
   probes `_VERSION == "Lua 5.1"` (not merely the executable name `lua`, so a
   Lua 5.4 `lua` is never silently used); on this machine the
   `C:\Program Files (x86)\Lua\5.1\lua.exe` binary reports Lua 5.1.5. Tests
   fail/skip with a clear message if no Lua 5.1 is available; CI requires
   Lua 5.1.5 for Phase 4 verification. Luau is validated statically only and
   never claimed as executed.
4. **Functions/calls/returns (4.5):** recursion (direct, mutual, via local
   function), nested calls, methods as calls, multiple return adjustment,
   varargs expansion in calls/returns/table constructors, tail recursion
   within VM, explicit frame stack, call-depth guard, native callback and
   VM→native→VM reentrancy, error recovery with no stale state. Unbounded
   open sequences (>255 arguments/results/varargs/expanded table fields),
   zero vs one-`nil` results, embedded/trailing nils and spill boundaries are
   covered by the dedicated matrix in §15.16; no test or implementation path
   may assume a 255-value cap.
5. **Closures/upvalues (4.6):** shared mutation between native and VM
   closures, multiple closures sharing one cell, nested/transitive captures,
   loop-variable capture per iteration, parameters captured, recursive local
   functions, `repeat` locals visible in condition, boxing rewrite semantic
   revalidation. Environment tests: native parent → VM child; VM parent → VM
   child; two children with different environments; external
   `setfenv(child, env2)` after creation; child created after parent env
   change; reads and writes of globals after environment changes;
   environment `__index`/`__newindex`; external `getfenv`/`setfenv` and
   `debug.getfenv`/`debug.setfenv` on VM closures; environment change made
   from a callback while the VM function is running; thread env
   `setfenv(0, env)` and coroutine threads.
6. **Error handling (4.4/4.5):** arithmetic on nil, calling non-function,
   `error`/`assert`, `pcall`/`xpcall`, errors crossing VM/native boundaries,
   malformed bytecode loader errors, call-depth guard error, errors caught by
   pcall followed by successful reentry, error during a suspended/resumed
   coroutine scenario.
7. **Selective virtualization/fallback (4.7):** unsupported constructs and
   excluded globals stay native with the expected reason; `min_complexity`
   and `max_ratio` behave deterministically; every rejected candidate has a
   reason; no silent skip; fallback artifact executes equivalently.
8. **Determinism (4.2/4.7/4.8):** same source/config/seed -> byte-identical
   artifact; different seeds -> variation where seeded behavior exists
   (selection tie-breaks, later encoding); reproducible across runs.
9. **Regression (every milestone):** `cargo test --workspace`,
   `cargo clippy --workspace --all-targets`, `cargo fmt --all -- --check`;
   all 184 Phase 1–3 tests unchanged and passing; every artifact ends with
   `--[[ Artex vVERSION ]]`; Phase 3 presets unchanged until 4.8 explicitly
   enables virtualization.
10. **Independent Lua runtime conformance suite (starts in 4.3, extended in
    every milestone):** the injected Lua runtime template is tested on its
    own, without going through AST lowering:
    - **Hand-assembled fixtures:** Rust tests use the encoder (or explicit
      byte arrays) to build small modules for every opcode, register/frame
      case, closure/upvalue case, vararg/multi-return case, `FORPREP`/
      `FORLOOP` edge, and error case. Each fixture is executed by (a) the Rust
      reference interpreter, (b) the **actual Lua runtime template executed
      by the Lua 5.1.5 subprocess**, and (c) where expressible directly, the
      equivalent native Lua 5.1 snippet. Result sets (stdout/structured
      serialized values/error object type and status) must all match.
    - **Subprocess harness:** a test helper writes the runtime template plus
      fixture bytecode to a temporary `.lua` file, invokes the detected
      Lua 5.1.5 binary, enforces a timeout (no hang), and compares captured
      stdout/exit status. Runtime template validity is also checked by
      executing it and by parsing it with the repository parser.
    - **Malformed-blob fixture matrix:** truncated headers/sections, bad
      magic, major/minor/flags/dialect (including header debug bit 0 set,
      any other flag bit, and kind-4 `DEBUG` section present or absent),
      required sections marked optional, section length and count overflow,
      duplicate/missing sections, bad tags, oversized strings, bad opcodes
      (including `0x27..0xFF`), non-zero unused operands, out-of-range
      registers/constants/prototypes/upvalues/jump targets, missing
      terminator, non-zero skip at end, bad root entries and capture counts,
      trailing prototype bytes/`line_count`. Each must make the loader/`make`
      raise a clean error inside `pcall` (never hang, never index out of
      bounds, never return a partial module). Identical byte blobs are also
      fed to the Rust decoder/validator, which must return a structured error
      and never panic.
    - **Isolation:** fixtures do not depend on the Rust interpreter; runtime
      tests run in fresh Lua processes so global state or runtime module
      caches cannot mask bugs.
11. **Environment differential matrix (4.4/4.5/4.6, required before 4.7):**
    run original, Phase 3 native and VM artifacts on Lua 5.1.5 for at least:
    (a) a native parent creating a virtualized nested function, with the
    parent's environment changed before creation; (b) a virtualized parent
    creating a virtualized child; (c) two closures created in different
    environments and called alternately; (d) an external
    `setfenv(vm_fn, new_env)` after creation and between calls; (e) a parent
    environment change between creation of a first and second child (first
    keeps old, second inherits new); (f) global reads and writes after each
    change, including writes visible to later global reads; (g) environment
    tables with `__index` and `__newindex` chains/errors; (h) external
    `getfenv(vm_fn)`/`setfenv(vm_fn, env)` and
    `debug.getfenv`/`debug.setfenv`; (i) `setfenv(0, env)`/`getfenv(0)` in
    main and coroutine threads; (j) an environment changed from a callback
    while the VM function is active; (k) direct `getfenv`/`setfenv` source
    references fallback with the documented reason, and indirect standard-
    function stack-level calls raise the documented clean guard error.
12. **Coroutine/yield differential matrix (4.5, extended in 4.10):** direct
    `coroutine.yield`; local alias `pause = coroutine.yield`; nested VM calls;
    callback through a native Lua function; callback through a C function
    (`pcall`, `table.sort`, `string.gsub`); `coroutine.wrap`; multiple yields;
    yields carrying multiple values and embedded nils; resume with multiple
    values/nils; return values after the final resume; yield from a
    tail-called VM function; yield from a reentrant native→VM callback;
    `coroutine.status` and independent interleaved coroutines; yield inside
    pcall/C boundary producing the same host error as native. Original/native
    Phase 3/VM artifacts must match stdout, resume tuples, final returns and
    error status/messages (VM runtime traceback text excluded).
13. **Call-depth and host-stack tests (4.5, re-run in 4.10):**
    - For `max_call_depth` values `1`, small values and the hard maximum
      10,000, test a non-tail recursive VM function at `N-1`, `N` and `N+1`
      logical frames: success, success, then clean
      `artex vm: call depth exceeded`; the error is catchable by host pcall
      and a subsequent call succeeds (no stale context). Repeat for mutual
      recursion and for tail recursion (must succeed far beyond `N`, e.g.
      100,000+ calls, with constant frame count and no host growth).
    - Measure peak Lua memory (`collectgarbage("count")`) at several depths
      and worst-case register counts; record the numbers that justify 10,000
      and the default. If they contradict the design target, revise the
      design before freezing limits.
    - Native callback chains: a VM function calling a native function that
      calls a VM closure, repeated until the host stack limit; assert the
      host raises a clean catchable `stack overflow`/C-boundary error, not a
      crash, and that later calls work. Test pcall recovery at multiple
      nesting levels.
    - Independent coroutines: two coroutines concurrently at depth near the
      limit, one suspended while the other runs/errors, then resume the
      first; depths/state must be independent.
    - Record the Lua 5.1.5 host recursion boundary found on this machine
      (design probe: ~19,994 ordinary Lua frames) and verify the tests do not
      hard-code a different interpreter's boundary.
14. **Debug/reflection tests (4.7/4.8/4.10):**
    - Direct `debug`/`getfenv`/`setfenv` references in a candidate cause
      whole-subtree fallback and native execution.
    - `getfenv`/`setfenv`/`debug.getfenv`/`debug.setfenv` on VM closures
      agree with §15.11.
    - Documented observations for `debug.getinfo` (function and active
      level), `getlocal`, `setlocal`, `getupvalue`, `setupvalue`, `traceback`
      and `sethook` are captured as expected limitations: no fake names/lines,
      no source locals/upvalues, runtime frames only.
    - Standard `debug.*` and stack-level `getfenv`/`setfenv` identities
      reached through an alias from VM code raise the documented clean guard
      error (or perform the documented environment operation for
      function-target forms); a user wrapper that cannot be identified is
      documented as outside the guard.
    - `enabled=false` produces all-native output byte-identical to Phase 3
      and has no VM diagnostics; no debug functions are overridden.
15. **Instruction-format conformance tests (4.2):** encode/decode the worked
    examples in §6.1 (including canonical `SETLIST R1, R3, R2`) and a
    table-driven case for every opcode/layout; assert little-endian byte
    order, `Bx` composition, signed `sBx` boundaries (`-32768`, `-1`, `0`,
    `32767`), rejection of non-zero unused fields, invalid `LOADBOOL` values,
    `B=0` misuse, `C`/`B` range overflows, jump targets outside code,
    `LOADBOOL` skip landing, last-instruction fallthrough, rejection of
    opcodes `0x27..0xFF`, and rejection of every non-canonical `SETLIST`
    placement (`A >= B`, `C >= B`, or `A == C`, including `A == C < B`) by
    both the Rust validator/decoder and the runtime loader, never repaired or
    accepted. Round-trip tests must be separate from interpreter tests.
    Revision 4.3 changes no instruction encoding or opcode; `open_base` is
    runtime frame state, so exact-base behavior is covered by §15.16
    hand-assembled fixtures rather than new instruction-format words.
    Revision 4.4 likewise changes no instruction encoding, opcode, operand or
    frame field; fixed-prefix open expansions are excluded by lowering and
    covered by the §15.18 fallback matrix.
16. **Unbounded multiple-value and open-range differential matrix (4.4/4.5,
    extended in 4.10; required before 4.6):** run original, Phase 3 native
    and VM artifacts on Lua 5.1.5, and run the same hand-assembled fixtures
    independently through (a) the Rust reference interpreter and (b) the
    actual injected Lua runtime in a fresh Lua 5.1.5 subprocess. The
    supported source cases below are prefix-free; fixed-prefix open
    expansions and their native-fallback proof are the separate §15.18
    matrix. Required cases:
    - A vararg VM function called **from native Lua** with more than 255
      arguments (e.g. 300 and 400, generated with `unpack` from a packed
      table), including embedded and trailing `nil`s; assert `select('#',
      ...)`, selected argument values, and returned tuples match native.
    - A VM function returning more than 255 values (e.g. 300) to a native Lua
      caller and to a VM caller, including embedded/trailing nils; compare
      exact count, positions and values (not `#`).
    - A VM call returning more than 255 values used as the **final argument
      expression of another call** (`sink(g())`) with both a VM `sink` and a
      host/native `sink`; assert every returned value arrives in order and
      count, including nil positions.
    - A final vararg expansion with more than 255 values as the final
      argument of a call and as a return list; assert exact count/values.
    - A final expanded array field in a table constructor (`{1, 2, g()}`,
      `{1, 2, ...}`, `{g()}`) with more than 255 values, embedded/trailing
      nils and zero values; assert table keys/values (consecutive integer
      keys, nil entries absent) match native Lua 5.1.5.
    - Zero-result and one-`nil` results each for `CALL C=0`, `CALL C=1`,
      `CALL C=2`, `VARARG B=0` with 0/1 incoming varargs, `RETURN B=0/B=1`,
      and a final table field; assert `open_base == A, top == A` (zero) vs
      `open_base == A, top == A+1` (one nil) behavior is distinguishable at
      the next base-matched consumer. Assert a zero-result producer still
      creates an **active** empty range (`open_valid=true`, `open_base=base`,
      `top=base`) that an immediately following matching-base open consumer
      accepts with count 0, whereas a fresh frame, a state after `SETLIST`
      consumption (`open_valid=false`), or a state expired by an intervening
      non-consumer instruction rejects an open consumer with `no active open
      range` even when `top == base`.
    - Open-range behavior after calls, vararg expansion and returns,
      including hand-assembled fixtures that inspect/consume `open_base`,
      `top` and `open_valid` at the exact examples of §5.3: every producer
      sets `open_base=A`, arms `open_valid=true` for the immediately following
      instruction only; `CALL B=0` args `[open_base, top)` count `top-A-1`
      only when `open_base=A+1`; `CALL C=0` sets `open_base=A`, `top=A+n`;
      every `CALL` `C` form and every `VARARG` `B` form sets `open_base=A`
      and `open_valid=true`; `VARARG` expires any preceding range first;
      `RETURN B=0` returns `[open_base, top)` count `top-A` only when
      `open_base=A`; ranges crossing the `max_registers` boundary read/write
      `spill` correctly. Assert a producer followed by any non-consumer
      instruction expires the range without error when no open consumer
      claims it (fixed-result/static consumers still work), and that a later
      open consumer raises `no active open range`.
    - **Open-range lifetime and write-safety matrix (required 4.4/4.5;
      extended in 4.10), on both engines:**
      - Positive: each producer form (`CALL C=0`, `CALL C=1`, `CALL C=2`
        fixed result, `VARARG B=0`, `VARARG B=1`, fixed `VARARG B>=2`)
        immediately followed by each applicable valid open consumer
        (`CALL B=0`, `TAILCALL B=0`, `RETURN B=0`, `SETLIST`) with exact base
        equality (`open_base == A+1`, `A`, or `B`) consumes the exact
        count/values, including zero, one `nil`, embedded/trailing `nil`s and
        >255 spill-crossing sequences. A fixed-result `CALL C=k+1` placed at
        `A+1` and immediately followed by `CALL`/`TAILCALL B=0` as the final
        expression of an argument list delivers exactly `k` values; the
        corresponding fixed `VARARG` case behaves likewise.
      - Negative static write: producer immediately followed by `MOVE`,
        `LOADK`, or another static-register writer that overwrites a source
        register, then an open consumer at the former base/top; the writer
        expires the range before executing, and the consumer raises clean
        `artex vm: invalid bytecode: no active open range` (never sees the
        overwritten or old value).
      - Negative spill write: a >255-value producer whose range includes
        spill, followed by a second producer/range-write that overwrites a
        spill address of the first range, then a later open consumer without
        an adjacent producer; the first range is expired, the consumer raises
        `no active open range`, and no fixture observes the old spill value.
        When the second producer is immediately followed by its own consumer,
        only the second range's values/count are observed.
      - Negative unrelated/control flow: producer followed by an unrelated
        instruction (`ADD`, `NEWTABLE`, `GETTABLE`, etc.), by `JMP`, by
        `JMPIF`/`JMPIFNOT` in both taken and fallthrough cases, by
        `LOADBOOL C=1`, or by `FORPREP`/`FORLOOP`, with an open consumer at
        the target or fallthrough; the intervening instruction expires the
        range and the consumer raises `no active open range`. No branch,
        jump, skip or loop instruction may sit between a producer and its
        intended consumer.
      - `CALL B=0` as consumer and producer: a first producer's range at
        `open_base=A+1` is consumed by an immediately following `CALL A B=0
        C=0` (and fixed `C>=1` forms); the first range is gone and the new
        result range with `open_base=A` is consumed only by the immediately
        following consumer expecting base `A`. An adjacent chain `producer(g)
        -> CALL B=0 (outer) -> RETURN/CALL B=0/SETLIST` sees only each
        producer's current range when bases match (including outer's new
        values, never g's old arguments); inserting a non-consumer between
        outer `CALL B=0` and the next consumer makes that consumer raise
        `no active open range`, and a successor expecting a different base
        raises `open range base mismatch`. `CALL B=0 C=1` produces an active
        empty range (`open_base=A, top=A`) for its immediate matching-base
        successor.
      - Fixed-result/fixed-count producer followed only by fixed consumption:
        `CALL C>=2` (or `VARARG B>=2`) then an ordinary non-consumer reading
        those static registers succeeds and the values remain intact; the
        open state expires without error, and a later open consumer is
        rejected with `no active open range`.
    - **Open-range exact-base differential matrix (4.3/4.4/4.5, expanded in
      4.10; required on both engines):** hand-assembled valid and malformed
      fixtures execute independently through (a) the Rust reference
      interpreter and (b) the injected Lua runtime. Every valid case has a
      native Lua 5.1.5 equivalent where the operation is expressible (calls,
      returns, varargs, table constructors) and must match its observable
      results, counts and table contents; malformed-base cases are
      bytecode-specific and must return the deterministic
      `false, "artex vm: invalid bytecode: open range base mismatch"` error
      before reading stale slots, invoking the callee, returning values, or
      modifying table/keys/registers/spill. Required fixtures:
      - Producer at R2 followed by `RETURN A=1 B=0`: reject.
      - Producer at R2 followed by `RETURN A=2 B=0`: accept.
      - Producer at R3 followed by `SETLIST A=0 B=2 C=1` (all canonical
        placement constraints hold: `A=0<B=2`, `C=1<B=2`, `A!=C`): reject with
        base mismatch, even though placement and `top >= B` are sufficient.
      - Producer at R3 followed by `SETLIST A=0 B=3 C=1` (placement valid and
        `open_base=3 == B`): accept.
      - Producer at R1 followed by `CALL A=0 B=0`: accept (expected base
        `A+1=1 == open_base`).
      - Producer at R2 followed by `CALL A=0 B=0`: reject (expected base 1 !=
        `open_base=2`).
      - Empty active range with matching base: a zero-result producer at
        `R2`/`R3`/`R1` sets `open_base=A, top=A`; immediate `RETURN`/`CALL`/
        `SETLIST` with matching expected base accepts and observes count 0.
      - Empty active range with mismatched base: `open_base=3, top=3` (or
        `open_base=2, top=2`) followed by a consumer expecting a different
        base rejects with base mismatch even though the range is empty and
        `top` may be sufficient; it never treats it as zero values.
      - Repeat matching and mismatching call, return and `SETLIST` cases with
        >255 producer results whose range begins near the `max_registers`
        boundary and extends into `spill`. Matching cases accept and deliver
        all values/count across regs and spill; mismatches reject before any
        table write/clear, argument delivery or return, and neither static
        nor spilled stale values are observed.
      - Every rejection fixture pre-fills the slots at the wrong/base/old
        addresses with distinct sentinel markers, uses a callable/table spy
        (callee increment counter or `__newindex`/`__index` metatable spy and
        table snapshot), and asserts: exact base-mismatch error; callee not
        invoked; no stale value passed, returned, or written; table contents
        and identity unchanged (no partial write or key clear); register,
        spill, `top`, `open_base` and `open_valid` state unchanged by the
        rejected open consumer (only the error propagates). Where the
        matching operation is expressible natively, its output/count/table is
        compared with Lua 5.1.5.
    - **`SETLIST` consumption and no-reuse matrix (required in 4.4/4.5):**
      using hand-assembled fixtures on both the Rust reference interpreter
      and the injected Lua runtime:
      - Produce an open range with `open_base=S` (producer output at `S`),
        with `SETLIST T S K` as the immediate next instruction, satisfying
        `T < S`, `K < S`, `T != K`; cover small, zero, one-`nil` and
        >255-value (spill-crossing) ranges. Assert the table receives the
        exact keys/values, the producer's results never overwrite `T` or `K`
        (including in spill), and every consumed static register and spill
        slot reads `nil` immediately after `SETLIST` (for example by a later
        fresh producer at a higher base followed by an immediately following
        base-matched open consumer whose range spans the previously consumed
        addresses: those positions must be `nil`, never old values). Assert a
        producer at `open_base != S` followed by canonically valid
        `SETLIST T S K` raises `open range base mismatch` before any table
        write/clear or key/table capture side effect.
      - Immediately after `SETLIST` (and also with a non-consumer instruction
        such as `LOADK` executed after it), attempt each of `CALL B=0`,
        `TAILCALL B=0`, `RETURN B=0`, and another `SETLIST` at the consumed
        base without a fresh producer immediately before the consumer; each
        must raise clean `artex vm: invalid bytecode: no active open range`
        and must never pass the old values as arguments, return them, or
        rewrite them into a table. This includes the zero-value active range
        (`top == S` before `SETLIST`): consuming it closes the range, so a
        following consumer without a producer is still rejected. Also place
        an unrelated instruction between a producer and `SETLIST`: `SETLIST`
        then raises `no active open range` before any table write/clear.
      - After `SETLIST`, run a fresh producer (`VARARG B=0`, `CALL C=0`
        returning zero / one `nil` / >255 fresh values, and fixed `CALL
        C>=1`) immediately followed by its `CALL B=0`, `RETURN B=0`, or
        `SETLIST` consumer; consumers must observe only the new producer's
        count/values (including a new empty active range) and never old
        consumed values from static registers or spill. If a non-consumer
        instruction intervenes after that fresh producer, the following
        consumer raises `no active open range`. `SETLIST` after a fresh
        `CALL C=0` with >255 new values must write exactly the new values.
      - Invalid `SETLIST` placements (`A >= B`, `C >= B`, `A == C`) are
        rejected at load time for both round-trip/static validation and the
        injected runtime loader before execution; a defensive interpreter
        test where possible raises `invalid bytecode: SETLIST operands` with
        no table write, no clearing and no table/key capture side effect.
      - The table value and starting key are captured before writes/clears
        and keys are assigned in ascending order; an invalid key register
        fails with `SETLIST base` before any table write or slot clear, and a
        boundary/invalid placement fails before any mutation.
    - Error/limit parity: argument/result sizes within Lua 5.1.5 host limits
      succeed (no VM `255` failure); sizes beyond host limits produce the
      same clean host error class as native Lua (no crash/hang), and no
      arbitrary VM-only cap is observed.
    - Defensive open-range guards: hand-assembled open consumers with
      `open_valid=false` (fresh frame, expired range, after `SETLIST`
      consumption, or after any non-consumer instruction) raise clean
      `artex vm: invalid bytecode: no active open range` before base checks;
      with an adjacent producer's `open_valid=true`, a wrong base
      (`CALL`/`TAILCALL B=0` requires `open_base=A+1`, `RETURN B=0` requires
      `open_base=A`, `SETLIST` requires `open_base=B`) raises
      `artex vm: invalid bytecode: open range base mismatch` before any
      read/mutation; with matching base, `top < open_base` (equivalently
      `top < A+1`, `top < A`, `top < B` for the respective forms) raises
      `artex vm: invalid bytecode: open range underflow`; `SETLIST` with an
      invalid key register raises `artex vm: invalid bytecode: SETLIST base`.
      None may execute out of bounds, read stale registers/spill, invoke a
      callee, partially write the table, clear slots before validation, or
      return partial results.
17. **Runtime primitive and custom-environment tests (4.3/4.7/4.8, required
    before 4.9):**
    - Load an artifact with a custom main-chunk environment that provides
      every §5.9 **mandatory** primitive plus `setmetatable` for the default
      template's weak registry (the template-required **conditional**
      primitive) with standard Lua 5.1 semantics and only the needed user
      globals; verify initialization succeeds and §15.11 environment behavior
      holds.
    - For each mandatory dependency missing from that environment, for a
      wrong-typed replacement, and — for the default template — for a missing
      or wrong-typed conditional `setmetatable`, assert initialization fails
      cleanly before any user statement or VM closure/weak registry is
      created. Include a first-user-statement side-effect sentinel and assert
      it never runs on failure. When `error` and `type` are available, assert
      the message `artex vm: runtime prerequisite missing or invalid:
      <name>`; when `error` or `type` itself is missing, assert a clean Lua
      error (no partial execution). Assert every mandatory dependency is
      checked eagerly at startup (removing one is not deferred to first use),
      and that the default template validates conditional `setmetatable` in
      the same pre-user-code pass.
    - Dependency-classification tests: verify the bootstrap's required set
      matches the §5.9 table exactly. Any runtime variant that avoids the
      metatable-based weak registry and therefore declares `setmetatable`
      optional must be separately specified and tested for the absence of
      that primitive; no shipped template may silently ignore a missing
      primitive it actually uses. Replace a dependency with a callable wrapper
      that preserves standard semantics and verify it works; assert/test as a
      documented limitation that a replacement with different semantics (e.g.
      a `getfenv` returning a wrong table) is not detected and is outside the
      supported contract.
    - After successful initialization, remove or overwrite the primitives in
      the main-chunk/user environment; assert runtime internals still use
      captured locals and continue to work, while user-level global lookups
      follow the §5.7 function environments.
    - Custom environment where `_G`, `debug`, `loadstring`, `pcall`, `pairs`,
      etc. are absent but the mandatory §5.9 set plus the default template's
      conditional `setmetatable` are present: a supported artifact still
      runs; an artifact built with virtualization disabled runs as plain
      Phase 3 Lua without needing the runtime primitives.
    - A sandboxed environment missing any mandatory primitive or the
      template-required conditional `setmetatable` with virtualization
      enabled: clean initialization failure (not a silent fallback); document
      `enabled=false`/`--no-virtualization` as the supported path.
18. **Fixed-prefix open-expansion fallback differential matrix (4.4/4.5,
    extended in 4.10; required before 4.6):**
    - **Fallback eligibility/diagnostic:** build functions containing each
      excluded form of §5.3.3 — `sink("prefix", g())`,
      `sink(f1, f2, g())`, `sink("prefix", ...)` and `sink(g1(), g2())`;
      tail call `return sink("prefix", g())`; `return "prefix", g()`,
      `return f1, f2, ...` and `return x, g()`; method calls `obj:m(g())`,
      `obj:m("prefix", g())`, `obj:m(...)` and `obj:m("prefix", ...)`.
      Assert the affected candidate **and its enclosing candidate subtree**
      stay native (no VM creation/bytecode for them), the structured reason
      `fixed_prefix_before_open_expansion` is reported for the affected
      candidate and aggregated (enclosing candidates fail the existing
      all-eligible-subtree rule), and unaffected sibling functions are still
      virtualized (no global virtualization rollback). Assert no lowered
      instruction is emitted for an affected list, so an incomplete
      argument/return list cannot reach the VM.
    - **Native equivalence with Lua 5.1.5:** execute original, Phase 3 native
      and the artifact containing the fallback functions on the Lua 5.1.5
      subprocess; compare complete observable output, exact return tuple
      counts (including trailing `nil`), and side-effect logs. Cover every
      excluded form above, and each with the final expansion returning:
      zero values; exactly one `nil`; an embedded/trailing-`nil` sequence
      (for example `a, nil, c, nil`); and more than 255 values (300 and 400,
      including leading, embedded and trailing `nil`s). For calls, assert the
      callee receives exactly the fixed prefix followed by every suffix value
      in order, with no missing/extra/truncated arguments; for returns,
      assert the caller observes exactly the fixed return prefix followed by
      all suffix values, with exact `select('#', ...)`-style counts and `nil`
      positions.
    - **Left-to-right evaluation and receiver identity:** use side-effecting
      helpers such as `getSink()("prefix", getValues())`,
      `getObj():method("prefix", getValues())` and
      `return getSink()("prefix", getValues())`; assert the exact native
      Lua 5.1.5 evaluation log (callee/object evaluation, fixed argument
      evaluation, final `g` invocation, then the call). For method calls assert
      the receiver object is evaluated once and passed as `self` exactly once
      before the fixed explicit arguments and expanded suffix; method lookup
      occurs once against the expected receiver. Repeat with failing `g`,
      failing argument evaluation and failing calls to confirm fallback
      preserves native error order/object.
    - **Fixed-result/zero/`nil` boundaries:** for calls include a final
      expansion returning zero values, one `nil`, embedded/trailing `nil`s and
      >255 values after one and after two fixed prefix arguments; for returns
      likewise check one fixed prefix plus suffix returning zero (`return
      "prefix", g()` yields exactly one value), one `nil` (two values), and
      >255. For method calls check `obj:m(g())` with zero suffix values still
      passes the receiver only, one `nil` passes receiver + one `nil`, and
      >255 preserves every value after receiver and explicit fixed arguments.
    - **Native and virtualized callees:** because an affected function stays
      native, invoke it from native Lua with `sink` and `g` each (a) native
      functions and (b) separately virtualized VM closures defined outside the
      affected subtree; compare all counts, values, receiver identity and
      logs across original/native/Phase 3/artifact. Thus the native fallback
      expression list calls VM callees through the ordinary host boundary
      with complete argument/return lists, and never through a VM `B=0`
      instruction. Also cover a native parent calling the fallback function
      with a VM `g` that returns zero/one-nil/embedded-nil/>255 values.
    - **Supported boundary controls:** assert genuinely prefix-free open
      forms remain virtualized and equal native Lua 5.1.5:
      `sink(g())`, `sink(...)`, `return g()`, `return ...`,
      `{1, 2, g()}`, `{1, 2, ...}`, `local a,b = x, g()` and
      `a,b = x, g()`; assert parenthesized final expressions
      `sink("p", (g()))` and `return "p", (g())` are fixed
      (staying virtualized when the candidate is otherwise eligible, with
      exactly one value even when `g` returns zero/many); assert
      `obj.m(g())` (no implicit receiver prefix) and fixed `obj:m("p")` are
      supported, while `obj:m(g())` falls back. These controls prove the
      fallback predicate does not over-exclude prefix-free open lists,
      table-constructor `SETLIST`, fixed-destination adjustment or fixed
      method calls.
    - **No implicit prefix at runtime:** a hand-assembled adjacent matching
      `CALL`/`TAILCALL B=0`/`RETURN B=0` with a sentinel value in a static
      register below the open base (or in an unrelated lower slot) delivers
      or returns only the open `[open_base, top)` range, never the sentinel;
      a matching `SETLIST` writes only its source base `B` onward. Assert on
      both the Rust reference interpreter and injected Lua runtime that no
      hidden prefix assembly occurs and stale lower slots cannot leak into a
      list. This complements, and does not replace, the §15.16 exact-base,
      lifetime and `SETLIST` matrices.

## 16. Implementation roadmap

Each milestone is completed and verified before the next starts.

- **4.1 Architecture audit and VM specification (this document).** Complete
  (revision 4.4).
- **4.2 Bytecode representation and serialization.** *(Implemented in
  `artex-bytecode`.)* `artex-bytecode` crate:
  ISA, exact ABC/ABx/AsBx/AB/A encoding/decoding (§6.1), operand-constraint
  validation for every opcode including `SETLIST` (`0x26`, canonical
  `A < B`, `C < B`, `A != C`, overlapping operands rejected) with invalid
  opcodes `0x27..0xFF`, container sections/versioning with **no DEBUG
  section** in v1 (header flags must be 0, kind 4 rejected, required kinds
  non-optional, no prototype `line_count`), number/string encoding, static
  validator, disassembler (compiler-side development metadata/sidecars stay
  outside the blob per §7.1), worked-example/round-trip tests including the
  canonical `SETLIST R1, R3, R2` word, `SETLIST` operand-overlap rejection
  tests, container negative tests and seeded decoder fuzz tests. Exit: tests
  (§15.2, §15.15), clippy, fmt clean; no pipeline changes.
- **4.3 Runtime value model and execution engine.** *(Implemented in
  `artex-vm`.)* `artex-vm` reference
  interpreter + Lua 5.1 runtime template loader/loop for constants, moves,
  arithmetic/logic/comparisons, `GETGLOBAL`/`SETGLOBAL` with dynamic
  per-frame environments; runtime primitive bootstrap capturing/validating
  every §5.9 mandatory primitive plus each conditional primitive required by
  the template (`setmetatable` for the default template) before user code;
  frame record with static `regs`, `spill`, `varargs` count, explicit
  `open_base` (producer output address), exclusive `top` and one-instruction
  `open_valid` lifetime (non-consumer expiry), helper accessors and
  open-range active/exact-base/bounds guards; number reconstruction; runtime
  decoder validation; tests comparing Rust and Lua execution and
  primitive-bootstrap precondition/classification cases. Exit: basic
  instruction/env/primitive tests pass on both engines.
- **4.4 Basic instruction set.** Full v1 ISA execution: tables, globals,
  control flow, `and`/`or` lowering, unbounded `VARARG` open ranges,
  multi-return primitives, one-instruction open-range lifetime enforcement
  with explicit `open_base` and exact producer/consumer base equality,
  `SETLIST` for final expanded table-array fields with canonical
  `T < S < top`, `K < S`, `T != K` allocation, producer output base `S`,
  immediate producer adjacency, consumption/clearing and `open_valid=false`,
  open-range spill writes/reads, errors; prefix-free open argument/return
  expansion in lowering and the §5.3.3 fixed-prefix exclusion predicate (no
  prefix-staging fields or opcodes); unit tests per instruction and
  differential tests for expression/statement subset including zero/one-nil
  results and large table-field expansions. Exit: differential corpus passes;
  unsupported forms rejected with reasons including
  `fixed_prefix_before_open_expansion`; §15.16 cases applicable to 4.4
  (including overlapping `SETLIST` rejection, exact-base accept/reject
  matrix, the consumption/no-reuse matrix and lifetime positive/negative
  matrix) and the applicable §15.18 fallback/boundary cases pass.
- **4.5 Functions, explicit frames, calls, returns, coroutines and depth.**
  Prototypes, explicit frame stack/context, `CALL` to VM versus host targets
  with materialized/unbounded argument and result lists (`B=0`/`C=0`,
  `spill`, explicit counts, explicit `open_base` and one-instruction
  `open_valid` lifetime), exact producer/consumer base matching, prefix-free
  `CALL`/`TAILCALL`/`RETURN` open lists and fixed-prefix open-expansion
  fallback (whole-subtree native, no prefix staging),
  `CALL B=0` as consumer-and-producer chain, fixed-result calls as final
  arguments, `TAILCALL` with spill-safe argument copy, `RETURN` open ranges,
  parameters, unbounded incoming
  varargs, closure
  factory root prototypes, yield-compatible no-`pcall` execution, call-depth
  guard, native callback reentrancy and host-stack tests. Exit: call/return,
  unbounded multiple-value (§15.16, including open-range exact-base matrix,
  lifetime and write-safety positive/negative cases), fixed-prefix fallback
  and surviving prefix-free boundary matrix (§15.18), coroutine/yield
  (§15.12) and depth/host-stack (§15.13) tests pass on Lua 5.1.5; the 10,000
  maximum/default and its memory justification are recorded (or the design
  is reopened before 4.6).
- **4.6 Closures, upvalues and per-function environments.** Cells,
  `NEWCELL`/`GETCELL`/`SETCELL`, `CLOSURE`, `GETUPVAL`/`SETUPVAL`, upvalue
  descriptors, transitive capture, loop-fresh cells, native boxing transform
  design/implementation; host closure environments inherited at root/child
  creation, dynamic `GETGLOBAL`/`SETGLOBAL`, external getfenv/setfenv and
  environment-metatable behavior. Exit: closure/upvalue and environment
  differential tests (§15.5, §15.11) pass, including closures with open-value
  operations. 
- **4.7 Selective virtualization.** `artex-vm::select`, complexity score,
  eligibility checks, fallback reasons (including direct
  `debug`/`getfenv`/`setfenv` and `fixed_prefix_before_open_expansion`),
  `virtualization` transform pass (Lua 5.1),
  runtime injection with environment-aware creation sites, §5.9 mandatory
  and template-required conditional primitive validation and no `pcall`
  wrapper, AST replacement, semantic revalidation; tests for selection,
  reflection fallback/guards, custom-environment prerequisites and
  dependency classification (§15.17), determinism, hybrid execution. Exit:
  mixed native/VM artifacts run equivalently on Lua 5.1.5;
  debug/reflection limitations, fallback and
  initialization-precondition/classification tests pass.
- **4.8 Pipeline, CLI and configuration integration.** `VirtualizationConfig`
  in `artex-transformations` and TOML schema (`max_call_depth` range/default
  `1..=10000`/`10000`), range validation, presets updated to enable
  virtualization only for ADVANCED/MAXIMUM (if tests support it), CLI
  flags/reporting/JSON, explicit full disable path (`enabled=false`,
  `--no-virtualization`) documented as the path for sandboxed/custom
  environments lacking §5.9 mandatory or template-required conditional
  primitives and for reflection-sensitive code,
  config docs/template; Phase 4 CLI integration tests, custom-environment
  tests and Phase 1–3 regression suite. Exit: config + CLI tests pass,
  clippy/fmt clean.
- **4.9 Hardening and performance optimization.** Bytecode integrity
  checksum, optional instruction encoding variation, constant pool encoding,
  dispatch/register tuning measured against benchmarks (including open-range
  spill and large-value-list costs), Phase 3 string decode cost analysis,
  honest limitations documented. Exit: correctness tests unchanged, measured
  improvements recorded, no fake protection.
- **4.10 Differential testing, benchmarks and documentation.** Expanded
  differential corpus and fuzz tests (including §15.16 unbounded
  multiple-value/open-range matrix with `open_base` exact-base, `SETLIST`
  operand-overlap and one-instruction lifetime/write-safety cases, §15.17
  custom-environment matrix, and §15.18 fixed-prefix fallback/
  prefix-free boundary matrix),
  benchmark command VM stages, `docs/benchmarks.md` with real numbers,
  architecture/pipeline/config docs finalized, limitations listed. Exit: all
  Phase 4 criteria verified and documented; no claims beyond tested Lua 5.1
  subset.

## 17. Technical risks and mitigations

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Semantic divergence in edge cases (multiple returns, varargs, evaluation order, numeric/generic `for`, repeat scope, loop capture) | wrong program output | conservative subset; exclude uncertain forms (method declarations, multi-target table assignments) until differential tests pin them; differential tests on every construct |
| Multiple-value/open-range divergence (255 cap, lost trailing nil, inclusive/exclusive `top` off-by-one, spill/window boundary, large table expansion, wrong/mismatched `open_base` starting address, `SETLIST` stale-range reuse, overlapping `SETLIST` operands, source overwritten by intervening instruction) | wrong argument/result counts, wrong table arrays, reads from stale/wrong-base registers or spill, or hidden fallback | separate static window from dynamic `spill`; explicit `open_base` (first producer output address), exclusive `top` and one-instruction `open_valid` lifetime (§5.3.1); every producer sets `open_base=A, top=A+count, open_valid=true`; every consumer immediately follows its producer and requires exact `open_base` equality (`CALL`/`TAILCALL B=0`: `A+1`, `RETURN B=0`: `A`, `SETLIST`: `B`), else deterministic `open range base mismatch` before any read/mutation; any non-open-consumer instruction expires the active range before executing; explicit counts (`select('#')`), no `#` on sequences; `SETLIST` canonical `A<B`, `C<B`, `A!=C` (loader-rejected overlap), producer output base `S`, captures table/key below source base, clears consumed slots, sets `top=B`, `open_valid=false` (§5.3.2, §6.2); §15.16 differential matrix with >255 args/results/varargs/table fields, zero/one-nil cases, exact-base accept/reject/spill/no-partial-mutation fixtures, no-reuse consumption and lifetime/write-safety positive/negative tests; runtime active-range/base-mismatch/underflow/placement guards |
| Fixed prefix before an open expansion (`sink("p", g())`, method receiver + final open argument, `return "p", g()`) overwrites prefix, loses receiver, truncates or drops suffix values, or evaluates arguments out of order | wrong argument/return lists, missing `self`, wrong side effects, silent semantic divergence | v1 conservatively excludes every fixed-prefix open expansion whole-subtree with `fixed_prefix_before_open_expansion`; no prefix staging buffer, frame field, opcode or operand is added (§5.3.3); open argument/return ranges are prefix-free and exact-base, and `SETLIST` handles fixed table fields with table/key below source base; fixed-destination adjustments and parenthesized final expressions remain fixed-count; §15.18 proves affected functions stay native and match Lua 5.1.5 across zero/one-nil/embedded/trailing-nil/>255 values, side-effect order, receiver identity and native or VM callees, with boundary controls for supported prefix-free forms |
| v1 container/debug-schema ambiguity (debug flag mismatch, kind-4 section, `line_count` location, required sections marked optional) | malformed artifacts accepted or valid sections skipped | v1 excludes DEBUG entirely: header `flags == 0`, kind 4 rejected, no prototype `line_count`, required kinds 1–3 non-optional, unknown kinds only optional and skipped; loader/fuzz and container negative tests (§15.2, §15.10, §15.15) |
| Upvalue boxing transform bugs in native outer functions | broken closure semantics | semantic-driven rewrite only; reanalyze after pass; dedicated closure tests; box only symbols captured by virtualized functions |
| Runtime performance / size overhead unacceptable | poor usability | measure from 4.3 onward; dispatch tuning and fused ops only if benchmarks justify; selection thresholds avoid trivial functions; honest reporting |
| Host stack overflow on deep VM recursion, reentrant callbacks or native tail-call chains | crash instead of clean error | explicit VM frame stack means VM-to-VM calls do not grow host stack; logical depth guard at provisional 10,000 design maximum pending 4.5 memory/boundary tests; reentrant native boundaries rely on Lua 5.1's clean host stack guard and are tested; native tail-chain limitation documented |
| Coroutine/yield incompatibility (an internal `pcall` or C boundary blocks a yield that native Lua allows) | behavioral mismatch or broken coroutine programs | choose yield-compatible Approach A: no `pcall`/C wrapper on VM execution path, local execution context survives suspend/resume; test direct/alias/nested/callback/wrap yields and confirm C-boundary failures match native Lua 5.1.5 |
| Per-function environment drift (cached `_G`, wrong inheritance, ignored `setfenv`) | wrong globals or env-metatable behavior | host closure environment is authoritative; root creation passes captured `__rt_getfenv(1)`; child creation inherits at creation; `GETGLOBAL`/`SETGLOBAL` dynamically read `getfenv(frame.fn)`; full environment differential matrix (§15.11) |
| Runtime primitive dependency unavailable or replaced in a custom/sandboxed main-chunk environment (mandatory §5.9 set, plus conditional `setmetatable` required by the default template's weak registry) | runtime crash, wrong behavior, or false environment-compatibility claim | §5.9 explicit mandatory/conditional classification, exact captured set and eager bootstrap validation; fail closed before user code for missing/wrong-typed mandatory primitives or missing/wrong-typed template-required conditional primitives; documented limitation for incompatible callable replacements; tests §15.17; disable virtualization or supply compatible primitives in sandboxes; no hidden `_G`/debug fallback |
| Debug/reflection incompatibility (wrong locals/upvalues/lines/hooks, or corrupted closure) | misleading results or runtime corruption | no fake debug data; whole-subtree fallback for direct `debug`/`getfenv`/`setfenv` references; best-effort identity guards; explicit unsupported list; disable virtualization when reflection is required (§5.8) |
| Treating the v1 no-`DEBUG` container rule as a ban on development debugging data | lost compiler diagnostics/disassembly/test tooling | §7.1 explicitly allows compiler-side source spans/names/line maps, disassembler/test diagnostics and optional development-only sidecars outside the blob; v1 remains without a DEBUG section; no runtime debug API promised |
| Malformed bytecode crashes or hangs runtime | security/robustness | compile-time validator + runtime loader bounds/opcode checks; Rust decoder fuzz tests; Lua loader malformed-blob tests; checksum in 4.9 |
| Luau incompatibility | false compatibility claims | Lua 5.1 only in Phase 4 initial; Luau falls back with explicit reason; separate runtime/dialect value and real Luau runtime required before any claim |
| Determinism drift (hash iteration, RNG use) | non-reproducible builds | ordered vectors for serialization; per-pass derived RNG; byte-identical artifact tests |
| Compile-time complexity/limits | compiler DoS or overflow | instruction/constant/prototype/register limits checked during lowering; fallback or structured error; nesting guard reused |
| Error message/traceback differences | user confusion | document limitation; tests assert error occurrence/pcall status and stable messages, not VM-internal line numbers |

## 18. Open points for approval before milestone 4.2

All revision-1/2/3 decisions remain in force — including yield-compatible
Approach A without an execution-path `pcall` wrapper, host closure
environments as authoritative with dynamic `getfenv(frame.fn)` globals,
explicit source-level debug/reflection limitations and fallback, fixed
32-bit instruction words and existing opcode assignments, the provisional
`max_call_depth` default/maximum `10000` (still to be validated by 4.5
measurements), and the revision-3 first-subset exclusions (with `coroutine`
not excluded) — except for the concrete revision-4 corrections and the
revision-4.1, revision-4.2, revision-4.3 and revision-4.4 consistency
refinements listed below. Revisions 4, 4.1, 4.2, 4.3 and 4.4 together ask
approval specifically for:

1. **Unbounded multiple-value architecture, `open_base`/`top`/`open_valid`
   invariant (§5.3–§5.4, §6.2, §9.3, §7.5).** Static register window
   `0..max_registers-1` remains 8-bit-addressed; open argument/result/
   vararg/return/table-field sequences use the per-frame dynamically sized
   `spill` area with exact range `[open_base, top)` and explicit counts.
   Every range producer writes its output at operand `A` and sets
   `open_base=A`, `top=A+value_count`, `open_valid=true` (empty sequences
   retain a meaningful `open_base=A, top=A`). Zero values and one `nil` are
   distinct; no 255-value semantic cap or fallback exists for large lists.
   Host calls/returns assemble explicit-count buffers/unpack ranges; final
   expanded table array fields use `SETLIST`. An open range is active only
   when `open_valid=true`; every open consumer requires it, exact equality
   between its expected base (`CALL`/`TAILCALL B=0`: `A+1`, `RETURN B=0`: `A`,
   `SETLIST`: `B`) and `open_base`, and `top >= open_base`. A base mismatch
   raises deterministic `artex vm: invalid bytecode: open range base
   mismatch` before reading arguments/values, invoking a callee, returning,
   writing a table or mutating registers/spill; a merely sufficient `top` is
   never enough. Producers arm `open_valid=true` only for the immediately
   following instruction, and any intervening non-consumer instruction expires
   it before executing (`open_valid=false`, `open_base`/`top` dead). Thus an
   intended producer→open-consumer pair must be consecutive in executed code
   with matching base and no register/spill write, unrelated instruction,
   branch, jump, skip or loop transition between; fixed-result producers used
   only through static registers need no consumer and expire harmlessly. Open
   argument/return ranges are **prefix-free** in v1: `CALL`/`TAILCALL B=0`
   passes only `[A+1, top)` with callee `R[A]` and no fixed argument, and
   `RETURN B=0` returns only `[A, top)` with no fixed return value; a fixed
   prefix before an open final expansion falls back whole-subtree as specified
   in §5.3.3 and item 10 below. `SETLIST` consumes its range only when
   `open_base=B` by clearing the source
   slots to `nil` and setting `top=B`, `open_valid=false` (§5.3.1–§5.3.2), so
   consumed values cannot be reused by `CALL`/`TAILCALL B=0`, `RETURN B=0` or a
   later `SETLIST` without a fresh base-matched producer immediately before
   that consumer.
2. **One necessary v1 ISA addition:** `SETLIST = 0x26`, layout ABC
   (`A` table reg, `B` source base reg, `C` key reg), with invalid opcodes
   now `0x27..0xFF`. All revision-3 opcode assignments `0x00..0x25` are
   unchanged; `SETLIST` is required because an unbounded final expanded
   table-array field cannot be written through 8-bit register operands or a
   fixed `SETTABLE` sequence. This is the only instruction-format change in
   revision 4. Its v1 canonical operand placement is **`A < B`, `C < B`,
   `A != C`** (table and key registers strictly below source base `B`, and
   distinct); the static validator and runtime loader reject overlapping
   operands rather than accepting an instruction that could overwrite its
   own table/key for larger expansions. `SETLIST` captures the table/key,
   checks the key, writes in ascending order, clears consumed slots, and
   closes the range as above; it is emitted immediately after its producer,
   whose output base must be exactly `B` (`open_base=B`; mismatch raises
   `open range base mismatch` before any table write/clear), and all of this
   is validated in §5.3.2, §6.1–§6.2, §7.5, §9.3.
3. **Format v1 excludes DEBUG entirely; development metadata remains
   allowed (§7.1–§7.2, §7.5, §15.2, §15.10).** Header `flags` must be `0`
   (debug bit and all other bits zero), kind `4` `DEBUG` sections are
   rejected even if marked optional, prototype records have no `line_count`
   field, and known required sections (`CONSTANTS`, `PROTOTYPES`, `ENTRY`)
   must not be marked optional. A future format version may define DEBUG; v1
   neither emits nor accepts it. This does not prohibit compiler-side
   development metadata (source spans, names, line/instruction maps,
   disassembler output, test diagnostics) or optional development-only
   sidecar files outside the blob; none of it is serialized into v1, read by
   the runtime, or exposed through `debug.*` (§5.8, §7.1).
4. **Runtime primitive dependencies, classification and initialization
   precondition (§5.9, §10.2, §15.17).** Mandatory primitives:
   `getfenv`, `setfenv`, `select`, `unpack`, `error`, `type`,
   `string.byte`/`char`/`sub`, `math.floor`. Conditionally required:
   `setmetatable`, needed only by the default template's metatable-based
   weak closure registry (`__mode="kv"`), but validated eagerly with the
   mandatory set because the default template uses it. The main-chunk
   initialization environment must supply every mandatory primitive, plus
   each conditional primitive the emitted template requires, with Lua 5.1
   semantics; the bootstrap validates all of them before user code executes
   or any VM closure/registry exists. Missing/wrong-typed dependencies fail
   closed, and incompatible callable replacements are an explicit
   limitation, not a compatibility claim. Runtime internals use captured
   locals only; sandboxes without the required primitives must build without
   virtualization or supply compatible ones.
5. **Mandatory unbounded-value/custom-environment differential tests
   (§15.16–§15.18):** >255 arguments from native, >255 returns, >255 results
   forwarded as final call argument, >255 final vararg expansion, >255 final
   table-array expansion, embedded/trailing `nil`s, zero vs one-`nil`
   results, active-empty vs no-active-range cases, open-range/open_base/top
   and spill-boundary checks, **`SETLIST` canonical-placement rejection and
   consumption/no-reuse tests** (overlapping operands rejected at load time;
   consumed values cleared and unreusable by all open consumers until an
   immediately preceding fresh producer; base mismatch rejected before
   writes/clears), **open-range exact-base matrix** (producer R2→RETURN R1
   reject / RETURN R2 accept; producer R3→SETLIST B=2 reject even with valid
   operands / SETLIST B=3 accept; producer R1→CALL A=0 B=0 accept / producer
   R2→CALL A=0 B=0 reject; empty matching-base accept / empty mismatched-base
   reject; all repeated with >255 spill values and stale-slot/partial-table
   spies), **open-range lifetime/write-safety tests** (adjacent
   producer→consumer positive cases; intervening static write, spill write,
   unrelated instruction, branch/jump/skip/loop negative cases; `CALL B=0`
   consume-and-produce chains; fixed-result calls as final arguments),
   **fixed-prefix fallback matrix** (§15.18: every excluded call/tail-call/
   method-call/return pattern stays native whole-subtree with
   `fixed_prefix_before_open_expansion`; zero/one-`nil`/embedded/trailing-
   `nil`/>255 suffix equivalence on Lua 5.1.5; left-to-right side effects,
   receiver identity, native and separately virtualized callees; no implicit
   runtime prefix; and supported prefix-free, parenthesized, `SETLIST` and
   fixed-destination boundary controls), debug
   flag/section and optional-required-section rejections, and
   custom-environment missing/wrong-typed/replaced dependency tests covering
   mandatory and template-required conditional classification.
6. **Instruction-format freeze:** confirm the exact §6.1 layouts, §6.2
   constraints including canonical `SETLIST` placement (`A < B`, `C < B`,
   `A != C`), one-instruction `open_valid` lifetime, exact `open_base`
   consumer matching and consumption, and the no-reserved-opcode evolution
   rule before 4.2 writes the encoder/decoder. Revisions 4.3 and 4.4 add no
   encoding, opcode, operand or frame-field change; 4.4 only narrows the
   accepted source subset and adds a fallback reason. The provisional 10,000
   depth limit remains unapproved as a final number until 4.5 measurements
   (§15.13).
7. **Development metadata preservation:** confirm that v1's no-`DEBUG`
   serialized container is compatible with the README §5.2 requirement for
   debugging metadata during development via compiler-side structures,
   disassembler/test diagnostics and optional development-only sidecars, with
   no DEBUG section reintroduced into v1 (§7.1).
8. **Open-range lifetime, prefix-free open lists and `SETLIST` placement as
   compiler invariants:** confirm that lowering emits every open consumer
   immediately after its range producer (no intervening instruction or
   transfer), places each producer's output base at the consumer's required
   base (`CALL`/`TAILCALL B=0`: `A+1`; `RETURN B=0`: `A`; `SETLIST`: `B=S`),
   prepares only the callee for a prefix-free `CALL`/`TAILCALL B=0`, the
   table/key registers for `SETLIST`, and any fixed arguments/returns only in
   fully fixed `B>=1` lists, and allocates `SETLIST` operands so table and key
   lie below the source base (`T < S`, `K < S`, `T != K`) for arbitrary
   dynamic expansion. `CALL`/`TAILCALL B=0` carries no fixed arguments before
   `[A+1, top)`, and `RETURN B=0` carries no fixed return values before
   `[A, top)`. The runtime enforces one-instruction lifetime by expiring any
   unconsumed active range before a non-consumer instruction and enforces
   exact `open_base` equality before any read/mutation; the loader rejects
   overlapping `SETLIST` operands. Test coverage is the §15.16 exact-base,
   lifetime/write-safety and consumption matrices and the §15.18 prefix
   boundary controls on both engines.
9. **Explicit open-range base (`open_base`) invariant:** confirm that the
   frame stores `open_base` alongside exclusive `top` and `open_valid`; every
   producer (every `CALL C` and `VARARG B` form, including empty sequences)
   sets `open_base=A`, `top=A+value_count`, `open_valid=true`; and every open
   consumer verifies, in order, `open_valid=true`, expected base exactly
   equals `open_base`, and `top >= open_base`, raising deterministic
   malformed-bytecode errors (`no active open range`, `open range base
   mismatch`, `open range underflow`) before reading stale slots or mutating
   registers, spill, tables or return/argument state. Successful consumers
   invalidate/close the range; expiry clears `open_valid` and kills
   `open_base`. `SETLIST` retains canonical `A < B`, `C < B`, `A != C`, and
   `CALL B=0` consumes then re-arms `open_base=A` for its immediate successor.
10. **Fixed prefix before open expansion — conservative fallback (revision
    4.4):** confirm the v1 policy of **Approach B** (§5.3.3): no prefix-staging
    buffer, frame field, opcode or operand is added. Every source call/
    tail-call argument list with a fixed prefix before an unparenthesized final
    call/`...`, every method call whose final explicit argument is such a call/
    `...` (the implicit receiver is a fixed prefix), and every return list
    with a fixed prefix before such a final expansion falls back
    whole-subtree to native with the exact reason
    `fixed_prefix_before_open_expansion`. Prefix-free open calls/returns,
    parenthesized final expressions, `SETLIST` table constructors with fixed
    array fields, fixed-destination adjustments and fixed-argument calls stay
    supported. Confirm affected functions remain native and semantically
    identical to Lua 5.1.5 (including zero/one-`nil`/embedded/trailing-`nil`/
    >255 suffixes, left-to-right side effects, receiver identity and native or
    separately virtualized callees), while the open-range guards and all
    revision-4.3 state (`open_base`, `top`, `open_valid`) are unchanged
    (§15.18).

## 19. Revision 2 amendments (4.1 clarifications, historical)

This section records the accepted revision-2 clarifications. It is
historical: where it describes the per-invocation `pcall` wrapper,
coroutine exclusion, or `make(proto, captures)` without an environment
argument, those points are **superseded by revision 3** (§5.4–§5.8, §6,
§20). Revision 4 (§21) further refines the multiple-value/open-range model,
container v1 (no DEBUG section), runtime initialization prerequisites and
adds `SETLIST = 0x26` (invalid opcodes are now `0x27..0xFF`); revision 4.1
(§22) refines `SETLIST` consumption, mandatory-vs-conditional primitive
classification and development-metadata freedom, revision 4.2 (§23) adds
canonical `SETLIST` operand placement and the one-instruction open-range
lifetime, revision 4.3 (§24) adds explicit `open_base` with exact
producer/consumer base equality, and revision 4.4 (§25) makes open
argument/return ranges prefix-free and excludes fixed-prefix open expansions
by whole-subtree fallback, without changing those architectural decisions. The revision-3 architectural decisions remain in
force unless explicitly noted. The documentation-naming, boxing,
numeric-`for`, semantic, loader and independent-runtime-testing decisions
remain in force.

Revision 2 incorporated the technical clarifications requested before
approving 4.2:

1. **Documentation naming:** the design document is now
   `docs/vm-design.md`, matching the original README tree
   (`README.md` line 643). `docs/vm-architecture.md` was removed so only one
   VM design document is maintained.
2. **Native↔VM closure boxing (§8.3):** concrete Lua 5.1 example plus exact
   rules for symbols to box, declarations, parameters, recursive local
   functions, native reads/writes, creation-site captures, cells inside VM
   code and local-budget fallback.
3. **Numeric `for` ISA addition (§6.2):** added `FORPREP`/`FORLOOP`
   (`0x24`/`0x25`) so Lua 5.1 numeric-`for` conversion and step-sign edge
   behavior are not approximated with generic comparisons. Invalid opcode
   range is now `0x26..0xFF`.
4. **Semantic correctness rules (§9.3):** normative rules for multiple
   returns, `nil` preservation with explicit pack/unpack counts, `and`/`or`
   value/short-circuit lowering, table constructors and source-order
   evaluation, host metamethod delegation (including `>`/`>=` operand
   evaluation order), numeric/generic `for` termination rules, varargs and
   tail calls.
5. **Limits and fallback guarantee (§9.7):** exact hard format limits,
   configured limits, the transactional lowering/merge/final-validation flow
   and the precise fallback reasons. Exceeding any limit falls back the
   candidate root subtree to native; invalid bytecode is never emitted; if no
   root survives, no runtime is injected.
6. **Root capture passing (§7.1/§8.3/§10.2):** root captures are passed as a
   single table constructor argument `__vm_make(proto_index, {cells})`, not
   variadic call arguments; upvalues per prototype are capped at 200.
7. **Loader validation before execution (§7.5):** complete pre-execution
   validation phases for container lengths/sections, counts/tags/strings,
   prototype parameters/upvalues/code bounds, entry/capture consistency,
   unused operand bytes, opcode set, register/constant/prototype/upvalue/jump
   bounds, control-flow termination and defensive runtime checks.
8. **Runtime interoperability (§5.4/§5.5):** native calls, standard library,
   tables/metatables, `pcall`/`xpcall` error object preservation and the
   per-invocation call-depth wrapper behavior.
9. **Independent runtime testing (§15):** hand-assembled bytecode fixtures
   executed by the actual injected Lua runtime under a Lua 5.1.5 subprocess,
   compared with the Rust reference interpreter and equivalent native Lua,
   plus a malformed-blob fixture matrix and `_VERSION` probe for interpreter
   detection.

## 20. Revision 3 summary (design review, historical)

*Historical record of revision 3. Its decisions remain in force except where
revision 4 (§21) explicitly corrects multiple-value/open-range semantics,
container DEBUG rules, runtime primitive prerequisites, and adds `SETLIST`.
References below to ops `0x26..0xFF` being invalid and to optional DEBUG
metadata are superseded by §21: `0x26` is `SETLIST`, invalid ops are
`0x27..0xFF`, and format v1 has no DEBUG section. Revision 4.1 (§22)
further refines `SETLIST` consumption, primitive classification and
development-metadata handling; revision 4.2 (§23) adds `SETLIST` canonical
operand placement (`A<B`, `C<B`, `A!=C`) and the one-instruction
open-range lifetime; revision 4.3 (§24) adds the explicit frame field
`open_base` and requires exact producer/consumer base equality before an open
consumer may read any values; revision 4.4 (§25) restricts open argument/
return ranges to prefix-free lists and makes fixed-prefix open expansions
fall back whole-subtree to native Lua.*

Revision 3 was design-only. No Rust code, Cargo file, CLI, configuration,
preset, test or runtime template was modified, and Phase 4.2 had not
started. The revision made the following architectural decisions:

1. **Per-function environments (§5.7).** A VM function is a host Lua closure
   whose host function environment is authoritative. Root creation from
   native code is `__vm_make(proto, {cells}, __rt_getfenv(1))`; nested
   `CLOSURE` sets the child environment from `getfenv(parent.fn)` at creation.
   `GETGLOBAL`/`SETGLOBAL` read `getfenv(frame.fn)` on every execution (no
   caching), and use the environment table directly so `__index`/
   `__newindex` are preserved. External `getfenv`/`setfenv`/`debug.getfenv`/
   `debug.setfenv` work on VM closures. Change after creation affects later
   global accesses and future children, not already-created children; thread
   `setfenv(0, env)` does not replace a closure's function environment.
   Direct in-VM `getfenv`/`setfenv` references cause whole-subtree fallback;
   indirect standard-function stack-level calls are stopped by a clean
   runtime guard. Required tests are listed in §15.11.
2. **Yield-compatible coroutines (§5.6).** The revision-2 per-invocation
   `pcall` wrapper is removed. One host Lua interpreter frame runs a local
   execution context with an explicit frame stack; VM-to-VM calls push/replace
   frames in that context. Errors need no cleanup because contexts/frames are
   local and GC-managed after unwinding. Yields suspend the host frame with
   all context/registers/pc alive; resume restores them. Direct yields, local
   aliases, nested calls, Lua callbacks and `coroutine.wrap` work; yield
   through a C boundary fails exactly as native Lua 5.1. The `coroutine`
   exclusion from revision 2 is removed. Required tests are in §15.12.
3. **Call depth and host-stack safety (§5.5, §15.13).** `max_call_depth`
   counts explicit logical frames in one invocation context (root = 1); tail
   calls do not increment. Design range is `1..=10000`, default and hard
   maximum `10000`, pending the mandatory Lua 5.1.5 boundary, tail-recursion,
   reentrancy, error-recovery, coroutine-independence and memory tests in 4.5.
   Native/reentrant callback chains use the host stack and rely on Lua 5.1's
   clean `stack overflow`/C-stack guard, which tests must confirm on this
   machine (probe near 19,994 Lua frames). No shared/per-coroutine counter is
   used, so error recovery cannot leave stale depth state.
4. **Debug/reflection contract (§5.8).** Exact environment behavior is
   preserved for function targets. Source-level `getinfo`, `getlocal`,
   `setlocal`, `getupvalue`, `setupvalue`, `traceback` and `sethook` fidelity
   is explicitly unsupported for VM frames/closures; no fake debug data is
   produced. Direct `debug`/`getfenv`/`setfenv` references fall back the
   whole subtree, standard debug identities are best-effort guarded when
   reached indirectly, and external/indirect hosts are documented as outside
   static detection. `enabled=false`/`--no-virtualization` is the all-native
   reflection-safe mode. Tests are in §15.14.
5. **Unambiguous instruction format (§6.1–§6.2).** Fixed 32-bit word:
   `opcode[7:0] | A[15:8] | B[23:16] | C[31:24]`, serialized little-endian;
   `Bx = B | (C<<8)`; `sBx` is the 16-bit two's-complement value of `Bx`;
   layouts are ABC, ABx, AsBx, AB and A. Every opcode row states layout and
   valid operand/range constraints; unused fields must be zero; four worked
   binary examples are included. `0x26..0xFF` are invalid, not reserved.
   Opcode/layout/operand-rule changes require a new major format version;
   minor versions are only skippable optional additions. Tests are in §15.15.
6. **Compatibility matrix (§11.1).** A feature-by-feature matrix marks each
   v1 capability as supported with a concrete strategy and test, partially
   supported with fallback/guard, or explicit limitation; no feature is
   listed as supported without an implementation strategy and named tests.
7. **Loader validation (§7.5).** Phase C was tightened to the exact
   opcode/layout rules: canonical unused fields, `LOADBOOL` boolean values,
   `B`/`C` open-vs-fixed ranges, `RETURN B=1` canonical `A=0`, `CLOSURE`
   descriptor bounds, `LOADBOOL` skip landing `pc+2 < code_len`, and
   last-instruction termination.

Unresolved design-stage concerns to close with evidence, not assumptions:

- The 10,000 logical-depth design maximum/default needs the 4.5 memory,
  boundary and reentrancy measurements described in §15.13; if those tests
  fail, the limit is revised before the value is frozen.
- Lua 5.1's host-stack boundary for reentrant native↔VM chains is
  interpreter-dependent; tests must validate the clean-error assumption on
  the supported Lua 5.1.5 runtime rather than hard-code the probe's ~19,994
  number.
- Full source-level debug/reflection compatibility is impossible for a
  Lua-hosted VM without fake data; the contract is honest limitation plus
  fallback/disable, not exact emulation. External/indirect inspection cannot
  be detected statically.
- Indirect standard `getfenv`/`setfenv`/`debug` calls can be guarded by
  function identity, but wrappers or native helpers that inspect VM frames
  remain outside that guard and are documented limitations.

Explicit limitations and fallback reasons introduced or clarified here:

- Fallback: direct `debug`, `getfenv` or `setfenv` reference →
  `excluded_global: debug` / `excluded_global: getfenv` /
  `excluded_global: setfenv` for the whole candidate subtree.
- Unsupported/guarded at runtime inside VM code: numeric/no-argument
  `getfenv`/`setfenv` via aliases (clean error); standard debug reflection
  methods via aliases (clean error); user wrappers cannot be identified.
- Unsupported by virtualization (documented limitation, not a silent
  fallback): source-faithful `debug.getinfo`/`getlocal`/`setlocal`/
  `getupvalue`/`setupvalue`/`traceback`/`sethook` during VM execution,
  original line numbers in tracebacks, source-level hooks, and inspection of
  VM internals from external/native code. Disable virtualization when these
  are required.
- Unsupported yield through a C boundary (same as native Lua 5.1), native
  tail-call chains that can consume host stack, and reentrant callback chains
  beyond the host stack guard. These are tested as limitations and carry the
  same observable error class as native Lua where applicable.

The revision changes the roadmap as follows: 4.2 must implement and test the
exact encoding/constraint tables; 4.3/4.4 must implement dynamic per-frame
environments for globals; 4.5 adds explicit frames, yield-compatible
coroutines and call-depth/host-stack justification; 4.6 adds per-function
environment inheritance/external `setfenv` tests; 4.7 adds reflection
fallback/guards and environment-aware injection; 4.8 wires the
`max_call_depth` `1..=10000` default `10000` and the explicit disable path;
4.10 expands the environment, coroutine and debug differential corpus.

Status (historical): awaiting explicit approval of the revision-3 design
before starting milestone 4.2; that status was superseded by revision 4
(§21). No implementation changes had been made.

## 21. Revision 4 summary (design review, historical)

*Historical record of revision 4. Its decisions remain in force except where
revision 4.1 (§22) refines them: the statement below that `SETLIST` leaves
`top` unchanged is superseded by the §5.3.2 consumption invariant
(`open_valid=false`, `top=B`, consumed slots cleared to `nil`); the flat
primitive set is classified into mandatory primitives and the conditional
`setmetatable`; and §7.1 explicitly preserves compiler-side development
metadata outside the v1 blob. Revision 4.2 (§23) further supersedes the
unrevisioned `SETLIST` operand layout and any assumption that non-range
instructions preserve an active `open_valid` range: canonical `A<B`, `C<B`,
`A!=C` is required, and the open range has a one-instruction lifetime that
expires before any non-consumer instruction. Revision 4.3 (§24) further
supersedes any implication that `open_valid` and a sufficient `top` alone
authorize an open read: the frame now stores `open_base`, every producer sets
`open_base=A`, and an adjacent consumer must match that base exactly (`A+1`
for `CALL`/`TAILCALL B=0`, `A` for `RETURN B=0`, `B` for `SETLIST`) or raise
`open range base mismatch` before any read/mutation. Revision 4.4 (§25)
further supersedes any implication that fixed arguments, a method receiver or
fixed return values can precede an open range: v1 open call/return lists are
prefix-free, and fixed-prefix open expansions fall back whole-subtree with
`fixed_prefix_before_open_expansion`. All other revision-4
decisions (dynamic `spill`, exclusive `top`, `SETLIST=0x26`, no DEBUG section
in v1, yield-compatible execution, per-function environments, runtime
preconditions and provisional 10,000 depth limit) remain in force.*

Revision 4 is still design-only. Only `docs/vm-design.md` was modified. No
Rust code, Cargo file, CLI, configuration, preset, test or runtime template
was changed, the encoder/decoder was not implemented, and milestone 4.2 has
not started. Revision 4 keeps the revision-3 decisions (yield-compatible
Approach A with no execution-path `pcall` wrapper, host closure environments
as authoritative, dynamic `getfenv(frame.fn)` globals, explicit
debug/reflection limitations, fixed 32-bit instruction words and existing
opcode assignments, provisional 10,000 logical-frame maximum/default) and
makes these corrections:

1. **Unbounded multiple values with per-frame spill (§5.3–§5.4, §6.2,
   §9.3, §13).** Static registers remain `R[0..max_registers-1]` with 8-bit
   operands. Open argument/result/vararg/return/table-field sequences use a
   dynamically sized per-frame `spill` array for conceptual addresses
   `>= max_registers`, with the exclusive invariant `top` = first address
   after the current open range and explicit counts. `CALL`/`TAILCALL`
   `B=0` consumes `[A+1, top)`; `CALL C=0` writes all results at `A..` and
   sets `top=A+n`; `VARARG B=0` copies all `nvarargs` at `A..` and sets
   `top=A+nvarargs`; `RETURN B=0` returns `[A, top)`; host calls/returns
   flatten or assemble explicit-count 1-based buffers and use `unpack` with
   explicit bounds; no arbitrary 255-value cap or hidden fallback exists.
2. **`SETLIST = 0x26` added to v1 (§6.1–§6.2, §9.3).** This is the single
   instruction-format change required by unbounded final expanded
   table-constructor array fields. Existing opcodes `0x00..0x25` are
   unchanged; invalid opcodes become `0x27..0xFF`. Layout ABC: table reg A,
   source base reg B, key reg C; assigns `[B, top)` sequentially from key
   `R[C]`, leaving `top` unchanged. All other format choices are unchanged.
3. **DEBUG excluded from format version 1 (§7.1–§7.2, §7.5).** Header
   `flags` must be 0 in v1 (debug bit and bits 1..7 all zero); any kind-4
   `DEBUG` section is rejected even if optional; required kinds 1–3
   (`CONSTANTS`, `PROTOTYPES`, `ENTRY`) must be non-optional; the `line_count`
   field is removed from the v1 prototype record; unknown kinds 5..255 are
   accepted only when marked optional and skipped by length. Both debug
   flag/section mismatches are rejected. A future format version may define
   DEBUG.
4. **Runtime primitive set and initialization precondition (§5.9, §10.2).**
   The injected prefix captures and validates exactly `getfenv`, `setfenv`,
   `select`, `unpack`, `error`, `type`, `setmetatable`, `string.byte`/
   `char`/`sub` and `math.floor` as locals/helper upvalues. Runtime-internal
   code uses only captured locals and language operators, never global
   lookups or `_G`/debug fallbacks. The main chunk's environment at
   initialization must provide those primitives with Lua 5.1 semantics;
   missing/wrong-typed dependencies fail closed before user statements or VM
   closures; callable replacements with different semantics are outside the
   supported contract. After successful init, later removal/replacement of
   those globals does not affect captured runtime primitives; user-level
   globals still follow each function's environment (§5.7). Sandboxed
   chunks without these primitives must supply compatible ones or disable
   virtualization.
5. **Mandatory tests (§15.2, §15.4, §15.10, §15.16–§15.17).** Added the
   unbounded multiple-value/open-range differential matrix (>255 arguments
   from native, >255 returns, >255 results forwarded as final call argument,
   >255 final vararg expansion, >255 final table-array expansion, embedded/
   trailing nils, zero-result vs one-nil, top/spill boundary and open-range
   guards, host-limit parity) and runtime primitive/custom-environment tests
   (missing, wrong-typed, compatible and incompatible replacements, later
   removal, sandbox disable path). Container negative tests cover debug
   flag/section and required-optional mismatches; format tests include
   `SETLIST` and invalid opcode range.
6. **Scope/roadmap changes (§16).** 4.2 implements `SETLIST` and the DEBUG-free
   v1 container/loader rules and tests; 4.3 adds primitive bootstrap/
   validation and spill/top frame helpers; 4.4 implements unbounded
   `VARARG`/`SETLIST`/open ranges; 4.5 implements unbounded calls/results/
   returns plus §15.16 and existing coroutine/depth tests; 4.6 covers
   environments with open values; 4.7 adds custom-environment prerequisite
   tests and environment-aware injection; 4.8 documents `enabled=false`/
   `--no-virtualization` for sandboxes/reflection-sensitive code; 4.9
   benchmarks large-list/spill costs; 4.10 expands the differential matrix.

Unresolved issues carried forward (not hidden by revision 4):

- The provisional `max_call_depth` range `1..=10000` default `10000` remains
  unvalidated until 4.5 memory/boundary/host-stack measurements (§15.13);
  revise before freezing if measurements contradict it.
- `spill`/host-call buffering costs for very large lists and host `unpack`/
  stack limits are interpreter-dependent; §15.16 must establish parity and
  memory behavior on Lua 5.1.5, and no limit beyond native host limits is
  claimed.
- `SETLIST` is a new v1 opcode relative to revision 3; approval of revision
  4 approves this additive change. No implementation has yet frozen format
  v1, so no version bump is needed before 4.2; any later opcode/layout change
  still requires `format_major = 2`.
- Runtime custom-environment compatibility is deliberately conditional on
  the §5.9 initialization prerequisite; incompatible callable replacements
  cannot be detected by type checks, and external wrappers/sandboxes remain
  an explicit limitation. Sandboxes must supply compatible primitives or
  build without virtualization.
- Source-level debug/reflection limitations of §5.8 remain; v1 carries no
  debug section, and enabling exact reflection still requires disabling
  virtualization.

Status (historical): awaiting explicit approval of the revision-4 design
before starting milestone 4.2; superseded by revision 4.1 (§22). No
implementation changes had been made.

## 22. Revision 4.1 final consistency check (design review, historical)

*Historical record of revision 4.1. Its decisions remain in force except
where revision 4.2 (§23) refines them: the statement below that non-range
instructions preserve `top` and `open_valid` is superseded by the
one-instruction lifetime invariant (§5.3.1), under which any non-open-consumer
instruction expires an active range before executing; `SETLIST` now requires
canonical operand placement (`A<B`, `C<B`, `A!=C`) and an immediately
preceding producer; and tests include operand-overlap rejection and the
open-range lifetime/write-safety matrix. All other revision-4.1 decisions
(dynamic `spill`, exclusive `top`, `open_valid`, `SETLIST=0x26`, no DEBUG
section in v1, yield-compatible execution, per-function environments,
mandatory/conditional primitive classification, development-only metadata and
provisional 10,000 depth limit) remain in force. Revision 4.3 (§24) further
requires an explicit `open_base` frame field and exact producer/consumer base
equality, superseding any reading of revision 4.1/4.2 where a consumer's own
base plus a sufficient `top` authorized reading `[consumer_base, top)` even
if the producer actually wrote at a different base; a base mismatch now
raises `open range base mismatch` before any read or mutation. Revision 4.4
(§25) further limits an open argument/return range to a prefix-free list and
makes fixed-prefix open expansions fall back whole-subtree to native Lua,
without changing revision-4.3 open-range state or guards.*

Revision 4.1 is still design-only. Only `docs/vm-design.md` was modified. No
Rust code, Cargo file, CLI, configuration, preset, test or runtime template
was changed, the encoder/decoder was not implemented, and milestone 4.2 has
not started. Revision 4.1 preserves every revision-4 decision — dynamic
per-frame `spill`, exclusive `top`, `SETLIST = 0x26` with invalid opcodes
`0x27..0xFF`, no serialized DEBUG section in format v1, yield-compatible
Approach A, per-function environments, runtime primitive preconditions and
the provisional 10,000 call-depth design limit — and makes three final
consistency clarifications:

1. **`SETLIST` consumes and closes its open range (§5.3, §5.3.2, §5.4,
   §6.1–§6.2, §7.5, §9.3, §15.16).** Each frame carries `open_valid` in
   addition to `top`. A range is active only when `open_valid=true`; every
   open consumer (`CALL`/`TAILCALL B=0`, `RETURN B=0`, `SETLIST`) requires
   it as well as its `top` bound. Producers (`CALL` any `C`, including
   zero-result forms; `VARARG` any `B`, including zero-vararg forms) set
   `open_valid=true`; non-range instructions preserve `top` and
   `open_valid`. `SETLIST` captures the table and starting key, validates
   `open_valid`, `top>=B` and the integral key `>=1`, writes `[B,top)` in
   ascending order, clears each consumed source slot (static or `spill`) to
   `nil`, then sets `top=B` and `open_valid=false`. Consumed values therefore
   cannot be reused: a following `CALL`/`TAILCALL B=0`, `RETURN B=0` or
   `SETLIST` without a fresh producer raises
   `artex vm: invalid bytecode: no active open range`; `VARARG` is a fresh
   producer and is allowed immediately; any fresh `CALL`/`VARARG` establishes
   only its new range, and cleared slots read `nil` even if a later consumer
   range spans them. An active empty range (`open_valid=true`, `top=base`,
   from a zero-result producer) is distinct from no active range
   (`open_valid=false`).
2. **Mandatory vs conditionally required runtime primitives (§5.9, §10.2,
   §11.1, §14, §15.17).** Mandatory for every template: `getfenv`,
   `setfenv`, `select`, `unpack`, `error`, `type`, `string.byte`/`char`/
   `sub`, `math.floor`. Conditionally required: `setmetatable`, needed only
   because the default template builds its weak closure registry
   (`__mode="kv"`) with a metatable; it is not required by the execution
   model itself. The default template validates `setmetatable` eagerly
   together with every mandatory primitive before any user statement or VM
   closure/registry is created. Any future template that avoids the
   metatable-based weak registry may omit `setmetatable` only after that
   variant is specified and tested for registry/no-leak behavior; no shipped
   template silently skips a primitive it uses. Missing/wrong-typed
   dependencies fail closed with the existing prerequisite error; incompatible
   callable replacements remain an explicit limitation.
3. **Development debugging metadata remains allowed (§5.8, §7.1, §14).**
   Removing the serialized DEBUG section from bytecode format v1 does not
   prohibit compiler-side metadata (source spans, original names, prototype
   ids, line/instruction maps, register/local annotations, lowering
   decisions), disassembler information, test/fuzz diagnostics or optional
   development-only sidecar files outside the artifact. That metadata is not
   serialized in v1, not required or read by the runtime, not exposed via
   `debug.*`, and may be stripped from release output. The README §5.2
   development debugging-metadata requirement is satisfied this way; no DEBUG
   section is reintroduced into v1.

New/updated tests:

- **§15.16 `SETLIST` consumption and no-reuse matrix:** small, zero,
  one-`nil` and >255-value/spill ranges; exact table contents; consumed
  static and spill slots read `nil`; immediate `CALL`/`TAILCALL B=0`,
  `RETURN B=0` and repeated `SETLIST` without a fresh producer raise
  `no active open range` (also with non-range instructions between and for
  zero-value consumed ranges); fresh `VARARG B=0`/`CALL C=0`/fixed-`C` CALL
  producers after `SETLIST` yield only the new count/values; table/key
  capture and validation before any write/clear; tests run on both the Rust
  reference interpreter and the injected Lua runtime.
- **§15.16 active-empty vs no-active and guards:** zero-result producers
  (`CALL C=0` with 0 results, `CALL C=1`, `VARARG B=1`, `VARARG B=0` with 0
  varargs) establish an active empty range accepted by the next consumer;
  `open_valid=false` states raise `no active open range`; separate underflow
  and `SETLIST base` guard tests still apply.
- **§15.17 dependency classification/custom environments:** default-template
  environment supplies all mandatory primitives plus `setmetatable`;
  missing/wrong-typed tests for every mandatory dependency and for the
  template-required conditional `setmetatable`; first-user-statement
  side-effect sentinel proves no user code runs on failure; eager startup
  validation of every mandatory dependency; any future template variant
  omitting the metatable weak registry must be separately tested; existing
  removed/replaced-after-init and sandbox-disable tests remain.

Unresolved issues are unchanged from §21: the provisional 10,000 depth limit
awaits 4.5 measurements; `spill`/host-buffer costs and host limits await
§15.16 on Lua 5.1.5; incompatible callable primitive replacements remain
outside the contract; source-level debug/reflection limitations of §5.8
remain (compiler-side development metadata is unaffected). No new unresolved
issue is introduced by revision 4.1.

Status (historical): awaiting explicit approval of the revision-4.1 design
before starting milestone 4.2; superseded by revision 4.2 (§23). No
implementation changes had been made.

## 23. Revision 4.2 final consistency check (design review, historical)

*Historical record of revision 4.2. Its decisions remain in force except where
revision 4.3 (§24) refines them: the open-range state now includes explicit
`open_base`; every producer sets `open_base=A`, `top=A+value_count`,
`open_valid=true`; and every open consumer must immediately follow its
producer and match `open_base` exactly (`CALL`/`TAILCALL B=0`: `A+1`,
`RETURN B=0`: `A`, `SETLIST`: `B`) before reading. An active range is
`[open_base, top)`, never an arbitrary `[consumer_base, top)` selected only
because `open_valid` is true and `top` is sufficient; a base mismatch raises
`open range base mismatch` before any read or mutation. `SETLIST` retains
canonical `A<B`, `C<B`, `A!=C` and additionally requires `open_base=B`. All
other revision-4.2 decisions (dynamic `spill`, exclusive `top`, `open_valid`,
one-instruction lifetime, `SETLIST=0x26`, DEBUG-free v1, yield-compatible
execution, per-function environments, primitive classification,
development-only metadata and the provisional 10,000 call-depth limit)
remain in force. Revision 4.4 (§25) adds that open argument/return ranges
are prefix-free and that fixed values before an open expansion in call/
tail-call arguments, method calls or return lists fall back whole-subtree
with `fixed_prefix_before_open_expansion`; all revision-4.2 open-range state
and `SETLIST` rules remain in force.*

Revision 4.2 is still design-only. Only `docs/vm-design.md` was modified. No
Rust code, Cargo file, CLI, configuration, preset, test or runtime template
was changed, the encoder/decoder was not implemented, and milestone 4.2 has
not started. Revision 4.2 preserves every revision-4.1 decision — dynamic
per-frame `spill`, exclusive `top`, `open_valid`, `SETLIST = 0x26` with
invalid opcodes `0x27..0xFF`, DEBUG-free v1 container, yield-compatible
Approach A, per-function environments, mandatory-vs-conditional runtime
primitive classification, development-only debugging metadata and the
provisional 10,000 call-depth design limit — and resolves the two remaining
consistency issues:

1. **`SETLIST` canonical operand placement (§5.3.2, §6.1–§6.2, §7.5, §9.3,
   §9.4, §15.15–§15.16).** For `SETLIST A B C` the v1 canonical constraint is

   ```text
   A < B,   C < B,   A != C
   ```

   where `A` holds the table, `B` is the expanded source base and `C` holds
   the initial integer key. Table and key are therefore strictly below the
   source range `[B, top)` and distinct; an arbitrarily long producer result
   list (including spill) cannot overwrite either before `SETLIST`, and
   `SETLIST`'s clearing of `[B, top)` cannot clear them. The static validator
   and runtime loader reject every overlapping placement (`A>=B`, `C>=B`,
   `A==C`, even when a particular small count might happen not to overwrite)
   with a non-canonical/invalid instruction error; the interpreter also
   defensively rechecks and would raise `invalid bytecode: SETLIST operands`
   before touching table/key/range. The worked §6.1 example is now
   `SETLIST R1, R3, R2` (`word 0x02030126`, bytes `26 01 03 02`). Table
   constructors allocate `T`, `K`, then `S` with `T<S`, `K<S`, `T!=K`, load
   the key before the producer, and emit `SETLIST T S K` immediately after
   the producer.

2. **Open-range one-instruction lifetime and write safety (§5.3–§5.4, §6.2,
   §7.5, §9.3–§9.4, §15.16).** The former rule that every other instruction
   preserves `top` and `open_valid` is replaced. An active open range exists
   only from completion of a range producer (`CALL` any `C`/`B`, `VARARG` any
   `B`) until the next instruction is dispatched. If that next instruction
   is an open consumer (`CALL`/`TAILCALL B=0`, `RETURN B=0`, `SETLIST`), it
   may read the range, requires `open_valid=true` and its bound, and captures
   values before it mutates registers/spill/frame/table. Otherwise the range
   expires before that instruction executes: `open_valid` is cleared to
   `false` and `top` becomes dead. Hence an intended producer→consumer pair
   must be consecutive in dynamic execution order with no intervening
   instruction or control-flow transition (including register or spill write,
   unrelated instruction, `JMP`, `JMPIF`/`JMPIFNOT` taken or fallthrough,
   `LOADBOOL C=1` skip, or loop instruction). A producer followed by another
   producer loses the old range before the new producer runs. `CALL B=0` is
   both consumer and producer: it consumes the immediately preceding range,
   materializes arguments before writing results, then arms its result range
   for its own immediate successor. Fixed-result calls (`CALL C>=1`) and
   fixed-count varargs (`VARARG B>=1`) follow the same producer rule; used as
   the final expression of an argument list they must be immediately followed
   by the consuming `CALL`/`TAILCALL B=0`, while fixed results used only
   through static registers need no open consumer and expire harmlessly at
   the next instruction (no open consumer may later read them). A later open
   consumer without an adjacent producer raises
   `artex vm: invalid bytecode: no active open range`. Thus no intervening
   instruction can overwrite a static or spill source slot before an open
   consumer reads it; active-empty vs expired (`open_valid` true with
   `top=base` vs false) remains distinct. Lowering enforces the adjacency and
   preparation-before-producer invariants as compiler invariants (§9.3–§9.4).

New/updated tests:

- **§15.15 instruction-format conformance:** round-trip canonical `SETLIST
  R1, R3, R2`; reject `A>=B`, `C>=B` and `A==C` (including `A==C<B`) in
  both Rust decoder/validator and runtime loader, never repaired.
- **§15.16 open-range lifetime and write-safety matrix (required 4.4/4.5):**
  adjacent producer→consumer positive cases for every producer/consumer
  form, zero/nil/>255 spill, fixed-result call as final argument, `CALL B=0`
  consumer→producer chains; negative intervening static-register overwrite,
  spill overwrite, unrelated instruction, branch/jump/skip/loop (target
  consumer raises `no active open range`); fixed-result use through static
  registers expires harmlessly and cannot feed a later open consumer; tests
  on both the Rust reference interpreter and injected Lua runtime.
- **§15.16 updated `SETLIST` matrix:** producers must immediately precede
  `SETLIST`; unrelated instruction between producer and `SETLIST` rejects
  before writes; consumed slots remain cleared and unreusable; fresh producer
  must immediately precede any subsequent consumer; overlapping operand
  rejection; table/key below source base preserved for >255 results.

Unresolved issues remain as in §21–§22: provisional 10,000 depth limit
pending 4.5 measurements; `spill`/host-buffer costs and host Lua limits
pending §15.16 on Lua 5.1.5; incompatible callable primitive replacements
outside the contract; source-level debug/reflection limitations of §5.8
remain (development metadata unaffected). No new unresolved design issue is
introduced by revision 4.2.

Status (historical): awaiting explicit approval of the revision-4.2 design
before starting milestone 4.2; superseded by revision 4.3 (§24). No
implementation changes had been made.

## 24. Revision 4.3 open-range base invariant (design review, historical)

*Historical record of revision 4.3. Its `open_base` field, exact-base
equality, one-instruction lifetime, guard order, consumption rules and
`SETLIST` semantics remain in force. Revision 4.4 (§25) refines lowering:
open `CALL`/`TAILCALL`/`RETURN` argument or return ranges are prefix-free,
and any source call/tail-call/method-call/return list with fixed values
before an open final call or `...` falls back whole-subtree to native Lua
with `fixed_prefix_before_open_expansion`; the revision does not change
revision-4.3 frame state or runtime guards.*

Revision 4.3 is still design-only. Only `docs/vm-design.md` was modified. No
Rust code, Cargo file, CLI, configuration, preset, test or runtime template
was changed, the encoder/decoder was not implemented, and milestone 4.2 has
not started. Revision 4.3 preserves every revision-4.2 decision — dynamic
per-frame `spill`, exclusive `top`, `open_valid` with one-instruction
lifetime, `SETLIST = 0x26` with canonical `A<B`, `C<B`, `A!=C` and invalid
opcodes `0x27..0xFF`, DEBUG-free v1 container, yield-compatible Approach A,
per-function environments, mandatory-vs-conditional primitive classification,
development-only debugging metadata and the provisional 10,000 call-depth
design limit — and resolves the open-range base issue:

1. **Explicit `open_base` frame field (§5.3, §5.4, §6.2, §7.5, §9.3–§9.4,
   §10.2, §11.1, §13–§14, §15.16, §16–§18).** A frame stores `open_base`,
   `top` and `open_valid`:

   ```text
   open_valid = true:  valid open range is exactly [open_base, top)
                       open_base is the first conceptual address written by the producer
                       top is the exclusive end
   open_valid = false: no active range; open_base and top are dead and authorize nothing
   ```

   On frame entry `open_base=0`, `top=0`, `open_valid=false`; a replaced
   callee frame starts the same way. Every producer writes its output at
   operand `A` and sets `open_base=A`, `top=A+value_count`,
   `open_valid=true`, including every `CALL` result form (`C=0`, `C=1`,
   `C>=2`) and every `VARARG` form (`B=0`, `B=1`, `B>=2`) and including empty
   result/vararg sequences (`open_base=A`, `top=A`). An active empty range
   therefore still has a meaningful base.

2. **Exact producer/consumer base equality (§5.3.1–§5.3.2, §5.4, §6.2,
   §7.5, §9.3).** Before reading an open range, an open consumer requires all
   of: `open_valid == true`; it is the immediately following executed
   instruction (one-instruction lifetime preserved); `open_base` exactly
   equals its expected base; and `top >= open_base`. Expected bases are:

   ```text
   CALL B=0      -> A + 1
   TAILCALL B=0  -> A + 1
   RETURN B=0    -> A
   SETLIST       -> B
   ```

   A sufficient `top` is not enough, and a consumer never selects a different
   starting address. A mismatch raises deterministic
   `error("artex vm: invalid bytecode: open range base mismatch", 0)` before
   reading arguments/values, invoking the callee, writing table/keys, clearing
   slots, returning or modifying any register/spill slot/frame field. Guard
   order is `open_valid` (`no active open range`), exact base (`open range
   base mismatch`), then `top >= open_base` (`open range underflow`);
   `SETLIST`'s defensive canonical-placement recheck (`SETLIST operands`)
   precedes these, and its key check (`SETLIST base`) follows them. All
   errors carry `artex vm: invalid bytecode: ...`.

3. **State transitions (§5.3.1–§5.3.2, §5.4, §7.5).** A producer sets
   `open_base`, `top`, `open_valid`. Any instruction that expires an active
   range clears `open_valid`; `open_base` and `top` become dead and cannot
   authorize a later consumer. A successful open consumer invalidates the
   consumed range while capturing/validating values before mutation.
   `CALL B=0` is consumer and producer: (1) verify `open_valid`, exact
   `open_base=A+1`, and `top>=open_base`, (2) materialize arguments,
   (3) execute the call, (4) store results starting at register `A`, (5) set
   `open_base=A`, update `top`, and set `open_valid=true` for its immediate
   successor. `TAILCALL B=0` verifies/consumes the range with expected base
   `A+1` and replaces/terminates the frame (callee `open_base=0`, `top=0`,
   `open_valid=false`); `RETURN B=0` verifies/consumes with expected base `A`
   and terminates the frame; `SETLIST` verifies expected base `B` and closes
   the range (`top=B`, `open_valid=false`, `open_base` dead). `VARARG` is a
   pure producer that expires any preceding range first. `SETLIST` retains
   canonical operands `A < B`, `C < B`, `A != C`; only its producer base
   match is added. Lowering enforces `producer.A == consumer expected base`
   and adjacency as compiler invariants.

New differential tests (§15.16 exact-base matrix, hand-assembled valid and
malformed fixtures on both the Rust reference interpreter and injected Lua
runtime, compared with Lua 5.1.5 wherever the operation is expressible
natively):

- Producer at R2 → `RETURN A=1 B=0`: reject; producer at R2 → `RETURN A=2
  B=0`: accept.
- Producer at R3 → `SETLIST A=0 B=2 C=1` (valid canonical placement): reject
  base mismatch; producer at R3 → `SETLIST A=0 B=3 C=1`: accept.
- Producer at R1 → `CALL A=0 B=0`: accept; producer at R2 → `CALL A=0 B=0`:
  reject.
- Empty active range with matching base: accept (count 0); empty active range
  with mismatched base: reject.
- Repeat all cases with values extending into `spill` (>255 results).
- Every rejection uses stale-slot sentinels and callable/table spies to prove
  no stale register/spill value is read/delivered and no table, register,
  spill or frame state is partially modified; exact error is `artex vm:
  invalid bytecode: open range base mismatch`.

Unresolved issues remain as in §21–§23: provisional 10,000 depth limit
pending 4.5 measurements; `spill`/host-buffer costs and host Lua limits
pending §15.16 on Lua 5.1.5; incompatible callable primitive replacements
outside the contract; source-level debug/reflection limitations of §5.8
remain (development metadata unaffected). No new unresolved design issue is
introduced by revision 4.3.

Status (historical): awaiting explicit approval of the revision-4.3 design
before starting milestone 4.2; superseded by revision 4.4 (§25). No
implementation changes had been made.

## 25. Revision 4.4 fixed prefix + open expansion policy (design review, current)

Revision 4.4 is still design-only. Only `docs/vm-design.md` was modified. No
Rust code, Cargo file, CLI, configuration, preset, test or runtime template
was changed, the encoder/decoder was not implemented, and milestone 4.2 has
not started. Revision 4.4 preserves every revision-4.3 decision — dynamic
per-frame `spill`, exclusive `top`, explicit `open_base`, exact
producer/consumer base equality, one-instruction `open_valid` lifetime and
guard order, `SETLIST = 0x26` with canonical `A < B`, `C < B`, `A != C`,
DEBUG-free v1 container, yield-compatible Approach A, per-function
environments, mandatory-vs-conditional primitive classification,
development-only debugging metadata and the provisional 10,000 call-depth
design limit — and resolves the fixed-prefix expression-list conflict:

1. **Chosen architecture: conservative whole-subtree fallback (Approach B),
   no prefix staging (§5.3.3, §5.4, §6.2, §7.5, §9.1, §9.3–§9.4, §9.6–§9.7,
   §10.2, §11.1, §13–§14, §15.18, §16–§18).** A fixed prefix before an open
   final expansion (a fixed argument, the implicit receiver of a method call,
   or a fixed return value) occupies the slots the open producer would need
   at its consumer's exact base. Replacing or overwriting it would change
   observable values; writing after it would violate revision-4.3 exact-base
   equality. v1 therefore does **not** combine fixed prefixes with open
   ranges. No prefix buffer, prefix-count field, staging state, opcode or
   operand is added. Approach A (separate prefix staging) was evaluated and
   deferred because it would need a prefix buffer/count preserving `nil`,
   a capture/designation mechanism absent from the v1 ISA, prefix+suffix
   assembly in `CALL`/`TAILCALL`/`RETURN`, new invalidation/error/yield rules
   and additional tests — disproportionate for the first subset.

2. **Exact supported and excluded source lists.** "Open final" means the last
   expression is an **unparenthesized** call/method call or `...` (zero or
   more values). Parentheses force one fixed value. Supported and still
   virtualized: prefix-free ordinary calls (`sink(g())`, `sink(...)`,
   `sink(obj:m())` when the inner method call has no open final argument);
   prefix-free tail calls/returns (`return g()`, `return ...`); fixed calls
   and method calls without an open final argument (`sink(x)`, `obj:m(x)`,
   `obj:m()`); fixed `obj.m(g())` (a plain function call has no implicit
   receiver prefix); parenthesized finals (`sink("p", (g()))`,
   `return "p", (g())`); table constructors with fixed fields before a final
   expanded array field (`{1, 2, g()}`, `{1, 2, ...}` via `SETLIST`); and
   fixed-destination adjustments (`local a,b = x, g()`, `a,b = x, g()`,
   generic-`for` explists). Excluded whole-subtree with
   `fixed_prefix_before_open_expansion`:

   - ordinary call/tail-call argument list with at least one fixed argument
     before an open final call/`...`: `sink("prefix", g())`,
     `sink(f1, f2, g())`, `sink("prefix", ...)`, `sink(g1(), g2())`,
     and tail call `return sink("prefix", g())` (the inner argument list is
     affected);
   - any method call whose final explicit argument is an open final call/`...`,
     because the implicit receiver `self` is a fixed prefix:
     `obj:m(g())`, `obj:m("prefix", g())`, `obj:m(...)`,
     `obj:m("prefix", ...)`;
   - any `return` list with at least one fixed expression before an open
     final call/`...`: `return "prefix", g()`, `return f1, f2, ...`,
     `return x, g()`.

   The predicate is local and syntactic: call argument list with final open
   expression and at least one preceding value (implicit receiver counts);
   or return list with final open expression and at least one preceding
   return expression. An affected nested function makes its candidate subtree
   ineligible under the existing all-eligible-subtree selection rule. The
   affected function and enclosing candidates remain native; unaffected
   siblings may still be virtualized.

3. **Updated state and lowering invariants (§5.3.3, §5.4, §6.2, §7.5,
   §9.3–§9.4).** `open_base`, `top` and `open_valid` are unchanged, and there
   is no prefix state. The active range remains exactly `[open_base, top)`.
   Every open `CALL`/`TAILCALL B=0` and `RETURN B=0` range is the **complete
   prefix-free list**: `CALL`/`TAILCALL B=0` has callee `R[A]` and arguments
   only in `[A+1, top)`; `RETURN B=0` has return values only in `[A, top)`.
   A source list with a fixed prefix before an open expansion never lowers to
   a `B=0` consumer; it falls back. Fully fixed calls/returns use their fixed
   `B` forms; `SETLIST` keeps fixed table fields in the table with table/key
   below source base `S` and appends the open suffix starting at `B=S`.
   Lowering enforces: one-instruction producer/consumer adjacency; exact
   `producer.A == consumer expected base` (`CALL`/`TAILCALL B=0`: `A+1`,
   `RETURN B=0`: `A`, `SETLIST`: `B`); prefix-free `B=0` lists; canonical
   `SETLIST` operands; and eligibility rejection of fixed-prefix forms. The
   runtime enforces exact `open_base`, lifetime and consumption guards as in
   revision 4.3, but has no prefix assembly and cannot infer a source prefix.
   A hand-assembled matching-base open consumer reads only its range; lower
   static registers are unrelated. No new bytecode validation rule or runtime
   error is added by revision 4.4.

4. **Mandatory differential tests (§15.18, extended through 4.10).** Build
   original, Phase 3 native and transformed artifacts for every excluded form
   (`sink("prefix", g())`, `sink(f1, f2, g())`, `sink("prefix", ...)`,
   `sink(g1(), g2())`, `return sink("prefix", g())`, `return "prefix", g()`,
   `return f1, f2, ...`, `obj:m(g())`, `obj:m("prefix", g())`,
   `obj:m(...)`, `obj:m("prefix", ...)`) and execute them on Lua 5.1.5.
   Assert: affected candidate/subtree stays native with no VM creation or
   emitted open instruction and reports `fixed_prefix_before_open_expansion`;
   unaffected siblings still virtualize; observable results/return tuple
   counts/side-effect logs equal original and native Lua for suffixes with
   zero values, one `nil`, embedded/trailing `nil`s and >255 values (300 and
   400); fixed prefix plus every suffix value is delivered in order; return
   prefix plus every suffix value is returned in order; left-to-right
   evaluation and receiver identity/method-lookup count match native;
   zero-result final expansion after a fixed prefix still passes/returns only
   the prefix. Repeat with `sink`/`g` as native functions and as separately
   virtualized VM closures called through ordinary host boundaries. Boundary
   controls assert `sink(g())`, `sink(...)`, `return g()`, `return ...`,
   `{1, 2, g()}`, `{1, 2, ...}`, `local a,b = x, g()`, `a,b = x, g()`,
   `sink("p", (g()))`, `return "p", (g())`, `obj.m(g())` and fixed
   `obj:m("p")` remain virtualized and match Lua 5.1.5. Hand-assembled
   adjacent matching-base `CALL`/`TAILCALL`/`RETURN B=0` and `SETLIST`
   fixtures with sentinels in unrelated lower slots prove no implicit prefix
   is read on the Rust reference interpreter or injected Lua runtime.
   Existing §15.16 exact-base/lifetime/consumption tests remain mandatory.

5. **ISA, format and compatibility implications.** Revision 4.4 changes no
   instruction encoding, opcode, operand, frame field, runtime error or
   guard; no format version bump is needed during the design-only phase (v1
   is still unfrozen and unimplemented). It narrows the virtualized source
   subset and adds one structured fallback reason. Native fallback preserves
   ordinary transformed Lua semantics, including error order, yields/calls
   across native boundaries, and all value counts; hybrid artifacts remain
   valid. `SETLIST = 0x26`, DEBUG-free v1, yield compatibility and
   per-function environments are unchanged. Approach A can only be revisited
   as a future format-major change if a later requirement justifies it.

Remaining unresolved issues are unchanged from §21–§24: provisional 10,000
depth limit pending 4.5 measurements; `spill`/host-buffer costs and host Lua
5.1.5 limits pending §15.16; incompatible callable primitive replacements
outside the contract; source-level debug/reflection limitations of §5.8
(development metadata unaffected). The v1 fallback excludes a common but
bounded class of expression lists (`sink("prefix", g())`,
`obj:m(g())`, `return "prefix", g()`); this is an explicit compatibility
limitation, not a silent miscompile, and is revisited only if later
requirements demand virtualization of those forms. No new unresolved design
issue is introduced by revision 4.4.

Status: revision-4.4 technical decisions are frozen and preserved without
changes. Milestones 4.1–4.4 are implemented and verified (`artex-bytecode` and
`artex-vm`, plus the isolated §5.3.3/§25 predicate in `predicate.rs`).
Milestone 4.5 (`CALL`/`TAILCALL`/`RETURN`, explicit frames, prefix-free
lowering and additive `artex-semantic` function inventory) has not started.
