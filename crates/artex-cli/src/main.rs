//! `artex` — command line interface for the Artex Lua/Luau obfuscator.
//!
//! Commands:
//!
//! * `artex build <input...> [OPTIONS]` — run the full front end and the
//!   configured protection pipeline (preset + TOML configuration + CLI
//!   overrides), generate minified source, validate it and write the artifact.
//!   Every artifact ends with the `--[[ Artex vVERSION ]]` footer.
//! * `artex benchmark <input> [OPTIONS]` — measure compilation time, per-pass
//!   time, size, heap peak and (when an interpreter is available) execution
//!   equivalence/time for one or all presets.
//! * `artex config init [path]` — write the documented default TOML file.
//! * `artex inspect <input>` — parse and analyze a file and print compiler
//!   statistics. `--ast` dumps the syntax tree.
//! * `artex validate <input>` — report syntax and semantic diagnostics.
//! * `artex version` — print version information.

mod alloc;
mod benchmark;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use artex_ast::{Block, Stmt, StmtKind};
use artex_config::{
    resolve, ConfigError, ConfigFile, Overrides, SeedChoice, Target, DEFAULT_TEMPLATE,
};
use artex_diagnostics::{has_errors, Diagnostic, Dialect, SourceFile};
use artex_lexer::lex;
use artex_parser::parse;
use artex_semantic::{analyze, SemanticModel};
use artex_transformations::{Intensity, Pipeline, Preset, Seed};

#[global_allocator]
static GLOBAL: alloc::CountingAllocator = alloc::CountingAllocator;

/// Version of the Artex obfuscator, taken from the crate manifest.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const EXIT_OK: u8 = 0;
const EXIT_COMPILATION_ERROR: u8 = 1;
const EXIT_USAGE_ERROR: u8 = 2;
const EXIT_IO_ERROR: u8 = 3;

const BASE_TRANSFORMATIONS: [&str; 4] = [
    "identifier_renaming",
    "comment_removal",
    "minification",
    "literal_normalization",
];

// ----------------------------------------------------------------------
// Command line model
// ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Build,
    Benchmark,
    ConfigInit,
    Inspect,
    Validate,
    Version,
    Help,
}

#[derive(Debug)]
struct Cli {
    command: Command,
    inputs: Vec<PathBuf>,
    output: Option<PathBuf>,
    target: Option<Dialect>,
    target_explicit: bool,
    preset: Preset,
    preset_explicit: bool,
    config: Option<PathBuf>,
    seed: Option<u64>,
    random_seed: bool,
    intensity: Option<Intensity>,
    disable_rename: bool,
    disable_strings: bool,
    disable_constants: bool,
    disable_control_flow: bool,
    no_validate: bool,
    order: Option<Vec<String>>,
    bench_runs: usize,
    json: bool,
    quiet: bool,
    verbose: bool,
    show_ast: bool,
}

