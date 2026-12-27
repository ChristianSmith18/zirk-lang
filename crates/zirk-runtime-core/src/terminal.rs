//! Host-free behaviour of `std.terminal`: style rendering, content escaping,
//! key decoding, and the progress display. The native runtime supplies the
//! terminal; the interpreter is never one.

use std::fmt::Write as _;

/// Operation codes shared by code generation, the runtime, and the interpreter.
pub mod ops {
    pub const IS_TERMINAL: i32 = 1;
    pub const COLOR_LEVEL: i32 = 2;
    pub const SIZE: i32 = 3;
    pub const RENDER: i32 = 4;
    pub const CONTROL: i32 = 6;
    pub const RAW_ENTER: i32 = 7;
    pub const RAW_LEAVE: i32 = 8;
    pub const READ_KEY: i32 = 9;
    pub const READ_KEY_ASYNC: i32 = 10;
    pub const PROGRESS_NEW: i32 = 11;
    pub const PROGRESS_UPDATE: i32 = 12;
    pub const PROGRESS_PRINTLN: i32 = 13;
}

/// `std.terminal` `TerminalError` discriminants, in declaration order.
pub mod errors {
    pub const NOT_A_TERMINAL: i32 = 0;
    pub const UNSUPPORTED: i32 = 1;
    pub const BUSY: i32 = 2;
    pub const CLOSED: i32 = 3;
    pub const END_OF_INPUT: i32 = 4;
    pub const IO: i32 = 5;
}

/// `std.terminal` `ColorLevel` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ColorLevel {
    None = 0,
    Basic = 1,
    Ansi256 = 2,
    TrueColor = 3,
}

/// `std.terminal` `StandardStream` order.
pub const STREAM_STDIN: u64 = 0;
pub const STREAM_STDOUT: u64 = 1;
pub const STREAM_STDERR: u64 = 2;

/// The color level of a destination from what the host reports about it.
pub fn color_level(
    is_terminal: bool,
    no_color: Option<&str>,
    term: Option<&str>,
    color_term: Option<&str>,
) -> ColorLevel {
    if !is_terminal || no_color.is_some_and(|value| !value.is_empty()) || term == Some("dumb") {
        return ColorLevel::None;
    }
    if matches!(color_term, Some("truecolor" | "24bit")) {
        ColorLevel::TrueColor
    } else if term.is_some_and(|term| term.contains("256color")) {
        ColorLevel::Ansi256
    } else {
        ColorLevel::Basic
    }
}

/// `text` with every control character except line feed and tab written as a
/// visible escape, so content never drives the terminal.
pub fn escape_content(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() && character != '\n' && character != '\t' {
            escaped.extend(character.escape_default());
        } else {
            escaped.push(character);
        }
    }
    escaped
}

pub const ATTRIBUTE_BOLD: u64 = 1;
pub const ATTRIBUTE_DIM: u64 = 2;
pub const ATTRIBUTE_ITALIC: u64 = 4;
pub const ATTRIBUTE_UNDERLINE: u64 = 8;
pub const ATTRIBUTE_REVERSE: u64 = 16;
pub const ATTRIBUTE_STRIKETHROUGH: u64 = 32;

/// A color code is `0` for the default color, or a kind in the top byte: `1`
/// one of the 16 basic colors, `2` a 256-color index, `3` `0xRRGGBB`.
pub const COLOR_KIND_SHIFT: u32 = 24;

const BASIC_RGB: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];

fn indexed_rgb(index: u8) -> (u8, u8, u8) {
    match index {
        0..=15 => BASIC_RGB[usize::from(index)],
        16..=231 => {
            let value = index - 16;
            (
                CUBE[usize::from(value / 36)],
                CUBE[usize::from(value / 6 % 6)],
                CUBE[usize::from(value % 6)],
            )
        }
        _ => {
            let gray = 8 + (index - 232) * 10;
            (gray, gray, gray)
        }
    }
}

