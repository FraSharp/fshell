//! `undo` puts back the files the last command line's redirections wrote, in
//! either engine and from the child shells a subshell runs in, and refuses to
//! touch any of them once something else has changed it.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::process::ProcessOutput;
use std::io;

fn run(fixture: &ShellFixture, engine: &str, script: &str) -> io::Result<ProcessOutput> {
    fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", engine, "-c", script])
        .run()
        .map_err(io::Error::other)
}

fn assert_outcome(output: &ProcessOutput, status: i32, stdout: &str, stderr: &str) {
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.capture.stdout), stdout);
    assert_eq!(String::from_utf8_lossy(&output.capture.stderr), stderr);
}

fn undo(fixture: &ShellFixture) -> io::Result<ProcessOutput> {
    run(fixture, "--native", "undo")
}

#[test]
fn undo_restores_overwritten_appended_and_created_files_in_both_engines() -> io::Result<()> {
    for engine in ["--native", "--posix"] {
        let fixture = ShellFixture::new()?;
        fixture.create_file("kept.txt", b"old\n")?;
        fixture.create_file("log.txt", b"a\n")?;
        let output = run(
            &fixture,
            engine,
            "echo new > kept.txt; echo b >> log.txt; echo c > made.txt",
        )?;
        assert_outcome(&output, 0, "", "");

        assert_outcome(
            &undo(&fixture)?,
            0,
            "restored kept.txt\ntruncated log.txt\nremoved made.txt\n",
            "",
        );
        assert_eq!(fixture.read_file("kept.txt")?, b"old\n", "{engine}");
        assert_eq!(fixture.read_file("log.txt")?, b"a\n", "{engine}");
        assert!(!fixture.workspace().join("made.txt").exists(), "{engine}");
        fixture.close()?;
    }
    Ok(())
}

#[test]
fn each_undo_reaches_one_command_further_back() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("f.txt", b"0\n")?;
    run(&fixture, "--native", "echo 1 > f.txt; echo 2 > f.txt")?;
    run(&fixture, "--native", "echo 3 > f.txt")?;

    assert_outcome(&undo(&fixture)?, 0, "restored f.txt\n", "");
    assert_eq!(fixture.read_file("f.txt")?, b"2\n");
    // A line that writes a file twice is put back to what it held before the
    // line, not between the two writes.
    assert_outcome(&undo(&fixture)?, 0, "restored f.txt\n", "");
    assert_eq!(fixture.read_file("f.txt")?, b"0\n");
    assert_outcome(
        &undo(&fixture)?,
        1,
        "",
        "<command-line>:1:1: error[FSH-EXEC-005]: undo: nothing to undo\n",
    );
    fixture.close()
}

#[test]
fn each_undo_of_an_append_reaches_one_command_further_back() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("log.txt", b"a\n")?;
    run(&fixture, "--native", "echo b >> log.txt")?;
    run(&fixture, "--native", "echo c >> log.txt")?;

    assert_outcome(&undo(&fixture)?, 0, "truncated log.txt\n", "");
    assert_eq!(fixture.read_file("log.txt")?, b"a\nb\n");
    assert_outcome(&undo(&fixture)?, 0, "truncated log.txt\n", "");
    assert_eq!(fixture.read_file("log.txt")?, b"a\n");
    fixture.close()
}

#[test]
fn a_file_changed_since_the_command_is_left_alone() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("a.txt", b"a\n")?;
    fixture.create_file("b.txt", b"b\n")?;
    run(&fixture, "--native", "echo x > a.txt; echo y > b.txt")?;
    std::fs::write(fixture.workspace().join("b.txt"), b"edited later\n")?;

    assert_outcome(
        &undo(&fixture)?,
        1,
        "",
        "<command-line>:1:1: error[FSH-EXEC-005]: undo: `echo x > a.txt; echo y > b.txt` \
         cannot be undone: b.txt changed since it ran\n",
    );
    assert_eq!(fixture.read_file("a.txt")?, b"x\n");
    assert_eq!(fixture.read_file("b.txt")?, b"edited later\n");
    fixture.close()
}

