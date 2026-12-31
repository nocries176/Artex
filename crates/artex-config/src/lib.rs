//! Persistent TOML configuration, validation and preset resolution for Artex.
//!
//! The configuration file is a strict, typed schema:
//!
//! ```toml
//! [compiler]
//! target = "luau"        # auto | lua51 | luau
//! preset = "standard"    # lite | standard | advanced | maximum
//! intensity = "balanced" # low | balanced | high (optional override)
//!
//! [protection]
//! rename = true
//! seed = 12345           # deterministic build seed
//! random_seed = false    # mutually exclusive with `seed`
//! order = ["control_flow", "constant_protection", "string_protection", "rename"]
//!
//! [protection.strings]
//! enabled = true
//! strategy = "auto"      # auto | add | xor | affine
//! key_length = 8         # 1..=64
//! min_length = 2         # 0..=4096
//!
//! [protection.constants]
//! enabled = true
//! numbers = true
//! booleans = true
//! deduplicate_strings = true
//! min_repetitions = 3    # 2..=64
//!
//! [protection.control_flow]
//! enabled = true
//! invert_conditionals = true
//! rewrite_conditions = true
//! invert_loops = false
//! repeat_to_while = true
//! double_negation = false
//!
//! [validation]
//! enabled = true
//! check_semantics = true
//!
//! [output]
//! footer = true          # mandatory, false is rejected
//! directory = "dist"     # optional default output directory
//! ```
//!
//! Unknown fields and out-of-range values are rejected with the offending
//! field name. Command-line overrides are applied with [`resolve`] and always
//! take precedence over the file, which takes precedence over the preset.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use artex_diagnostics::Dialect;
use artex_transformations::{
    ConstantProtectionConfig, ControlFlowConfig, Intensity, Preset, Seed, StringProtectionConfig,
    StringStrategy, TransformConfig,
};
use serde::{Deserialize, Serialize};

/// Stable identifiers of the transformation passes accepted in `order`.
pub const PASS_IDS: [&str; 4] = [
    "rename",
    "string_protection",
    "constant_protection",
    "control_flow",
];

/// Maximum accepted `key_length` for string protection.
pub const MAX_KEY_LENGTH: usize = 64;
/// Maximum accepted `min_length` for string protection.
pub const MAX_STRING_MIN_LENGTH: usize = 4096;
/// Maximum accepted `min_repetitions` for string deduplication.
pub const MAX_MIN_REPETITIONS: usize = 64;

/// Build target setting. `Auto` lets the front end detect the dialect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Auto,
    Lua51,
    Luau,
}

