//! Build seeds and deterministic pseudorandom number generation.
//!
//! Artex builds are reproducible: a fixed [`Seed`] plus the same source and
//! configuration always produces byte-identical output. Random builds obtain
//! a 64-bit seed from the operating system through `getrandom` (the same
//! source of cryptographic randomness used by Rust's standard ecosystem).
//! Inside the compiler every pass receives a deterministic [`Rng`] stream
//! derived from the build seed and the pass identifier, so enabling or
//! disabling one pass does not disturb the random choices of another pass.

use std::fmt;

use getrandom::getrandom;

/// A 64-bit build seed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Seed(pub u64);

impl Seed {
    pub const fn from_u64(value: u64) -> Seed {
        Seed(value)
    }

    /// Obtain a fresh seed from the operating system CSPRNG.
    pub fn random() -> Result<Seed, SeedError> {
        let mut bytes = [0u8; 8];
        getrandom(&mut bytes).map_err(|_| SeedError)?;
        Ok(Seed(u64::from_le_bytes(bytes)))
    }

    /// Derive a deterministic sub-seed for a labelled purpose (e.g. a pass).
    pub fn derive(&self, label: &str) -> Seed {
        let mut hash = 0xcbf29ce484222325u64;
        for byte in label.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        Seed(mix64(self.0 ^ hash))
    }

    pub fn rng(&self) -> Rng {
        Rng::new(self.0)
    }
}

impl fmt::Display for Seed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Error returned when the OS entropy source is unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeedError;

impl fmt::Display for SeedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cannot obtain secure randomness from the operating system")
    }
}

impl std::error::Error for SeedError {}

/// SplitMix64 finalizer.
fn mix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e3779b97f4a7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}

/// Small deterministic PRNG (SplitMix64) used for build variation.
///
/// This generator is not intended for cryptographic purposes; it only drives
/// transform selection and key generation. The build seed itself is obtained
/// from the OS CSPRNG when random builds are requested.
#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        let value = self.state;
        self.state = self.state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = value.wrapping_add(0x9e3779b97f4a7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Uniform integer in `[0, bound)`. Returns 0 when `bound` is 0.
    pub fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            return 0;
        }
        // Rejection sampling to avoid modulo bias.
        let zone = u64::MAX - (u64::MAX % bound);
        loop {
            let value = self.next_u64();
            if value < zone {
                return value % bound;
            }
        }
    }

    /// Uniform integer in `[low, high]` inclusive.
    pub fn range_inclusive(&mut self, low: u64, high: u64) -> u64 {
        if high <= low {
            return low;
        }
        low + self.below(high - low + 1)
    }

    pub fn next_byte(&mut self) -> u8 {
        (self.next_u64() >> 56) as u8
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next_byte()).collect()
    }

    pub fn chance_percent(&mut self, percent: u32) -> bool {
        if percent >= 100 {
            return true;
        }
        if percent == 0 {
            return false;
        }
        self.below(100) < u64::from(percent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_seed_is_not_always_the_same() {
        let first = Seed::random().expect("OS randomness available");
        let second = Seed::random().expect("OS randomness available");
        assert_ne!(first, second);
    }

    #[test]
    fn deterministic_sequences_repeat() {
        let mut first = Seed::from_u64(42).rng();
        let mut second = Seed::from_u64(42).rng();
        for _ in 0..64 {
            assert_eq!(first.next_u64(), second.next_u64());
        }
    }

    #[test]
    fn different_seeds_diverge() {
        let mut first = Seed::from_u64(1).rng();
        let mut second = Seed::from_u64(2).rng();
        let values_first: Vec<u64> = (0..8).map(|_| first.next_u64()).collect();
        let values_second: Vec<u64> = (0..8).map(|_| second.next_u64()).collect();
        assert_ne!(values_first, values_second);
    }

    #[test]
    fn derived_seeds_are_isolated_by_label() {
        let seed = Seed::from_u64(7);
        assert_ne!(seed.derive("pass_a"), seed.derive("pass_b"));
        assert_eq!(seed.derive("pass_a"), seed.derive("pass_a"));
    }

    #[test]
    fn range_and_chance_are_bounded() {
        let mut rng = Seed::from_u64(9).rng();
        for _ in 0..1000 {
            let value = rng.range_inclusive(3, 7);
            assert!((3..=7).contains(&value));
            assert!(rng.chance_percent(100));
            assert!(!rng.chance_percent(0));
        }
    }
}
