//! Runs the game and passes its output through.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, PoisonError};
use std::thread;

use crate::error::{Error, Result};
use crate::launch::LaunchCommand;

/// Shorter tokens are placeholders, not secrets, and replacing them would
/// garble ordinary text.
const MIN_SECRET: usize = 8;

/// The longest command line Windows accepts, with its terminating null.
const MAX_COMMAND_LINE: usize = 32_767;

/// These add the user's own options to any Java.
pub(crate) const JAVA_OPTION_VARIABLES: [&str; 3] =
    ["JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"];

/// Which output of the game a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

/// A game that has been started.
pub struct Game {
    child: Child,
    java: PathBuf,
    /// Removed from everything the game prints.
    secret: String,
}

/// Starts the game. Call [`Game::wait`] right away: the game stops if nobody
/// reads what it prints.
///
/// Use `javaw.exe` as the command's Java to avoid a console window.
pub fn start(command: &LaunchCommand, secret: &str) -> Result<Game> {
    let mut process = Command::new(&command.java);
    process
        .args(&command.arguments)
        .current_dir(&command.game_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in JAVA_OPTION_VARIABLES {
        process.env_remove(name);
    }
    let child = process.spawn().map_err(java_failed(&command.java))?;
    Ok(Game {
        child,
        java: command.java.clone(),
        secret: secret.to_owned(),
    })
}

impl Game {
    /// Waits for the game to exit, passing each line it prints to `on_line` as
    /// it arrives. Lines keep their line ending.
    pub fn wait(mut self, on_line: impl Fn(Stream, &str) + Send + Sync) -> Result<ExitStatus> {
        let stdout = self.child.stdout.take();
        let stderr = self.child.stderr.take();
        let (secret, on_line) = (&self.secret, &on_line);
        thread::scope(|scope| {
            if let Some(stdout) = stdout {
                scope.spawn(move || {
                    read_lines(stdout, secret, |line| on_line(Stream::Out, line));
                });
            }
            if let Some(stderr) = stderr {
                scope.spawn(move || {
                    read_lines(stderr, secret, |line| on_line(Stream::Err, line));
                });
            }
        });
        self.child.wait().map_err(java_failed(&self.java))
    }
}

/// Starts the game and waits for it to exit, copying what it prints to `out`
/// and `err` as it arrives, without `secret`.
pub fn run(
    command: &LaunchCommand,
    secret: &str,
    out: impl Write + Send,
    err: impl Write + Send,
) -> Result<ExitStatus> {
    let out = Mutex::new(out);
    let err = Mutex::new(err);
    start(command, secret)?.wait(|stream, line| match stream {
        Stream::Out => print(&out, line),
        Stream::Err => print(&err, line),
    })
}

/// Keeps going if writing fails, so the game is never blocked.
fn print(to: &Mutex<impl Write>, line: &str) {
    let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = to.write_all(line.as_bytes()).and_then(|()| to.flush());
}

fn java_failed(java: &Path) -> impl FnOnce(io::Error) -> Error {
    move |error| Error::JavaFailed {
        path: java.to_path_buf(),
        reason: error.to_string(),
    }
}

/// Reads `from` line by line until it ends.
fn read_lines(from: impl Read, secret: &str, mut on_line: impl FnMut(&str)) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    loop {
        line.clear();
        match from.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        // Java may print in the system code page, and the Windows console
        // refuses bytes that are not UTF-8, which would drop the whole line.
        let line = redact(&line, secret.as_bytes());
        on_line(&String::from_utf8_lossy(&line));
    }
}

fn redact(line: &[u8], secret: &[u8]) -> Vec<u8> {
    if secret.len() < MIN_SECRET {
        return line.to_vec();
    }
    let mut result = Vec::with_capacity(line.len());
    let mut rest = line;
    while let Some(&first) = rest.first() {
        if let Some(after) = rest.strip_prefix(secret) {
            result.extend_from_slice(b"<redacted>");
            rest = after;
        } else {
            result.push(first);
            rest = &rest[1..];
        }
    }
    result
}

/// Fails with advice if Windows could not start a command this long.
pub(crate) fn check_length(command: &LaunchCommand) -> Result<()> {
    let program = command.java.to_string_lossy();
    // The program is always quoted, and each argument follows a space.
    let length = program.encode_utf16().count()
        + 2
        + command
            .arguments
            .iter()
            .map(|argument| 1 + quoted_length(argument))
            .sum::<usize>()
        + 1;
    if length > MAX_COMMAND_LINE {
        return Err(Error::Launch(format!(
            "the command line would be {length} characters and Windows allows \
             {MAX_COMMAND_LINE}. Use a shorter --data-dir"
        )));
    }
    Ok(())
}

/// How many UTF-16 units `argument` takes once quoted for Windows, by the same
/// rules as [`Command`].
fn quoted_length(argument: &str) -> usize {
    let quoted = argument.is_empty() || argument.contains([' ', '\t']);
    let mut length = 0;
    let mut backslashes = 0;
    for c in argument.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            // A quote is escaped, and so are the backslashes before it.
            if c == '"' {
                length += backslashes + 1;
            }
            backslashes = 0;
        }
        length += c.len_utf16();
    }
    if quoted {
        // Backslashes before the closing quote are doubled.
        length += backslashes + 2;
    }
    length
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forwarded(input: &str, secret: &str) -> String {
        let mut output = String::new();
        read_lines(input.as_bytes(), secret, |line| output.push_str(line));
        output
    }

    #[test]
    fn output_is_copied_without_the_token() {
        let input = "Session ID is token:abcdefgh123:00\nabcdefgh123abcdefgh123\nlast";

        assert_eq!(
            forwarded(input, "abcdefgh123"),
            "Session ID is token:<redacted>:00\n<redacted><redacted>\nlast"
        );
    }

    #[test]
    fn a_placeholder_token_does_not_garble_the_output() {
        assert_eq!(forwarded("100 of 100\n", "0"), "100 of 100\n");
    }

    #[test]
    fn output_that_is_not_utf8_is_still_printed() {
        let mut output = String::new();

        // "Cafe" with the e acute of Windows code page 1252.
        read_lines(&b"Caf\xe9\n"[..], "0", |line| output.push_str(line));

        assert_eq!(output, "Caf\u{fffd}\n");
    }

    #[test]
    fn quoting_is_counted() {
        assert_eq!(quoted_length("abc"), 3);
        assert_eq!(quoted_length(""), 2);
        assert_eq!(quoted_length("a b"), 5);
        // a\"b
        assert_eq!(quoted_length("a\"b"), 4);
        // "a b\\"
        assert_eq!(quoted_length("a b\\"), 7);
        assert_eq!(quoted_length("𝄞"), 2);
    }

    #[test]
    fn a_command_line_that_windows_refuses_is_reported() {
        let command = |length| LaunchCommand {
            java: "java".into(),
            arguments: vec!["x".repeat(length)],
            game_dir: ".".into(),
        };
        // "java" with its quotes, a space and the null take 8.
        assert!(check_length(&command(32_759)).is_ok());
        assert!(check_length(&command(32_760)).is_err());
    }
}
