//! The one codec for path spellings, and the lexical `std.path` operations.
//!
//! A Zirk `Path` stores a `String`. A native path that is valid Unicode is that
//! string itself. A path that is not is stored as NUL followed by an escaped
//! form of its bytes (`\\` for a backslash, `\xHH` for control and non-UTF-8
//! bytes). No host accepts NUL in a path, so the two forms cannot collide. Only
//! this module creates or reads the tagged form, and decoding is strict: a
//! string starting with NUL that the encoder could not have produced is an
//! invalid path, never a second spelling of an ordinary one.

use std::ops::Range;
use std::path::{Path as HostPath, PathBuf};

use super::FsError;

const TAG: char = '\0';

/// Lexical rules of one platform family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    Posix,
    Windows,
}

impl Style {
    /// `0` is the target's own style; `1` and `2` mirror `PathStyle`.
    pub(super) fn from_code(code: u64) -> Result<Self, FsError> {
        match code {
            0 if cfg!(windows) => Ok(Self::Windows),
            0 | 1 => Ok(Self::Posix),
            2 => Ok(Self::Windows),
            _ => Err(FsError::InvalidOptions),
        }
    }

    fn is_separator(self, byte: u8) -> bool {
        byte == b'/' || (self == Self::Windows && byte == b'\\')
    }

    fn separator(self) -> u8 {
        match self {
            Self::Posix => b'/',
            Self::Windows => b'\\',
        }
    }
}

/// The spelling of native path bytes.
pub(super) fn encode(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    let mut spelled = String::from(TAG);
    for chunk in bytes.utf8_chunks() {
        for character in chunk.valid().chars() {
            if character == '\\' {
                spelled.push_str("\\\\");
            } else if character.is_control() {
                let mut buffer = [0u8; 4];
                for byte in character.encode_utf8(&mut buffer).bytes() {
                    push_escape(&mut spelled, byte);
                }
            } else {
                spelled.push(character);
            }
        }
        for byte in chunk.invalid() {
            push_escape(&mut spelled, *byte);
        }
    }
    spelled
}

fn push_escape(spelled: &mut String, byte: u8) {
    use std::fmt::Write as _;
    let _ = write!(spelled, "\\x{byte:02X}");
}

fn unescape(body: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(body.len());
    let mut input = body.bytes();
    while let Some(byte) = input.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        match input.next()? {
            b'\\' => bytes.push(b'\\'),
            b'x' => {
                let high = char::from(input.next()?).to_digit(16)?;
                let low = char::from(input.next()?).to_digit(16)?;
                bytes.push(u8::try_from(high * 16 + low).ok()?);
            }
            _ => return None,
        }
    }
    Some(bytes)
}

/// The native bytes named by a spelling. Rejects NUL and forged tagged forms.
pub(super) fn decode(spelled: &str) -> Result<Vec<u8>, FsError> {
    let bytes = match spelled.strip_prefix(TAG) {
        None => spelled.as_bytes().to_vec(),
        Some(body) => {
            let bytes = unescape(body).ok_or(FsError::InvalidPath)?;
            if encode(&bytes) != spelled {
                return Err(FsError::InvalidPath);
            }
            bytes
        }
    };
    if bytes.contains(&0) {
        return Err(FsError::InvalidPath);
    }
    Ok(bytes)
}

/// Lexical operations are infallible, so an invalid spelling is kept as the
/// literal text it is. It still contains NUL and no host operation accepts it.
fn lexical_bytes(spelled: &str) -> Vec<u8> {
    decode(spelled).unwrap_or_else(|_| spelled.as_bytes().to_vec())
}

/// Whether `\\server\share` names a file share: not a device namespace, and not
/// one of the shares that carry pipes and mailslots.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn windows_share_is_plain(server: &str, share: &str) -> bool {
    windows_component_is_plain(server)
        && windows_component_is_plain(share)
        && !["pipe", "mailslot", "ipc$"]
            .iter()
            .any(|reserved| share.eq_ignore_ascii_case(reserved))
}

