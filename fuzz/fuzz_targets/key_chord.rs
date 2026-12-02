#![no_main]

use fshell_engine::keybindings::KeyChord;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(chord) = KeyChord::parse(text) else {
        return;
    };
    let displayed = chord.to_string();
    let reparsed =
        KeyChord::parse(&displayed).expect("the displayed spelling of a chord parses again");
    assert_eq!(reparsed, chord, "{text:?} displays as {displayed:?}");
});