fn distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let square = |x: u8, y: u8| u32::from(x.abs_diff(y)).pow(2);
    square(a.0, b.0) + square(a.1, b.1) + square(a.2, b.2)
}

fn nearest(rgb: (u8, u8, u8), from: u8, to: u8) -> u8 {
    (from..=to)
        .min_by_key(|&index| distance(rgb, indexed_rgb(index)))
        .unwrap_or(from)
}

/// The SGR parameters for one color at the destination's level, without the
/// separator. `base` is 30 for foreground and 40 for background.
fn color_parameters(code: u64, level: ColorLevel, base: u8) -> Option<String> {
    let kind = code >> COLOR_KIND_SHIFT;
    let value = code & 0x00ff_ffff;
    let basic = |index: u8| {
        if index < 8 {
            (base + index).to_string()
        } else {
            (base + 60 + index - 8).to_string()
        }
    };
    let rgb = ((value >> 16) as u8, (value >> 8) as u8, value as u8);
    match (kind, level) {
        (_, ColorLevel::None) => None,
        (1, _) => Some(basic((value & 15) as u8)),
        (2, ColorLevel::Basic) => Some(basic(nearest(indexed_rgb(value as u8), 0, 15))),
        (2, _) => Some(format!("{};5;{}", base + 8, value as u8)),
        (3, ColorLevel::TrueColor) => Some(format!("{};2;{};{};{}", base + 8, rgb.0, rgb.1, rgb.2)),
        (3, ColorLevel::Ansi256) => Some(format!("{};5;{}", base + 8, nearest(rgb, 16, 255))),
        (3, ColorLevel::Basic) => Some(basic(nearest(rgb, 0, 15))),
        _ => None,
    }
}

/// Styled text for a destination of the given level. The content is escaped at
/// every level.
pub fn render(
    text: &str,
    attributes: u64,
    foreground: u64,
    background: u64,
    level: ColorLevel,
) -> String {
    let content = escape_content(text);
    if level == ColorLevel::None {
        return content;
    }
    let mut parameters = Vec::new();
    for (attribute, parameter) in [
        (ATTRIBUTE_BOLD, "1"),
        (ATTRIBUTE_DIM, "2"),
        (ATTRIBUTE_ITALIC, "3"),
        (ATTRIBUTE_UNDERLINE, "4"),
        (ATTRIBUTE_REVERSE, "7"),
        (ATTRIBUTE_STRIKETHROUGH, "9"),
    ] {
        if attributes & attribute != 0 {
            parameters.push(parameter.to_string());
        }
    }
    parameters.extend(color_parameters(foreground, level, 30));
    parameters.extend(color_parameters(background, level, 40));
    if parameters.is_empty() {
        return content;
    }
    format!("\x1b[{}m{content}\x1b[0m", parameters.join(";"))
}

/// The control sequence of one cursor or screen operation, numbered as
/// `std.terminal` numbers them. Positions are zero based.
pub fn control_sequence(operation: u64, first: u64, second: u64) -> Option<String> {
    let count = |value: u64| value.min(65_535);
    let step = |letter: char| {
        if first == 0 {
            String::new()
        } else {
            format!("\x1b[{}{letter}", count(first))
        }
    };
    Some(match operation {
        0 => format!(
            "\x1b[{};{}H",
            count(second).saturating_add(1),
            count(first).saturating_add(1)
        ),
        1 => step('A'),
        2 => step('B'),
        3 => step('C'),
        4 => step('D'),
        5 => CONTROL_HIDE_CURSOR.into(),
        6 => CONTROL_SHOW_CURSOR.into(),
        7 => "\x1b7".into(),
        8 => "\x1b8".into(),
        9 => "\r\x1b[2K".into(),
        10 => "\x1b[2J\x1b[H".into(),
        11 => CONTROL_ENTER_ALTERNATE.into(),
        12 => CONTROL_LEAVE_ALTERNATE.into(),
        _ => return None,
    })
}

