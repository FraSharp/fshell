//! `extract` publishes only what stays inside the destination: a symbolic
//! link must resolve within the archive's own tree. In strict mode it needs
//! to read the archive and write the destination, and nothing more.
#![cfg(feature = "extract")]

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use std::io;

enum Entry<'a> {
    Directory(&'a str),
    File(&'a str),
    Symlink(&'a str, &'a str),
}

fn octal(field: &mut [u8], value: u64) {
    let text = format!("{:0width$o}\0", value, width = field.len() - 1);
    field.copy_from_slice(text.as_bytes());
}

/// A minimal ustar archive, written without another copy of libarchive.
fn tar(entries: &[Entry<'_>]) -> Vec<u8> {
    let mut archive = Vec::new();
    for entry in entries {
        let (name, kind, link, data): (&str, u8, &str, &[u8]) = match entry {
            Entry::Directory(name) => (name, b'5', "", b""),
            Entry::File(name) => (name, b'0', "", b"inside\n"),
            Entry::Symlink(name, target) => (name, b'2', target, b""),
        };
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        octal(
            &mut header[100..108],
            if kind == b'5' { 0o755 } else { 0o644 },
        );
        octal(&mut header[108..116], 0);
        octal(&mut header[116..124], 0);
        octal(&mut header[124..136], data.len() as u64);
        octal(&mut header[136..148], 0);
        header[148..156].fill(b' ');
        header[156] = kind;
        header[157..157 + link.len()].copy_from_slice(link.as_bytes());
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let checksum: u32 = header.iter().map(|b| u32::from(*b)).sum();
        header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
        archive.extend_from_slice(&header);
        archive.extend_from_slice(data);
        archive.resize(archive.len().next_multiple_of(512), 0);
    }
    archive.extend_from_slice(&[0u8; 1024]);
    archive
}

#[test]
fn a_link_that_climbs_out_through_another_link_is_refused() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_directory("out")?;
    // Lexically `p/q/x` names `p/X/secret`; physically `s1` is `b`, and two
    // levels above it is outside `out`.
    let archive = tar(&[
        Entry::Directory("b/"),
        Entry::Directory("p/"),
        Entry::Directory("p/q/"),
        Entry::Directory("p/X/"),
        Entry::File("p/X/secret"),
        Entry::Symlink("p/q/s1", "../../b"),
        Entry::Symlink("p/q/x", "s1/../../X/secret"),
    ]);
    fixture.create_file("evil.tar", &archive)?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--native", "-c", "extract -C out -- evil.tar"])
        .run()
        .expect("extract");
    assert_ne!(output.status.code(), Some(0), "{output:?}");
    assert!(
        std::fs::read_dir(fixture.workspace().join("out"))?
            .next()
            .is_none(),
        "nothing is published: {output:?}"
    );
    fixture.close()
}

#[test]
fn a_link_to_a_file_in_the_archive_is_published() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_directory("out")?;
    let archive = tar(&[
        Entry::Directory("p/"),
        Entry::Directory("p/q/"),
        Entry::File("p/data"),
        Entry::Symlink("p/q/link", "../data"),
    ]);
    fixture.create_file("good.tar", &archive)?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--native", "-c", "extract -C out -- good.tar"])
        .run()
        .expect("extract");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        std::fs::read(fixture.workspace().join("out/p/q/link"))?,
        b"inside\n"
    );
    fixture.close()
}

#[test]
fn strict_mode_needs_the_archive_read_and_the_destination_written() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_directory("out")?;
    fixture.create_directory("other")?;
    fixture.create_file("good.tar", &tar(&[Entry::File("data")]))?;
    let extract = |program: &str| {
        fixture
            .command(shell_executable()?)
            .args(["--no-color", "-s", "--native", "-c", program])
            .run()
            .map_err(io::Error::other)
    };
    for (program, denied) in [
        ("extract -C out good.tar", "may not read"),
        (
            "with caps(\"fs.read:good.tar\") { extract -C out good.tar }",
            "may not write to",
        ),
        (
            "with caps(\"fs.read:good.tar\", \"fs.write:out\") { extract -C other good.tar }",
            "may not write to",
        ),
    ] {
        let output = extract(program)?;
        assert_eq!(output.status.code(), Some(1), "{program}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.capture.stderr);
        assert!(
            stderr.contains(&format!(
                "error[FSH-EXEC-003]: capability denied: extract {denied}"
            )),
            "{program}: {stderr}"
        );
    }
    assert!(
        std::fs::read_dir(fixture.workspace().join("out"))?
            .next()
            .is_none()
    );
    assert!(
        std::fs::read_dir(fixture.workspace().join("other"))?
            .next()
            .is_none()
    );

    let output =
        extract("with caps(\"fs.read:good.tar\", \"fs.write:out\") { extract -C out good.tar }")?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        std::fs::read(fixture.workspace().join("out/data"))?,
        b"inside\n"
    );
    fixture.close()
}