/// The `server\share` a Windows path is on, in lower case, or `None` for a
/// path on a drive.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn windows_network_share(path: &str) -> Option<String> {
    let path = path.replace('/', r"\").to_lowercase();
    let rest = match path.strip_prefix(r"\\?\") {
        Some(verbatim) => verbatim.strip_prefix(r"unc\")?,
        None => path.strip_prefix(r"\\")?,
    };
    let mut parts = rest.split('\\');
    Some(format!(r"{}\{}", parts.next()?, parts.next()?))
}

/// Whether a component names exactly the object it spells on Windows. Win32
/// rewrites or reinterprets the rest: device names, data streams (`:`), and
/// trailing dots and spaces, which it drops.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn windows_component_is_plain(name: &str) -> bool {
    if name.is_empty() || name.ends_with(['.', ' ']) {
        return false;
    }
    let reserved = |character: char| character.is_control() || r#"<>:"/\|?*"#.contains(character);
    if name.chars().any(reserved) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    let mut rest = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .unwrap_or_default()
        .chars();
    !matches!(
        (rest.next(), rest.next()),
        (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
    )
}

/// The host path named by a spelling.
pub(crate) fn host_path(spelled: &str) -> Result<PathBuf, FsError> {
    let bytes = decode(spelled)?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(bytes)
            .map(PathBuf::from)
            .map_err(|_| FsError::InvalidPath)
    }
}

/// The spelling of a path the host returned.
pub(crate) fn spelled(path: &HostPath) -> Result<String, FsError> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(encode(path.as_os_str().as_bytes()))
    }
    #[cfg(not(unix))]
    {
        path.to_str().map(str::to_owned).ok_or(FsError::InvalidPath)
    }
}

pub(super) fn display(spelled: &str) -> String {
    String::from_utf8_lossy(&lexical_bytes(spelled)).into_owned()
}

pub(super) fn to_text(spelled: &str) -> Option<String> {
    String::from_utf8(lexical_bytes(spelled)).ok()
}

pub(super) fn native_bytes(spelled: &str) -> Vec<u8> {
    lexical_bytes(spelled)
}

pub(super) fn from_native_bytes(bytes: &[u8]) -> Result<String, FsError> {
    if bytes.contains(&0) {
        return Err(FsError::InvalidPath);
    }
    Ok(encode(bytes))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Prefix,
    Root,
    Current,
    Parent,
    Normal,
}

/// Length of a Windows drive, UNC, or verbatim prefix.
fn windows_prefix_length(path: &[u8]) -> usize {
    let separator = |byte: u8| Style::Windows.is_separator(byte);
    let segment_end = |start: usize| {
        path[start..]
            .iter()
            .position(|byte| separator(*byte))
            .map_or(path.len(), |offset| start + offset)
    };
    if path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':' {
        return 2;
    }
    if path.len() > 2 && separator(path[0]) && separator(path[1]) && !separator(path[2]) {
        let server = segment_end(2);
        if server == path.len() {
            return server;
        }
        let share = segment_end(server + 1);
        // `\\?\UNC\server\share` has two further segments.
        if &path[2..server] == b"?" && path[server + 1..share].eq_ignore_ascii_case(b"UNC") {
            let host = segment_end((share + 1).min(path.len()));
            return segment_end((host + 1).min(path.len()));
        }
        return share;
    }
    0
}

fn parse(path: &[u8], style: Style) -> Vec<(Kind, Range<usize>)> {
    let mut components = Vec::new();
    let mut position = 0;
    if style == Style::Windows {
        position = windows_prefix_length(path);
        if position > 0 {
            components.push((Kind::Prefix, 0..position));
        }
    }
    let rooted = path
        .get(position)
        .is_some_and(|byte| style.is_separator(*byte));
    if rooted {
        components.push((Kind::Root, position..position + 1));
        position += 1;
    }
    let body = position;
    while position < path.len() {
        let end = path[position..]
            .iter()
            .position(|byte| style.is_separator(*byte))
            .map_or(path.len(), |offset| position + offset);
        match &path[position..end] {
            b"" => {}
            // Only a leading `.` of a relative path is a component.
            b"." if rooted || position != body => {}
            b"." => components.push((Kind::Current, position..end)),
            b".." => components.push((Kind::Parent, position..end)),
            _ => components.push((Kind::Normal, position..end)),
        }
        position = end + 1;
    }
    components
}