pub const CONTROL_HIDE_CURSOR: &str = "\x1b[?25l";
pub const CONTROL_SHOW_CURSOR: &str = "\x1b[?25h";
pub const CONTROL_ENTER_ALTERNATE: &str = "\x1b[?1049h";
pub const CONTROL_LEAVE_ALTERNATE: &str = "\x1b[?1049l";

/// Longest escape sequence read before it is reported as unknown.
const MAX_SEQUENCE: usize = 32;

const MODIFIER_SHIFT: u8 = 1;
const MODIFIER_ALT: u8 = 2;
const MODIFIER_CONTROL: u8 = 4;

/// One decoded key event: `kind` selects the `std.terminal` `Key` variant,
/// `modifiers` is a shift/alt/control mask, `text` is its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEvent {
    pub kind: char,
    pub modifiers: u8,
    pub text: String,
}

impl KeyEvent {
    fn new(kind: char, modifiers: u8) -> Self {
        Self {
            kind,
            modifiers,
            text: String::new(),
        }
    }

    fn unknown(bytes: &[u8]) -> Self {
        Self {
            kind: 'x',
            modifiers: 0,
            text: escape_content(&String::from_utf8_lossy(bytes)),
        }
    }

    /// The form `std.terminal` decodes: kind, modifier digit, payload.
    pub fn encode(&self) -> String {
        format!("{}{}{}", self.kind, self.modifiers, self.text)
    }
}

/// Decodes the key at the start of `input`, returning it with the bytes it
/// used, or `None` while more input could complete it. `expired` says that no
/// more input is coming soon.
pub fn decode_key(input: &[u8], expired: bool) -> Option<(KeyEvent, usize)> {
    let &first = input.first()?;
    if first == 0x1b {
        return decode_escape(input, expired);
    }
    let named = match first {
        b'\r' | b'\n' => Some('e'),
        b'\t' => Some('t'),
        0x08 | 0x7f => Some('b'),
        _ => None,
    };
    if let Some(kind) = named {
        return Some((KeyEvent::new(kind, 0), 1));
    }
    if first < 0x20 {
        // Control-letter combinations; zero is control-space.
        let letter = match first {
            0 => ' ',
            1..=26 => char::from(b'a' + first - 1),
            _ => char::from(first + 0x40),
        };
        let mut event = KeyEvent::new('c', MODIFIER_CONTROL);
        event.text.push(letter);
        return Some((event, 1));
    }
    let length = match first {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return Some((KeyEvent::unknown(&input[..1]), 1)),
    };
    if input.len() < length {
        return expired.then(|| (KeyEvent::unknown(input), input.len()));
    }
    match std::str::from_utf8(&input[..length]) {
        Ok(text) => {
            let mut event = KeyEvent::new('c', 0);
            event.text.push_str(text);
            Some((event, length))
        }
        Err(_) => Some((KeyEvent::unknown(&input[..1]), 1)),
    }
}

fn decode_escape(input: &[u8], expired: bool) -> Option<(KeyEvent, usize)> {
    let Some(&second) = input.get(1) else {
        return expired.then(|| (KeyEvent::new('s', 0), 1));
    };
    if second == b'O' {
        let Some(&third) = input.get(2) else {
            return expired.then(|| (KeyEvent::unknown(input), input.len()));
        };
        let event = final_key(third, 0).unwrap_or_else(|| KeyEvent::unknown(&input[..3]));
        return Some((event, 3));
    }
    if second == b'[' {
        let end = input[2..]
            .iter()
            .position(|byte| (0x40..=0x7e).contains(byte))
            .map(|offset| offset + 2);
        let Some(end) = end else {
            return (expired || input.len() >= MAX_SEQUENCE)
                .then(|| (KeyEvent::unknown(input), input.len()));
        };
        let sequence = &input[..=end];
        let event =
            csi_key(&input[2..end], input[end]).unwrap_or_else(|| KeyEvent::unknown(sequence));
        return Some((event, end + 1));
    }
    if second == 0x1b {
        return Some((KeyEvent::new('s', 0), 1));
    }
    // Alt sends the key prefixed by escape.
    let (mut event, used) = decode_key(&input[1..], expired)?;
    event.modifiers |= MODIFIER_ALT;
    Some((event, used + 1))
}

