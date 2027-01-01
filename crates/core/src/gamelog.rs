//! Turns the game's console output into readable lines and keeps a copy of it.
//!
//! Mojang's logging config prints every message as an XML element:
//!
//! ```text
//! <log4j:Event logger="..." timestamp="..." level="INFO" thread="Render thread">
//!   <log4j:Message><![CDATA[Setting user: Steve]]></log4j:Message>
//! </log4j:Event>
//! ```
//!
//! Anything else, such as messages of Java itself, is passed through unchanged.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::process::Stream;

/// An unfinished event larger than this is printed as it is.
const MAX_EVENT: usize = 64 * 1024;
/// Longest line kept in memory. The log file holds the whole line.
const MAX_KEPT_LINE: usize = 4 * 1024;

const CDATA_START: &str = "<![CDATA[";
const CDATA_END: &str = "]]>";

/// Reads one output stream of the game, line by line.
#[derive(Default)]
pub struct LogParser {
    /// The event read so far. Empty when not inside one.
    pending: String,
    /// How much of `pending` has been searched.
    scanned: usize,
    in_cdata: bool,
}

impl LogParser {
    /// Adds the next line, appending the readable lines it completes to `out`.
    pub fn push(&mut self, line: &str, out: &mut Vec<String>) {
        if self.pending.is_empty() {
            let Some(start) = find_event_start(line) else {
                push_raw(line, out);
                return;
            };
            push_raw(&line[..start], out);
            self.pending.push_str(&line[start..]);
            self.scanned = 1;
            self.in_cdata = false;
        } else {
            self.pending.push_str(line);
        }
        self.scan(out);
    }

    /// Prints what is left of an event that never ended.
    pub fn finish(&mut self, out: &mut Vec<String>) {
        push_raw(&self.pending, out);
        *self = Self::default();
    }

    /// Looks for the end of the pending event, ignoring what is inside CDATA,
    /// where players can put anything by typing it in the chat.
    fn scan(&mut self, out: &mut Vec<String>) {
        loop {
            if self.in_cdata {
                let Some(end) = self.pending[self.scanned..].find(CDATA_END) else {
                    break;
                };
                self.scanned += end + CDATA_END.len();
                self.in_cdata = false;
                continue;
            }
            let Some(next) = self.pending[self.scanned..].find('<') else {
                break;
            };
            let at = self.scanned + next;
            let rest = &self.pending[at..];
            if rest.starts_with(CDATA_START) {
                self.in_cdata = true;
                self.scanned = at + CDATA_START.len();
            } else if event_starts(&self.pending, at) {
                // The previous event was cut off.
                push_raw(&self.pending[..at], out);
                self.pending.drain(..at);
                self.scanned = 1;
            } else if let Some(length) = event_end(rest) {
                let after = self.pending.split_off(at + length);
                let event = std::mem::take(&mut self.pending);
                match format_event(&event) {
                    Some(text) => push_raw(&text, out),
                    None => push_raw(&event, out),
                }
                self.scanned = 0;
                if !after.trim().is_empty() {
                    self.push(&after, out);
                }
                return;
            } else {
                self.scanned = at + 1;
            }
        }
        // Everything up to here has been searched. Tags never span lines.
        self.scanned = self.pending.len();
        if self.pending.len() > MAX_EVENT {
            self.finish(out);
        }
    }
}

/// Appends each non-empty line of `text`.
fn push_raw(text: &str, out: &mut Vec<String>) {
    for line in text.lines() {
        if !line.trim().is_empty() {
            out.push(line.trim_end().to_owned());
        }
    }
}

fn find_event_start(text: &str) -> Option<usize> {
    text.match_indices('<')
        .map(|(index, _)| index)
        .find(|&index| event_starts(text, index))
}

