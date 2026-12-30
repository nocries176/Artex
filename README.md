# [PROJECT NAME] — Advanced Lua & Luau Obfuscator  (Artex obfuscator)

> A commercial-grade, hybrid Lua/Luau code protection platform built primarily in Rust.
>
> **Vision:** Build a highly advanced, reliable, configurable and performant code obfuscation platform designed to protect intellectual property and make unauthorized source-code reconstruction significantly more difficult.

---

# 1. PROJECT OVERVIEW

## 1.1 Mission

Develop a professional Lua and Luau obfuscation platform capable of competing with established commercial solutions such as Luraph and MoonSec.

This must NOT be a basic source-code minifier or variable renaming utility.

The project must implement a complete compilation and protection pipeline featuring:

- Lexical analysis.
- Parsing and AST generation.
- Semantic analysis.
- Advanced AST transformations.
- Custom bytecode generation.
- Optional custom virtual machine execution.
- String and constant protection.
- Control-flow transformations.
- Configurable protection profiles.
- Runtime integrity validation.
- Compatibility validation.
- Performance optimization.
- Automated testing and regression detection.

The primary implementation language must be **Rust**.

Python may be used for auxiliary research, testing automation, benchmarking scripts and experimental analysis, but the production compiler and protection engine must remain Rust-based.

## 1.2 Product philosophy

Prioritize the following:

1. Correctness.
2. Compatibility.
3. Performance.
4. Protection strength.
5. Maintainability.
6. Extensibility.
7. Commercial reliability.

Never sacrifice execution correctness simply to make generated code look more complicated.

A complicated output is not necessarily a secure output.

The system must be designed around measurable protection and compatibility rather than marketing claims.

---

# 2. SUPPORTED LANGUAGES

The architecture must support multiple Lua dialects through separate language frontends.

## Initial targets

### Luau
- Roblox-oriented syntax.
- Luau-specific syntax and semantics.
- Type annotations.
- Compound assignments.
- If expressions.
- Generalized iteration.
- Luau-specific standard library behavior.

### Lua 5.1
- Standard Lua 5.1 syntax.
- Correct lexical scoping.
- Closures and upvalues.
- Varargs.
- Metatables.
- Coroutines.

## Future targets

- Lua 5.2.
- Lua 5.3.
- Lua 5.4.
- LuaJIT as a separately tested compatibility target.

Do not assume that all Lua dialects share identical syntax, bytecode or runtime semantics.

Each dialect must have its own compatibility rules.

The compiler must reject unsupported language features explicitly rather than silently generating incorrect output.

---

# 3. CORE ARCHITECTURE

Implement a modular hybrid compiler architecture.

The main pipeline should be:

SOURCE CODE
    |
    v
LANGUAGE DETECTION
    |
    v
LEXER
    |
    v
PARSER
    |
    v
AST GENERATION
    |
    v
SEMANTIC ANALYSIS
    |
    v
NORMALIZATION
    |
    v
TRANSFORMATION ENGINE
    |
    v
BYTECODE COMPILER
    |
    v
PROTECTION ENGINE
    |
    v
OUTPUT GENERATOR
    |
    v
VALIDATION
    |
    v
PROTECTED OUTPUT

Each stage must be independently testable.

Avoid creating a monolithic compiler implementation.

## 3.1 Lexer

Implement a robust tokenizer.

Responsibilities:

- Identify keywords.
- Identify identifiers.
- Parse numeric literals.
- Parse string literals.
- Handle long strings.
- Handle comments.
- Handle operators.
- Preserve source locations.
- Detect malformed tokens.
- Support dialect-specific tokenization.

The lexer must never confuse content inside comments or strings with actual code.

## 3.2 Parser

Generate a structured Abstract Syntax Tree.

Requirements:

- Correct operator precedence.
- Correct associativity.
- Nested expressions.
- Nested functions.
- Closures.
- Tables.
- Loops.
- Conditional statements.
- Local declarations.
- Multiple assignments.
- Varargs.
- Return statements.
- Dialect-specific syntax.

Prefer a well-maintained parser where appropriate, but evaluate its correctness and compatibility before adopting it.

Do not blindly depend on experimental libraries.

## 3.3 Semantic Analysis

Implement semantic analysis before advanced transformations.

