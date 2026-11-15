// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::constants::IV;
use crate::permutation::{ROUNDS, permute};
use alloc::vec;
use alloc::vec::Vec;

const RATE_BYTES: usize = 64;
const RATE_WORDS: usize = RATE_BYTES / 8;

/// Domain byte appended before padding, so every function is a distinct sponge.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum Domain {
    Fhash256 = 0x00,
    Xof = 0x02,
    Fhash512 = 0x04,
    #[cfg(feature = "fast")]
    Fast = 0x06,
    Mac = 0x08,
    Kdf = 0x10,
}

/// A sponge with a 512-bit rate (words 0..8) and a 512-bit capacity.
#[derive(Clone)]
pub(crate) struct Sponge {
    state: [u64; 16],
    buffer: [u8; RATE_BYTES],
    buf_len: usize,
    domain: Domain,
    rounds: usize,
}

impl Sponge {
    pub(crate) fn new(domain: Domain) -> Self {
        Self::with_rounds(domain, ROUNDS)
    }

    pub(crate) fn with_rounds(domain: Domain, rounds: usize) -> Self {
        Self {
            state: IV,
            buffer: [0; RATE_BYTES],
            buf_len: 0,
            domain,
            rounds,
        }
    }

    pub(crate) fn absorb(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = (RATE_BYTES - self.buf_len).min(data.len());
            self.buffer[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == RATE_BYTES {
                self.absorb_block();
            }
        }
    }

    /// Absorbs `len_le64(field) || field`, zero-filled to the next block, so a
    /// sequence of fields encodes injectively and each starts on a fresh block.
    pub(crate) fn absorb_field(&mut self, field: &[u8]) {
        self.absorb(&(field.len() as u64).to_le_bytes());
        self.absorb(field);
        if self.buf_len != 0 {
            self.buffer[self.buf_len..].fill(0);
            self.absorb_block();
        }
    }

    fn absorb_block(&mut self) {
        for (word, chunk) in self.state[..RATE_WORDS]
            .iter_mut()
            .zip(self.buffer.as_chunks::<8>().0)
        {
            *word ^= u64::from_le_bytes(*chunk);
        }
        permute(&mut self.state, self.rounds);
        self.buf_len = 0;
    }

    /// Pads with `domain || 0x01 || 0x00* || 0x80` and fills `out` from the rate.
    pub(crate) fn squeeze(mut self, out: &mut [u8]) {
        self.absorb(&[self.domain as u8, 0x01]);
        self.buffer[self.buf_len..].fill(0);
        self.buffer[RATE_BYTES - 1] = 0x80;
        self.absorb_block();

        let mut blocks = out.chunks_mut(RATE_BYTES).peekable();
        while let Some(block) = blocks.next() {
            for (chunk, word) in block.chunks_mut(8).zip(&self.state[..RATE_WORDS]) {
                chunk.copy_from_slice(&word.to_le_bytes()[..chunk.len()]);
            }
            if blocks.peek().is_some() {
                permute(&mut self.state, self.rounds);
            }
        }
    }
}

/// What a [`Hasher`] computes; the variant fixes both domain and output length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// [`crate::fhash256`].
    Fhash256,
    /// [`crate::fhash512`].
    Fhash512,
    /// [`crate::fhash_xof`] with this many output bytes.
    Xof(usize),
}

/// Streaming form of [`crate::fhash256`], [`crate::fhash512`] and [`crate::fhash_xof`].
#[derive(Clone)]
pub struct Hasher {
    sponge: Sponge,
    output_len: usize,
}

