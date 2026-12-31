//! `artex benchmark` — real compilation and execution measurements.
//!
//! For every requested preset the command parses, analyses, transforms,
//! generates and validates the input from scratch, timing each stage and every
//! transformation pass. It also records the peak heap growth during
//! compilation (through the counting global allocator) and, when a compatible
//! interpreter is found on `PATH`, compares execution time and observable
//! stdout of the original and protected programs.
//!
//! No protection percentage is estimated or reported: only measured values.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use artex_config::{resolve, ConfigFile, Overrides};
use artex_diagnostics::{has_errors, Dialect};
use artex_parser::parse;
use artex_semantic::analyze;
use artex_transformations::{Pipeline, Preset, Seed};

use crate::{alloc, emit_output, json_escape, Cli, EXIT_COMPILATION_ERROR, EXIT_IO_ERROR, EXIT_OK};

struct PassMeasurement {
    id: String,
    changed: bool,
    duration_us: u128,
    metrics: Vec<(String, u64)>,
}

struct ExecutionMeasurement {
    interpreter: String,
    runs: usize,
    original_us: u128,
    protected_us: u128,
    equivalent: bool,
    note: Option<String>,
}

struct PresetMeasurement {
    preset: Preset,
    seed: u64,
    preset_explicit: bool,
    source_bytes: usize,
    output_bytes: usize,
    parse_us: u128,
    analysis_us: u128,
    pipeline_us: u128,
    codegen_us: u128,
    validate_us: u128,
    total_us: u128,
    heap_peak_bytes: usize,
    passes: Vec<PassMeasurement>,
    execution: Option<ExecutionMeasurement>,
    execution_note: Option<String>,
    /// Kept for the test helper that inspects generated artifacts.
    #[cfg_attr(not(test), allow(dead_code))]
    artifact: String,
}

fn micros(duration: Duration) -> u128 {
    duration.as_micros()
}

fn find_interpreter(dialect: Dialect) -> Option<String> {
    let candidates: &[&str] = match dialect {
        Dialect::Lua51 => &["lua5.1", "lua51", "lua", "lua5.4", "lua5.3", "luajit"],
        Dialect::Luau => &["luau"],
    };
    for candidate in candidates {
        let probe = Command::new(candidate).arg("-v").output();
        if probe.is_ok() {
            return Some((*candidate).to_string());
        }
    }
    None
}

fn run_script(interpreter: &str, script: &Path) -> std::io::Result<std::process::Output> {
    Command::new(interpreter).arg(script).output()
}

fn temp_script_path(tag: &str, extension: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "artex_bench_{}_{}.{}",
        std::process::id(),
        tag,
        extension
    ));
    path
}

