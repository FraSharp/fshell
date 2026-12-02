// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Decode a whole buffer of terminal input bytes into the events it carries.
//!
//! The event source applies this grammar to whatever it reads from the
//! device; this entry point applies it to bytes a caller already holds.

use crate::input::InputEvent;
use crate::parse::{AnsiParser, Parse, map_raw_event};

/// Every complete event `bytes` decodes to, in order.
///
/// A trailing partial sequence (a lone `ESC`, an unfinished CSI, an
/// incomplete UTF-8 character) yields no event.
pub fn decode(bytes: &[u8]) -> Vec<InputEvent> {
    let mut parser = AnsiParser::new();
    parser.push(bytes);
    let mut events = Vec::new();
    loop {
        match parser.try_parse() {
            Parse::Event(raw) => events.extend(map_raw_event(raw)),
            Parse::Again => {}
            Parse::NeedMore => return events,
        }
    }
}
