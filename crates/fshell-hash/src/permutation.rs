// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The fhash permutation on a 4×4 matrix of 64-bit words (row-major).
//!
//! One round is: round constants into row 0, BLAKE2b's G on the four columns,
//! G on the four diagonals, then a bit-sliced χ between the top and bottom
//! halves. G gives carry-based nonlinearity and fast diffusion; χ adds a
//! degree-2 Boolean nonlinearity that is not linear on the most significant
//! bit, where modular addition is. The constants break the column symmetry
//! the bare G network preserves.

use crate::constants::ROUND_CONSTANTS;

pub(crate) const ROUNDS: usize = 16;

const _: () = assert!(ROUND_CONSTANTS.len() == ROUNDS * 4);

#[inline(always)]
fn g(s: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_right(32);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(24);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_right(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(63);
}

/// Each half updates from the other, so the layer is an involution per step
/// and therefore a bijection.
#[inline(always)]
fn chi(s: &mut [u64; 16]) {
    for i in 0..8 {
        s[i] ^= !s[i + 8] & s[(i + 1) % 8 + 8];
    }
    for i in 8..16 {
        s[i] ^= !s[i - 8] & s[(i - 7) % 8];
    }
}

#[inline(always)]
fn round(s: &mut [u64; 16], constants: &[u64; 4]) {
    for (word, c) in s[..4].iter_mut().zip(constants) {
        *word ^= c;
    }
    g(s, 0, 4, 8, 12);
    g(s, 1, 5, 9, 13);
    g(s, 2, 6, 10, 14);
    g(s, 3, 7, 11, 15);
    g(s, 0, 5, 10, 15);
    g(s, 1, 6, 11, 12);
    g(s, 2, 7, 8, 13);
    g(s, 3, 4, 9, 14);
    chi(s);
}

/// Applies the first `rounds` rounds (at most [`ROUNDS`]).
pub(crate) fn permute(s: &mut [u64; 16], rounds: usize) {
    for constants in ROUND_CONSTANTS.as_chunks::<4>().0.iter().take(rounds) {
        round(s, constants);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g_inverse(s: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize) {
        s[b] = s[b].rotate_left(63) ^ s[c];
        s[c] = s[c].wrapping_sub(s[d]);
        s[d] = s[d].rotate_left(16) ^ s[a];
        s[a] = s[a].wrapping_sub(s[b]);
        s[b] = s[b].rotate_left(24) ^ s[c];
        s[c] = s[c].wrapping_sub(s[d]);
        s[d] = s[d].rotate_left(32) ^ s[a];
        s[a] = s[a].wrapping_sub(s[b]);
    }

    fn chi_inverse(s: &mut [u64; 16]) {
        for i in 8..16 {
            s[i] ^= !s[i - 8] & s[(i - 7) % 8];
        }
        for i in 0..8 {
            s[i] ^= !s[i + 8] & s[(i + 1) % 8 + 8];
        }
    }

    fn permute_inverse(s: &mut [u64; 16]) {
        for constants in ROUND_CONSTANTS.as_chunks::<4>().0.iter().rev() {
            chi_inverse(s);
            g_inverse(s, 3, 4, 9, 14);
            g_inverse(s, 2, 7, 8, 13);
            g_inverse(s, 1, 6, 11, 12);
            g_inverse(s, 0, 5, 10, 15);
            g_inverse(s, 3, 7, 11, 15);
            g_inverse(s, 2, 6, 10, 14);
            g_inverse(s, 1, 5, 9, 13);
            g_inverse(s, 0, 4, 8, 12);
            for (word, c) in s[..4].iter_mut().zip(constants) {
                *word ^= c;
            }
        }
    }

    #[test]
    fn permutation_is_invertible() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..64 {
            let original: [u64; 16] = core::array::from_fn(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x
            });
            let mut s = original;
            permute(&mut s, ROUNDS);
            assert_ne!(s, original);
            permute_inverse(&mut s);
            assert_eq!(s, original);
        }
    }

    #[test]
    fn equal_columns_do_not_stay_equal() {
        let mut s: [u64; 16] = core::array::from_fn(|i| [1, 2, 3, 4][i / 4]);
        permute(&mut s, 1);
        assert!((1..4).any(|col| (0..4).any(|row| s[row * 4 + col] != s[row * 4])));
    }

    #[test]
    fn zero_rounds_is_identity() {
        let mut s = [0xDEAD_BEEF_CAFE_BABEu64; 16];
        permute(&mut s, 0);
        assert_eq!(s, [0xDEAD_BEEF_CAFE_BABEu64; 16]);
    }
}