fn measure_execution(
    dialect: Dialect,
    source: &str,
    artifact: &str,
    runs: usize,
) -> (Option<ExecutionMeasurement>, Option<String>) {
    let Some(interpreter) = find_interpreter(dialect) else {
        let reason = match dialect {
            Dialect::Lua51 => "no Lua interpreter found on PATH",
            Dialect::Luau => "no Luau interpreter found on PATH",
        };
        return (None, Some(reason.to_string()));
    };
    let extension = match dialect {
        Dialect::Lua51 => "lua",
        Dialect::Luau => "luau",
    };
    let original_path = temp_script_path("original", extension);
    let protected_path = temp_script_path("protected", extension);

    let cleanup = |paths: &[&Path]| {
        for path in paths {
            let _ = fs::remove_file(path);
        }
    };

    if let Err(err) = fs::write(&original_path, source) {
        cleanup(&[&original_path]);
        return (
            None,
            Some(format!("cannot write temporary benchmark script: {}", err)),
        );
    }
    if let Err(err) = fs::write(&protected_path, artifact) {
        cleanup(&[&original_path, &protected_path]);
        return (
            None,
            Some(format!("cannot write temporary benchmark script: {}", err)),
        );
    }

    let original_probe = match run_script(&interpreter, &original_path) {
        Ok(output) => output,
        Err(err) => {
            cleanup(&[&original_path, &protected_path]);
            return (
                None,
                Some(format!("failed to start '{}': {}", interpreter, err)),
            );
        }
    };
    if !original_probe.status.success() {
        cleanup(&[&original_path, &protected_path]);
        return (
            None,
            Some(format!(
                "original program exited with {} under '{}'",
                original_probe.status, interpreter
            )),
        );
    }

    let iterations = runs.max(1);
    let mut original_total = Duration::ZERO;
    let mut protected_total = Duration::ZERO;
    let mut equivalent = true;
    let mut note = None;

    for _ in 0..iterations {
        let started = Instant::now();
        let original_run = run_script(&interpreter, &original_path);
        original_total += started.elapsed();
        let started = Instant::now();
        let protected_run = run_script(&interpreter, &protected_path);
        protected_total += started.elapsed();

        match (original_run, protected_run) {
            (Ok(original), Ok(protected)) => {
                if !protected.status.success() || original.stdout != protected.stdout {
                    equivalent = false;
                    note = Some(format!(
                        "protected run status={} stdout_equal={}",
                        protected.status,
                        original.stdout == protected.stdout
                    ));
                }
            }
            (Err(err), _) | (_, Err(err)) => {
                equivalent = false;
                note = Some(format!("execution failed: {}", err));
            }
        }
    }

    cleanup(&[&original_path, &protected_path]);

    (
        Some(ExecutionMeasurement {
            interpreter,
            runs: iterations,
            original_us: original_total.as_micros() / iterations as u128,
            protected_us: protected_total.as_micros() / iterations as u128,
            equivalent,
            note,
        }),
        None,
    )
}

fn median(values: &mut [u128]) -> u128 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    values[values.len() / 2]
}

/// One preset to measure against a source file and resolved configuration.
struct MeasureJob<'a> {
    preset: Preset,
    explicit: bool,
    source: &'a str,
    dialect: Dialect,
    config: &'a ConfigFile,
    seed: u64,
    runs: usize,
    base_dir: Option<&'a Path>,
}

type PassMeta = (String, bool, Vec<(String, u64)>);

