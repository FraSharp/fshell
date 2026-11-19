#![no_main]

use fshell_core::diagnostic::{Diagnostic, SerializedDiagnostic};
use fshell_render::{ColorChoice, Destination, RenderFormat, RenderSettings, Sink};
use libfuzzer_sys::fuzz_target;

const FORMATS: &[RenderFormat] = &[
    RenderFormat::Human,
    RenderFormat::Compact,
    RenderFormat::Explain,
    RenderFormat::Json,
    RenderFormat::Posix,
];

fuzz_target!(|data: &[u8]| {
    if data.len() > 64 * 1024 {
        return;
    }
    let Ok(record) = serde_json::from_slice::<SerializedDiagnostic>(data) else {
        return;
    };
    let diagnostic = Diagnostic::from(record);
    let _ = diagnostic.record_json(&());
    let _ = diagnostic.serialized();
    for &format in FORMATS {
        for destination in [Destination::Buffer, Destination::Null, Destination::File] {
            let sink = Sink::new(
                destination,
                RenderSettings {
                    format,
                    color: ColorChoice::Never,
                    ascii: false,
                },
            );
            let _ = sink.render(&diagnostic, &());
        }
    }
});
