//! Protection presets and per-subsystem transformation configuration.
//!
//! Each preset resolves to a concrete [`TransformConfig`] with different
//! enabled passes, protection options and selection intensity. Presets are
//! documented in `docs/transformation-pipeline.md` and printed by the CLI so
//! the reported configuration always matches what actually ran.
//!
//! No preset claims virtualisation: the custom VM is Phase 4 work and is not
//! part of any Phase 3 profile.

use crate::framework::Intensity;

/// String encoding strategy used by the string protection pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StringStrategy {
    /// Choose a different strategy for each string using the build seed.
    Auto,
    /// Additive stream cipher: `out[i] = (byte[i] + key[i]) mod 256`.
    Add,
    /// Bitwise XOR implemented with portable arithmetic.
    Xor,
    /// Affine cipher over Z/256: `out[i] = (byte[i] * a + key[i]) mod 256`.
    Affine,
}

impl StringStrategy {
    pub fn from_id(value: &str) -> Option<StringStrategy> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" | "mixed" => Some(StringStrategy::Auto),
            "add" | "additive" => Some(StringStrategy::Add),
            "xor" => Some(StringStrategy::Xor),
            "affine" | "mul" => Some(StringStrategy::Affine),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            StringStrategy::Auto => "auto",
            StringStrategy::Add => "add",
            StringStrategy::Xor => "xor",
            StringStrategy::Affine => "affine",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StringProtectionConfig {
    pub enabled: bool,
    pub strategy: StringStrategy,
    /// Number of key bytes generated per string (1..=64).
    pub key_length: usize,
    /// Strings shorter than this many bytes are left untouched (empty strings
    /// are always left untouched because they contain no data to hide).
    pub min_length: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstantProtectionConfig {
    pub enabled: bool,
    pub numbers: bool,
    pub booleans: bool,
    pub deduplicate_strings: bool,
    pub min_repetitions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlFlowConfig {
    pub enabled: bool,
    /// Swap `if C then A else B end` into `if not C then B else A end`.
    pub invert_conditionals: bool,
    /// Apply truthiness-preserving condition rewrites (`not (a and b)`,
    /// `not (a == b)`, double negation, ...).
    pub rewrite_conditions: bool,
    /// Invert `while C do B end` into `if C then repeat B until not C end`.
    pub invert_loops: bool,
    /// Rewrite `repeat B until C` into `while true do B; if C then break end end`
    /// when the body has no `continue`, no tail terminator and no condition
    /// scoping hazard.
    pub repeat_to_while: bool,
    /// Wrap conditions in `not not` (truthiness-preserving) as an extra
    /// condition-obfuscation layer.
    pub double_negation: bool,
}

/// Complete resolved transformation configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransformConfig {
    pub intensity: Intensity,
    pub rename: bool,
    pub strings: StringProtectionConfig,
    pub constants: ConstantProtectionConfig,
    pub control_flow: ControlFlowConfig,
    /// Optional caller-supplied pass order for independent passes.
    pub preferred_order: Option<Vec<String>>,
}

impl TransformConfig {
    /// True when no transformation pass is enabled.
    pub fn no_passes_enabled(&self) -> bool {
        !self.rename
            && !self.strings.enabled
            && !self.constants.enabled
            && !self.control_flow.enabled
    }

    /// Identifiers of the configured (enabled) passes.
    pub fn enabled_pass_ids(&self) -> Vec<&'static str> {
        // Order here is the default registration order for dependencies;
        // the framework reorders passes that declare ordering constraints.
        let mut ids = Vec::new();
        if self.constants.enabled {
            ids.push(crate::constants::PASS_ID);
        }
        if self.control_flow.enabled {
            ids.push(crate::control_flow::PASS_ID);
        }
        if self.strings.enabled {
            ids.push(crate::strings::PASS_ID);
        }
        if self.rename {
            ids.push(crate::rename::PASS_ID);
        }
        ids
    }
}

/// Protection presets exposed by the CLI, configuration file and API.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Preset {
    Lite,
    Standard,
    Advanced,
    Maximum,
}

impl Preset {
    pub fn all() -> [Preset; 4] {
        [
            Preset::Lite,
            Preset::Standard,
            Preset::Advanced,
            Preset::Maximum,
        ]
    }

    pub fn from_id(value: &str) -> Option<Preset> {
        match value.trim().to_ascii_lowercase().as_str() {
            "lite" => Some(Preset::Lite),
            "standard" => Some(Preset::Standard),
            "advanced" => Some(Preset::Advanced),
            "maximum" | "max" => Some(Preset::Maximum),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Preset::Lite => "lite",
            Preset::Standard => "standard",
            Preset::Advanced => "advanced",
            Preset::Maximum => "maximum",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Preset::Lite => "LITE",
            Preset::Standard => "STANDARD",
            Preset::Advanced => "ADVANCED",
            Preset::Maximum => "MAXIMUM",
        }
    }

    /// Advanced and Maximum default to a random seed for build variation
    /// unless the caller supplies an explicit seed.
    pub fn random_seed_by_default(self) -> bool {
        matches!(self, Preset::Advanced | Preset::Maximum)
    }

