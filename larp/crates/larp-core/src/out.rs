//! Printing that cannot end the process.
//!
//! `println!` and `eprintln!` panic when the write fails, and the layer's
//! output is a pipe: the start script reads it into the run's log. When the
//! reader goes away first (the script stopped, its window closed) the next
//! print panics; on a title thread that panic meets a function that cannot
//! unwind and the process aborts, with nothing in the log, which is the pipe
//! that just closed. A run ended that way ("failed printing to stdout: The
//! pipe is being closed", then exit 0xC0000409).
//!
//! So nothing that runs with the title prints with the standard macros.
//! [`outln!`](crate::outln), [`out!`](crate::out!), [`errln!`](crate::errln)
//! and [`err!`](crate::err!) take the same arguments, write the same bytes,
//! and count a failed write ([`lost`]) instead of panicking. The test
//! `tests/prints.rs` of this crate keeps the standard macros out of the
//! other crates' sources.

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

/// Prints that did not reach their stream.
static LOST: AtomicU64 = AtomicU64::new(0);

/// How many prints did not reach their stream since the start.
pub fn lost() -> u64 {
    LOST.load(Ordering::Relaxed)
}

/// Writes `args` (and a line end) to `to` as one write; false if it failed.
fn put(to: &mut impl Write, args: std::fmt::Arguments, line: bool) -> bool {
    let mut text = args.to_string();
    if line {
        text.push('\n');
    }
    to.write_all(text.as_bytes()).and_then(|()| to.flush()).is_ok()
}

#[doc(hidden)]
pub fn stdout(args: std::fmt::Arguments, line: bool) {
    if !put(&mut std::io::stdout().lock(), args, line) {
        LOST.fetch_add(1, Ordering::Relaxed);
    }
}

#[doc(hidden)]
pub fn stderr(args: std::fmt::Arguments, line: bool) {
    if !put(&mut std::io::stderr().lock(), args, line) {
        LOST.fetch_add(1, Ordering::Relaxed);
    }
}

/// `println!` that cannot panic.
#[macro_export]
macro_rules! outln {
    () => { $crate::out::stdout(format_args!(""), true) };
    ($($arg:tt)*) => { $crate::out::stdout(format_args!($($arg)*), true) };
}

/// `print!` that cannot panic.
#[macro_export]
macro_rules! out {
    ($($arg:tt)*) => { $crate::out::stdout(format_args!($($arg)*), false) };
}

/// `eprintln!` that cannot panic.
#[macro_export]
macro_rules! errln {
    () => { $crate::out::stderr(format_args!(""), true) };
    ($($arg:tt)*) => { $crate::out::stderr(format_args!($($arg)*), true) };
}

/// `eprint!` that cannot panic.
#[macro_export]
macro_rules! err {
    ($($arg:tt)*) => { $crate::out::stderr(format_args!($($arg)*), false) };
}

#[cfg(test)]
mod tests {
    use super::put;
    use std::io::{Error, ErrorKind, Write};

    /// A pipe whose reader is gone.
    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(Error::new(ErrorKind::BrokenPipe, "The pipe is being closed. (os error 232)"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Counts the writes it is given.
    #[derive(Default)]
    struct Kept(Vec<u8>, usize);
    impl Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.extend_from_slice(bytes);
            self.1 += 1;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_closed_pipe_is_a_lost_print_not_a_panic() {
        assert!(!put(&mut Closed, format_args!("frame {}", 7), true));
        assert!(!put(&mut Closed, format_args!(""), true), "a bare line end too");
    }

    #[test]
    fn a_print_is_one_write_with_its_line_end() {
        let mut kept = Kept::default();
        assert!(put(&mut kept, format_args!("bound {}: {} hle", "a.dll", 3), true));
        assert!(put(&mut kept, format_args!("no end"), false));
        assert!(put(&mut kept, format_args!(""), true));
        assert_eq!(kept.0, b"bound a.dll: 3 hle\nno end\n");
        assert_eq!(kept.1, 3, "each print reaches the stream whole: lines of two threads do not mix");
    }

    #[test]
    fn the_macros_take_what_the_standard_ones_take() {
        let name = "x";
        crate::outln!();
        crate::outln!("plain");
        crate::outln!("{name} {} {:>4}", 1, 2.5);
        crate::out!("{name}");
        crate::errln!();
        crate::errln!("{name:?}");
        crate::err!("{}", name);
    }
}