fn final_key(byte: u8, modifiers: u8) -> Option<KeyEvent> {
    let kind = match byte {
        b'A' => 'U',
        b'B' => 'D',
        b'C' => 'R',
        b'D' => 'L',
        b'H' => 'h',
        b'F' => 'n',
        b'P'..=b'S' => {
            let mut event = KeyEvent::new('f', modifiers);
            event.text = (byte - b'P' + 1).to_string();
            return Some(event);
        }
        _ => return None,
    };
    Some(KeyEvent::new(kind, modifiers))
}

fn csi_key(parameters: &[u8], last: u8) -> Option<KeyEvent> {
    let parameters = std::str::from_utf8(parameters).ok()?;
    let mut fields = parameters.split(';');
    let first = fields.next().unwrap_or_default();
    let modifiers = match fields.next() {
        Some(field) => {
            let value = field.parse::<u8>().ok()?.checked_sub(1)?;
            (value < 8).then_some(value)?
        }
        None => 0,
    };
    if fields.next().is_some() {
        return None;
    }
    if last == b'Z' && first.is_empty() {
        return Some(KeyEvent::new('t', MODIFIER_SHIFT));
    }
    if last != b'~' {
        if !first.is_empty() && first != "1" {
            return None;
        }
        return final_key(last, modifiers);
    }
    let number = first.parse::<u8>().ok()?;
    let function = |value: u8| {
        let mut event = KeyEvent::new('f', modifiers);
        event.text = value.to_string();
        event
    };
    Some(match number {
        1 | 7 => KeyEvent::new('h', modifiers),
        2 => KeyEvent::new('i', modifiers),
        3 => KeyEvent::new('d', modifiers),
        4 | 8 => KeyEvent::new('n', modifiers),
        5 => KeyEvent::new('u', modifiers),
        6 => KeyEvent::new('w', modifiers),
        11..=15 => function(number - 10),
        17..=21 => function(number - 11),
        23 | 24 => function(number - 12),
        _ => return None,
    })
}

/// The shortest time between two redraws of a progress display.
pub const REDRAW_INTERVAL_MILLIS: u64 = 100;
const BAR_CELLS: u64 = 30;
const SPINNER: [char; 4] = ['|', '/', '-', '\\'];

/// A progress display. Each operation returns the bytes to write, so the
/// state machine is independent of the destination and of the clock.
#[derive(Debug, Clone)]
pub struct Progress {
    total: Option<u64>,
    position: u64,
    label: String,
    interactive: bool,
    columns: u64,
    drawn_at: Option<u64>,
    frames: usize,
    finished: bool,
}

impl Progress {
    pub fn new(total: Option<u64>, label: &str, interactive: bool, columns: u64) -> Self {
        Self {
            total,
            position: 0,
            label: escape_content(label).replace(['\n', '\t'], " "),
            interactive,
            columns: if columns == 0 { 80 } else { columns },
            drawn_at: None,
            frames: 0,
            finished: false,
        }
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        if !self.label.is_empty() {
            line.push_str(&self.label);
            line.push(' ');
        }
        match self.total {
            Some(total) => {
                let done = self.position.min(total);
                let scaled = |parts: u64| {
                    (u128::from(done) * u128::from(parts))
                        .checked_div(u128::from(total))
                        .unwrap_or(u128::from(parts)) as u64
                };
                let filled = scaled(BAR_CELLS) as usize;
                let _ = write!(
                    line,
                    "[{}{}] {}% ({}/{total})",
                    "#".repeat(filled),
                    ".".repeat(BAR_CELLS as usize - filled),
                    scaled(100),
                    self.position,
                );
            }
            None => {
                let _ = write!(
                    line,
                    "{} {}",
                    SPINNER[self.frames % SPINNER.len()],
                    self.position
                );
                self.frames += 1;
            }
        }
        // A wrapped line cannot be cleared by returning to its start.
        let limit = self.columns.saturating_sub(1) as usize;
        line.chars().take(limit).collect()
    }

