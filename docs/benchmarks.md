# Artex Benchmarks (Phase 3)

All numbers below were produced by the `artex benchmark` command on
2026-12-30; none are estimated. The command measures real compilation and,
when a compatible interpreter is on `PATH`, real execution. It does not
estimate or claim a "protection percentage".

## 1. Methodology

Build used: `cargo build --release -p artex-cli` (`artex` 0.1.0).

Environment:

| Item | Value |
| --- | --- |
| CPU | Intel(R) Core(TM) i3-2350M @ 2.30GHz (2 cores / 4 logical) |
| OS | Microsoft Windows 10 Enterprise LTSC 10.0.17763 |
| Toolchain | rustc 1.100.0 / cargo 1.100.0, release profile |
| Lua 5.1 runtime | `lua` 5.1.5, PUC-Rio (`C:\Program Files (x86)\Lua\5.1\lua.exe`) |
| Lua 5.4 runtime | `lua5.4` 5.4.8 (`C:\Users\BRISA\AppData\Local\Programs\lua-5.4.8\lua5.4.exe`) |
| Luau runtime | not installed (execution not measured) |

Command (Lua workload):

```text
target\release\artex.exe benchmark benchmarks\workload.lua --target lua51 --seed 42 --runs 10
```

Command (Luau workload):

```text
target\release\artex.exe benchmark benchmarks\workload.luau --target luau --seed 42 --runs 10
```

Measurement details:

- **Compile times** are medians of 10 fresh compilations per preset (parse,
  semantic analysis, pipeline, codegen, output validation, total). Each
  iteration reparses the source and creates a fresh pipeline.
- **Per-pass times** are medians of the framework's per-pass timer over the
  same 10 runs. Pipeline time includes creating the pipeline and semantic
  revalidation after each changed pass.
- **Heap peak** is the maximum, over the 10 runs, of the peak growth in
  bytes above the allocation level at the start of compilation, tracked by
  the CLI's counting `#[global_allocator]` wrapper. It covers Artex's Rust
  allocations only, not the Lua process.
- **Execution** alternates original and protected runs `--runs` times, takes
  the mean wall-clock time per run (including process startup) and compares
  stdout and exit status. The benchmark picks the first available interpreter
  from `lua5.1`, `lua51`, `lua`, `lua5.4`, `lua5.3`, `luajit`; on this machine
  that is `lua` (Lua 5.1.5).
- **Sizes** are bytes: original source file size vs. final artifact including
  the mandatory `--[[ Artex v0.1.0 ]]` footer.
- Shared settings: fixed seed `42` for every preset so differences come from
  the preset profile, not from different seeds.

Workloads:

- `benchmarks/workload.lua` (2059 bytes): closures/upvalues, `for`/`while`/
  `repeat`, nested `if/elseif/else`, repeated and unique strings, numeric and
  boolean constants, tables; builds 4000 records and prints a checksum report.
- `benchmarks/workload.luau` (2020 bytes): same idea using Luau type aliases,
  annotations, `continue`, if-expression and interpolated strings.

## 2. Lua workload results (`benchmarks/workload.lua`, Lua 5.1 target)

### 2.1 Compilation, size and memory

| Preset | Compile (median) | Parse | Transform | Codegen | Validate | Output bytes | Heap peak |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| LITE | 7725 µs | 2169 µs | 1942 µs | 353 µs | 3166 µs | 1576 | 212154 |
| STANDARD | 17367 µs | 3715 µs | 6428 µs | 601 µs | 6949 µs | 2555 | 343684 |
| ADVANCED | 15829 µs | 2414 µs | 5915 µs | 796 µs | 5868 µs | 2834 | 352404 |
| MAXIMUM | 22235 µs | 3072 µs | 8182 µs | 1140 µs | 9384 µs | 3035 | 355187 |

Compile, Parse, Transform, Codegen and Validate are the columns printed by
the CLI (`Transform` is the pipeline pass time including pipeline
construction and semantic revalidation). The JSON output additionally reports
the separate semantic analysis stage as `analysis_us`. All four presets
produced output that reparsed and passed semantic validation.

### 2.2 Per-pass times and metrics (median)

| Pass | LITE | STANDARD | ADVANCED | MAXIMUM |
| --- | --- | --- | --- | --- |
| `control_flow` | not enabled | 353 µs (changed) | 306 µs (changed) | 519 µs (changed) |
| `constant_protection` | not enabled | 846 µs | 708 µs | 1085 µs |
| `string_protection` | 1006 µs | 3328 µs | 2980 µs | 4327 µs |
| `rename` | 764 µs | 1476 µs | 1438 µs | 1839 µs |

Pass metrics from the same runs:

| Metric | LITE | STANDARD | ADVANCED | MAXIMUM |
| --- | ---: | ---: | ---: | ---: |
| `conditionals_inverted` | 0 | 1 | 1 | 1 |
| `conditions_rewritten` | 0 | 0 | 0 | 0 |
| `loops_inverted` | 0 | 0 | 1 | 1 |
| `repeat_loops_rewritten` | 0 | 1 | 1 | 1 |
| `double_negations` | 0 | 0 | 0 | 6 |
| `numbers_rewritten` | 0 | 22 | 28 | 28 |
| `booleans_rewritten` | 0 | 3 | 3 | 3 |
| `strings_protected` | 4 | 11 | 13 | 13 |
| `encoded_bytes` | 133 | 188 | 190 | 190 |
| strategy mix (add/affine/xor) | 4/0/0 | 4/2/5 | 4/5/4 | 8/4/1 |
| `renamed_symbols` | 34 | 58 | 58 | 58 |

Differences are real and driven by the preset profiles: LITE only encodes
strings of 20+ bytes with `add`; STANDARD adds constants, control flow and
`auto` strategies; ADVANCED adds loop inversion and a shorter dedup threshold;
MAXIMUM adds double negation and the longest keys.

### 2.3 Execution (Lua 5.1.5, 10 runs each, equivalent output every run)

| Preset | Original mean | Protected mean | Protected / original | Output equivalent |
| --- | ---: | ---: | ---: | --- |
| LITE | 69928 µs | 419083 µs | 5.993x | yes |
| STANDARD | 68664 µs | 459940 µs | 6.698x | yes |
| ADVANCED | 64954 µs | 583181 µs | 8.978x | yes |
| MAXIMUM | 74436 µs | 534161 µs | 7.176x | yes |

**Why protected execution is several times slower on this workload:** the
original program calls `classify(i)` 4000 times and each call returns string
literals. After string protection those literals are decoded on every call:
each decode loops over the string bytes using `string.byte`/`string.char`
with arithmetic, which is expensive in interpreted Lua 5.1. The protected
programs are semantically equivalent (identical stdout on every run) but the
per-evaluation decoder is a real runtime cost, especially for strings inside
hot functions. Constant deduplication does not hoist these three distinct
labels because each appears once in its block.

Compile timings are single-machine wall-clock medians and show normal
run-to-run noise (for example Parse and Validate vary between adjacent
presets); they should be read as orders of magnitude rather than exact
rankings. The Lua 5.4 runtime is installed and covered by the differential
tests, but the benchmark selects the first interpreter on `PATH` (`lua` =
5.1.5), so the table above is Lua 5.1 only.

## 3. Luau workload results (`benchmarks/workload.luau`, Luau target)

| Preset | Compile (median) | Parse | Transform | Codegen | Validate | Output bytes | Heap peak |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| LITE | 6945 µs | 1752 µs | 1912 µs | 322 µs | 2620 µs | 1533 | 192560 |
| STANDARD | 11881 µs | 1699 µs | 4468 µs | 581 µs | 5269 µs | 2462 | 324927 |
| ADVANCED | 13799 µs | 1801 µs | 4621 µs | 583 µs | 6000 µs | 2670 | 332145 |
| MAXIMUM | 9583 µs | 1921 µs | 3323 µs | 523 µs | 3452 µs | 2514 | 282155 |

Per-pass (median):

| Pass | LITE | STANDARD | ADVANCED | MAXIMUM |
| --- | --- | --- | --- | --- |
| `control_flow` | not enabled | 144 µs | 157 µs | 166 µs |
| `constant_protection` | not enabled | 473 µs | 474 µs | 505 µs |
| `string_protection` | 1058 µs | 2434 µs | 2575 µs | 1634 µs |
| `rename` | 678 µs | 1184 µs | 1166 µs | 863 µs |

Execution was **not measured** because no Luau interpreter is installed on
this machine (`execution: null`, `"no Luau interpreter found on PATH"` in the
CLI). Luau artifacts are still reparsed and semantically validated by Artex
before being written. Maximum produced a smaller artifact than Advanced on
this workload (2514 vs 2670 bytes); the profiles differ in key length and
double negation, and size is workload-dependent, so no preset ordering by
size is claimed.

## 4. Reproducing

```text
cargo build --release -p artex-cli
target\release\artex.exe benchmark benchmarks\workload.lua --target lua51 --seed 42 --runs 10
target\release\artex.exe benchmark benchmarks\workload.luau --target luau --seed 42 --runs 10
target\release\artex.exe benchmark benchmarks\workload.lua --target lua51 --seed 42 --runs 10 --json
```

The JSON form reports per-preset `compile` stages, `passes` (id, changed,
duration, metrics), `size_ratio`, `execution` (interpreter, runs, mean times,
ratio, equivalence) or `execution_note`, and `heap_peak_bytes`.

Note: the benchmark measures with a fixed seed; ADVANCED/MAXIMUM default to
random seeds in normal builds, but the benchmark always passes the chosen
seed explicitly so all presets are compared with identical seed material.
