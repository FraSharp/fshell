//! `tty-mode` — reports the line discipline of the controlling terminal.
//!
//! A program that reads the terminal needs it cooked: canonical input, so a
//! line arrives on Enter, and echo, so the person typing sees the line. A
//! child of an interactive shell must receive it that way whatever its own
//! standard streams are wired to, so this instrument reads the discipline of
//! `/dev/tty` rather than of its stdin.
//!
//!     $ tty-mode
//!     tty icanon=1 echo=1
//!
//! A raw terminal prints `icanon=0 echo=0`. Like `argvdump`, the output is
//! plain text rather than JSON, so the native engine passes it through
//! unchanged.

use std::io::Write;
use std::os::unix::io::AsRawFd;

fn main() {
    let tty = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
    {
        Ok(tty) => tty,
        Err(error) => fail(&format!("/dev/tty: {error}")),
    };
    // SAFETY: `termios` is a plain C struct, and the fd is open for reading.
    let mut termios = unsafe { std::mem::zeroed::<libc::termios>() };
    // SAFETY: `tcgetattr` only writes into the struct it is given.
    if unsafe { libc::tcgetattr(tty.as_raw_fd(), &mut termios) } != 0 {
        fail(&format!("tcgetattr: {}", std::io::Error::last_os_error()));
    }
    let icanon = termios.c_lflag & libc::ICANON != 0;
    let echo = termios.c_lflag & libc::ECHO != 0;
    println!("tty icanon={} echo={}", u8::from(icanon), u8::from(echo));
}

fn fail(message: &str) -> ! {
    let _ = writeln!(std::io::stderr(), "tty-mode: {message}");
    std::process::exit(1);
}