impl Target {
    pub fn dialect(self) -> Option<Dialect> {
        match self {
            Target::Auto => None,
            Target::Lua51 => Some(Dialect::Lua51),
            Target::Luau => Some(Dialect::Luau),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Target::Auto => "auto",
            Target::Lua51 => "lua51",
            Target::Luau => "luau",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresetName {
    Lite,
    Standard,
    Advanced,
    Maximum,
}

impl PresetName {
    pub fn preset(self) -> Preset {
        match self {
            PresetName::Lite => Preset::Lite,
            PresetName::Standard => Preset::Standard,
            PresetName::Advanced => Preset::Advanced,
            PresetName::Maximum => Preset::Maximum,
        }
    }

    pub fn id(self) -> &'static str {
        self.preset().id()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntensityName {
    #[serde(alias = "light")]
    Low,
    #[serde(alias = "medium", alias = "standard")]
    Balanced,
    #[serde(alias = "aggressive", alias = "maximum")]
    High,
}

impl IntensityName {
    pub fn intensity(self) -> Intensity {
        match self {
            IntensityName::Low => Intensity::Low,
            IntensityName::Balanced => Intensity::Balanced,
            IntensityName::High => Intensity::High,
        }
    }

    pub fn id(self) -> &'static str {
        self.intensity().id()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StringStrategyName {
    Auto,
    Add,
    Xor,
    Affine,
}

impl StringStrategyName {
    pub fn strategy(self) -> StringStrategy {
        match self {
            StringStrategyName::Auto => StringStrategy::Auto,
            StringStrategyName::Add => StringStrategy::Add,
            StringStrategyName::Xor => StringStrategy::Xor,
            StringStrategyName::Affine => StringStrategy::Affine,
        }
    }

    pub fn id(self) -> &'static str {
        self.strategy().id()
    }
}

/// Top-level configuration file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    #[serde(default)]
    pub compiler: CompilerSection,
    #[serde(default)]
    pub protection: ProtectionSection,
    #[serde(default)]
    pub validation: ValidationSection,
    #[serde(default)]
    pub output: OutputSection,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompilerSection {
    pub target: Option<Target>,
    pub preset: Option<PresetName>,
    pub intensity: Option<IntensityName>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectionSection {
    pub rename: Option<bool>,
    pub strings: Option<StringsOptions>,
    pub constants: Option<ConstantsOptions>,
    pub control_flow: Option<ControlFlowOptions>,
    pub seed: Option<u64>,
    pub random_seed: Option<bool>,
    pub order: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StringsOptions {
    pub enabled: Option<bool>,
    pub strategy: Option<StringStrategyName>,
    pub key_length: Option<usize>,
    pub min_length: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConstantsOptions {
    pub enabled: Option<bool>,
    pub numbers: Option<bool>,
    pub booleans: Option<bool>,
    pub deduplicate_strings: Option<bool>,
    pub min_repetitions: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlFlowOptions {
    pub enabled: Option<bool>,
    pub invert_conditionals: Option<bool>,
    pub rewrite_conditions: Option<bool>,
    pub invert_loops: Option<bool>,
    pub repeat_to_while: Option<bool>,
    pub double_negation: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidationSection {
    pub enabled: Option<bool>,
    pub check_semantics: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputSection {
    pub footer: Option<bool>,
    pub directory: Option<PathBuf>,
}

/// Structured configuration error with the offending field, when known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    Io { path: PathBuf, message: String },
    Parse { message: String },
    Invalid { field: String, message: String },
}

impl ConfigError {
    fn invalid(field: &str, message: impl Into<String>) -> ConfigError {
        ConfigError::Invalid {
            field: field.to_string(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io { path, message } => {
                write!(
                    f,
                    "cannot read configuration '{}': {}",
                    path.display(),
                    message
                )
            }
            ConfigError::Parse { message } => write!(f, "invalid configuration file: {}", message),
            ConfigError::Invalid { field, message } => {
                write!(f, "invalid configuration option '{}': {}", field, message)
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl ConfigFile {
    /// Parse and validate a configuration document.
    pub fn parse(text: &str) -> Result<ConfigFile, ConfigError> {
        let config: ConfigFile = toml::from_str(text).map_err(|err| ConfigError::Parse {
            message: err.to_string(),
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Load and validate a configuration file from disk.
    pub fn load(path: &Path) -> Result<ConfigFile, ConfigError> {
        let text = fs::read_to_string(path).map_err(|err| ConfigError::Io {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
        ConfigFile::parse(&text)
    }

    /// Validate ranges and combinations that serde cannot express.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.protection.seed.is_some() && self.protection.random_seed == Some(true) {
            return Err(ConfigError::invalid(
                "protection.seed",
                "seed and random_seed = true cannot be combined; pick one",
            ));
        }
        if let Some(order) = &self.protection.order {
            let mut seen = Vec::new();
            for id in order {
                let id = id.trim();
                if !PASS_IDS.contains(&id) {
                    return Err(ConfigError::invalid(
                        "protection.order",
                        format!(
                            "unknown pass '{}' (expected one of: {})",
                            id,
                            PASS_IDS.join(", ")
                        ),
                    ));
                }
                if seen.contains(&id) {
                    return Err(ConfigError::invalid(
                        "protection.order",
                        format!("pass '{}' is listed more than once", id),
                    ));
                }
                seen.push(id);
            }
        }
        if let Some(strings) = &self.protection.strings {
            if let Some(key_length) = strings.key_length {
                if !(1..=MAX_KEY_LENGTH).contains(&key_length) {
                    return Err(ConfigError::invalid(
                        "protection.strings.key_length",
                        format!("must be between 1 and {}", MAX_KEY_LENGTH),
                    ));
                }
            }
            if let Some(min_length) = strings.min_length {
                if min_length > MAX_STRING_MIN_LENGTH {
                    return Err(ConfigError::invalid(
                        "protection.strings.min_length",
                        format!("must be between 0 and {}", MAX_STRING_MIN_LENGTH),
                    ));
                }
            }
        }
        if let Some(constants) = &self.protection.constants {
            if let Some(min_repetitions) = constants.min_repetitions {
                if !(2..=MAX_MIN_REPETITIONS).contains(&min_repetitions) {
                    return Err(ConfigError::invalid(
                        "protection.constants.min_repetitions",
                        format!("must be between 2 and {}", MAX_MIN_REPETITIONS),
                    ));
                }
            }
        }
        if self.output.footer == Some(false) {
            return Err(ConfigError::invalid(
                "output.footer",
                "the Artex footer is mandatory and cannot be disabled",
            ));
        }
        if let Some(directory) = &self.output.directory {
            if directory.as_os_str().is_empty() {
                return Err(ConfigError::invalid(
                    "output.directory",
                    "must be a non-empty path",
                ));
            }
        }
        Ok(())
    }
}

/// Command-line overrides applied on top of a configuration file.
#[derive(Clone, Debug, Default)]
pub struct Overrides {
    pub target: Option<Target>,
    pub preset: Option<Preset>,
    pub intensity: Option<Intensity>,
    pub seed: Option<u64>,
    pub random_seed: bool,
    pub disable_rename: bool,
    pub disable_strings: bool,
    pub disable_constants: bool,
    pub disable_control_flow: bool,
    pub validation_enabled: Option<bool>,
    pub order: Option<Vec<String>>,
}

/// How the build seed should be obtained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeedChoice {
    Fixed(Seed),
    Random,
}

/// Resolved validation behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedValidation {
    pub enabled: bool,
    pub check_semantics: bool,
}

/// Resolved output behaviour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedOutput {
    pub footer: bool,
    pub directory: Option<PathBuf>,
}

/// Fully resolved configuration ready to drive a build.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedConfig {
    pub preset: Preset,
    pub target: Option<Dialect>,
    pub transforms: TransformConfig,
    pub seed: SeedChoice,
    pub validation: ResolvedValidation,
    pub output: ResolvedOutput,
}

/// Resolve a configuration file plus CLI overrides into concrete build
/// parameters. Precedence is: CLI overrides > file > preset defaults.
///
/// `base_dir` is the directory against which a relative `output.directory`
/// is resolved (normally the directory containing the configuration file).
pub fn resolve(
    config: &ConfigFile,
    overrides: &Overrides,
    base_dir: Option<&Path>,
) -> Result<ResolvedConfig, ConfigError> {
    config.validate()?;

    let preset = overrides
        .preset
        .or_else(|| config.compiler.preset.map(PresetName::preset))
        .unwrap_or(Preset::Lite);
    let mut transforms = preset.profile();

    if let Some(intensity) = overrides
        .intensity
        .or_else(|| config.compiler.intensity.map(IntensityName::intensity))
    {
        transforms.intensity = intensity;
    }

    let protection = &config.protection;
    if let Some(rename) = protection.rename {
        transforms.rename = rename;
    }
    if let Some(strings) = &protection.strings {
        if let Some(enabled) = strings.enabled {
            transforms.strings.enabled = enabled;
        }
        if let Some(strategy) = strings.strategy {
            transforms.strings.strategy = strategy.strategy();
        }
        if let Some(key_length) = strings.key_length {
            transforms.strings.key_length = key_length;
        }
        if let Some(min_length) = strings.min_length {
            transforms.strings.min_length = min_length;
        }
    }
    if let Some(constants) = &protection.constants {
        if let Some(enabled) = constants.enabled {
            transforms.constants.enabled = enabled;
        }
        if let Some(numbers) = constants.numbers {
            transforms.constants.numbers = numbers;
        }
        if let Some(booleans) = constants.booleans {
            transforms.constants.booleans = booleans;
        }
        if let Some(deduplicate) = constants.deduplicate_strings {
            transforms.constants.deduplicate_strings = deduplicate;
        }
        if let Some(min_repetitions) = constants.min_repetitions {
            transforms.constants.min_repetitions = min_repetitions;
        }
    }
    if let Some(control_flow) = &protection.control_flow {
        if let Some(enabled) = control_flow.enabled {
            transforms.control_flow.enabled = enabled;
        }
        if let Some(value) = control_flow.invert_conditionals {
            transforms.control_flow.invert_conditionals = value;
        }
        if let Some(value) = control_flow.rewrite_conditions {
            transforms.control_flow.rewrite_conditions = value;
        }
        if let Some(value) = control_flow.invert_loops {
            transforms.control_flow.invert_loops = value;
        }
        if let Some(value) = control_flow.repeat_to_while {
            transforms.control_flow.repeat_to_while = value;
        }
        if let Some(value) = control_flow.double_negation {
            transforms.control_flow.double_negation = value;
        }
    }

    // CLI switches can only disable passes; they never enable a pass that the
    // resolved profile/config disabled.
    if overrides.disable_rename {
        transforms.rename = false;
    }
    if overrides.disable_strings {
        transforms.strings.enabled = false;
    }
    if overrides.disable_constants {
        transforms.constants.enabled = false;
    }
    if overrides.disable_control_flow {
        transforms.control_flow.enabled = false;
    }

    let order = overrides.order.clone().or_else(|| protection.order.clone());
    if let Some(order) = order {
        let normalized: Vec<String> = order.iter().map(|id| id.trim().to_string()).collect();
        let enabled = transforms.enabled_pass_ids();
        for id in &normalized {
            if !PASS_IDS.contains(&id.as_str()) {
                return Err(ConfigError::invalid(
                    "protection.order",
                    format!(
                        "unknown pass '{}' (expected one of: {})",
                        id,
                        PASS_IDS.join(", ")
                    ),
                ));
            }
            if !enabled.contains(&id.as_str()) {
                return Err(ConfigError::invalid(
                    "protection.order",
                    format!(
                        "pass '{}' is listed in the order but is not enabled in the resolved configuration",
                        id
                    ),
                ));
            }
        }
        transforms.preferred_order = Some(normalized);
    }

    // Seed precedence: CLI > file > preset default.
    let seed = if let Some(seed) = overrides.seed {
        SeedChoice::Fixed(Seed::from_u64(seed))
    } else if overrides.random_seed || config.protection.random_seed == Some(true) {
        SeedChoice::Random
    } else if let Some(seed) = config.protection.seed {
        SeedChoice::Fixed(Seed::from_u64(seed))
    } else if config.protection.random_seed == Some(false) {
        SeedChoice::Fixed(Seed::from_u64(0))
    } else if preset.random_seed_by_default() {
        SeedChoice::Random
    } else {
        SeedChoice::Fixed(Seed::from_u64(0))
    };

    let validation_enabled = overrides
        .validation_enabled
        .or(config.validation.enabled)
        .unwrap_or(true);
    let check_semantics = config.validation.check_semantics.unwrap_or(true);

    let directory = config.output.directory.as_ref().map(|directory| {
        if directory.is_absolute() {
            directory.clone()
        } else if let Some(base) = base_dir {
            base.join(directory)
        } else {
            directory.clone()
        }
    });

    Ok(ResolvedConfig {
        preset,
        target: overrides
            .target
            .or(config.compiler.target)
            .and_then(Target::dialect),
        transforms,
        seed,
        validation: ResolvedValidation {
            enabled: validation_enabled,
            check_semantics,
        },
        output: ResolvedOutput {
            footer: true,
            directory,
        },
    })
}

/// Default configuration template written by `artex config init`.
pub const DEFAULT_TEMPLATE: &str = r#"# Artex configuration file (TOML)
#
# Precedence: command-line flags > this file > preset defaults.
# Every build artifact ends with the `--[[ Artex vVERSION ]]` footer.

[compiler]
# auto | lua51 | luau
target = "auto"
# lite | standard | advanced | maximum
preset = "standard"
# low | balanced | high (optional; omit to use the preset default)
intensity = "balanced"

[protection]
rename = true
# Fixed seed => reproducible build. Omit `seed` and set random_seed = true
# for a fresh build on every run.
seed = 0
random_seed = false
# Optional explicit pass order. Dependencies are still enforced.
# order = ["control_flow", "constant_protection", "string_protection", "rename"]

[protection.strings]
enabled = true
# auto | add | xor | affine
strategy = "auto"
key_length = 8
min_length = 2

[protection.constants]
enabled = true
numbers = true
booleans = true
deduplicate_strings = true
min_repetitions = 3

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
# The footer is mandatory; `footer = false` is rejected.
footer = true
# Optional default output directory for `artex build` when -o is omitted.
# directory = "dist"
"#;

/// Convenience helpers used by tests and the CLI.
impl ResolvedConfig {
    /// Effective string protection settings, useful for reporting.
    pub fn string_config(&self) -> &StringProtectionConfig {
        &self.transforms.strings
    }

    /// Effective constant protection settings.
    pub fn constant_config(&self) -> &ConstantProtectionConfig {
        &self.transforms.constants
    }

    /// Effective control-flow settings.
    pub fn control_flow_config(&self) -> &ControlFlowConfig {
        &self.transforms.control_flow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_overrides() -> Overrides {
        Overrides::default()
    }

    #[test]
    fn empty_document_uses_lite_defaults_and_deterministic_seed() {
        let config = ConfigFile::parse("").unwrap();
        let resolved = resolve(&config, &empty_overrides(), None).unwrap();
        assert_eq!(resolved.preset, Preset::Lite);
        assert_eq!(resolved.target, None);
        assert_eq!(resolved.seed, SeedChoice::Fixed(Seed::from_u64(0)));
        assert!(resolved.validation.enabled);
        assert!(resolved.output.footer);
        assert_eq!(resolved.transforms, Preset::Lite.profile());
    }

    #[test]
    fn default_template_parses_and_resolves() {
        let config = ConfigFile::parse(DEFAULT_TEMPLATE).unwrap();
        let resolved = resolve(&config, &empty_overrides(), None).unwrap();
        assert_eq!(resolved.preset, Preset::Standard);
        assert_eq!(resolved.seed, SeedChoice::Fixed(Seed::from_u64(0)));
        assert_eq!(resolved.transforms.strings.min_length, 2);
        assert!(resolved.transforms.constants.enabled);
        assert!(resolved.transforms.control_flow.enabled);
        assert!(!resolved.transforms.control_flow.invert_loops);
    }

    #[test]
    fn full_document_overrides_preset_fields() {
        let text = r#"
[compiler]
target = "luau"
preset = "advanced"
intensity = "low"

[protection]
rename = false
seed = 777

[protection.strings]
enabled = true
strategy = "xor"
key_length = 32
min_length = 5

[protection.constants]
enabled = true
numbers = false
booleans = false
deduplicate_strings = false
min_repetitions = 4

[protection.control_flow]
enabled = true
invert_conditionals = false
rewrite_conditions = false
invert_loops = true
repeat_to_while = false
double_negation = true

[validation]
enabled = false
check_semantics = false

[output]
footer = true
directory = "dist"
"#;
        let config = ConfigFile::parse(text).unwrap();
        let resolved = resolve(&config, &empty_overrides(), Some(Path::new("/base"))).unwrap();
        assert_eq!(resolved.preset, Preset::Advanced);
        assert_eq!(resolved.target, Some(Dialect::Luau));
        assert_eq!(resolved.transforms.intensity, Intensity::Low);
        assert!(!resolved.transforms.rename);
        assert_eq!(resolved.transforms.strings.strategy, StringStrategy::Xor);
        assert_eq!(resolved.transforms.strings.key_length, 32);
        assert_eq!(resolved.transforms.strings.min_length, 5);
        assert!(!resolved.transforms.constants.numbers);
        assert!(!resolved.transforms.constants.booleans);
        assert!(!resolved.transforms.constants.deduplicate_strings);
        assert_eq!(resolved.transforms.constants.min_repetitions, 4);
        assert!(!resolved.transforms.control_flow.invert_conditionals);
        assert!(resolved.transforms.control_flow.invert_loops);
        assert!(resolved.transforms.control_flow.double_negation);
        assert_eq!(resolved.seed, SeedChoice::Fixed(Seed::from_u64(777)));
        assert!(!resolved.validation.enabled);
        assert!(!resolved.validation.check_semantics);
        assert_eq!(resolved.output.directory, Some(PathBuf::from("/base/dist")));
    }

    #[test]
    fn advanced_and_maximum_default_to_random_seed() {
        for preset in ["advanced", "maximum"] {
            let text = format!("[compiler]\npreset = \"{}\"\n", preset);
            let resolved =
                resolve(&ConfigFile::parse(&text).unwrap(), &empty_overrides(), None).unwrap();
            assert_eq!(resolved.seed, SeedChoice::Random, "{}", preset);
        }
        for preset in ["lite", "standard"] {
            let text = format!("[compiler]\npreset = \"{}\"\n", preset);
            let resolved =
                resolve(&ConfigFile::parse(&text).unwrap(), &empty_overrides(), None).unwrap();
            assert_eq!(
                resolved.seed,
                SeedChoice::Fixed(Seed::from_u64(0)),
                "{}",
                preset
            );
        }
    }

    #[test]
    fn cli_overrides_take_precedence_over_file() {
        let text = r#"
[compiler]
preset = "advanced"
intensity = "low"
target = "lua51"

[protection]
seed = 5
"#;
        let config = ConfigFile::parse(text).unwrap();
        let overrides = Overrides {
            target: Some(Target::Luau),
            preset: Some(Preset::Maximum),
            intensity: Some(Intensity::High),
            seed: Some(99),
            disable_strings: true,
            disable_control_flow: true,
            validation_enabled: Some(false),
            ..Overrides::default()
        };
        let resolved = resolve(&config, &overrides, None).unwrap();
        assert_eq!(resolved.preset, Preset::Maximum);
        assert_eq!(resolved.target, Some(Dialect::Luau));
        assert_eq!(resolved.transforms.intensity, Intensity::High);
        assert_eq!(resolved.seed, SeedChoice::Fixed(Seed::from_u64(99)));
        assert!(!resolved.transforms.strings.enabled);
        assert!(!resolved.transforms.control_flow.enabled);
        assert!(resolved.transforms.constants.enabled);
        assert!(!resolved.validation.enabled);
    }

    #[test]
    fn cli_seed_and_random_seed_override_file_random_seed() {
        let config = ConfigFile::parse("[protection]\nrandom_seed = true\n").unwrap();
        let fixed = Overrides {
            seed: Some(42),
            ..Overrides::default()
        };
        assert_eq!(
            resolve(&config, &fixed, None).unwrap().seed,
            SeedChoice::Fixed(Seed::from_u64(42))
        );
        let random = Overrides {
            random_seed: true,
            ..Overrides::default()
        };
        let config = ConfigFile::parse("[protection]\nseed = 42\n").unwrap();
        assert_eq!(
            resolve(&config, &random, None).unwrap().seed,
            SeedChoice::Random
        );
    }

    #[test]
    fn seed_and_random_seed_together_are_rejected() {
        let err = ConfigFile::parse("[protection]\nseed = 1\nrandom_seed = true\n").unwrap_err();
        assert!(err.to_string().contains("protection.seed"), "{err}");
        assert!(err.to_string().contains("random_seed"), "{err}");
    }

    #[test]
    fn footer_false_is_rejected() {
        let err = ConfigFile::parse("[output]\nfooter = false\n").unwrap_err();
        assert!(err.to_string().contains("output.footer"), "{err}");
    }

    #[test]
    fn unknown_fields_are_rejected_with_field_name() {
        let err = ConfigFile::parse("[protection]\nstring_protection = true\n").unwrap_err();
        assert!(err.to_string().contains("string_protection"), "{err}");
        let err = ConfigFile::parse("[compiler]\nvirtualization = \"max\"\n").unwrap_err();
        assert!(err.to_string().contains("virtualization"), "{err}");
    }

    #[test]
    fn invalid_enums_are_rejected() {
        assert!(ConfigFile::parse("[compiler]\ntarget = \"lua54\"\n").is_err());
        assert!(ConfigFile::parse("[compiler]\npreset = \"ultra\"\n").is_err());
        assert!(ConfigFile::parse("[compiler]\nintensity = \"turbo\"\n").is_err());
        assert!(ConfigFile::parse("[protection.strings]\nstrategy = \"rc4\"\n").is_err());
    }

    #[test]
    fn out_of_range_values_are_rejected() {
        let err = ConfigFile::parse("[protection.strings]\nkey_length = 0\n").unwrap_err();
        assert!(err.to_string().contains("key_length"), "{err}");
        let err = ConfigFile::parse("[protection.strings]\nkey_length = 65\n").unwrap_err();
        assert!(err.to_string().contains("key_length"), "{err}");
        let err = ConfigFile::parse("[protection.strings]\nmin_length = 5000\n").unwrap_err();
        assert!(err.to_string().contains("min_length"), "{err}");
        let err = ConfigFile::parse("[protection.constants]\nmin_repetitions = 1\n").unwrap_err();
        assert!(err.to_string().contains("min_repetitions"), "{err}");
    }

    #[test]
    fn order_must_reference_known_enabled_passes() {
        let config =
            ConfigFile::parse("[protection]\norder = [\"string_protection\", \"rename\"]\n")
                .unwrap();
        let resolved = resolve(&config, &empty_overrides(), None).unwrap();
        assert_eq!(
            resolved.transforms.preferred_order,
            Some(vec!["string_protection".to_string(), "rename".to_string()])
        );

        let err = ConfigFile::parse("[protection]\norder = [\"vm\"]\n").unwrap_err();
        assert!(err.to_string().contains("protection.order"), "{err}");

        let err =
            ConfigFile::parse("[protection]\norder = [\"rename\", \"rename\"]\n").unwrap_err();
        assert!(err.to_string().contains("more than once"), "{err}");

        // `constant_protection` is disabled in LITE, so ordering it is invalid.
        let config =
            ConfigFile::parse("[protection]\norder = [\"constant_protection\"]\n").unwrap();
        let err = resolve(&config, &empty_overrides(), None).unwrap_err();
        assert!(err.to_string().contains("not enabled"), "{err}");
    }

    #[test]
    fn serialization_roundtrips() {
        let config = ConfigFile::parse(DEFAULT_TEMPLATE).unwrap();
        let text = toml::to_string(&config).unwrap();
        let again = ConfigFile::parse(&text).unwrap();
        assert_eq!(config, again);
    }
}