#[test]
fn a_subshell_writes_into_the_same_step() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("inner.txt", b"before\n")?;
    let output = run(
        &fixture,
        "--posix",
        "(echo inner > inner.txt); echo outer > outer.txt",
    )?;
    assert_outcome(&output, 0, "", "");

    assert_outcome(
        &undo(&fixture)?,
        0,
        "restored inner.txt\nremoved outer.txt\n",
        "",
    );
    assert_eq!(fixture.read_file("inner.txt")?, b"before\n");
    fixture.close()
}

#[test]
fn a_script_file_is_not_journaled() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("f.txt", b"old\n")?;
    fixture.create_file("write.fsh", b"echo new > f.txt\n")?;
    let output = fixture
        .command(shell_executable()?)
        .args(["--no-color", "--no-dym", "--native", "write.fsh"])
        .run()
        .map_err(io::Error::other)?;
    assert_outcome(&output, 0, "", "");

    assert_outcome(
        &undo(&fixture)?,
        1,
        "",
        "<command-line>:1:1: error[FSH-EXEC-005]: undo: nothing to undo\n",
    );
    assert_eq!(fixture.read_file("f.txt")?, b"new\n");
    fixture.close()
}

#[test]
fn a_redirection_after_its_step_is_sealed_is_undone_from_its_own_step() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let output = run(
        &fixture,
        "--posix",
        "exec >/dev/null 2>&1; \
         (while [ ! -e gate ]; do sleep 0.01; done; echo late > late.txt) &",
    )?;
    assert_outcome(&output, 0, "", "");

    // The parent has sealed its step by the time the gate opens, so the entry
    // goes into a step of the child's own instead of being left behind in the
    // sealed one or lost.
    fixture.create_file("gate", b"")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let listed = run(&fixture, "--native", "undo --list | @json")?;
        if String::from_utf8_lossy(&listed.capture.stdout).contains("late.txt") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the late redirection was never journaled: {listed:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert_outcome(&undo(&fixture)?, 0, "removed late.txt\n", "");
    assert!(!fixture.workspace().join("late.txt").exists());
    fixture.close()
}

#[test]
fn undo_list_shows_what_undo_would_do_without_doing_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    fixture.create_file("kept.txt", b"old\n")?;
    fixture.create_file("log.txt", b"a\n")?;
    run(&fixture, "--native", "echo first > kept.txt")?;
    run(
        &fixture,
        "--native",
        "echo new > kept.txt; echo b >> log.txt; echo c > made.txt",
    )?;

    let listing = "{\"changed\":[],\"command\":\"echo new > kept.txt; echo b >> log.txt; echo c > made.txt\",\
                   \"files\":[{\"action\":\"restore\",\"path\":\"kept.txt\"},\
                   {\"action\":\"truncate\",\"path\":\"log.txt\"},\
                   {\"action\":\"remove\",\"path\":\"made.txt\"}]}\n\
                   {\"changed\":[],\"command\":\"echo first > kept.txt\",\
                   \"files\":[{\"action\":\"restore\",\"path\":\"kept.txt\"}]}\n";
    assert_outcome(
        &run(&fixture, "--native", "undo --list | @json")?,
        0,
        listing,
        "",
    );
    assert_eq!(fixture.read_file("kept.txt")?, b"new\n");
    assert!(fixture.workspace().join("made.txt").exists());

    // Listing again changes nothing either: the same steps are still there.
    assert_outcome(
        &run(&fixture, "--native", "undo --list | @json")?,
        0,
        listing,
        "",
    );
    fixture.close()
}

#[test]
fn undo_list_names_the_files_changed_since_a_step() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    run(&fixture, "--native", "echo c > made.txt")?;
    std::fs::write(fixture.workspace().join("made.txt"), b"edited\n")?;
    assert_outcome(
        &run(
            &fixture,
            "--native",
            "undo --list | map command changed | @json",
        )?,
        0,
        "{\"changed\":[\"made.txt\"],\"command\":\"echo c > made.txt\"}\n",
        "",
    );
    fixture.close()
}

#[test]
fn undo_list_is_empty_before_anything_was_written() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    assert_outcome(
        &run(&fixture, "--native", "undo --list | count")?,
        0,
        "0\n",
        "",
    );
    fixture.close()
}