fn name_range(path: &[u8], style: Style) -> Option<Range<usize>> {
    match parse(path, style).pop() {
        Some((Kind::Normal, range)) => Some(range),
        _ => None,
    }
}

/// Splits a final name at its last dot; a leading dot does not count.
fn split_name(name: &[u8]) -> (&[u8], Option<&[u8]>) {
    match name.iter().rposition(|byte| *byte == b'.') {
        Some(dot) if dot > 0 => (&name[..dot], Some(&name[dot + 1..])),
        _ => (name, None),
    }
}

pub(super) fn join(base: &str, segment: &str, style: Style) -> String {
    let base = lexical_bytes(base);
    let segment = lexical_bytes(segment);
    let segment_prefix = if style == Style::Windows {
        windows_prefix_length(&segment)
    } else {
        0
    };
    let rooted = segment
        .first()
        .is_some_and(|byte| style.is_separator(*byte));
    if segment_prefix > 0 {
        return encode(&segment);
    }
    let base_prefix = if style == Style::Windows {
        windows_prefix_length(&base)
    } else {
        0
    };
    if rooted {
        let mut joined = base[..base_prefix].to_vec();
        joined.extend_from_slice(&segment);
        return encode(&joined);
    }
    let bare_drive = base_prefix == base.len() && base.ends_with(b":");
    let mut joined = base;
    if !joined.is_empty() && !bare_drive && !style.is_separator(joined[joined.len() - 1]) {
        joined.push(style.separator());
    }
    joined.extend_from_slice(&segment);
    encode(&joined)
}

pub(super) fn components(path: &str, style: Style) -> Vec<String> {
    let path = lexical_bytes(path);
    parse(&path, style)
        .into_iter()
        .map(|(kind, range)| {
            if kind == Kind::Root {
                encode(&[style.separator()])
            } else {
                encode(&path[range])
            }
        })
        .collect()
}

pub(super) fn parent(path: &str, style: Style) -> Option<String> {
    let path = lexical_bytes(path);
    let mut components = parse(&path, style);
    let (kind, _) = components.pop()?;
    if matches!(kind, Kind::Root | Kind::Prefix) {
        return None;
    }
    let end = components.last().map_or(0, |(_, range)| range.end);
    Some(encode(&path[..end]))
}

pub(super) fn name(path: &str, style: Style) -> Option<String> {
    let path = lexical_bytes(path);
    name_range(&path, style).map(|range| encode(&path[range]))
}

pub(super) fn stem(path: &str, style: Style) -> Option<String> {
    let path = lexical_bytes(path);
    name_range(&path, style).map(|range| encode(split_name(&path[range]).0))
}

pub(super) fn extension(path: &str, style: Style) -> Option<String> {
    let path = lexical_bytes(path);
    let range = name_range(&path, style)?;
    split_name(&path[range]).1.map(encode)
}

/// A replacement may not add separators, NUL, or (on Windows) a drive.
fn replacement(value: &str, style: Style) -> Result<Vec<u8>, FsError> {
    let bytes = decode(value)?;
    if bytes
        .iter()
        .any(|byte| style.is_separator(*byte) || (style == Style::Windows && *byte == b':'))
    {
        return Err(FsError::InvalidPath);
    }
    Ok(bytes)
}

fn replace_name(path: &[u8], range: Range<usize>, name: &[u8]) -> Result<String, FsError> {
    if matches!(name, b"" | b"." | b"..") {
        return Err(FsError::InvalidPath);
    }
    let mut result = path[..range.start].to_vec();
    result.extend_from_slice(name);
    Ok(encode(&result))
}