    fn redraw(&mut self, now_millis: u64) -> String {
        self.drawn_at = Some(now_millis);
        format!("\r\x1b[2K{}", self.line())
    }

    pub fn advance(&mut self, amount: u64, now_millis: u64) -> String {
        self.set(self.position.saturating_add(amount), now_millis)
    }

    pub fn set(&mut self, position: u64, now_millis: u64) -> String {
        if self.finished {
            return String::new();
        }
        self.position = position;
        let due = self
            .drawn_at
            .is_none_or(|drawn| now_millis.saturating_sub(drawn) >= REDRAW_INTERVAL_MILLIS);
        if self.interactive && due {
            self.redraw(now_millis)
        } else {
            String::new()
        }
    }

    /// A whole line above the display.
    pub fn println(&mut self, text: &str, now_millis: u64) -> String {
        if !self.interactive || self.finished {
            return format!("{text}\n");
        }
        let display = self.redraw(now_millis);
        format!("\r\x1b[2K{text}\n{display}")
    }

    /// Writes the completion line once.
    pub fn finish(&mut self) -> String {
        if self.finished {
            return String::new();
        }
        self.finished = true;
        if self.interactive {
            return format!("\r\x1b[2K{}\n", self.line());
        }
        let prefix = if self.label.is_empty() {
            String::new()
        } else {
            format!("{}: ", self.label)
        };
        match self.total {
            Some(total) => format!("{prefix}{}/{total}\n", self.position),
            None => format!("{prefix}{} done\n", self.position),
        }
    }