The compiler must understand:

- Local variables.
- Global variables.
- Lexical scopes.
- Variable shadowing.
- Upvalues.
- Function boundaries.
- Captured variables.
- Multiple return values.
- Varargs.
- Control-flow boundaries.

Maintain a symbol table and scope graph.

Variable renaming must never modify unrelated global references or break closure behavior.

---

# 4. TRANSFORMATION ENGINE

Build a modular transformation framework.

Every transformation must be independently configurable and testable.

Each pass should expose:

- A unique identifier.
- A description.
- Supported dialects.
- Configuration options.
- Compatibility requirements.
- Expected performance impact.
- Transformation implementation.
- Validation tests.

## 4.1 Basic transformations

Implement:

- Identifier renaming.
- Local variable renaming.
- Function renaming where semantically safe.
- Comment removal.
- Whitespace normalization.
- Formatting minimization.
- Literal normalization.

Preserve strings and global API references correctly.

## 4.2 String protection

Implement a configurable string protection subsystem.

Requirements:

- String literal extraction.
- Encoding strategies.
- Runtime decoding when appropriate.
- Per-build variation.
- Correct handling of escape sequences.
- Correct handling of Unicode.
- Empty strings.
- Long strings.
- Binary-safe representations where supported.

Do not rely on one fixed encoding scheme.

Separate encoding, decoding and output generation.

## 4.3 Constant protection

Support transformations for:

- Numeric constants.
- Boolean constants.
- String constants.
- Repeated constants.
- Constant tables.

Preserve numeric precision and language-specific behavior.

## 4.4 Control-flow transformations

Implement advanced structural transformations.

Potential features:

- Control-flow normalization.
- Basic block transformations.
- Conditional expression rewriting.
- Safe statement reordering.
- Dead-code insertion where semantically harmless.
- Control-flow graph transformations.

All transformations must preserve program behavior.

Do not introduce unnecessary complexity that creates substantial runtime overhead without measurable protection benefits.

## 4.5 Transformation pipeline

The engine must support configurable passes.

Example:

1. Parse source.
2. Analyze semantics.
3. Normalize AST.
4. Apply renaming.
5. Apply literal protection.
6. Apply structural transformations.
7. Generate intermediate representation.
8. Compile selected functions.
9. Generate protected output.

The order must be configurable only where dependencies permit it.

Implement pass dependencies and validation to prevent invalid transformation sequences.

---

# 5. CUSTOM VIRTUAL MACHINE

The custom VM is one of the most important long-term components.

Do not attempt to implement the entire VM before the compiler foundation is stable.

Build it incrementally.

## 5.1 VM architecture

Design a custom intermediate representation and instruction set.

Potential components:

- Instruction representation.
- Operand encoding.
- Register or stack model.
- Constant pool.
- Function metadata.
- Control-flow representation.
- Call frames.
- Return handling.
- Closure handling.
- Upvalue representation.
- Error handling.

## 5.2 VM compiler

Implement a compiler that converts selected intermediate representations into custom bytecode.

Requirements:

- Correct instruction generation.
- Correct register allocation or stack management.
- Function boundaries.
- Constant references.
- Control-flow correctness.
- Debugging metadata during development.
- Bytecode validation.

## 5.3 Runtime

Implement a dedicated runtime for executing generated bytecode.

The runtime must correctly support the language semantics required by the selected compilation profile.

Do not claim complete Lua or Luau compatibility unless the corresponding features have been implemented and tested.

## 5.4 Hybrid compilation

Use a hybrid strategy.

Not every function needs to be virtualized.

The compiler should support:

- Native transformed output.
- Virtualized output.
- Mixed output.

Allow individual functions or modules to use different compilation strategies when safe.

Provide fallback to ordinary transformed output whenever virtualization is unsupported.

The fallback must be explicit and observable in compiler diagnostics.

---

# 6. PROTECTION ENGINE

Build a separate protection subsystem.

Its purpose is to protect legitimate software intellectual property and detect unauthorized modification.

## Features

### Constant protection
Protect selected constants and metadata.

### String protection
Use configurable encoding and decoding strategies.

### Bytecode integrity
Validate generated bytecode and detect accidental or unauthorized modifications.

### Runtime validation
Validate internal runtime structures and reject malformed bytecode.

