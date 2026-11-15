// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! fhash: a sponge hash family over a 1024-bit permutation.
//!
//! The sponge has a 512-bit rate and a 512-bit capacity, so every function
//! targets a 256-bit generic security level: 128-bit collision and 256-bit
//! preimage resistance for [`fhash256`], 256-bit for both with [`fhash512`]
//! and [`fhash_xof`]. Each function is a separate domain, and the keyed modes
//! ([`fhash_kmac`], [`fhash_kdf`]) frame their inputs and bind the output
//! length. The permutation combines BLAKE2b's G with a χ layer; see
//! `permutation.rs`.
//!
//! The permutation is not third-party analysed. Use a standard primitive where
//! a vetted algorithm is required.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![cfg_attr(not(feature = "std"), no_std)]
extern crate alloc;

use alloc::vec::Vec;

mod constants;
mod fast_hash;
pub mod hex;
mod permutation;
mod sponge;

use sponge::{Domain, Sponge};
pub use sponge::{Hasher, Mode, fhash_kdf, fhash_kmac};

fn digest<const N: usize>(domain: Domain, message: &[u8]) -> [u8; N] {
    let mut sponge = Sponge::new(domain);
    sponge.absorb(message);
    let mut out = [0; N];
    sponge.squeeze(&mut out);
    out
}

/// Compute a 256-bit (32-byte) fhash digest.
pub fn fhash256(message: &[u8]) -> [u8; 32] {
    digest(Domain::Fhash256, message)
}

/// Compute a 512-bit (64-byte) fhash digest (256-bit security level).
pub fn fhash512(message: &[u8]) -> [u8; 64] {
    digest(Domain::Fhash512, message)
}

/// Compute a variable-length fhash XOF digest; shorter outputs are prefixes of longer ones.
pub fn fhash_xof(message: &[u8], output_len: usize) -> Vec<u8> {
    let mut hasher = Hasher::new(Mode::Xof(output_len));
    hasher.update(message);
    hasher.finalize()
}

#[cfg(feature = "fast")]
const FAST_ROUNDS: usize = 4;

/// Reduced-round, non-cryptographic 64-bit hash.
#[cfg(feature = "fast")]
pub fn fhash_fast64(message: &[u8]) -> u64 {
    let mut hasher = FhashHasher::new();
    core::hash::Hasher::write(&mut hasher, message);
    core::hash::Hasher::finish(&hasher)
}

#[cfg(feature = "fast")]
#[derive(Clone)]
pub struct FhashHasher {
    sponge: Sponge,
}

#[cfg(feature = "fast")]
impl FhashHasher {
    pub fn new() -> Self {
        Self {
            sponge: Sponge::with_rounds(Domain::Fast, FAST_ROUNDS),
        }
    }
}

#[cfg(feature = "fast")]
impl Default for FhashHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "fast")]
impl core::hash::Hasher for FhashHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.sponge.absorb(bytes);
    }

    fn finish(&self) -> u64 {
        let mut out = [0; 8];
        self.sponge.clone().squeeze(&mut out);
        u64::from_le_bytes(out)
    }
}

#[cfg(feature = "fast")]
#[derive(Default, Clone, Copy)]
pub struct FhashBuildHasher;

#[cfg(feature = "fast")]
impl core::hash::BuildHasher for FhashBuildHasher {
    type Hasher = FhashHasher;

    fn build_hasher(&self) -> Self::Hasher {
        FhashHasher::new()
    }
}

pub use fast_hash::{MapBuildHasher, MapHasher};

/// Randomly seeded hasher for maps that may contain attacker-controlled keys.
///
/// Seeded per process and per map, so input crafted in advance cannot flood a
/// map. It does not resist an attacker observing hash values interactively;
/// fsh never exposes them.
#[cfg(feature = "std")]
pub type RandomBuildHasher = foldhash::fast::RandomState;