fn measure_preset(job: MeasureJob<'_>) -> Result<PresetMeasurement, String> {
    let MeasureJob {
        preset,
        explicit,
        source,
        dialect,
        config,
        seed,
        runs,
        base_dir,
    } = job;
    let overrides = Overrides {
        preset: Some(preset),
        seed: Some(seed),
        ..Overrides::default()
    };
    let resolved = resolve(config, &overrides, base_dir).map_err(|err| err.to_string())?;

    // Compilation is repeated `runs` times from scratch (fresh parse, fresh
    // pipeline) and every timing is the median of those runs, which keeps one
    // noisy sample from dominating the report. The artifact, pass metadata and
    // metrics are taken from the first run; they are deterministic for a fixed
    // seed.
    let iterations = runs.max(1);
    let mut parse_samples = Vec::with_capacity(iterations);
    let mut analysis_samples = Vec::with_capacity(iterations);
    let mut pipeline_samples = Vec::with_capacity(iterations);
    let mut codegen_samples = Vec::with_capacity(iterations);
    let mut validate_samples = Vec::with_capacity(iterations);
    let mut total_samples = Vec::with_capacity(iterations);
    let mut pass_samples: Vec<Vec<u128>> = Vec::new();
    let mut pass_meta: Option<Vec<PassMeta>> = None;
    let mut heap_peak_bytes = 0usize;
    let mut artifact = String::new();

    for _ in 0..iterations {
        alloc::reset_peak();
        let total_started = Instant::now();

        let started = Instant::now();
        let parsed = parse(source, dialect);
        parse_samples.push(micros(started.elapsed()));
        let mut diagnostics = parsed.diagnostics.clone();

        let started = Instant::now();
        let model = analyze(&parsed.chunk, dialect);
        analysis_samples.push(micros(started.elapsed()));
        diagnostics.extend(model.diagnostics.iter().cloned());
        if has_errors(&diagnostics) {
            return Err(format!(
                "input does not compile for target '{}'",
                dialect.display_name()
            ));
        }

        let started = Instant::now();
        let mut pipeline =
            Pipeline::from_config(dialect, Seed::from_u64(seed), &resolved.transforms)
                .map_err(|err| err.to_string())?;
        let run = pipeline.run(parsed.chunk).map_err(|err| err.to_string())?;
        pipeline_samples.push(micros(started.elapsed()));

        if pass_samples.is_empty() {
            pass_samples = vec![Vec::with_capacity(iterations); run.reports.len()];
            pass_meta = Some(
                run.reports
                    .iter()
                    .map(|report| {
                        (
                            report.id.clone(),
                            report.changed,
                            report
                                .metrics
                                .iter()
                                .map(|(key, value)| (key.clone(), *value))
                                .collect(),
                        )
                    })
                    .collect(),
            );
        }
        for (slot, report) in pass_samples.iter_mut().zip(&run.reports) {
            slot.push(micros(report.duration));
        }

        let started = Instant::now();
        let generated = artex_codegen::generate(&run.program.chunk, dialect);
        artifact = emit_output(&generated);
        codegen_samples.push(micros(started.elapsed()));

        let started = Instant::now();
        if resolved.validation.enabled {
            let reparsed = parse(&artifact, dialect);
            let mut output_diagnostics = reparsed.diagnostics;
            if resolved.validation.check_semantics {
                let reanalyzed = analyze(&reparsed.chunk, dialect);
                output_diagnostics.extend(reanalyzed.diagnostics);
            }
            if has_errors(&output_diagnostics) {
                return Err("internal validation of generated output failed".to_string());
            }
        }
        validate_samples.push(micros(started.elapsed()));
        total_samples.push(micros(total_started.elapsed()));
        heap_peak_bytes = heap_peak_bytes.max(alloc::peak_delta_bytes());
    }

    let passes: Vec<PassMeasurement> = pass_meta
        .unwrap_or_default()
        .into_iter()
        .zip(pass_samples.iter_mut())
        .map(|((id, changed, metrics), samples)| PassMeasurement {
            id,
            changed,
            duration_us: median(samples),
            metrics,
        })
        .collect();

    let parse_us = median(&mut parse_samples);
    let analysis_us = median(&mut analysis_samples);
    let pipeline_us = median(&mut pipeline_samples);
    let codegen_us = median(&mut codegen_samples);
    let validate_us = median(&mut validate_samples);
    let total_us = median(&mut total_samples);

    let (execution, execution_note) = measure_execution(dialect, source, &artifact, runs);

    Ok(PresetMeasurement {
        preset,
        seed,
        preset_explicit: explicit,
        source_bytes: source.len(),
        output_bytes: artifact.len(),
        parse_us,
        analysis_us,
        pipeline_us,
        codegen_us,
        validate_us,
        total_us,
        heap_peak_bytes,
        passes,
        execution,
        execution_note,
        artifact,
    })
}

fn ratio(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        0.0
    } else {
        numerator as f64 / denominator as f64
    }
}