pub(super) fn with_name(path: &str, name: &str, style: Style) -> Result<String, FsError> {
    let path = lexical_bytes(path);
    let range = name_range(&path, style).ok_or(FsError::InvalidPath)?;
    replace_name(&path, range, &replacement(name, style)?)
}

pub(super) fn with_stem(path: &str, stem: &str, style: Style) -> Result<String, FsError> {
    let path = lexical_bytes(path);
    let range = name_range(&path, style).ok_or(FsError::InvalidPath)?;
    let mut name = replacement(stem, style)?;
    if name.is_empty() {
        return Err(FsError::InvalidPath);
    }
    if let Some(extension) = split_name(&path[range.clone()]).1 {
        name.push(b'.');
        name.extend_from_slice(extension);
    }
    replace_name(&path, range, &name)
}

pub(super) fn with_extension(path: &str, extension: &str, style: Style) -> Result<String, FsError> {
    let path = lexical_bytes(path);
    let range = name_range(&path, style).ok_or(FsError::InvalidPath)?;
    let extension = replacement(extension, style)?;
    let mut name = split_name(&path[range.clone()]).0.to_vec();
    if !extension.is_empty() {
        name.push(b'.');
        name.extend_from_slice(&extension);
    }
    replace_name(&path, range, &name)
}