    /// Real, differentiated configuration for this preset.
    pub fn profile(self) -> TransformConfig {
        match self {
            Preset::Lite => TransformConfig {
                intensity: Intensity::Low,
                rename: true,
                strings: StringProtectionConfig {
                    enabled: true,
                    strategy: StringStrategy::Add,
                    key_length: 4,
                    // LITE is the lightweight profile: only longer literals
                    // are encoded so tiny strings keep their original form.
                    min_length: 20,
                },
                constants: ConstantProtectionConfig {
                    enabled: false,
                    numbers: true,
                    booleans: true,
                    deduplicate_strings: true,
                    min_repetitions: 2,
                },
                control_flow: ControlFlowConfig {
                    enabled: false,
                    invert_conditionals: false,
                    rewrite_conditions: false,
                    invert_loops: false,
                    repeat_to_while: false,
                    double_negation: false,
                },
                preferred_order: None,
            },
            Preset::Standard => TransformConfig {
                intensity: Intensity::Balanced,
                rename: true,
                strings: StringProtectionConfig {
                    enabled: true,
                    strategy: StringStrategy::Auto,
                    key_length: 8,
                    min_length: 2,
                },
                constants: ConstantProtectionConfig {
                    enabled: true,
                    numbers: true,
                    booleans: true,
                    deduplicate_strings: true,
                    min_repetitions: 3,
                },
                control_flow: ControlFlowConfig {
                    enabled: true,
                    invert_conditionals: true,
                    rewrite_conditions: true,
                    invert_loops: false,
                    repeat_to_while: true,
                    double_negation: false,
                },
                preferred_order: None,
            },
            Preset::Advanced => TransformConfig {
                intensity: Intensity::High,
                rename: true,
                strings: StringProtectionConfig {
                    enabled: true,
                    strategy: StringStrategy::Auto,
                    key_length: 12,
                    min_length: 1,
                },
                constants: ConstantProtectionConfig {
                    enabled: true,
                    numbers: true,
                    booleans: true,
                    deduplicate_strings: true,
                    min_repetitions: 2,
                },
                control_flow: ControlFlowConfig {
                    enabled: true,
                    invert_conditionals: true,
                    rewrite_conditions: true,
                    invert_loops: true,
                    repeat_to_while: true,
                    double_negation: false,
                },
                preferred_order: None,
            },
            Preset::Maximum => TransformConfig {
                intensity: Intensity::High,
                rename: true,
                strings: StringProtectionConfig {
                    enabled: true,
                    strategy: StringStrategy::Auto,
                    key_length: 16,
                    min_length: 1,
                },
                constants: ConstantProtectionConfig {
                    enabled: true,
                    numbers: true,
                    booleans: true,
                    deduplicate_strings: true,
                    min_repetitions: 2,
                },
                control_flow: ControlFlowConfig {
                    enabled: true,
                    invert_conditionals: true,
                    rewrite_conditions: true,
                    invert_loops: true,
                    repeat_to_while: true,
                    double_negation: true,
                },
                preferred_order: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_distinct_and_ordered() {
        let lite = Preset::Lite.profile();
        let standard = Preset::Standard.profile();
        let advanced = Preset::Advanced.profile();
        let maximum = Preset::Maximum.profile();

        assert!(!lite.constants.enabled);
        assert!(!lite.control_flow.enabled);
        assert!(lite.strings.enabled);
        assert_eq!(lite.strings.strategy, StringStrategy::Add);
        assert!(lite.strings.min_length > standard.strings.min_length);

        assert!(standard.constants.enabled);
        assert!(standard.control_flow.enabled);
        assert!(!standard.control_flow.invert_loops);
        assert!(!standard.control_flow.double_negation);
        assert_eq!(standard.strings.strategy, StringStrategy::Auto);

        assert!(advanced.control_flow.invert_loops);
        assert!(advanced.strings.key_length > standard.strings.key_length);
        assert!(advanced.constants.min_repetitions < standard.constants.min_repetitions);

        assert_eq!(maximum.strings.key_length, 16);
        assert!(maximum.control_flow.invert_loops);
        assert!(maximum.control_flow.double_negation);
        assert!(!advanced.control_flow.double_negation);
        assert_ne!(lite, standard);
        assert_ne!(standard, advanced);
        assert_ne!(advanced, maximum);
    }

    #[test]
    fn maximum_does_not_enable_virtualisation() {
        let config = Preset::Maximum.profile();
        let ids = config.enabled_pass_ids();
        assert!(!ids
            .iter()
            .any(|id| id.contains("virtual") || id.contains("vm")));
        assert_eq!(
            ids,
            vec![
                "constant_protection",
                "control_flow",
                "string_protection",
                "rename"
            ]
        );
    }

    #[test]
    fn seed_defaults_only_for_advanced_and_maximum() {
        assert!(!Preset::Lite.random_seed_by_default());
        assert!(!Preset::Standard.random_seed_by_default());
        assert!(Preset::Advanced.random_seed_by_default());
        assert!(Preset::Maximum.random_seed_by_default());
    }

    #[test]
    fn strategy_roundtrip() {
        for strategy in [
            StringStrategy::Auto,
            StringStrategy::Add,
            StringStrategy::Xor,
            StringStrategy::Affine,
        ] {
            assert_eq!(StringStrategy::from_id(strategy.id()), Some(strategy));
        }
    }
}