### Build variation
Support deterministic and randomized builds.

Deterministic builds must produce reproducible output from the same source, configuration and seed.

Randomized builds must use cryptographically secure randomness where appropriate.

### Metadata protection
Avoid exposing unnecessary internal compiler information.

Security mechanisms must not compromise legitimate execution, compatibility or system stability.

Do not implement mechanisms intended to evade antivirus, EDR, security monitoring or platform protections.

---

# 7. PROTECTION PRESETS

Provide four primary protection profiles.

## LITE

Purpose: Performance-oriented protection.

Features:

- Minification.
- Identifier renaming.
- Basic literal transformations.
- Lightweight string protection.

## STANDARD

Purpose: Balanced protection.

Features:

- Everything in LITE.
- More advanced AST transformations.
- Constant protection.
- Expanded string protection.
- Additional structural transformations.

## ADVANCED

Purpose: Higher protection strength.

Features:

- Everything in STANDARD.
- More complex control-flow transformations.
- Selective virtualization.
- Additional integrity validation.
- Configurable transformation combinations.

## MAXIMUM

Purpose: Maximum supported protection within compatibility and performance constraints.

Features:

- Everything in ADVANCED.
- Aggressive selective virtualization.
- Advanced bytecode protection.
- Additional structural transformations.
- More extensive integrity validation.
- Per-function protection configuration.

Never assume MAXIMUM is automatically the best choice for every project.

Each preset must be benchmarked.

---

# 8. COMPILER CONFIGURATION

Support a configuration file.

Example:

```toml
[compiler]
target = "luau"
optimization = "balanced"
deterministic = false

[protection]
preset = "advanced"
rename_identifiers = true
string_protection = true
constant_protection = true
control_flow = true
virtualization = "selective"

[output]
format = "minified"
preserve_metadata = false

[validation]
enabled = true
check_syntax = true
run_tests = true
```

The configuration must be validated before compilation.

Unknown options and unsupported combinations must generate meaningful errors.

Provide command-line overrides.

---

# 9. CLI APPLICATION

Create a professional CLI.

Example commands:

```bash
obfuscator build input.lua -o output.lua
obfuscator build input.lua --preset advanced
obfuscator build input.lua --target luau
obfuscator validate output.lua
obfuscator inspect input.lua
obfuscator benchmark input.lua
obfuscator config init
```

Requirements:

- Clear error messages.
- Progress reporting.
- Quiet mode.
- Verbose mode.
- JSON output mode.
- Configuration files.
- Batch processing.
- Exit codes.
- File size reporting.
- Compilation statistics.

Example output:

```text
[INFO] Loading source...
[INFO] Target: Luau
[INFO] Parsing completed
[INFO] Semantic analysis completed
[INFO] Applying transformations
[INFO] Compiling selected functions
[INFO] Generating protected output
[INFO] Validation completed

Compilation successful.

Source size:  24.8 KB
Output size:  31.2 KB
Preset: ADVANCED
Target: Luau
```

Do not report fake protection scores or unsupported compatibility claims.

---

# 10. API AND WEB PLATFORM

The long-term product must include:

## API

Build an HTTP API in Rust.

Features:

- Authentication.
- API keys.
- Compilation requests.
- Configuration management.
- Job status.
- Result retrieval.
- Usage limits.
- Error reporting.
- Rate limiting.

Never expose internal server paths or secrets.

Use isolated processing environments for untrusted source files.

## Web dashboard

Build the frontend using TypeScript.

Suggested stack:

- React.
- TypeScript.
- A maintainable UI framework.
- REST API integration.

Dashboard sections:

1. Overview.
2. New compilation.
3. Compilation history.
4. Presets.
5. Custom configurations.
6. API keys.
7. Usage statistics.
8. Account settings.
9. Documentation.

The frontend must remain separate from the compiler core.

## Database

Use PostgreSQL for:

- User accounts.
- Subscription information.
- API keys and their hashes.
- Compilation metadata.
- Usage records.
- Configuration presets.

Avoid storing uploaded source code permanently unless explicitly required and disclosed.

---

# 11. PROJECT STRUCTURE

Use a workspace-based Rust architecture.

Suggested structure:

```text
project/
|
|-- Cargo.toml
|-- README.md
|-- LICENSE
|-- docs/
|   |-- architecture.md
|   |-- language-support.md
|   |-- vm-design.md
|   |-- transformations.md
|   |-- security.md
|   |-- benchmarks.md
|
|-- crates/
|   |-- lexer/
|   |-- parser/
|   |-- ast/
|   |-- semantic/
|   |-- intermediate-representation/
|   |-- compiler/
|   |-- transformations/
|   |-- bytecode/
|   |-- vm/
|   |-- protection/
|   |-- codegen/
|   |-- validation/
|   |-- cli/
|   |-- api/
|
|-- frontend/
|
|-- tests/
|   |-- parser/
|   |-- semantics/
|   |-- transformations/
|   |-- compatibility/
|   |-- regression/
|   |-- runtime/
|
|-- benchmarks/
|
|-- examples/
|
|-- scripts/
|
|-- config/
|
|-- tools/
```

The exact crate boundaries may evolve, but maintain separation of concerns.

Avoid circular dependencies.

---

# 12. TESTING AND QUALITY ASSURANCE

Testing is mandatory.

A compiler that generates complicated code but breaks scripts is not a successful product.

## 12.1 Unit tests

Every compiler component must have unit tests.

## 12.2 Integration tests

Test the complete pipeline:

Source → Compile → Protected Output → Execute → Compare Results.

## 12.3 Differential testing

Where possible, execute original and transformed scripts in compatible reference runtimes.

Compare:

- Return values.
- Output.
- Errors.
- Observable side effects.
- Table behavior.
- Function behavior.

Account for nondeterministic behavior and environment differences.

## 12.4 Regression corpus

Maintain a growing corpus of scripts.

Include:

- Small scripts.
- Large scripts.
- Nested functions.
- Closures.
- Metatables.
- Coroutines.
- Recursive functions.
- Multiple returns.
- Varargs.
- Tables.
- Complex expressions.
- Edge cases.
- Dialect-specific syntax.

## 12.5 Fuzz testing

Use fuzzing to discover:

- Parser crashes.
- Invalid AST states.
- Compiler panics.
- Malformed bytecode.
- Runtime crashes.
- Unexpected resource consumption.

Never allow malformed user input to crash the API process.

## 12.6 Performance benchmarking

Measure:

- Parsing time.
- Semantic analysis time.
- Transformation time.
- Compilation time.
- Output generation time.
- Output size.
- Runtime overhead.
- Peak memory usage.

Compare presets and dialects independently.

---

# 13. SECURITY AND RELIABILITY

Security must be considered throughout development.

Requirements:

- Safe handling of untrusted source files.
- Input size limits.
- Compilation timeouts.
- Memory limits.
- Isolated execution.
- No arbitrary host filesystem access from the execution sandbox.
- No network access from the execution sandbox by default.
- Secure authentication.
- Secure API key storage.
- Dependency auditing.
- Clear error handling.
- Protection against denial-of-service inputs.

The obfuscator is intended for legitimate software protection.

Do not implement malware concealment, credential theft, security-tool evasion or unauthorized access mechanisms.

---

# 14. DEVELOPMENT ROADMAP

Implement the product in sequential milestones.

Do not skip foundational phases.

## PHASE 1 — FOUNDATION

Goals:

- Initialize Rust workspace.
- Establish architecture.
- Implement or integrate lexer.
- Implement parser.
- Build AST.
- Implement semantic analysis.
- Support initial Luau and Lua 5.1 syntax.
- Build basic CLI.

Exit criteria:

- Source files can be parsed.
- Syntax errors are reported correctly.
- Scope and symbol information are available.
- Initial integration tests pass.

## PHASE 2 — BASIC OBFUSCATION

Implement:

- Identifier renaming.
- Comment removal.
- Minification.
- Literal normalization.
- Initial code generation.

Exit criteria:

- Generated code executes correctly.
- Variable scopes remain valid.
- No accidental string/comment modifications.
- Regression tests pass.

## PHASE 3 — ADVANCED TRANSFORMATIONS

Implement:

- String protection.
- Constant protection.
- Control-flow transformations.
- Transformation configuration.
- Presets.
- Build variation.

Exit criteria:

- Each pass has isolated tests.
- Transformation combinations are validated.
- Runtime behavior remains equivalent.

## PHASE 4 — CUSTOM VM

Implement:

- Intermediate representation.
- VM instruction definitions.
- Bytecode compiler.
- Bytecode validator.
- Runtime.
- Function execution.
- Closures and upvalues.
- Selective virtualization.

Exit criteria:

- A defined subset of supported programs can be virtualized.
- Runtime behavior matches the original.
- Unsupported features trigger safe fallback or clear errors.

## PHASE 5 — PROTECTION AND OPTIMIZATION

Implement:

- Bytecode integrity validation.
- Runtime validation.
- Performance improvements.
- Additional protection strategies.
- Benchmark automation.

Exit criteria:

- Measurable improvements.
- No unacceptable compatibility regressions.
- Documented performance trade-offs.

## PHASE 6 — COMMERCIAL INFRASTRUCTURE

Implement:

- API.
- Authentication.
- Dashboard.
- PostgreSQL integration.
- Subscription infrastructure.
- Usage management.
- Documentation.
- Deployment infrastructure.

Exit criteria:

- Complete end-to-end compilation workflow.
- Secure processing.
- Reliable API.
- Deployment and monitoring documentation.

## PHASE 7 — EXPANSION

Implement:

- Lua 5.2.
- Lua 5.3.
- Lua 5.4.
- LuaJIT compatibility.
- Additional transformations.
- More extensive runtime support.

Only announce support after passing the corresponding test suite.

---

# 15. ENGINEERING RULES FOR THE AI DEVELOPER

These instructions are mandatory.

## 15.1 Do not create a fake implementation

Never implement a feature that only looks functional.

If virtualization is not implemented, do not claim the application supports virtualization.

If a transformation is incomplete, report it as incomplete.

## 15.2 Do not create placeholder-heavy architecture

Avoid creating dozens of empty modules with TODO comments instead of actual functionality.

Build complete, working components incrementally.

## 15.3 Do not sacrifice correctness

Never modify program semantics intentionally to achieve a more complicated output.

Correctness takes priority over obfuscation strength.

## 15.4 Do not blindly trust dependencies

Evaluate external parsers, compiler libraries and runtime implementations.

Check:

- Maintenance.
- Licensing.
- Compatibility.
- Security.
- Test coverage.
- Known limitations.

Do not base critical production components on unverified experimental dependencies.

## 15.5 Keep the code maintainable

Use:

- Strong typing.
- Explicit error types.
- Modular architecture.
- Documentation.
- Unit tests.
- Integration tests.
- Consistent naming.
- Structured logging.

Avoid unnecessary unsafe Rust.

## 15.6 Report development progress

After each milestone, provide:

1. Implemented features.
2. Modified files.
3. New dependencies.
4. Tests executed.
5. Test results.
6. Known limitations.
7. Remaining work.
8. Next recommended milestone.

Do not report a milestone as complete if its exit criteria have not been met.

---

# 16. INITIAL DEVELOPMENT INSTRUCTIONS

Before writing substantial code:

1. Inspect the existing repository.
2. Identify existing functionality.
3. Check the installed Rust toolchain.
4. Evaluate suitable parser libraries.
5. Verify dependency licenses.
6. Design crate boundaries.
7. Write an architecture document.
8. Create a detailed implementation plan.

Then begin PHASE 1.

Do not attempt to implement the entire commercial product in one generation.

Work incrementally, compile frequently and run tests after every meaningful change.

If the repository already contains code, preserve useful existing implementations rather than replacing everything.

If a technical decision is uncertain, investigate it and document the alternatives before choosing.

The goal is a real, maintainable software product, not a demonstration project.

---

# 17. DEFINITION OF SUCCESS

The project should eventually deliver:

- A reliable Lua/Luau compiler frontend.
- A sophisticated transformation engine.
- A custom bytecode format.
- A custom virtual machine.
- Multiple protection profiles.
- Strong compatibility testing.
- Measurable performance.
- A professional CLI.
- A production-ready API.
- A commercial web dashboard.
- Clear documentation.
- A maintainable Rust codebase.

The ultimate objective is to develop an independent, commercially viable Lua/Luau protection platform with a technically competitive architecture.

**Start with PHASE 1. Do not skip ahead.**
