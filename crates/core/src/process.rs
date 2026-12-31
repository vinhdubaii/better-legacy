//! Runs the game and passes its output through.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;

use crate::error::{Error, Result};
use crate::launch::LaunchCommand;

/// Shorter tokens are placeholders, not secrets, and replacing them would
/// garble ordinary text.
const MIN_SECRET: usize = 8;

/// The longest command line Windows accepts, with its terminating null.
const MAX_COMMAND_LINE: usize = 32_767;

/// These add the user's own options to any Java.
const JAVA_OPTION_VARIABLES: [&str; 3] = ["JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"];

/// Starts the game and waits for it to exit, copying what it prints to `out`
/// and `err` as it arrives, without `secret`.
pub fn run(
    command: &LaunchCommand,
    secret: &str,
    out: impl Write + Send,
    err: impl Write + Send,
) -> Result<ExitStatus> {
    let failed = |error: io::Error| Error::JavaFailed {
        path: command.java.clone(),
        reason: error.to_string(),
    };
    let mut process = Command::new(&command.java);
    process
        .args(&command.arguments)
        .current_dir(&command.game_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in JAVA_OPTION_VARIABLES {
        process.env_remove(name);
    }
    let mut child = process.spawn().map_err(failed)?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    thread::scope(|scope| {
        if let Some(stdout) = stdout {
            scope.spawn(move || forward(stdout, out, secret));
        }
        if let Some(stderr) = stderr {
            scope.spawn(move || forward(stderr, err, secret));
        }
    });
    child.wait().map_err(failed)
}

/// Copies `from` to `to` line by line until it ends.
fn forward(from: impl Read, mut to: impl Write, secret: &str) {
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
        let line = String::from_utf8_lossy(&line);
        // Keep reading if writing fails, so the game is never blocked.
        let _ = to.write_all(line.as_bytes()).and_then(|()| to.flush());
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
        let mut output = Vec::new();
        forward(input.as_bytes(), &mut output, secret);
        String::from_utf8(output).unwrap()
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
        let mut output = Vec::new();

        // "Cafe" with the e acute of Windows code page 1252.
        forward(&b"Caf\xe9\n"[..], &mut output, "0");

        assert_eq!(String::from_utf8(output).unwrap(), "Caf\u{fffd}\n");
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