/// Whether an event starts at `at`. The log4j2 tag is a common word, so it only
/// counts at the start of a line.
fn event_starts(text: &str, at: usize) -> bool {
    let rest = &text[at..];
    if tag_named(rest, "<log4j:event") {
        return true;
    }
    let line = text[..at].rsplit('\n').next().unwrap_or("");
    line.trim().is_empty() && tag_named(rest, "<event")
}

/// The length of the closing tag at the start of `text`, if it ends an event.
fn event_end(text: &str) -> Option<usize> {
    ["</log4j:event>", "</event>"]
        .iter()
        .find(|tag| starts_with_ignore_case(text, tag))
        .map(|tag| tag.len())
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// Whether `text` starts with the tag `open`, such as `<event`, and not with a
/// longer name such as `<eventSet`.
fn tag_named(text: &str, open: &str) -> bool {
    starts_with_ignore_case(text, open)
        && text[open.len()..]
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || c == '>' || c == '/')
}

/// The first position outside CDATA sections where `wanted` accepts the text.
fn find_tag(text: &str, wanted: impl Fn(&str) -> bool) -> Option<usize> {
    let mut from = 0;
    while let Some(next) = text[from..].find('<') {
        let at = from + next;
        let rest = &text[at..];
        if rest.starts_with(CDATA_START) {
            from = at + rest.find(CDATA_END)? + CDATA_END.len();
        } else if wanted(rest) {
            return Some(at);
        } else {
            from = at + 1;
        }
    }
    None
}

/// The text inside the first element called `name`, with or without the
/// `log4j:` prefix.
fn element(event: &str, name: &str) -> Option<String> {
    let opens = [format!("<log4j:{name}"), format!("<{name}")];
    let start = find_tag(event, |rest| opens.iter().any(|open| tag_named(rest, open)))?;
    let body = &event[start..];
    let body = &body[body.find('>')? + 1..];
    let closes = [format!("</log4j:{name}>"), format!("</{name}>")];
    let end = find_tag(body, |rest| {
        closes.iter().any(|tag| starts_with_ignore_case(rest, tag))
    })?;
    Some(content(&body[..end]))
}

/// Joins CDATA sections and unescapes the text around them.
fn content(mut body: &str) -> String {
    let Some(first) = body.find(CDATA_START) else {
        return unescape(body.trim());
    };
    body = &body[first..];
    let mut text = String::new();
    while let Some(after) = body.strip_prefix(CDATA_START) {
        let end = after.find(CDATA_END).unwrap_or(after.len());
        text.push_str(&after[..end]);
        body = after.get(end + CDATA_END.len()..).unwrap_or("");
    }
    text
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let pattern = format!(" {name}=\"");
    let tag = tag.replace(['\n', '\r', '\t'], " ");
    let value = &tag[tag.find(&pattern)? + pattern.len()..];
    Some(unescape(&value[..value.find('"')?]))
}

fn unescape(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        result.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest.find(';').and_then(|end| {
            let name = &rest[1..end];
            let c = match name {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix('x') {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end + 1))
        });
        let (c, length) = entity.unwrap_or(('&', 1));
        result.push(c);
        rest = &rest[length..];
    }
    result.push_str(rest);
    result
}

/// `[12:34:56Z] [thread/LEVEL]: message`, then the stack trace if there is one.
///
/// The time is UTC: the standard library cannot tell the local time zone.
fn format_event(event: &str) -> Option<String> {
    let tag = &event[..find_tag_end(event)?];
    let message = element(event, "message");
    let mut thrown = element(event, "throwable").filter(|text| !text.is_empty());
    if thrown.is_none()
        && let Some(at) = find_tag(event, |rest| tag_named(rest, "<thrown"))
    {
        let tag = &event[at..at + find_tag_end(&event[at..])?];
        let name = attribute(tag, "name").unwrap_or_default();
        let message = attribute(tag, "message").unwrap_or_default();
        thrown = Some(format!("{name}: {message}"));
    }
    if message.is_none() && thrown.is_none() {
        return None;
    }

    let mut text = String::new();
    let millis = attribute(tag, "timestamp").or_else(|| attribute(tag, "timeMillis"));
    if let Some(millis) = millis.and_then(|millis| millis.parse::<u64>().ok()) {
        let day = millis / 1000 % 86_400;
        let (hour, minute, second) = (day / 3600, day / 60 % 60, day % 60);
        text = format!("[{hour:02}:{minute:02}:{second:02}Z] ");
    }
    let thread = attribute(tag, "thread").unwrap_or_else(|| "?".to_owned());
    let level = attribute(tag, "level").unwrap_or_else(|| "?".to_owned());
    text.push_str(&format!("[{thread}/{level}]: "));
    text.push_str(&message.unwrap_or_default());
    if let Some(thrown) = thrown {
        text.push('\n');
        text.push_str(&thrown);
    }
    Some(text)
}