impl Hasher {
    pub fn new(mode: Mode) -> Self {
        let (domain, output_len) = match mode {
            Mode::Fhash256 => (Domain::Fhash256, 32),
            Mode::Fhash512 => (Domain::Fhash512, 64),
            Mode::Xof(len) => (Domain::Xof, len),
        };
        Self {
            sponge: Sponge::new(domain),
            output_len,
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.sponge.absorb(data);
    }

    pub fn finalize(self) -> Vec<u8> {
        let mut out = vec![0; self.output_len];
        self.sponge.squeeze(&mut out);
        out
    }
}

/// Keyed MAC: `field(key) || field(customization) || message || len_le64(output_len)`.
///
/// Binding the output length makes tags of different lengths unrelated.
pub fn fhash_kmac(key: &[u8], message: &[u8], output_len: usize, customization: &[u8]) -> Vec<u8> {
    let mut sponge = Sponge::new(Domain::Mac);
    sponge.absorb_field(key);
    sponge.absorb_field(customization);
    sponge.absorb(message);
    sponge.absorb(&(output_len as u64).to_le_bytes());
    let mut out = vec![0; output_len];
    sponge.squeeze(&mut out);
    out
}

/// Key derivation: `field(salt) || field(ikm) || field(info) || len_le64(output_len)`.
///
/// Binding the output length makes keys of different lengths unrelated.
pub fn fhash_kdf(ikm: &[u8], salt: &[u8], info: &[u8], output_len: usize) -> Vec<u8> {
    let mut sponge = Sponge::new(Domain::Kdf);
    sponge.absorb_field(salt);
    sponge.absorb_field(ikm);
    sponge.absorb_field(info);
    sponge.absorb(&(output_len as u64).to_le_bytes());
    let mut out = vec![0; output_len];
    sponge.squeeze(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(domain: Domain, message: &[u8], len: usize) -> Vec<u8> {
        let mut sponge = Sponge::new(domain);
        sponge.absorb(message);
        let mut out = vec![0; len];
        sponge.squeeze(&mut out);
        out
    }

    #[test]
    fn streaming_matches_one_shot_at_every_split() {
        let message: Vec<u8> = (0..200u8).collect();
        let whole = digest(Domain::Fhash256, &message, 32);
        for split in 0..=message.len() {
            let mut hasher = Hasher::new(Mode::Fhash256);
            hasher.update(&message[..split]);
            hasher.update(&message[split..]);
            assert_eq!(hasher.finalize(), whole, "split at {split}");
        }
    }

    #[test]
    fn padding_distinguishes_every_length_around_a_block() {
        let outputs: Vec<Vec<u8>> = (60..=130)
            .map(|len| digest(Domain::Fhash256, &vec![0; len], 32))
            .collect();
        for (i, a) in outputs.iter().enumerate() {
            for b in &outputs[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn xof_squeezes_across_blocks_with_prefix_property() {
        let long = digest(Domain::Xof, b"hello", 200);
        assert_eq!(&long[..64], &digest(Domain::Xof, b"hello", 64)[..]);
        assert_eq!(&long[..65], &digest(Domain::Xof, b"hello", 65)[..]);
        assert_ne!(&long[..64], &long[64..128]);
    }

    #[test]
    fn domains_separate_identical_input() {
        let domains = [
            Domain::Fhash256,
            Domain::Xof,
            Domain::Fhash512,
            Domain::Mac,
            Domain::Kdf,
        ];
        for (i, a) in domains.iter().enumerate() {
            for b in &domains[i + 1..] {
                assert_ne!(digest(*a, b"x", 32), digest(*b, b"x", 32));
            }
        }
    }

    #[test]
    fn mac_and_kdf_bind_the_output_length() {
        let short = fhash_kmac(b"key", b"msg", 32, b"");
        let long = fhash_kmac(b"key", b"msg", 64, b"");
        assert_ne!(&long[..32], &short[..]);

        let short = fhash_kdf(b"ikm", b"salt", b"info", 32);
        let long = fhash_kdf(b"ikm", b"salt", b"info", 64);
        assert_ne!(&long[..32], &short[..]);
    }

    #[test]
    fn mac_fields_do_not_shift_into_each_other() {
        assert_ne!(
            fhash_kmac(b"ab", b"c", 32, b""),
            fhash_kmac(b"a", b"bc", 32, b"")
        );
        assert_ne!(
            fhash_kmac(b"k", b"m", 32, b"ab"),
            fhash_kmac(b"k", b"abm", 32, b"")
        );
        assert_ne!(
            fhash_kdf(b"ikm", b"s", b"", 32),
            fhash_kdf(b"", b"s", b"ikm", 32)
        );
    }
}