impl Cli {
    fn defaults(command: Command) -> Cli {
        Cli {
            command,
            inputs: Vec::new(),
            output: None,
            target: None,
            target_explicit: false,
            preset: Preset::Lite,
            preset_explicit: false,
            config: None,
            seed: None,
            random_seed: false,
            intensity: None,
            disable_rename: false,
            disable_strings: false,
            disable_constants: false,
            disable_control_flow: false,
            no_validate: false,
            order: None,
            bench_runs: 3,
            json: false,
            quiet: false,
            verbose: false,
            show_ast: false,
        }
    }
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    if args.is_empty() {
        return Err("missing command".to_string());
    }
    let (command, mut index) = match args[0].as_str() {
        "build" => (Command::Build, 1),
        "benchmark" => (Command::Benchmark, 1),
        "inspect" => (Command::Inspect, 1),
        "validate" => (Command::Validate, 1),
        "version" | "--version" | "-V" => (Command::Version, 1),
        "help" | "--help" | "-h" => (Command::Help, 1),
        "config" => {
            if args.get(1).map(String::as_str) == Some("init") {
                (Command::ConfigInit, 2)
            } else {
                return Err("usage: artex config init [path]".to_string());
            }
        }
        other => return Err(format!("unknown command '{}'", other)),
    };
    let mut cli = Cli::defaults(command);
    let mut positional_only = false;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        if positional_only {
            cli.inputs.push(PathBuf::from(arg));
            continue;
        }
        if arg == "--" {
            positional_only = true;
            continue;
        }
        if !arg.starts_with('-') || arg == "-" {
            cli.inputs.push(PathBuf::from(arg));
            continue;
        }
        // Support `--option=value` as well as `--option value`.
        let (name, inline_value) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        let mut take_value = |flag: &str| -> Result<String, String> {
            if let Some(value) = inline_value.clone() {
                return Ok(value);
            }
            if index < args.len() {
                let value = args[index].clone();
                index += 1;
                Ok(value)
            } else {
                Err(format!("option '{}' requires a value", flag))
            }
        };
        match name {
            "-o" | "--output" => {
                cli.output = Some(PathBuf::from(take_value(name)?));
            }
            "--target" => {
                let value = take_value(name)?;
                cli.target_explicit = true;
                if value.eq_ignore_ascii_case("auto") {
                    cli.target = None;
                } else {
                    match Dialect::from_id(&value) {
                        Some(dialect) => cli.target = Some(dialect),
                        None => {
                            return Err(format!(
                                "invalid target '{}' (expected auto, luau or lua51)",
                                value
                            ))
                        }
                    }
                }
            }
            "--preset" => {
                let value = take_value(name)?;
                match Preset::from_id(&value) {
                    Some(preset) => {
                        cli.preset = preset;
                        cli.preset_explicit = true;
                    }
                    None => {
                        return Err(format!(
                            "invalid preset '{}' (expected lite, standard, advanced or maximum)",
                            value
                        ))
                    }
                }
            }
            "--config" => {
                cli.config = Some(PathBuf::from(take_value(name)?));
            }
            "--seed" => {
                let value = take_value(name)?;
                let seed = value.parse::<u64>().map_err(|_| {
                    format!(
                        "invalid seed '{}' (expected an unsigned 64-bit integer)",
                        value
                    )
                })?;
                cli.seed = Some(seed);
            }
            "--random-seed" => {
                cli.random_seed = true;
            }
            "--intensity" => {
                let value = take_value(name)?;
                match Intensity::from_id(&value) {
                    Some(intensity) => cli.intensity = Some(intensity),
                    None => {
                        return Err(format!(
                            "invalid intensity '{}' (expected low, balanced or high)",
                            value
                        ))
                    }
                }
            }
            "--no-rename" => cli.disable_rename = true,
            "--no-strings" => cli.disable_strings = true,
            "--no-constants" => cli.disable_constants = true,
            "--no-control-flow" => cli.disable_control_flow = true,
            "--no-validate" => cli.no_validate = true,
            "--order" => {
                let value = take_value(name)?;
                let order: Vec<String> = value
                    .split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect();
                if order.is_empty() {
                    return Err("--order requires a comma-separated list of pass ids".to_string());
                }
                cli.order = Some(order);
            }
            "--runs" => {
                let value = take_value(name)?;
                let runs = value.parse::<usize>().map_err(|_| {
                    format!("invalid runs '{}' (expected a positive integer)", value)
                })?;
                if runs == 0 || runs > 1000 {
                    return Err("--runs must be between 1 and 1000".to_string());
                }
                cli.bench_runs = runs;
            }
            "--json" => cli.json = true,
            "--ast" => cli.show_ast = true,
            "-q" | "--quiet" => cli.quiet = true,
            "-v" | "--verbose" => cli.verbose = true,
            "-h" | "--help" => {
                cli.command = Command::Help;
            }
            other => return Err(format!("unknown option '{}'", other)),
        }
    }

    if cli.seed.is_some() && cli.random_seed {
        return Err("--seed and --random-seed cannot be combined".to_string());
    }

    match cli.command {
        Command::Build => {
            if cli.inputs.is_empty() {
                return Err("build requires at least one input file".to_string());
            }
            if cli.output.is_none() && cli.config.is_none() {
                return Err(
                    "build requires an output path (-o <file>) or a --config with output.directory"
                        .to_string(),
                );
            }
            if cli.inputs.len() > 1 {
                if let Some(output) = &cli.output {
                    if output.is_file() {
                        return Err("with multiple inputs -o must be a directory".to_string());
                    }
                }
            }
        }
        Command::Benchmark => {
            if cli.inputs.len() != 1 {
                return Err("benchmark requires exactly one input file".to_string());
            }
            if cli.output.is_some() {
                return Err("benchmark does not accept -o/--output".to_string());
            }
        }
        Command::ConfigInit => {
            if cli.inputs.len() > 1 {
                return Err("config init accepts at most one output path".to_string());
            }
            if cli.inputs.len() == 1 && cli.output.is_some() {
                return Err(
                    "config init accepts a path either positionally or with -o, not both"
                        .to_string(),
                );
            }
        }
        Command::Inspect | Command::Validate => {
            if cli.inputs.is_empty() {
                return Err(format!(
                    "{} requires an input file",
                    if cli.command == Command::Inspect {
                        "inspect"
                    } else {
                        "validate"
                    }
                ));
            }
            if cli.inputs.len() > 1 {
                return Err("exactly one input file is supported for this command".to_string());
            }
            if cli.output.is_some() {
                return Err("this command does not accept -o/--output".to_string());
            }
        }
        Command::Version | Command::Help => {}
    }
    Ok(cli)
}

// ----------------------------------------------------------------------
// Small formatting helpers
// ----------------------------------------------------------------------

fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}

fn print_diagnostics(source: &SourceFile, diagnostics: &[Diagnostic]) {
    let mut stderr = std::io::stderr();
    for diagnostic in diagnostics {
        let _ = writeln!(stderr, "{}", source.render_diagnostic(diagnostic));
    }
}