pub(super) fn normalize(path: &str, style: Style) -> String {
    let path = lexical_bytes(path);
    let mut prefix: &[u8] = b"";
    let mut rooted = false;
    let mut names: Vec<&[u8]> = Vec::new();
    for (kind, range) in parse(&path, style) {
        match kind {
            Kind::Prefix => {
                prefix = &path[range];
                // A UNC prefix is a root by itself.
                rooted |= prefix.len() > 2;
            }
            Kind::Root => rooted = true,
            Kind::Current => {}
            Kind::Parent => {
                if names.last().is_some_and(|name| *name != b"..") {
                    names.pop();
                } else if !rooted {
                    names.push(b"..");
                }
            }
            Kind::Normal => names.push(&path[range]),
        }
    }
    let mut result = prefix.to_vec();
    // A UNC share gets its separator only when something follows it.
    if rooted && (prefix.len() <= 2 || !names.is_empty()) {
        result.push(style.separator());
    }
    // Without what came before it, a name such as `c:` would become a drive.
    if style == Style::Windows
        && result.is_empty()
        && names
            .first()
            .is_some_and(|name| windows_prefix_length(name) > 0)
    {
        result.extend_from_slice(b".\\");
    }
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            result.push(style.separator());
        }
        result.extend_from_slice(name);
    }
    if result.is_empty() {
        result.push(b'.');
    }
    encode(&result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_shares_are_told_apart_from_devices_and_drives() {
        for (server, share) in [("host", "docs"), ("192.0.2.1", "c$"), ("host@8080", "a b")] {
            assert!(windows_share_is_plain(server, share), "{server} {share}");
        }
        for (server, share) in [
            ("?", "GLOBALROOT"),
            (".", "PhysicalDrive0"),
            ("host", ""),
            ("localhost", "pipe"),
            ("host", "PIPE"),
            ("host", "MailSlot"),
            ("host", "IPC$"),
        ] {
            assert!(!windows_share_is_plain(server, share), "{server} {share}");
        }
        for path in [r"\\Host\Docs\a.txt", "//host/docs", r"\\?\UNC\HOST\docs\b"] {
            assert_eq!(windows_network_share(path).as_deref(), Some(r"host\docs"));
        }
        for path in [r"C:\a", r"\\?\C:\a", "relative"] {
            assert_eq!(windows_network_share(path), None);
        }
    }

    #[test]
    fn windows_components_that_name_something_else_are_not_plain() {
        for name in [
            "a.txt",
            ".gitignore",
            "..a",
            "console",
            "com",
            "COM10",
            "lpt",
            "nul_",
            "a b",
            "é",
        ] {
            assert!(windows_component_is_plain(name), "{name:?}");
        }
        for name in [
            "",
            ".",
            "..",
            "a.",
            "a ",
            "a:stream",
            "a::$DATA",
            "NUL",
            "nul.txt",
            "Con .log",
            "COM1",
            "lpt9.x",
            "COM\u{b9}",
            "CONIN$",
            "a*",
            "a?",
            "a|b",
            "a<b",
            "a\"b",
            "a\\b",
            "a/b",
            "a\u{1}",
        ] {
            assert!(!windows_component_is_plain(name), "{name:?}");
        }
    }

    const SAMPLES: &[&str] = &[
        "",
        ".",
        "..",
        "/",
        "//",
        "a",
        "a/",
        "a//b",
        "a/./b",
        "a/..",
        "./a",
        "../a",
        "/a/b/c.txt",
        "//a",
        "a/b/.",
        "/..",
        "a/../../b",
        ".gitignore",
        "dir/archive.tar.gz",
        "..a",
        "foo.",
    ];

    #[test]
    fn posix_rules_match_the_host_library() {
        if cfg!(windows) {
            return;
        }
        for sample in SAMPLES {
            let host = HostPath::new(sample);
            let expected: Vec<String> = host
                .components()
                .map(|part| part.as_os_str().to_str().unwrap().to_owned())
                .collect();
            assert_eq!(components(sample, Style::Posix), expected, "{sample:?}");
            let text = |value: Option<&std::ffi::OsStr>| {
                value.map(|value| value.to_str().unwrap().to_owned())
            };
            assert_eq!(
                parent(sample, Style::Posix),
                text(host.parent().map(HostPath::as_os_str)),
                "parent {sample:?}"
            );
            assert_eq!(
                name(sample, Style::Posix),
                text(host.file_name()),
                "{sample:?}"
            );
            assert_eq!(
                stem(sample, Style::Posix),
                text(host.file_stem()),
                "{sample:?}"
            );
            assert_eq!(
                extension(sample, Style::Posix),
                text(host.extension()),
                "{sample:?}"
            );
            assert_eq!(
                normalize(sample, Style::Posix),
                super::super::normalize_host_path(host).to_str().unwrap(),
                "normalize {sample:?}"
            );
            for segment in ["x", "", "/x", "../x"] {
                assert_eq!(
                    join(sample, segment, Style::Posix),
                    host.join(segment).to_str().unwrap(),
                    "join {sample:?} {segment:?}"
                );
            }
        }
    }

    #[test]
    fn windows_rules_apply_on_every_target() {
        let style = Style::Windows;
        assert_eq!(
            components(r"C:\data\x.txt", style),
            ["C:", r"\", "data", "x.txt"]
        );
        assert_eq!(
            components(r"\\server\share\a/b", style),
            [r"\\server\share", r"\", "a", "b"]
        );
        assert_eq!(
            components(r"\\?\UNC\server\share\a", style),
            [r"\\?\UNC\server\share", r"\", "a"]
        );
        assert_eq!(parent(r"C:\", style), None);
        assert_eq!(parent(r"C:\a", style).as_deref(), Some(r"C:\"));
        assert_eq!(name(r"C:\data\", style).as_deref(), Some("data"));
        assert_eq!(name(r"C:", style), None);
        assert_eq!(
            stem(r"C:\a.b\archive.tar.gz", style).as_deref(),
            Some("archive.tar")
        );
        assert_eq!(join(r"C:\a", "b", style), r"C:\a\b");
        assert_eq!(join("C:", "b", style), "C:b");
        assert_eq!(join(r"C:\a", r"\b", style), r"C:\b");
        assert_eq!(join(r"C:\a", r"D:\b", style), r"D:\b");
        assert_eq!(normalize(r"C:/a/./../b", style), r"C:\b");
        assert_eq!(normalize(r"\\server\share", style), r"\\server\share");
        assert_eq!(
            with_extension(r"C:\a\b.txt", "md", style).unwrap(),
            r"C:\a\b.md"
        );
        for bad in [r"a\b", "a/b", "D:x"] {
            assert_eq!(with_name(r"C:\a", bad, style), Err(FsError::InvalidPath));
        }
    }

    #[test]
    fn replacements_cannot_leave_the_directory() {
        let style = Style::Posix;
        assert_eq!(with_name("a/b/", "c", style).unwrap(), "a/c");
        assert_eq!(with_stem("a/b.tar.gz", "c", style).unwrap(), "a/c.gz");
        assert_eq!(with_extension("a/b.gz", "", style).unwrap(), "a/b");
        for bad in ["../x", "x/y", "..", ".", "", "x\0y", "\0x"] {
            assert_eq!(
                with_name("a/b", bad, style),
                Err(FsError::InvalidPath),
                "{bad:?}"
            );
        }
        assert_eq!(with_name("/", "x", style), Err(FsError::InvalidPath));
        assert_eq!(with_name("a/..", "x", style), Err(FsError::InvalidPath));
        assert_eq!(with_extension("..a", "", style), Err(FsError::InvalidPath));
        assert_eq!(
            with_extension("a", "x/../y", style),
            Err(FsError::InvalidPath)
        );
        assert_eq!(with_stem("a.b", "", style), Err(FsError::InvalidPath));
    }

    #[test]
    fn native_spellings_round_trip_and_cannot_be_forged() {
        let bytes = b"/tmp/a\\b\x01\xff\xfe/\xc3\xa9.txt";
        let spelling = encode(bytes);
        assert_eq!(spelling, "\0/tmp/a\\\\b\\x01\\xFF\\xFE/é.txt");
        assert_eq!(decode(&spelling).unwrap(), bytes);
        assert_eq!(to_text(&spelling), None);
        assert_eq!(display(&spelling), "/tmp/a\\b\u{1}\u{fffd}\u{fffd}/é.txt");
        assert_eq!(native_bytes(&spelling), bytes);
        assert_eq!(from_native_bytes(bytes).unwrap(), spelling);
        assert_eq!(from_native_bytes(b"plain").unwrap(), "plain");
        assert_eq!(from_native_bytes(b"a\0b"), Err(FsError::InvalidPath));
        // Spellings the encoder never produces are rejected, not reinterpreted.
        for forged in [
            "\0/etc/passwd",
            "\0\\x2Fetc",
            "\0\\x00\\xFF",
            "\0\\xff",
            "\0\\q",
            "\0",
            "a\0b",
        ] {
            assert_eq!(decode(forged), Err(FsError::InvalidPath), "{forged:?}");
        }
    }

    #[test]
    fn lexical_operations_keep_non_unicode_names() {
        let base = encode(b"/d/\xff.tar.gz");
        let style = Style::Posix;
        assert_eq!(components(&base, style), ["/", "d", "\0\\xFF.tar.gz"]);
        assert_eq!(name(&base, style).as_deref(), Some("\0\\xFF.tar.gz"));
        assert_eq!(stem(&base, style).as_deref(), Some("\0\\xFF.tar"));
        assert_eq!(extension(&base, style).as_deref(), Some("gz"));
        assert_eq!(parent(&base, style).as_deref(), Some("/d"));
        assert_eq!(join("/d", &name(&base, style).unwrap(), style), base);
        assert_eq!(normalize(&join(&base, "..", style), style), "/d");
        assert_eq!(
            with_extension(&base, "zip", style).unwrap(),
            encode(b"/d/\xff.tar.zip")
        );
    }

    #[test]
    fn normalizing_does_not_turn_a_name_into_a_drive() {
        let style = Style::Windows;
        for text in ["a/../c:/x", "./c:/x"] {
            assert_eq!(normalize(text, style), r".\c:\x");
            assert_eq!(
                join(r"d:\base", &normalize(text, style), style),
                r"d:\base\.\c:\x"
            );
            assert_eq!(normalize(&normalize(text, style), style), r".\c:\x");
        }
        assert_eq!(normalize("c:/a/../x", style), r"c:\x");
        assert_eq!(normalize("./c:/x", Style::Posix), "c:/x");
    }
}
