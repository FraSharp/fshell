// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Human-readable byte sizes, in the `du -h` shape.
//!
//! Values are rounded up to one decimal below ten units and to whole units
//! above it, so a displayed size never understates what is stored.

const UNITS: [&str; 6] = ["K", "M", "G", "T", "P", "E"];
const BASE: u64 = 1024;

/// Format a byte count as `4.0K`, `1.5M`, `12G`, or plain `512`.
pub fn human_size(bytes: u64) -> String {
    if bytes < BASE {
        return bytes.to_string();
    }
    let mut unit: u64 = BASE;
    let mut suffix = 0;
    while suffix + 1 < UNITS.len() && bytes >= unit.saturating_mul(BASE) {
        unit = unit.saturating_mul(BASE);
        suffix += 1;
    }
    // Tenths of a unit, rounded up, in 128-bit arithmetic so no input overflows.
    let tenths = (u128::from(bytes) * 10).div_ceil(u128::from(unit));
    if tenths < 100 {
        format!("{}.{}{}", tenths / 10, tenths % 10, UNITS[suffix])
    } else {
        format!(
            "{}{}",
            u128::from(bytes).div_ceil(u128::from(unit)),
            UNITS[suffix]
        )
    }
}

/// Format a byte count in the fixed unit `du` and `df` use by default, where
/// one block is a kibibyte and values are rounded up.
pub fn blocks_kib(bytes: u64) -> u64 {
    bytes.div_ceil(BASE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_bytes_print_plainly() {
        assert_eq!(human_size(0), "0");
        assert_eq!(human_size(1), "1");
        assert_eq!(human_size(1023), "1023");
    }

    #[test]
    fn sizes_round_up_to_one_decimal_below_ten_units() {
        assert_eq!(human_size(1024), "1.0K");
        assert_eq!(human_size(1536), "1.5K");
        assert_eq!(human_size(4096), "4.0K");
        assert_eq!(human_size(1024 * 1024), "1.0M");
        assert_eq!(human_size(1024 * 1024 + 1), "1.1M");
        assert_eq!(human_size(1024 * 1024 * 1024 * 3 / 2), "1.5G");
    }

    #[test]
    fn sizes_above_ten_units_drop_the_decimal() {
        assert_eq!(human_size(10 * 1024), "10K");
        assert_eq!(human_size(1024 * 1024 * 12 + 900 * 1024), "13M");
        assert_eq!(human_size(1024_u64.pow(4)), "1.0T");
        assert_eq!(human_size(u64::MAX), "16E");
    }

    #[test]
    fn kibibyte_blocks_round_up() {
        assert_eq!(blocks_kib(0), 0);
        assert_eq!(blocks_kib(1), 1);
        assert_eq!(blocks_kib(1024), 1);
        assert_eq!(blocks_kib(1025), 2);
    }
}