/// The index of the `>` that closes the tag at the start of `text`.
fn find_tag_end(text: &str) -> Option<usize> {
    let mut quoted = false;
    text.find(|c| {
        quoted ^= c == '"';
        c == '>' && !quoted
    })
}

/// The log of one run of the game: a file with everything and the last lines in
/// memory.
pub struct GameLog {
    path: PathBuf,
    file: Option<File>,
    last: VecDeque<String>,
    capacity: usize,
    out: LogParser,
    err: LogParser,
}

impl GameLog {
    /// Starts a new log file at `path`, replacing the previous one.
    pub fn create(path: impl Into<PathBuf>, capacity: usize) -> Self {
        let path = path.into();
        let create = || -> io::Result<File> {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            File::create(&path)
        };
        Self {
            // The game still runs if the log cannot be written.
            file: create().ok(),
            path,
            last: VecDeque::new(),
            capacity,
            out: LogParser::default(),
            err: LogParser::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adds a raw line of output. The streams are read separately, so their
    /// events do not get mixed up.
    pub fn push(&mut self, stream: Stream, line: &str) {
        let mut lines = Vec::new();
        match stream {
            Stream::Out => self.out.push(line, &mut lines),
            Stream::Err => self.err.push(line, &mut lines),
        }
        self.keep(lines);
    }

    /// Writes out anything unfinished once the game has exited.
    pub fn finish(&mut self) {
        let mut lines = Vec::new();
        self.out.finish(&mut lines);
        self.err.finish(&mut lines);
        self.keep(lines);
    }

    /// Up to `count` of the newest lines, oldest first.
    pub fn tail(&self, count: usize) -> Vec<String> {
        let skip = self.last.len().saturating_sub(count);
        self.last.iter().skip(skip).cloned().collect()
    }

    fn keep(&mut self, lines: Vec<String>) {
        for mut line in lines {
            if let Some(file) = &mut self.file {
                let _ = writeln!(file, "{line}");
            }
            if line.len() > MAX_KEPT_LINE {
                line.truncate(line.floor_char_boundary(MAX_KEPT_LINE));
            }
            if self.last.len() == self.capacity {
                self.last.pop_front();
            }
            self.last.push_back(line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENT: &str = "<log4j:Event logger=\"a.b\" timestamp=\"45296000\" level=\"INFO\" thread=\"Render thread\">\n\
        \t<log4j:Message><![CDATA[Setting user: Steve]]></log4j:Message>\n\
        </log4j:Event>\n";
    const READABLE: &str = "[12:34:56Z] [Render thread/INFO]: Setting user: Steve";

    fn parse(input: &str) -> Vec<String> {
        let mut parser = LogParser::default();
        let mut out = Vec::new();
        for line in input.split_inclusive('\n') {
            parser.push(line, &mut out);
        }
        parser.finish(&mut out);
        out
    }

    #[test]
    fn an_event_split_over_lines_becomes_one_line() {
        assert_eq!(parse(EVENT), [READABLE]);
        assert_eq!(parse(&EVENT.replace('\n', "\r\n")), [READABLE]);
        assert_eq!(parse(&EVENT.replace(['\n', '\t'], "")), [READABLE]);
    }

    #[test]
    fn other_output_passes_through_around_events() {
        let input = format!("Picked up options\n{EVENT}{EVENT}Error: <nope>\n");

        assert_eq!(
            parse(&input),
            ["Picked up options", READABLE, READABLE, "Error: <nope>"]
        );
    }

    #[test]
    fn stack_traces_keep_their_lines() {
        let input = "<log4j:Event level=\"ERROR\" thread=\"main\">\n\
            <log4j:Message><![CDATA[Crashed]]></log4j:Message>\n\
            <log4j:Throwable><![CDATA[java.lang.RuntimeException: no\n\
            \tat a.B.c(B.java:1)\n\
            ]]></log4j:Throwable>\n\
            </log4j:Event>\n";

        assert_eq!(
            parse(input),
            [
                "[main/ERROR]: Crashed",
                "java.lang.RuntimeException: no",
                "\tat a.B.c(B.java:1)"
            ]
        );
    }

    #[test]
    fn chat_text_cannot_end_or_start_an_event() {
        let message = "<Steve> </log4j:Event><log4j:Event>";
        let input = EVENT.replace("Setting user: Steve", message);

        assert_eq!(
            parse(&input),
            [format!("[12:34:56Z] [Render thread/INFO]: {message}")]
        );
    }

    #[test]
    fn the_log4j2_layout_is_read_too() {
        let input = "<Event timeMillis=\"0\" level=\"WARN\" thread=\"a &amp; b\">\n\
            <Message>1 &lt; 2 &#x41;</Message>\n\
            <Thrown name=\"java.io.IOException\" message=\"gone\"></Thrown>\n\
            </Event>\n";

        assert_eq!(
            parse(input),
            [
                "[00:00:00Z] [a & b/WARN]: 1 < 2 A",
                "java.io.IOException: gone"
            ]
        );
    }

    #[test]
    fn malformed_events_are_not_lost() {
        let cut_off = "<log4j:Event level=\"INFO\" thread=\"main\">\n\
            <log4j:Message><![CDATA[half]]></log4j:Message>\n";
        let printed = parse(&format!("{cut_off}{EVENT}"));
        assert_eq!(
            printed,
            [
                "<log4j:Event level=\"INFO\" thread=\"main\">",
                "<log4j:Message><![CDATA[half]]></log4j:Message>",
                READABLE
            ]
        );

        // The stream ends inside an event.
        assert_eq!(parse(cut_off).len(), 2);
        // There is nothing to read in this one.
        assert_eq!(parse("<Event a=\"\n</Event>\n").len(), 2);
        assert_eq!(parse("<log4j:eventSet>\n"), ["<log4j:eventSet>"]);
        assert_eq!(parse("got <Event a>\nnext\n"), ["got <Event a>", "next"]);
    }

    #[test]
    fn an_endless_event_does_not_grow_without_bound() {
        let mut parser = LogParser::default();
        let mut out = Vec::new();
        parser.push("<log4j:Event>\n", &mut out);
        let line = format!("{}\n", "x".repeat(1024));
        for _ in 0..100 {
            parser.push(&line, &mut out);
        }

        assert!(parser.pending.len() <= MAX_EVENT + line.len());
        assert!(!out.is_empty());
    }

    #[test]
    fn the_log_keeps_the_newest_lines_and_writes_all_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/game.log");
        let mut log = GameLog::create(&path, 2);

        log.push(Stream::Out, "one\n");
        log.push(Stream::Out, "<log4j:Event thread=\"t\" level=\"INFO\">\n");
        // The other stream does not end up inside the event.
        log.push(Stream::Err, "two\n");
        log.push(Stream::Out, "<log4j:Message>three</log4j:Message>\n");
        log.push(Stream::Out, "</log4j:Event>\n");
        log.finish();

        assert_eq!(log.tail(10), ["two", "[t/INFO]: three"]);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "one\ntwo\n[t/INFO]: three\n"
        );
    }
}