fn diagnostics_to_json(source: &SourceFile, diagnostics: &[Diagnostic]) -> String {
    let mut items = Vec::new();
    for diagnostic in diagnostics {
        let pos = source.line_col(diagnostic.span.start_usize());
        items.push(format!(
            "{{\"severity\":\"{}\",\"message\":\"{}\",\"line\":{},\"column\":{},\"start\":{},\"end\":{}}}",
            diagnostic.severity.as_str(),
            json_escape(&diagnostic.message),
            pos.line,
            pos.column,
            diagnostic.span.start,
            diagnostic.span.end
        ));
    }
    format!("[{}]", items.join(","))
}

fn print_diagnostics_json(source: &SourceFile, diagnostics: &[Diagnostic]) {
    println!("{}", diagnostics_to_json(source, diagnostics));
}

// ----------------------------------------------------------------------
// AST helpers
// ----------------------------------------------------------------------

fn count_statements(block: &Block) -> usize {
    block
        .stmts
        .iter()
        .map(|stmt| 1 + count_stmt_children(stmt))
        .sum()
}

fn count_stmt_children(stmt: &Stmt) -> usize {
    match &stmt.kind {
        StmtKind::Local { .. }
        | StmtKind::Assign { .. }
        | StmtKind::Call(_)
        | StmtKind::Return { .. }
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::TypeAlias { .. } => 0,
        StmtKind::Do(block) => count_statements(block),
        StmtKind::While { body, .. } => count_statements(body),
        StmtKind::Repeat { body, .. } => count_statements(body),
        StmtKind::NumericFor { body, .. } => count_statements(body),
        StmtKind::GenericFor { body, .. } => count_statements(body),
        StmtKind::If {
            branches,
            else_branch,
        } => {
            let mut total: usize = branches.iter().map(|(_, b)| count_statements(b)).sum();
            if let Some(else_block) = else_branch {
                total += count_statements(else_block);
            }
            total
        }
        StmtKind::FunctionDecl { body, .. } | StmtKind::LocalFunction { body, .. } => {
            count_statements(&body.body)
        }
    }
}

fn source_from_disk(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("cannot read '{}': {}", path.display(), err))
}

// ----------------------------------------------------------------------
// Footer banner (Artex + version)
// ----------------------------------------------------------------------

/// Footer placed at the very bottom of every artifact produced by `artex
/// build`. It always names the tool and its exact version.
fn artex_footer() -> String {
    format!("--[[ Artex v{} ]]", VERSION)
}

/// Assemble the final artifact: the generated code (normalised so the footer
/// starts on its own line) followed by the Artex footer banner.
///
/// This is the single place where the final output is assembled and the
/// footer naming Artex and its exact version is attached.
fn emit_output(source: &str) -> String {
    let mut output = String::with_capacity(source.len() + 32);
    output.push_str(source);
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(&artex_footer());
    output.push('\n');
    output
}

// ----------------------------------------------------------------------
// Configuration + CLI override plumbing
// ----------------------------------------------------------------------

fn load_config(cli: &Cli) -> Result<(ConfigFile, Option<PathBuf>), (u8, String)> {
    match &cli.config {
        Some(path) => {
            let base_dir = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf);
            match ConfigFile::load(path) {
                Ok(config) => Ok((config, base_dir)),
                Err(err) => {
                    let code = match err {
                        ConfigError::Io { .. } => EXIT_IO_ERROR,
                        ConfigError::Parse { .. } | ConfigError::Invalid { .. } => EXIT_USAGE_ERROR,
                    };
                    Err((code, err.to_string()))
                }
            }
        }
        None => Ok((ConfigFile::default(), None)),
    }
}

fn cli_overrides(cli: &Cli) -> Overrides {
    let target = if cli.target_explicit {
        Some(match cli.target {
            Some(Dialect::Lua51) => Target::Lua51,
            Some(Dialect::Luau) => Target::Luau,
            None => Target::Auto,
        })
    } else {
        None
    };
    Overrides {
        target,
        preset: if cli.preset_explicit {
            Some(cli.preset)
        } else {
            None
        },
        intensity: cli.intensity,
        seed: cli.seed,
        random_seed: cli.random_seed,
        disable_rename: cli.disable_rename,
        disable_strings: cli.disable_strings,
        disable_constants: cli.disable_constants,
        disable_control_flow: cli.disable_control_flow,
        validation_enabled: if cli.no_validate { Some(false) } else { None },
        order: cli.order.clone(),
    }
}

// ----------------------------------------------------------------------
// Commands
// ----------------------------------------------------------------------

fn cmd_version(cli: &Cli) -> u8 {
    if cli.json {
        println!(
            "{{\"name\":\"Artex\",\"version\":\"{}\",\"targets\":[\"luau\",\"lua51\"]}}",
            VERSION
        );
    } else {
        println!("Artex v{}", VERSION);
    }
    EXIT_OK
}