/// Hash map whose hasher is randomly seeded for each map instance.
#[cfg(feature = "std")]
pub type RandomHashMap<K, V> = std::collections::HashMap<K, V, RandomBuildHasher>;

/// Hash set whose hasher is randomly seeded for each set instance.
#[cfg(feature = "std")]
pub type RandomHashSet<V> = std::collections::HashSet<V, RandomBuildHasher>;

/// Compatibility alias for the workspace's historical map hasher name.
///
/// Despite the `Fx` name, this is now randomly seeded. Use [`MapBuildHasher`]
/// directly when deterministic, non-cryptographic hashing is specifically
/// required for trusted keys.
#[cfg(feature = "std")]
pub type FxBuildHasher = RandomBuildHasher;

/// Compatibility alias for [`RandomHashMap`].
#[cfg(feature = "std")]
pub type FxHashMap<K, V> = RandomHashMap<K, V>;

/// Compatibility alias for [`RandomHashSet`].
#[cfg(feature = "std")]
pub type FxHashSet<V> = RandomHashSet<V>;

#[cfg(feature = "digest")]
macro_rules! digest_type {
    ($name:ident, $mode:expr, $size:ty, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone)]
        pub struct $name(Hasher);

        impl Default for $name {
            fn default() -> Self {
                Self(Hasher::new($mode))
            }
        }

        impl digest::OutputSizeUser for $name {
            type OutputSize = $size;
        }

        impl digest::Update for $name {
            fn update(&mut self, data: &[u8]) {
                self.0.update(data);
            }
        }

        impl digest::FixedOutput for $name {
            fn finalize_into(self, out: &mut digest::Output<Self>) {
                out.copy_from_slice(&self.0.finalize());
            }
        }

        impl digest::HashMarker for $name {}

        impl digest::Reset for $name {
            fn reset(&mut self) {
                *self = Self::default();
            }
        }
    };
}

#[cfg(feature = "digest")]
digest_type!(
    Fhash256,
    Mode::Fhash256,
    digest::consts::U32,
    "[`fhash256`] as a [`digest::Digest`]."
);

#[cfg(feature = "digest")]
digest_type!(
    Fhash512,
    Mode::Fhash512,
    digest::consts::U64,
    "[`fhash512`] as a [`digest::Digest`]."
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_modes_match_one_shot_functions() {
        for (mode, expected) in [
            (Mode::Fhash256, fhash256(b"hello").to_vec()),
            (Mode::Fhash512, fhash512(b"hello").to_vec()),
            (Mode::Xof(100), fhash_xof(b"hello", 100)),
        ] {
            let mut hasher = Hasher::new(mode);
            hasher.update(b"hel");
            hasher.update(b"lo");
            assert_eq!(hasher.finalize(), expected);
        }
    }

    #[test]
    fn fixed_digests_are_not_xof_prefixes() {
        assert_ne!(&fhash_xof(b"test", 32)[..], &fhash256(b"test")[..]);
        assert_ne!(&fhash_xof(b"test", 64)[..], &fhash512(b"test")[..]);
        assert_ne!(&fhash512(b"test")[..32], &fhash256(b"test")[..]);
    }

    #[test]
    #[cfg(feature = "fast")]
    fn fast_hasher_matches_one_shot() {
        use core::hash::Hasher;
        let mut hasher = FhashHasher::new();
        hasher.write(b"hello");
        assert_eq!(hasher.finish(), fhash_fast64(b"hello"));
        assert_ne!(fhash_fast64(b"hello"), fhash_fast64(b"world"));
    }

    #[test]
    #[cfg(feature = "digest")]
    fn digest_types_match_one_shot_functions() {
        use digest::Digest;
        assert_eq!(
            Fhash256::digest(b"hello").as_slice(),
            &fhash256(b"hello")[..]
        );
        assert_eq!(
            Fhash512::digest(b"hello").as_slice(),
            &fhash512(b"hello")[..]
        );
    }
}