fn measurement_to_json(measurement: &PresetMeasurement) -> String {
    let mut json = String::new();
    let _ = write!(
        json,
        "{{\"preset\":\"{}\",\"seed\":{},\"source_bytes\":{},\"output_bytes\":{},\"size_ratio\":{:.3},",
        measurement.preset.id(),
        measurement.seed,
        measurement.source_bytes,
        measurement.output_bytes,
        ratio(measurement.output_bytes, measurement.source_bytes)
    );
    let _ = write!(
        json,
        "\"compile\":{{\"parse_us\":{},\"analysis_us\":{},\"pipeline_us\":{},\"codegen_us\":{},\"validate_us\":{},\"total_us\":{},\"heap_peak_bytes\":{}}},",
        measurement.parse_us,
        measurement.analysis_us,
        measurement.pipeline_us,
        measurement.codegen_us,
        measurement.validate_us,
        measurement.total_us,
        measurement.heap_peak_bytes
    );
    let passes: Vec<String> = measurement
        .passes
        .iter()
        .map(|pass| {
            let metrics: Vec<String> = pass
                .metrics
                .iter()
                .map(|(key, value)| format!("\"{}\":{}", json_escape(key), value))
                .collect();
            format!(
                "{{\"id\":\"{}\",\"changed\":{},\"duration_us\":{},\"metrics\":{{{}}}}}",
                json_escape(&pass.id),
                pass.changed,
                pass.duration_us,
                metrics.join(",")
            )
        })
        .collect();
    let _ = write!(json, "\"passes\":[{}],", passes.join(","));
    match &measurement.execution {
        Some(execution) => {
            let _ = write!(
                json,
                "\"execution\":{{\"interpreter\":\"{}\",\"runs\":{},\"original_us\":{},\"protected_us\":{},\"ratio\":{:.3},\"equivalent\":{},\"note\":{}}}",
                json_escape(&execution.interpreter),
                execution.runs,
                execution.original_us,
                execution.protected_us,
                if execution.original_us == 0 {
                    0.0
                } else {
                    execution.protected_us as f64 / execution.original_us as f64
                },
                execution.equivalent,
                match &execution.note {
                    Some(note) => format!("\"{}\"", json_escape(note)),
                    None => "null".to_string(),
                }
            );
        }
        None => {
            json.push_str("\"execution\":null");
        }
    }
    if let Some(note) = &measurement.execution_note {
        let _ = write!(json, ",\"execution_note\":\"{}\"", json_escape(note));
    }
    json.push('}');
    json
}

fn print_human(
    input: &Path,
    dialect: Dialect,
    source_bytes: usize,
    seed: u64,
    measurements: &[PresetMeasurement],
) {
    println!("Artex benchmark");
    println!(
        "Input:       {} ({}, {} bytes)",
        input.display(),
        dialect.id(),
        source_bytes
    );
    println!("Seed:        {} (fixed for all presets)", seed);
    println!();
    println!(
        "{:<9} {:>10} {:>10} {:>12} {:>10} {:>10} {:>8} {:>11} {:>12}",
        "Preset",
        "Compile",
        "Parse",
        "Transform",
        "Codegen",
        "Validate",
        "Size",
        "Heap peak",
        "Execution"
    );
    for measurement in measurements {
        let execution = match &measurement.execution {
            Some(execution) if execution.equivalent => format!("{}x eq", execution.runs),
            Some(_) => "mismatch".to_string(),
            None => "n/a".to_string(),
        };
        println!(
            "{:<9} {:>8}us {:>8}us {:>10}us {:>8}us {:>8}us {:>8} {:>9}B {:>12}",
            measurement.preset.display_name(),
            measurement.total_us,
            measurement.parse_us,
            measurement.pipeline_us,
            measurement.codegen_us,
            measurement.validate_us,
            measurement.output_bytes,
            measurement.heap_peak_bytes,
            execution
        );
    }
    println!();
    for measurement in measurements {
        println!(
            "{} ({} seed):",
            measurement.preset.display_name(),
            if measurement.preset_explicit {
                "explicit"
            } else {
                "preset"
            }
        );
        if measurement.passes.is_empty() {
            println!("  passes: none");
        } else {
            for pass in &measurement.passes {
                let metrics: Vec<String> = pass
                    .metrics
                    .iter()
                    .map(|(key, value)| format!("{}={}", key, value))
                    .collect();
                println!(
                    "  {:<20} {:>8}us  {}{}",
                    pass.id,
                    pass.duration_us,
                    if pass.changed { "changed" } else { "no-op" },
                    if metrics.is_empty() {
                        String::new()
                    } else {
                        format!("  [{}]", metrics.join(", "))
                    }
                );
            }
        }
        match &measurement.execution {
            Some(execution) => {
                println!(
                    "  execution: {} x{}  original={}us  protected={}us  ratio={:.3}  equivalent={}{}",
                    execution.interpreter,
                    execution.runs,
                    execution.original_us,
                    execution.protected_us,
                    if execution.original_us == 0 {
                        0.0
                    } else {
                        execution.protected_us as f64 / execution.original_us as f64
                    },
                    execution.equivalent,
                    match &execution.note {
                        Some(note) => format!("  ({})", note),
                        None => String::new(),
                    }
                );
            }
            None => {
                println!(
                    "  execution: not measured ({})",
                    measurement
                        .execution_note
                        .as_deref()
                        .unwrap_or("unavailable")
                );
            }
        }
    }
    println!();
    println!("Note: compile timings are medians of --runs runs; execution timings are wall-clock means including process startup.");
    println!("Heap peak is the maximum peak growth in bytes during any compilation run, measured by the allocator wrapper.");
}