fn cmd_help() -> u8 {
    println!(
        "Artex v{} — Lua & Luau obfuscator\n\
         \n\
         USAGE:\n\
         \x20 artex build <input...> [OPTIONS]\n\
         \x20 artex benchmark <input> [OPTIONS]\n\
         \x20 artex config init [path]\n\
         \x20 artex inspect <input> [OPTIONS]\n\
         \x20 artex validate <input> [OPTIONS]\n\
         \x20 artex version\n\
         \n\
         COMMANDS:\n\
         \x20 build        Obfuscate Lua/Luau files with the configured protection profile\n\
         \x20 benchmark    Measure compile time, per-pass time, size, heap peak and execution\n\
         \x20 config init  Write the documented default TOML configuration file\n\
         \x20 inspect      Parse and analyze a file, printing compiler statistics\n\
         \x20 validate     Check a file for syntax and semantic errors\n\
         \x20 version      Print version information\n\
         \n\
         OPTIONS:\n\
         \x20 -o, --output <path>     Output file (or directory for multiple inputs)\n\
         \x20 --config <path>         TOML configuration file\n\
         \x20 --target <dialect>      auto, luau, or lua51 (overrides config)\n\
         \x20 --preset <name>         lite (default), standard, advanced, maximum\n\
         \x20 --seed <u64>            Fixed build seed for reproducible output\n\
         \x20 --random-seed           Use a fresh OS random seed for this build\n\
         \x20 --intensity <level>     low, balanced or high\n\
         \x20 --no-rename             Disable local identifier renaming\n\
         \x20 --no-strings            Disable string protection\n\
         \x20 --no-constants          Disable constant protection\n\
         \x20 --no-control-flow       Disable control-flow transformations\n\
         \x20 --no-validate           Skip validation of the generated artifact\n\
         \x20 --order <a,b,c>         Explicit pass order (dependencies still enforced)\n\
         \x20 --runs <n>              (benchmark) repetitions per preset, for compile medians and execution means (default 3)\n\
         \x20 --json                  Machine-readable JSON output\n\
         \x20 --ast                   (inspect) Dump the abstract syntax tree\n\
         \x20 -q, --quiet             Suppress informational output\n\
         \x20 -v, --verbose           Extra informational output\n\
         \x20 -h, --help              Show this help\n\
         \n\
         Every artifact produced by `artex build` ends with the footer\n\
         `--[[ Artex vVERSION ]]`.",
        VERSION
    );
    EXIT_OK
}

fn cmd_config_init(cli: &Cli) -> u8 {
    let target = cli.output.clone().or_else(|| cli.inputs.first().cloned());
    match target {
        Some(path) => {
            if path.exists() {
                eprintln!(
                    "error: '{}' already exists; refusing to overwrite it",
                    path.display()
                );
                return EXIT_IO_ERROR;
            }
            if let Err(err) = fs::write(&path, DEFAULT_TEMPLATE) {
                eprintln!("error: cannot write '{}': {}", path.display(), err);
                return EXIT_IO_ERROR;
            }
            if !cli.quiet {
                println!("Wrote Artex configuration to {}", path.display());
            }
            EXIT_OK
        }
        None => {
            print!("{}", DEFAULT_TEMPLATE);
            EXIT_OK
        }
    }
}

fn transformation_summary(
    preset: Preset,
    reports: &[artex_transformations::PassReport],
) -> Vec<String> {
    let mut summary: Vec<String> = BASE_TRANSFORMATIONS
        .iter()
        .map(|name| name.to_string())
        .collect();
    // Reports are already in execution order (control flow, constants,
    // strings, rename); `rename` is represented by `identifier_renaming`.
    for report in reports {
        if !report.changed || report.id == artex_transformations::RENAME_PASS_ID {
            continue;
        }
        let already_listed = summary.iter().any(|entry| entry == &report.id);
        if !already_listed {
            summary.push(report.id.clone());
        }
    }
    let _ = preset;
    summary
}

struct BuildResult {
    input: PathBuf,
    output: PathBuf,
    dialect: Dialect,
    source_bytes: usize,
    output_bytes: usize,
    preset: Preset,
    seed: u64,
    renamed_symbols: u64,
    transformations: Vec<String>,
}

