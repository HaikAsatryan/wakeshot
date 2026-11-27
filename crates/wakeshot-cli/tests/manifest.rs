//! The manifest embedded in `wakeshot.exe`.

use std::{fs, path::Path};

// The Store's certification kit (WACK, DPIAwarenessValidation) warns on any exe in the package without per-monitor
// v2 DPI awareness, and that test is not optional. The same two lines as the tray's manifest.
const DPI_AWARE: &str =
    r#"<dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>"#;
const DPI_AWARENESS: &str = r#"<dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>"#;

fn manifest() -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("wakeshot.exe.manifest")).unwrap()
}

/// The text from `open` up to the first `close` after it.
fn section<'a>(text: &'a str, open: &str, close: &str) -> &'a str {
    let start = text
        .find(open)
        .unwrap_or_else(|| panic!("no {open} in:\n{text}"));
    let length = text[start..]
        .find(close)
        .unwrap_or_else(|| panic!("no {close} after {open}"));
    &text[start..start + length]
}

#[test]
fn the_manifest_asks_for_per_monitor_v2_dpi_awareness() {
    let text = manifest();
    // Windows reads these only under the asm.v3 application element; the compatibility block has an `<application>`
    // of its own.
    let application = section(
        &text,
        r#"<application xmlns="urn:schemas-microsoft-com:asm.v3">"#,
        "</application>",
    );
    let settings = section(application, "<windowsSettings>", "</windowsSettings>");
    assert!(settings.contains(DPI_AWARE), "{settings}");
    assert!(settings.contains(DPI_AWARENESS), "{settings}");
}

#[test]
fn the_exe_carries_the_manifest_as_written() {
    // The resource compiler stores the file's bytes as they are, so a stale or missing embed shows here.
    let text = manifest();
    let exe = fs::read(env!("CARGO_BIN_EXE_wakeshot")).unwrap();
    assert!(
        exe.windows(text.len())
            .any(|bytes| bytes == text.as_bytes()),
        "wakeshot.exe does not hold wakeshot.exe.manifest byte for byte"
    );
}
