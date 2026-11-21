//! `select` lets the user choose items on the terminal with the keyboard. The
//! interface is drawn on the terminal while the chosen items are the command's
//! output, so each specification sends that output to a file and watches the
//! screen for the pointer to reach an item before it presses the next key.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use fshell_test_support::terminal::{Key, Terminal};
use std::io;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

fn start(fixture: &ShellFixture, script: &str) -> io::Result<Terminal> {
    fixture
        .terminal(shell_executable()?)
        .args(["--native", "--no-color", "-c", script])
        .spawn()
}

fn pointer_at(terminal: &Terminal, item: &str) -> io::Result<()> {
    terminal.wait_for_text(&format!("❯ {item}"), TIMEOUT)
}

fn chosen(fixture: &ShellFixture, terminal: &Terminal) -> io::Result<String> {
    let status = terminal.wait_for_exit(TIMEOUT)?;
    assert_eq!((status.exit_code(), status.signal()), (0, None));
    Ok(String::from_utf8_lossy(&fixture.read_file("chosen")?).into_owned())
}

#[test]
fn the_pointer_starts_on_the_first_argument_and_enter_chooses_it() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture, "select alpha beta gamma > chosen")?;
    pointer_at(&terminal, "alpha")?;
    terminal.press(Key::Enter)?;
    assert_eq!(chosen(&fixture, &terminal)?, "alpha\n");
    fixture.close()
}

#[test]
fn down_moves_the_pointer_to_another_argument() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture, "select alpha beta gamma > chosen")?;
    pointer_at(&terminal, "alpha")?;
    terminal.press(Key::Down)?;
    pointer_at(&terminal, "beta")?;
    terminal.press(Key::Enter)?;
    assert_eq!(chosen(&fixture, &terminal)?, "beta\n");
    fixture.close()
}

#[test]
fn up_moves_the_pointer_back() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture, "select alpha beta gamma > chosen")?;
    pointer_at(&terminal, "alpha")?;
    terminal.press(Key::Down)?;
    terminal.press(Key::Down)?;
    pointer_at(&terminal, "gamma")?;
    terminal.press(Key::Up)?;
    pointer_at(&terminal, "beta")?;
    terminal.press(Key::Enter)?;
    assert_eq!(chosen(&fixture, &terminal)?, "beta\n");
    fixture.close()
}

#[test]
fn a_pipeline_supplies_the_items_to_choose_from() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture, "printf 'one\\ntwo\\nthree\\n' | select > chosen")?;
    pointer_at(&terminal, "one")?;
    terminal.press(Key::Down)?;
    terminal.press(Key::Down)?;
    pointer_at(&terminal, "three")?;
    terminal.press(Key::Enter)?;
    assert_eq!(chosen(&fixture, &terminal)?, "three\n");
    fixture.close()
}

#[test]
fn typing_filters_the_items_and_enter_chooses_the_best_match() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture, "select alpha beta gamma > chosen")?;
    pointer_at(&terminal, "alpha")?;
    terminal.send_text("gam")?;
    terminal.wait_for_text("1/3", TIMEOUT)?;
    pointer_at(&terminal, "gamma")?;
    terminal.press(Key::Enter)?;
    assert_eq!(chosen(&fixture, &terminal)?, "gamma\n");
    fixture.close()
}

#[test]
fn multi_selection_outputs_every_checked_item_in_list_order() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture, "select -m red green blue > chosen")?;
    terminal.wait_for_text("0/3 selected", TIMEOUT)?;
    terminal.wait_for_text("❯ [ ] red", TIMEOUT)?;
    terminal.send_text(" ")?;
    terminal.wait_for_text("1/3 selected", TIMEOUT)?;
    terminal.wait_for_text("❯ [ ] green", TIMEOUT)?;
    terminal.press(Key::Down)?;
    terminal.wait_for_text("❯ [ ] blue", TIMEOUT)?;
    terminal.send_text(" ")?;
    terminal.wait_for_text("2/3 selected", TIMEOUT)?;
    terminal.press(Key::Enter)?;
    assert_eq!(chosen(&fixture, &terminal)?, "red\nblue\n");
    fixture.close()
}

#[test]
fn escape_chooses_nothing() -> io::Result<()> {
    let fixture = ShellFixture::new()?;
    let terminal = start(&fixture, "select alpha beta gamma > chosen")?;
    pointer_at(&terminal, "alpha")?;
    terminal.press(Key::Down)?;
    pointer_at(&terminal, "beta")?;
    terminal.press(Key::Escape)?;
    assert_eq!(chosen(&fixture, &terminal)?, "");
    fixture.close()
}