fn cmd_build(cli: &Cli) -> u8 {
    let (config, base_dir) = match load_config(cli) {
        Ok(value) => value,
        Err((code, message)) => {
            eprintln!("error: {}", message);
            return code;
        }
    };
    let overrides = cli_overrides(cli);
    let resolved = match resolve(&config, &overrides, base_dir.as_deref()) {
        Ok(resolved) => resolved,
        Err(err) => {
            eprintln!("error: {}", err);
            return EXIT_USAGE_ERROR;
        }
    };
    let output_arg = match cli
        .output
        .clone()
        .or_else(|| resolved.output.directory.clone())
    {
        Some(output) => output,
        None => {
            eprintln!(
                "error: build requires an output path (-o <file>) or output.directory in the configuration"
            );
            return EXIT_USAGE_ERROR;
        }
    };

    let seed = match resolved.seed {
        SeedChoice::Fixed(seed) => seed,
        SeedChoice::Random => match Seed::random() {
            Ok(seed) => seed,
            Err(err) => {
                eprintln!("error: cannot obtain a random seed: {}", err);
                return EXIT_IO_ERROR;
            }
        },
    };

    // Validate the pipeline once so configuration errors (for example an
    // unsatisfiable `order`) fail before any input is processed.
    if let Err(err) = Pipeline::from_config(Dialect::Lua51, seed, &resolved.transforms) {
        eprintln!("error: invalid transformation configuration: {}", err);
        return EXIT_USAGE_ERROR;
    }

    let multiple = cli.inputs.len() > 1
        || output_arg.is_dir()
        || (cli.output.is_none() && resolved.output.directory.is_some());
    if multiple && !output_arg.exists() {
        if let Err(err) = fs::create_dir_all(&output_arg) {
            eprintln!(
                "error: cannot create output directory '{}': {}",
                output_arg.display(),
                err
            );
            return EXIT_IO_ERROR;
        }
    }

    let mut results: Vec<BuildResult> = Vec::new();
    let mut had_errors = false;
    let mut had_io_errors = false;

    for input in &cli.inputs {
        let input_display = input.display().to_string();
        if cli.verbose && !cli.quiet && !cli.json {
            eprintln!("[INFO] Loading source '{}'...", input_display);
        }
        let source_text = match source_from_disk(input) {
            Ok(text) => text,
            Err(message) => {
                eprintln!("error: {}", message);
                had_io_errors = true;
                continue;
            }
        };
        let source = SourceFile::from_path(input, source_text.clone());

        let dialect = resolved
            .target
            .unwrap_or_else(|| artex_parser::detect_dialect(&source_text));
        let parsed = parse(&source_text, dialect);
        let mut diagnostics = parsed.diagnostics.clone();
        let model = analyze(&parsed.chunk, dialect);
        diagnostics.extend(model.diagnostics.iter().cloned());

        if has_errors(&diagnostics) {
            had_errors = true;
            if cli.json {
                print_diagnostics_json(&source, &diagnostics);
            } else {
                print_diagnostics(&source, &diagnostics);
                eprintln!("error: compilation of '{}' failed", input_display);
            }
            continue;
        }

        let mut pipeline = match Pipeline::from_config(dialect, seed, &resolved.transforms) {
            Ok(pipeline) => pipeline,
            Err(err) => {
                eprintln!("error: invalid transformation configuration: {}", err);
                return EXIT_USAGE_ERROR;
            }
        };
        let run = match pipeline.run(parsed.chunk) {
            Ok(run) => run,
            Err(err) => {
                had_errors = true;
                if cli.json {
                    let diagnostic = Diagnostic::error(
                        format!("transformation failed: {}", err),
                        artex_diagnostics::Span::new(0, 0),
                    );
                    print_diagnostics_json(&source, &[diagnostic]);
                } else {
                    eprintln!(
                        "error: transformation of '{}' failed: {}",
                        input_display, err
                    );
                }
                continue;
            }
        };
        let renamed_symbols = run
            .report(artex_transformations::RENAME_PASS_ID)
            .and_then(|report| report.metrics.get("renamed_symbols").copied())
            .unwrap_or(0);
        let transformations = transformation_summary(resolved.preset, &run.reports);

        let generated = artex_codegen::generate(&run.program.chunk, dialect);
        let artifact = emit_output(&generated);

        // Validate the artifact we just produced so an internal codegen bug
        // is caught before the file is written.
        if resolved.validation.enabled {
            let reparse = parse(&artifact, dialect);
            let mut output_diagnostics = reparse.diagnostics;
            if resolved.validation.check_semantics {
                let reanalyze = analyze(&reparse.chunk, dialect);
                output_diagnostics.extend(reanalyze.diagnostics);
            }
            if has_errors(&output_diagnostics) {
                had_errors = true;
                let output_source =
                    SourceFile::new(format!("{} (generated output)", source.name), artifact);
                if cli.json {
                    print_diagnostics_json(&output_source, &output_diagnostics);
                } else {
                    eprintln!(
                        "error: internal validation failed for generated output of '{}'",
                        input_display
                    );
                    print_diagnostics(&output_source, &output_diagnostics);
                }
                continue;
            }
        }

        if !cli.quiet && !cli.json {
            println!("[INFO] Loading source...");
            println!("[INFO] Target: {}", dialect.display_name());
            println!("[INFO] Parsing completed");
            println!("[INFO] Semantic analysis completed");
            println!(
                "[INFO] Preset: {} (seed {}, intensity {})",
                resolved.preset.display_name(),
                seed.0,
                resolved.transforms.intensity.id()
            );
            println!("[INFO] Applying transformations");
            if cli.verbose {
                for report in &run.reports {
                    let metrics: Vec<String> = report
                        .metrics
                        .iter()
                        .map(|(key, value)| format!("{}={}", key, value))
                        .collect();
                    println!(
                        "[INFO] Pass {}: {}us, {}{}",
                        report.id,
                        report.duration.as_micros(),
                        if report.changed { "changed" } else { "no-op" },
                        if metrics.is_empty() {
                            String::new()
                        } else {
                            format!(" [{}]", metrics.join(", "))
                        }
                    );
                }
                println!(
                    "[INFO] Identifier renaming: {} local symbol(s)",
                    renamed_symbols
                );
            }
            println!("[INFO] Generating protected output");
            if resolved.validation.enabled {
                println!("[INFO] Validation completed");
            }
        }

        let output_path = if multiple {
            let file_name = input
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("output.lua"));
            output_arg.join(file_name)
        } else {
            output_arg.clone()
        };
        if let Err(err) = fs::write(&output_path, artifact.as_bytes()) {
            eprintln!("error: cannot write '{}': {}", output_path.display(), err);
            had_io_errors = true;
            continue;
        }
        results.push(BuildResult {
            input: input.clone(),
            output: output_path,
            dialect,
            source_bytes: source_text.len(),
            output_bytes: artifact.len(),
            preset: resolved.preset,
            seed: seed.0,
            renamed_symbols,
            transformations,
        });
    }

    let exit = if had_io_errors {
        EXIT_IO_ERROR
    } else if had_errors {
        EXIT_COMPILATION_ERROR
    } else {
        EXIT_OK
    };

    if cli.json {
        let items: Vec<String> = results
            .iter()
            .map(|r| {
                format!(
                    "{{\"input\":\"{}\",\"output\":\"{}\",\"dialect\":\"{}\",\"source_bytes\":{},\"output_bytes\":{},\"preset\":\"{}\",\"renamed_symbols\":{},\"transformations\":\"{}\",\"seed\":{},\"footer\":\"{}\"}}",
                    json_escape(&r.input.display().to_string()),
                    json_escape(&r.output.display().to_string()),
                    r.dialect.id(),
                    r.source_bytes,
                    r.output_bytes,
                    r.preset.id(),
                    r.renamed_symbols,
                    r.transformations.join(","),
                    r.seed,
                    json_escape(&artex_footer())
                )
            })
            .collect();
        println!(
            "{{\"ok\":{},\"results\":[{}]}}",
            exit == EXIT_OK,
            items.join(",")
        );
        return exit;
    }

    if cli.quiet {
        return exit;
    }

    for result in &results {
        println!();
        println!("Compilation successful.");
        println!();
        println!("Source size:  {}", format_size(result.source_bytes));
        println!("Output size:  {}", format_size(result.output_bytes));
        println!("Preset:       {}", result.preset.display_name());
        println!("Seed:         {}", result.seed);
        println!("Target:       {}", result.dialect.display_name());
        println!("Output:       {}", result.output.display());
        println!("Obfuscation:  {}", result.transformations.join(", "));
        println!("Footer:       {}", artex_footer());
    }
    exit
}

