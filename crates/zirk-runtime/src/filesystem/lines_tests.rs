use super::*;
use std::io::Write;

fn scratch(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("zirk-lines-{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

fn open(path: &std::path::Path) -> cap_std::fs::File {
    cap_std::fs::File::from_std(std::fs::File::open(path).unwrap())
}

/// Reads a byte at a time, which needs nothing read ahead.
fn plain_line(file: &mut cap_std::fs::File) -> Result<Option<String>, FsError> {
    let mut bytes = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        match file.read(&mut byte).unwrap() {
            0 if bytes.is_empty() => return Ok(None),
            0 => break,
            _ if byte[0] == b'\n' => break,
            _ => bytes.push(byte[0]),
        }
        if bytes.len() > MAX_LINE_BYTES {
            return Err(FsError::Limit);
        }
    }
    line_text(&bytes).map(Some)
}

#[test]
fn lines_and_positions_are_those_of_reading_a_byte_at_a_time() {
    let long = "x".repeat(MAX_LINE_BYTES);
    let block = "y".repeat(BLOCK);
    let texts: Vec<Vec<u8>> = [
        "",
        "\n",
        "\r\n",
        "a",
        "a\r",
        "a\n\nb\r\n",
        "a\r\r\nb\rc\n",
        &format!("{block}\nz"),
        &format!("{}\r\nz\n", &block[1..]),
        &format!("{}\nz\n", &block[1..]),
        &format!("{long}\nz\n"),
        &format!("{long}\r\nz\n"),
        &format!("{long}xx\nz\n"),
        &long,
    ]
    .into_iter()
    .map(|text| text.as_bytes().to_vec())
    .chain([b"ok\n\xff\nafter\n".to_vec()])
    .collect();
    let path = scratch("same");
    for text in texts {
        std::fs::write(&path, &text).unwrap();
        let (mut expected, mut file) = (open(&path), open(&path));
        let mut ahead = ReadAhead::default();
        for turn in 0.. {
            let line = plain_line(&mut expected);
            assert_eq!(ahead.read_line(&mut file), line);
            // Every other line, the handle is used for something else.
            if turn % 2 == 1 {
                ahead.give_back(&mut file).unwrap();
                assert_eq!(
                    file.stream_position().unwrap(),
                    expected.stream_position().unwrap()
                );
            }
            if line == Ok(None) {
                break;
            }
        }
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_change_made_by_the_program_is_seen_by_the_next_line() {
    let path = scratch("changed");
    std::fs::write(&path, "one\ntwo\nsix\n").unwrap();
    let mut file = open(&path);
    let mut ahead = ReadAhead::default();
    assert_eq!(ahead.read_line(&mut file).unwrap().unwrap(), "one");
    {
        let _writing = Writing::to(&open(&path)).unwrap();
        std::fs::write(&path, "one\nTWO\n").unwrap();
    }
    assert_eq!(ahead.read_line(&mut file).unwrap().unwrap(), "TWO");
    assert_eq!(ahead.read_line(&mut file), Ok(None));
    // The end of the file is not remembered.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"more\n")
        .unwrap();
    assert_eq!(ahead.read_line(&mut file).unwrap().unwrap(), "more");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_lock_shows_what_another_program_wrote() {
    let path = scratch("locked");
    std::fs::write(&path, "one\ntwo\n").unwrap();
    let mut file = open(&path);
    let mut ahead = ReadAhead::default();
    assert_eq!(ahead.read_line(&mut file).unwrap().unwrap(), "one");
    // This write is not counted, as those of other programs are not.
    std::fs::write(&path, "one\nTWO\n").unwrap();
    read_again(&file.try_clone().unwrap()).unwrap();
    assert_eq!(ahead.read_line(&mut file).unwrap().unwrap(), "TWO");
    std::fs::remove_file(path).unwrap();
}

#[cfg(unix)]
#[test]
fn a_pipe_keeps_what_no_line_has_taken() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(b"one\ntwo\n").unwrap();
    drop(writer);
    let mut file =
        cap_std::fs::File::from_std(std::fs::File::from(std::os::fd::OwnedFd::from(reader)));
    let mut ahead = ReadAhead::default();
    assert_eq!(ahead.read_line(&mut file).unwrap().unwrap(), "one");
    ahead.give_back(&mut file).unwrap();
    let mut rest = String::new();
    file.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "two\n");
}