/// Entry point for `artex benchmark`.
pub fn run(cli: &Cli, config: &ConfigFile, base_dir: Option<&Path>) -> u8 {
    let input = &cli.inputs[0];
    let source = match fs::read_to_string(input) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("error: cannot read '{}': {}", input.display(), err);
            return EXIT_IO_ERROR;
        }
    };

    let config_dialect = config.compiler.target.and_then(|target| target.dialect());
    let dialect = cli
        .target
        .or(config_dialect)
        .unwrap_or_else(|| artex_parser::detect_dialect(&source));

    let (presets, explicit): (Vec<Preset>, bool) = if cli.preset_explicit {
        (vec![cli.preset], true)
    } else if let Some(preset) = config.compiler.preset {
        (vec![preset.preset()], false)
    } else {
        (Preset::all().to_vec(), false)
    };
    let seed = cli.seed.or(config.protection.seed).unwrap_or(0);

    let mut measurements = Vec::new();
    for preset in presets {
        match measure_preset(MeasureJob {
            preset,
            explicit,
            source: &source,
            dialect,
            config,
            seed,
            runs: cli.bench_runs,
            base_dir,
        }) {
            Ok(measurement) => measurements.push(measurement),
            Err(message) => {
                eprintln!(
                    "error: benchmark of '{}' failed: {}",
                    preset.display_name(),
                    message
                );
                return EXIT_COMPILATION_ERROR;
            }
        }
    }

    if cli.json {
        let items: Vec<String> = measurements.iter().map(measurement_to_json).collect();
        println!(
            "{{\"input\":\"{}\",\"dialect\":\"{}\",\"seed\":{},\"runs\":{},\"benchmarks\":[{}]}}",
            json_escape(&input.display().to_string()),
            dialect.id(),
            seed,
            cli.bench_runs,
            items.join(",")
        );
    } else if !cli.quiet {
        print_human(input, dialect, source.len(), seed, &measurements);
    }
    EXIT_OK
}

/// Returns a `Clone` of the measured artifacts for tests that want to inspect
/// generated benchmark output without re-running the command.
#[cfg(test)]
pub fn measured_artifacts(
    source: &str,
    dialect: Dialect,
    presets: &[Preset],
    seed: u64,
) -> Vec<(Preset, String, bool)> {
    let config = ConfigFile::default();
    let mut results = Vec::new();
    for preset in presets {
        if let Ok(measurement) = measure_preset(MeasureJob {
            preset: *preset,
            explicit: true,
            source,
            dialect,
            config: &config,
            seed,
            runs: 1,
            base_dir: None,
        }) {
            let equivalent = measurement
                .execution
                .as_ref()
                .map(|execution| execution.equivalent)
                .unwrap_or(true);
            results.push((*preset, measurement.artifact, equivalent));
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_size_and_emits_footer_for_every_preset() {
        let source = "local name = \"benchmark\"\nprint(name, 1 + 2)\n";
        let measured = measured_artifacts(source, Dialect::Lua51, &Preset::all(), 7);
        assert_eq!(measured.len(), 4);
        for (preset, artifact, _) in measured {
            assert!(
                artifact.ends_with(&format!("--[[ Artex v{} ]]\n", crate::VERSION)),
                "missing footer for {}",
                preset.id()
            );
            assert_ne!(preset.id(), "");
        }
    }

    #[test]
    fn size_ratio_handles_zero_denominator() {
        assert_eq!(ratio(10, 0), 0.0);
        assert_eq!(ratio(10, 20), 0.5);
    }
}