struct AnalysisSummary {
    lines: usize,
    bytes: usize,
    tokens: usize,
    top_level_statements: usize,
    total_statements: usize,
    functions: usize,
    scopes: usize,
    symbols: usize,
    locals: usize,
    captured: usize,
    upvalues: usize,
    references: usize,
}

fn summarize(
    source_text: &str,
    source: &SourceFile,
    dialect: Dialect,
    model: &SemanticModel,
    parsed: &artex_parser::ParseOutput,
) -> AnalysisSummary {
    let tokens = lex(source_text, dialect).tokens.len();
    let locals = model
        .symbols
        .iter()
        .filter(|s| !matches!(s.kind, artex_semantic::SymbolKind::ImplicitSelf))
        .count();
    AnalysisSummary {
        lines: source.line_count(),
        bytes: source_text.len(),
        tokens,
        top_level_statements: parsed.chunk.block.stmts.len(),
        total_statements: count_statements(&parsed.chunk.block),
        functions: model.function_count,
        scopes: model.scopes.len(),
        symbols: model.symbols.len(),
        locals,
        captured: model.symbols.iter().filter(|s| s.captured).count(),
        upvalues: model.upvalue_count(),
        references: model.references.len(),
    }
}

fn cmd_inspect(cli: &Cli) -> u8 {
    let input = &cli.inputs[0];
    let source_text = match source_from_disk(input) {
        Ok(text) => text,
        Err(message) => {
            eprintln!("error: {}", message);
            return EXIT_IO_ERROR;
        }
    };
    let source = SourceFile::from_path(input, source_text.clone());
    let dialect = cli
        .target
        .unwrap_or_else(|| artex_parser::detect_dialect(&source_text));
    let parsed = parse(&source_text, dialect);
    let model = analyze(&parsed.chunk, dialect);
    let mut diagnostics = parsed.diagnostics.clone();
    diagnostics.extend(model.diagnostics.iter().cloned());

    let summary = summarize(&source_text, &source, dialect, &model, &parsed);
    let globals = model.global_names();
    let failed = has_errors(&diagnostics);

    if cli.json {
        let globals_json: Vec<String> = globals
            .iter()
            .map(|g| format!("\"{}\"", json_escape(g)))
            .collect();
        println!(
            "{{\"file\":\"{}\",\"dialect\":\"{}\",\"lines\":{},\"bytes\":{},\"tokens\":{},\"top_level_statements\":{},\"total_statements\":{},\"functions\":{},\"scopes\":{},\"symbols\":{},\"locals\":{},\"captured\":{},\"upvalues\":{},\"references\":{},\"globals\":[{}],\"diagnostics\":{}}}",
            json_escape(&source.name),
            dialect.id(),
            summary.lines,
            summary.bytes,
            summary.tokens,
            summary.top_level_statements,
            summary.total_statements,
            summary.functions,
            summary.scopes,
            summary.symbols,
            summary.locals,
            summary.captured,
            summary.upvalues,
            summary.references,
            globals_json.join(","),
            diagnostics_to_json(&source, &diagnostics)
        );
        return if failed {
            EXIT_COMPILATION_ERROR
        } else {
            EXIT_OK
        };
    }

    if failed {
        print_diagnostics(&source, &diagnostics);
        eprintln!("error: '{}' could not be analyzed", source.name);
        return EXIT_COMPILATION_ERROR;
    }

    println!("File:             {}", source.name);
    println!("Target:           {}", dialect.display_name());
    println!("Lines:            {}", summary.lines);
    println!("Size:             {}", format_size(summary.bytes));
    println!("Tokens:           {}", summary.tokens);
    println!(
        "Statements:       {} ({} top-level)",
        summary.total_statements, summary.top_level_statements
    );
    println!("Functions:        {}", summary.functions);
    println!("Scopes:           {}", summary.scopes);
    println!("Symbols:          {}", summary.symbols);
    println!("Captured locals:  {}", summary.captured);
    println!("Upvalues:         {}", summary.upvalues);
    println!("References:       {}", summary.references);
    println!("Globals used:     {}", globals.len());
    if !globals.is_empty() {
        println!("Global names:     {}", globals.join(", "));
    }
    if !diagnostics.is_empty() {
        print_diagnostics(&source, &diagnostics);
    }
    if cli.show_ast {
        println!();
        println!("{:#?}", parsed.chunk);
    }
    EXIT_OK
}