    /// Removes an unfinished display without reporting completion.
    pub fn close(&mut self) -> String {
        let remove = !self.finished && self.interactive && self.drawn_at.is_some();
        self.finished = true;
        if remove {
            "\r\x1b[2K".into()
        } else {
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: u64 = 1 << COLOR_KIND_SHIFT | 1;
    const ORANGE: u64 = 3 << COLOR_KIND_SHIFT | 0x00ff_8700;

    #[test]
    fn color_level_follows_the_destination_and_environment() {
        let level = |tty, no_color, term, color_term| color_level(tty, no_color, term, color_term);
        assert_eq!(
            level(false, None, Some("xterm"), Some("truecolor")),
            ColorLevel::None
        );
        assert_eq!(
            level(true, Some("1"), Some("xterm"), None),
            ColorLevel::None
        );
        assert_eq!(
            level(true, Some(""), Some("xterm"), None),
            ColorLevel::Basic
        );
        assert_eq!(level(true, None, Some("dumb"), None), ColorLevel::None);
        assert_eq!(
            level(true, None, Some("xterm-256color"), None),
            ColorLevel::Ansi256
        );
        assert_eq!(
            level(true, None, None, Some("24bit")),
            ColorLevel::TrueColor
        );
    }

    #[test]
    fn styles_reduce_color_and_degrade_to_text() {
        assert_eq!(
            render("hi", ATTRIBUTE_BOLD, RED, 0, ColorLevel::Basic),
            "\x1b[1;31mhi\x1b[0m"
        );
        assert_eq!(
            render("hi", 0, ORANGE, 0, ColorLevel::TrueColor),
            "\x1b[38;2;255;135;0mhi\x1b[0m"
        );
        assert_eq!(
            render("hi", 0, ORANGE, 0, ColorLevel::Ansi256),
            "\x1b[38;5;208mhi\x1b[0m"
        );
        assert_eq!(
            render("hi", 0, 0, ORANGE, ColorLevel::Basic),
            "\x1b[43mhi\x1b[0m"
        );
        let indexed = 2 << COLOR_KIND_SHIFT | 196;
        assert_eq!(
            render("hi", 0, indexed, 0, ColorLevel::Basic),
            "\x1b[91mhi\x1b[0m"
        );
        assert_eq!(render("hi", 63, RED, RED, ColorLevel::None), "hi");
        assert_eq!(render("hi", 0, 0, 0, ColorLevel::TrueColor), "hi");
    }

    #[test]
    fn content_cannot_control_the_terminal() {
        let hostile = "a\x1b[2J\rb\u{9b}1m\x07\n\tc";
        for level in [ColorLevel::None, ColorLevel::TrueColor] {
            let shown = render(hostile, ATTRIBUTE_BOLD, 0, 0, level);
            assert!(shown.contains(r"a\u{1b}[2J\rb\u{9b}1m\u{7}"), "{shown:?}");
            assert!(shown.contains("\n\tc"));
        }
    }

    fn decode_all(mut input: &[u8]) -> Vec<String> {
        let mut events = Vec::new();
        while let Some((event, used)) = decode_key(input, true) {
            events.push(event.encode());
            input = &input[used..];
        }
        events
    }

    #[test]
    fn keys_decode_and_unknown_input_is_typed() {
        assert_eq!(
            decode_all(b"a\r\t\x7f\x03\x1b[A\x1b[1;5C\x1b[3~\x1bOP\x1b[24~\x1b[Z\x1bx"),
            [
                "c0a", "e0", "t0", "b0", "c4c", "U0", "R4", "d0", "f01", "f012", "t1", "c2x"
            ]
        );
        assert_eq!(decode_all("é€".as_bytes()), ["c0é", "c0€"]);
        assert_eq!(decode_all(b"\x1b"), ["s0"]);
        assert_eq!(decode_all(b"\x1b[99~"), [r"x0\u{1b}[99~"]);
        assert_eq!(decode_all(b"\x1b[1;"), [r"x0\u{1b}[1;"]);
        assert_eq!(decode_all(&[0xff]), ["x0\u{fffd}"]);
    }

    #[test]
    fn incomplete_sequences_wait_until_they_expire() {
        for input in [
            &b"\x1b"[..],
            b"\x1b[",
            b"\x1b[1;",
            b"\x1bO",
            &"é".as_bytes()[..1],
        ] {
            assert_eq!(decode_key(input, false), None, "{input:?}");
            assert!(decode_key(input, true).is_some(), "{input:?}");
        }
    }

    #[test]
    fn progress_limits_redraws_and_keeps_lines() {
        let mut progress = Progress::new(Some(10), "copy", true, 80);
        assert!(progress.advance(1, 0).contains("10% (1/10)"));
        assert_eq!(progress.advance(1, 50), "");
        assert!(progress.advance(1, 100).contains("30% (3/10)"));
        assert!(
            progress
                .println("note", 101)
                .starts_with("\r\x1b[2Knote\n\r\x1b[2K")
        );
        assert!(progress.finish().ends_with("(3/10)\n"));
        assert_eq!(progress.finish(), "");
        assert_eq!(progress.close(), "");

        let mut unknown = Progress::new(None, "", true, 80);
        assert!(unknown.advance(5, 0).ends_with("| 5"));
        assert!(unknown.advance(5, 200).ends_with("/ 10"));
    }

    #[test]
    fn redirected_progress_writes_only_lines() {
        for (total, last) in [(Some(4), "copy: 4/4\n"), (None, "copy: 4 done\n")] {
            let mut progress = Progress::new(total, "copy", false, 0);
            assert_eq!(progress.advance(4, 0), "");
            assert_eq!(progress.println("note", 1), "note\n");
            assert_eq!(progress.finish(), last);
        }
        let mut hostile = Progress::new(None, "a\x1b[2J", false, 0);
        assert!(!hostile.finish().contains('\x1b'));
        assert_eq!(Progress::new(Some(1), "", false, 0).close(), "");
    }

    #[test]
    fn control_sequences_are_bounded() {
        assert_eq!(control_sequence(0, 0, 0).unwrap(), "\x1b[1;1H");
        assert_eq!(control_sequence(1, 0, 0).unwrap(), "");
        assert_eq!(control_sequence(3, u64::MAX, 0).unwrap(), "\x1b[65535C");
        assert_eq!(control_sequence(99, 0, 0), None);
    }
}