fn cmd_validate(cli: &Cli) -> u8 {
    let input = &cli.inputs[0];
    let source_text = match source_from_disk(input) {
        Ok(text) => text,
        Err(message) => {
            eprintln!("error: {}", message);
            return EXIT_IO_ERROR;
        }
    };
    let source = SourceFile::from_path(input, source_text.clone());
    let dialect = cli
        .target
        .unwrap_or_else(|| artex_parser::detect_dialect(&source_text));
    let parsed = parse(&source_text, dialect);
    let model = analyze(&parsed.chunk, dialect);
    let mut diagnostics = parsed.diagnostics.clone();
    diagnostics.extend(model.diagnostics.iter().cloned());
    let failed = has_errors(&diagnostics);

    if cli.json {
        println!(
            "{{\"file\":\"{}\",\"dialect\":\"{}\",\"valid\":{},\"diagnostics\":{}}}",
            json_escape(&source.name),
            dialect.id(),
            !failed,
            diagnostics_to_json(&source, &diagnostics)
        );
        return if failed {
            EXIT_COMPILATION_ERROR
        } else {
            EXIT_OK
        };
    }

    if !diagnostics.is_empty() {
        print_diagnostics(&source, &diagnostics);
    }
    if failed {
        if !cli.quiet {
            eprintln!(
                "Validation failed: '{}' ({})",
                source.name,
                dialect.display_name()
            );
        }
        EXIT_COMPILATION_ERROR
    } else {
        if !cli.quiet {
            println!(
                "Validation successful: '{}' ({}, {} lines)",
                source.name,
                dialect.display_name(),
                source.line_count()
            );
        }
        EXIT_OK
    }
}

fn cmd_benchmark(cli: &Cli) -> u8 {
    let (config, base_dir) = match load_config(cli) {
        Ok(value) => value,
        Err((code, message)) => {
            eprintln!("error: {}", message);
            return code;
        }
    };
    benchmark::run(cli, &config, base_dir.as_deref())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("error: {}", message);
            eprintln!("Run 'artex help' for usage.");
            return ExitCode::from(EXIT_USAGE_ERROR);
        }
    };
    let code = match cli.command {
        Command::Build => cmd_build(&cli),
        Command::Benchmark => cmd_benchmark(&cli),
        Command::ConfigInit => cmd_config_init(&cli),
        Command::Inspect => cmd_inspect(&cli),
        Command::Validate => cmd_validate(&cli),
        Command::Version => cmd_version(&cli),
        Command::Help => cmd_help(),
    };
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_build_command() {
        let cli = parse_args(&args(&[
            "build", "in.lua", "-o", "out.lua", "--preset", "advanced", "--target", "luau", "-v",
        ]))
        .unwrap();
        assert_eq!(cli.command, Command::Build);
        assert_eq!(cli.inputs, vec![PathBuf::from("in.lua")]);
        assert_eq!(cli.output, Some(PathBuf::from("out.lua")));
        assert_eq!(cli.preset, Preset::Advanced);
        assert!(cli.preset_explicit);
        assert_eq!(cli.target, Some(Dialect::Luau));
        assert!(cli.verbose);
    }

    #[test]
    fn parses_inline_option_values() {
        let cli = parse_args(&args(&[
            "build",
            "a.lua",
            "--output=b.lua",
            "--target=auto",
            "--preset=lite",
        ]))
        .unwrap();
        assert_eq!(cli.output, Some(PathBuf::from("b.lua")));
        assert_eq!(cli.target, None);
        assert!(cli.target_explicit);
        assert_eq!(cli.preset, Preset::Lite);
        assert!(cli.preset_explicit);
    }

    #[test]
    fn defaults_without_flags_are_lite_and_not_explicit() {
        let cli = parse_args(&args(&["build", "a.lua", "-o", "b.lua"])).unwrap();
        assert_eq!(cli.preset, Preset::Lite);
        assert!(!cli.preset_explicit);
        assert!(!cli.target_explicit);
        assert_eq!(cli.bench_runs, 3);
    }

    #[test]
    fn parses_phase3_options() {
        let cli = parse_args(&args(&[
            "build",
            "a.lua",
            "-o",
            "b.lua",
            "--config",
            "artex.toml",
            "--seed",
            "42",
            "--intensity",
            "high",
            "--no-rename",
            "--no-strings",
            "--no-constants",
            "--no-control-flow",
            "--no-validate",
            "--order",
            "string_protection,rename",
            "--json",
        ]))
        .unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("artex.toml")));
        assert_eq!(cli.seed, Some(42));
        assert_eq!(cli.intensity, Some(Intensity::High));
        assert!(cli.disable_rename);
        assert!(cli.disable_strings);
        assert!(cli.disable_constants);
        assert!(cli.disable_control_flow);
        assert!(cli.no_validate);
        assert_eq!(
            cli.order,
            Some(vec!["string_protection".to_string(), "rename".to_string()])
        );
        assert!(cli.json);
    }

    #[test]
    fn parses_config_init_and_benchmark_commands() {
        let cli = parse_args(&args(&["config", "init", "artex.toml"])).unwrap();
        assert_eq!(cli.command, Command::ConfigInit);
        assert_eq!(cli.inputs, vec![PathBuf::from("artex.toml")]);

        let cli = parse_args(&args(&[
            "benchmark",
            "a.lua",
            "--preset",
            "maximum",
            "--runs",
            "2",
        ]))
        .unwrap();
        assert_eq!(cli.command, Command::Benchmark);
        assert_eq!(cli.preset, Preset::Maximum);
        assert_eq!(cli.bench_runs, 2);

        assert!(parse_args(&args(&["config"])).is_err());
        assert!(parse_args(&args(&["config", "show"])).is_err());
    }

    #[test]
    fn rejects_bad_usage() {
        assert!(parse_args(&args(&[])).is_err());
        assert!(parse_args(&args(&["frobnicate"])).is_err());
        assert!(parse_args(&args(&["build", "a.lua"])).is_err());
        assert!(parse_args(&args(&[
            "build", "a.lua", "-o", "b.lua", "--preset", "ultra"
        ]))
        .is_err());
        assert!(parse_args(&args(&[
            "build", "a.lua", "-o", "b.lua", "--target", "lua54"
        ]))
        .is_err());
        assert!(parse_args(&args(&["validate", "a.lua", "-o", "b.lua"])).is_err());
        assert!(parse_args(&args(&["inspect"])).is_err());
        assert!(parse_args(&args(&["build", "a.lua", "-o", "b.lua", "--seed", "nope"])).is_err());
        assert!(parse_args(&args(&[
            "build",
            "a.lua",
            "-o",
            "b.lua",
            "--seed",
            "1",
            "--random-seed"
        ]))
        .is_err());
        assert!(parse_args(&args(&[
            "build",
            "a.lua",
            "-o",
            "b.lua",
            "--intensity",
            "turbo"
        ]))
        .is_err());
        assert!(parse_args(&args(&["benchmark", "a.lua", "--runs", "0"])).is_err());
        assert!(parse_args(&args(&["benchmark", "a.lua", "-o", "b.lua"])).is_err());
    }

    #[test]
    fn footer_contains_artex_and_version() {
        let footer = artex_footer();
        assert_eq!(footer, format!("--[[ Artex v{} ]]", VERSION));
    }

    #[test]
    fn emit_output_places_footer_at_the_bottom() {
        let output = emit_output("print('hi')\n");
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(lines[0], "print('hi')");
        assert_eq!(*lines.last().unwrap(), artex_footer());
        assert!(output.ends_with('\n'));

        // Source without trailing newline still gets the footer on its own line.
        let output = emit_output("print('hi')");
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(
            lines,
            vec![
                "print('hi')",
                &format!("--[[ Artex v{} ]]", VERSION).as_str()
            ]
        );

        // Empty source yields only the footer (plus newline).
        let output = emit_output("");
        assert_eq!(output, format!("--[[ Artex v{} ]]\n", VERSION));
    }

    #[test]
    fn json_escape_handles_special_characters() {
        assert_eq!(json_escape("a\"b\\c\n\t"), "a\\\"b\\\\c\\n\\t");
    }

    #[test]
    fn counts_nested_statements() {
        let parsed = parse(
            "local x = 1\nif x then\n  local y = 2\n  for i = 1, 2 do print(i) end\nend\n",
            Dialect::Lua51,
        );
        assert_eq!(count_statements(&parsed.chunk.block), 5);
    }

    #[test]
    fn default_template_parses_to_a_valid_configuration() {
        let config = ConfigFile::parse(DEFAULT_TEMPLATE).unwrap();
        let resolved = resolve(&config, &Overrides::default(), None).unwrap();
        assert_eq!(resolved.preset, Preset::Standard);
    }
}
