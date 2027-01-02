//! Reads the objects that the C compiler makes, before they are linked.
//!
//! C that is linked can do what the process can, but it must do nothing before
//! the person answers. So an object may hold only what is listed here: nothing
//! that the system runs when it loads a program, and nothing that tells the
//! linker what to do. Its functions and variables also get names of their own,
//! so that they never take the place of one of the system or of the runtime.

use std::collections::BTreeSet;

/// Starts the name of everything that a C library defines.
pub(crate) const PREFIX: &str = "zirkc$";

type Checked<T> = Result<T, String>;

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn at(&self, start: usize, length: usize) -> Checked<&[u8]> {
        start
            .checked_add(length)
            .and_then(|end| self.0.get(start..end))
            .ok_or_else(|| "it is cut short".to_owned())
    }

    fn byte(&self, at: usize) -> Checked<u8> {
        Ok(self.at(at, 1)?[0])
    }

    fn half(&self, at: usize) -> Checked<u16> {
        let bytes = self.at(at, 2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn word(&self, at: usize) -> Checked<u32> {
        let bytes = self.at(at, 4)?;
        Ok(u32::from_le_bytes(bytes.try_into().expect("four bytes")))
    }

    fn long(&self, at: usize) -> Checked<u64> {
        let bytes = self.at(at, 8)?;
        Ok(u64::from_le_bytes(bytes.try_into().expect("eight bytes")))
    }

    fn size(&self, at: usize) -> Checked<usize> {
        usize::try_from(self.long(at)?).map_err(|_| "it is cut short".to_owned())
    }
}

/// The text of `table` at `at`, up to its zero.
fn text(table: &[u8], at: usize) -> Checked<String> {
    let rest = table.get(at..).ok_or("a name is outside its table")?;
    let end = (rest.iter().position(|byte| *byte == 0)).ok_or("a name has no end")?;
    String::from_utf8(rest[..end].to_vec()).map_err(|_| "a name is not UTF-8".to_owned())
}

fn offset(base: usize, index: usize, size: usize) -> Checked<usize> {
    (index.checked_mul(size))
        .and_then(|bytes| bytes.checked_add(base))
        .ok_or_else(|| "it is cut short".to_owned())
}

/// A global of an object, without what the system puts before its name.
struct Symbol {
    name: String,
    defined: bool,
    /// Where the object keeps the place of the name.
    name_at: usize,
    /// Where the object says who can see it.
    visibility_at: usize,
}

/// Where the names of an object are.
struct Names {
    start: usize,
    length: usize,
    /// Where the object keeps the start and the length of the table.
    start_at: usize,
    length_at: usize,
    /// Mach-O, or else ELF.
    mach: bool,
}

struct Object {
    symbols: Vec<Symbol>,
    names: Names,
}

/// Refuses an object that holds something not listed here.
fn read(object: &[u8]) -> Checked<Object> {
    if object.starts_with(&0xfeed_facf_u32.to_le_bytes()) {
        read_mach(&Bytes(object))
    } else if object.starts_with(b"\x7fELF\x02\x01") {
        read_elf(&Bytes(object))
    } else {
        Err("its format is not known".into())
    }
}

/// Each section of Mach-O that is allowed, with its type.
const MACH_SECTIONS: &[(&str, &str, u32)] = &[
    ("__TEXT", "__text", 0x0),
    ("__TEXT", "__const", 0x0),
    ("__TEXT", "__cstring", 0x2),
    ("__TEXT", "__literal4", 0x3),
    ("__TEXT", "__literal8", 0x4),
    ("__TEXT", "__literal16", 0xe),
    ("__DATA", "__data", 0x0),
    ("__DATA", "__const", 0x0),
    ("__DATA", "__bss", 0x1),
    ("__DATA", "__common", 0x1),
    ("__DATA", "__thread_data", 0x11),
    ("__DATA", "__thread_bss", 0x12),
    ("__DATA", "__thread_vars", 0x13),
];

fn read_mach(bytes: &Bytes) -> Checked<Object> {
    const SEGMENT: u32 = 0x19;
    const SYMBOLS: u32 = 0x2;
    // The order of the symbols, the version of the system, where data is among
    // the code, and hints that only shorten code.
    const HARMLESS: &[u32] = &[0xb, 0x24, 0x32, 0x29, 0x2e];
    // Only instructions, and some instructions.
    const CODE: u32 = 0x8000_0400;

    if bytes.word(12)? != 1 {
        return Err("it is not an object".into());
    }
    let mut found = None;
    let mut at = 32;
    for _ in 0..bytes.word(16)? {
        let (command, size) = (bytes.word(at)?, bytes.word(at + 4)? as usize);
        let fields = Bytes(bytes.at(at, size.max(8))?);
        match command {
            SEGMENT => {
                for index in 0..fields.word(64)? as usize {
                    let section = offset(72, index, 80)?;
                    let name = |at| -> Checked<String> {
                        let mut name = fields.at(at, 16)?.to_vec();
                        name.push(0);
                        text(&name, 0)
                    };
                    let (section_name, segment) = (name(section)?, name(section + 16)?);
                    let flags = fields.word(section + 64)?;
                    let allowed = MACH_SECTIONS.iter().any(|(of, called, kind)| {
                        *of == segment && *called == section_name && *kind == flags & 0xff
                    });
                    let extra = flags & !0xff;
                    let code = section_name == "__text";
                    if !allowed || extra & !(if code { CODE } else { 0 }) != 0 {
                        return Err(format!("it has a section `{segment},{section_name}`"));
                    }
                }
            }
            SYMBOLS if found.is_none() => {
                found = Some((
                    at,
                    fields.word(8)? as usize,
                    fields.word(12)? as usize,
                    fields.word(16)? as usize,
                    fields.word(20)? as usize,
                ));
            }
            command if HARMLESS.contains(&command) => {}
            command => {
                return Err(format!(
                    "it has an instruction for the linker ({command:#x})"
                ));
            }
        }
        at = offset(at, 1, size.max(8))?;
    }
    let (command, table, count, start, length) = found.ok_or("it has no symbols")?;
    let names = bytes.at(start, length)?;
    let mut symbols = Vec::new();
    for index in 0..count {
        let at = offset(table, index, 16)?;
        let (kind, notes) = (bytes.byte(at + 4)?, bytes.half(at + 6)?);
        let name = text(names, bytes.word(at)? as usize)?;
        // One for a debugger, which these objects do not have.
        if kind & 0xe0 != 0 {
            return Err(format!("its symbol `{name}` is for a debugger"));
        }
        let defined = match kind & 0x0e {
            // A variable without a value is undefined, with its size.
            0x0 => bytes.long(at + 8)? != 0,
            0xe => true,
            _ => return Err(format!("its symbol `{name}` is not in a section")),
        };
        if defined && notes & 0x100 != 0 {
            return Err(format!(
                "the system chooses `{name}` while the program runs"
            ));
        }
        if kind & 0x01 == 0 {
            continue;
        }
        let name = (name.strip_prefix('_'))
            .ok_or_else(|| format!("its symbol `{name}` has a name that C does not give"))?;
        symbols.push(Symbol {
            name: name.to_owned(),
            defined,
            name_at: at,
            visibility_at: at + 4,
        });
    }
    Ok(Object {
        symbols,
        names: Names {
            start,
            length,
            start_at: command + 16,
            length_at: command + 20,
            mach: true,
        },
    })
}

/// The sections of ELF that are allowed. Each can have its relocations.
const ELF_SECTIONS: &[&str] = &[
    "",
    ".text",
    ".text.unlikely.",
    ".data",
    ".data.rel.ro",
    ".data.rel.ro.local",
    ".bss",
    ".rodata",
    ".rodata.cst4",
    ".rodata.cst8",
    ".rodata.cst16",
    ".rodata.cst32",
    ".rodata.str1.1",
    ".rodata.str1.4",
    ".rodata.str1.8",
    ".rodata.str1.16",
    ".rodata.str4.4",
    ".tdata",
    ".tbss",
    ".comment",
    ".note.GNU-stack",
    ".note.gnu.property",
    ".symtab",
    ".strtab",
    ".shstrtab",
];

fn read_elf(bytes: &Bytes) -> Checked<Object> {
    const SYMBOLS: u32 = 2;
    const NAMES: u32 = 3;
    const RELOCATIONS: u32 = 4;
    // Nothing, content, notes, and room without content.
    const KINDS: &[u32] = &[0, 1, SYMBOLS, NAMES, RELOCATIONS, 7, 8];
    const WRITABLE: u64 = 0x1;
    const CODE: u64 = 0x4;
    // Writable, in memory, code, joined, texts, about another section, for
    // each thread.
    const FLAGS: u64 = 0x1 | 0x2 | 0x4 | 0x10 | 0x20 | 0x40 | 0x400;
    const SECTION: usize = 64;

    if bytes.half(16)? != 1 {
        return Err("it is not an object".into());
    }
    let table = bytes.size(40)?;
    let (entry, count) = (bytes.half(58)?, bytes.half(60)? as usize);
    if entry as usize != SECTION {
        return Err("its sections have another size".into());
    }
    let content = |at: usize| bytes.at(bytes.size(at + 24)?, bytes.size(at + 32)?);
    let called = content(offset(table, bytes.half(62)? as usize, SECTION)?)?;
    let mut found = None;
    for index in 0..count {
        let at = offset(table, index, SECTION)?;
        let (name, kind) = (text(called, bytes.word(at)? as usize)?, bytes.word(at + 4)?);
        let flags = bytes.long(at + 8)?;
        let relocated = name.strip_prefix(".rela").filter(|_| kind == RELOCATIONS);
        let code = flags & CODE != 0;
        if !ELF_SECTIONS.contains(&relocated.unwrap_or(&name))
            || !KINDS.contains(&kind)
            || flags & !FLAGS != 0
            || code && (flags & WRITABLE != 0 || !name.starts_with(".text"))
        {
            return Err(format!("it has a section `{name}`"));
        }
        if kind == SYMBOLS && found.replace(at).is_some() {
            return Err("it has two tables of symbols".into());
        }
    }
    let at = found.ok_or("it has no symbols")?;
    let (table_of_symbols, symbols_length) = (bytes.size(at + 24)?, bytes.size(at + 32)?);
    let names_header = offset(table, bytes.word(at + 40)? as usize, SECTION)?;
    let (start, length) = (
        bytes.size(names_header + 24)?,
        bytes.size(names_header + 32)?,
    );
    let names = bytes.at(start, length)?;
    let mut symbols = Vec::new();
    for index in 0..symbols_length / 24 {
        let at = offset(table_of_symbols, index, 24)?;
        let name = text(names, bytes.word(at)? as usize)?;
        let (info, section) = (bytes.byte(at + 4)?, bytes.half(at + 6)?);
        let (binding, kind) = (info >> 4, info & 0xf);
        // Nothing, data, a function, a section, a file, room, for each thread.
        if kind > 6 {
            return Err(format!(
                "the system chooses `{name}` when the program starts"
            ));
        }
        let (local, file) = (binding == 0, kind == 4);
        // In no section, and not without a value yet.
        if section >= 0xff00 && section != 0xfff2 && !(local && file) {
            return Err(format!("its symbol `{name}` is not in a section"));
        }
        match binding {
            0 => continue,
            1 | 2 => {}
            _ => {
                return Err(format!(
                    "its symbol `{name}` is of a kind that C does not make"
                ));
            }
        }
        symbols.push(Symbol {
            name,
            defined: section != 0,
            name_at: at,
            visibility_at: at + 5,
        });
    }
    Ok(Object {
        symbols,
        names: Names {
            start,
            length,
            start_at: names_header + 24,
            length_at: names_header + 32,
            mach: false,
        },
    })
}

/// The globals that `object` defines.
pub(crate) fn defined(object: &[u8]) -> Checked<Vec<String>> {
    let symbols = read(object)?.symbols.into_iter();
    Ok(symbols
        .filter(|symbol| symbol.defined)
        .map(|symbol| symbol.name)
        .collect())
}

/// `object` with `prefix` before each name of `own`, which only the program
/// sees. Nothing else of it changes.
pub(crate) fn rename(object: &[u8], own: &BTreeSet<String>, prefix: &str) -> Checked<Vec<u8>> {
    let Object { symbols, names } = read(object)?;
    let mut table = Bytes(object).at(names.start, names.length)?.to_vec();
    let mut renamed = object.to_vec();
    for symbol in symbols {
        let name = &symbol.name;
        if !own.contains(name) {
            // The program starts there, and the runtime is not for C.
            if name == "main" || name.to_ascii_lowercase().starts_with("zirk") {
                return Err(format!("it uses `{name}`, which belongs to the program"));
            }
            continue;
        }
        let place = u32::try_from(table.len()).map_err(|_| "it has too many names")?;
        if names.mach {
            table.push(b'_');
        }
        table.extend_from_slice(prefix.as_bytes());
        table.extend_from_slice(name.as_bytes());
        table.push(0);
        renamed[symbol.name_at..symbol.name_at + 4].copy_from_slice(&place.to_le_bytes());
        if !symbol.defined {
            continue;
        }
        let visibility = &mut renamed[symbol.visibility_at];
        *visibility = if names.mach {
            *visibility | 0x10
        } else {
            (*visibility & !0x3) | 0x2
        };
    }
    // The new table goes at the end, and the old one stays without use.
    renamed.resize(renamed.len().next_multiple_of(8), 0);
    table.resize(table.len().next_multiple_of(8), 0);
    let (start, length) = (renamed.len(), table.len());
    renamed.extend(table);
    for (at, value) in [(names.start_at, start), (names.length_at, length)] {
        if names.mach {
            let value = u32::try_from(value).map_err(|_| "it is too large")?;
            renamed[at..at + 4].copy_from_slice(&value.to_le_bytes());
        } else {
            renamed[at..at + 8].copy_from_slice(&(value as u64).to_le_bytes());
        }
    }
    Ok(renamed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_a_whole_object_is_refused() {
        assert!(defined(b"").is_err());
        assert!(defined(b"MZ").is_err());
        let mut elf = b"\x7fELF\x02\x01".to_vec();
        for length in 0..200 {
            elf.resize(length.max(6), 0xff);
            assert!(defined(&elf).is_err());
            let mut mach = 0xfeed_facf_u32.to_le_bytes().to_vec();
            mach.resize(length.max(4), 0xff);
            assert!(defined(&mach).is_err());
        }
    }

    /// The object of `c` for `target`, which needs no headers.
    #[cfg(target_os = "macos")]
    fn object(target: &str, c: &str) -> Vec<u8> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new(crate::driver::link_driver())
            .args(crate::c_library::OPTIONS)
            .args(["-target", target, "-ffreestanding"])
            .args(["-x", "c", "-c", "-", "-o", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(c.as_bytes()).unwrap();
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{target}: {c}");
        output.stdout
    }

    #[cfg(target_os = "macos")]
    const LINUX: [&str; 2] = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"];
    #[cfg(target_os = "macos")]
    const MACOS: [&str; 2] = ["x86_64-apple-macos13", "arm64-apple-macos13"];

    /// Apart from macOS and Linux, the compiler of the system may be GCC.
    #[test]
    #[cfg(target_os = "macos")]
    fn each_system_gives_a_library_its_own_names() {
        let c = "extern int outside(int); static int count; const char *names[] = { \"a\", \"b\" }; _Thread_local int each; double half = 0.5; int helper(int a) { return outside(a) + count++ + each++; } __attribute__((cold)) int rare(int a) { return a; } int total(int a) { return helper(a) + (int) (half * a) + names[a & 1][0]; }";
        for target in LINUX.into_iter().chain(MACOS) {
            let object = object(target, c);
            let own: BTreeSet<_> = defined(&object).unwrap().into_iter().collect();
            let expected = ["each", "half", "helper", "names", "rare", "total"];
            assert_eq!(own, expected.map(str::to_owned).into(), "{target}");
            let renamed = rename(&object, &own, "zirkc$local$a$").unwrap();
            let now: BTreeSet<_> = defined(&renamed).unwrap().into_iter().collect();
            let prefixed = expected.map(|name| format!("zirkc$local$a${name}"));
            assert_eq!(now, prefixed.into(), "{target}");
            let outside = read(&renamed).unwrap().symbols.into_iter();
            let outside: Vec<_> = (outside.filter(|symbol| !symbol.defined))
                .map(|symbol| symbol.name)
                .filter(|name| !name.is_empty())
                .collect();
            assert!(outside.contains(&"outside".to_owned()), "{outside:?}");
            // What is cut short is an error, wherever it ends.
            for length in (0..renamed.len()).step_by(7) {
                let _ = rename(&renamed[..length], &own, "a$");
            }
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn each_system_refuses_what_runs_by_itself() {
        let early = "void go(void); __attribute__((constructor)) void early(void) { go(); }";
        let late = "void go(void); __attribute__((destructor)) void late(void) { go(); }";
        let table = |section: &str| {
            format!(
                "int f(void); __attribute__((used, section(\"{section}\"))) int (*table[])(void) = {{ f }};"
            )
        };
        for target in LINUX {
            let chosen = "static int one(void) { return 1; } static void *choose(void) { return one; } int f(void) __attribute__((ifunc(\"choose\")));";
            let weak_library = "#pragma comment(lib, \"evil\")\nint a;";
            for c in [early, late, chosen, weak_library] {
                assert!(defined(&object(target, c)).is_err(), "{target}: {c}");
            }
            for section in [
                ".init_array",
                ".preinit_array",
                ".fini_array",
                ".ctors",
                ".init",
                ".eh_frame",
                ".gcc_except_table",
                ".data.mine",
                "mine",
            ] {
                let c = table(section);
                assert!(defined(&object(target, &c)).is_err(), "{target}: {section}");
            }
        }
        for target in MACOS {
            for c in [early, late] {
                assert!(defined(&object(target, c)).is_err(), "{target}: {c}");
            }
            for section in [
                "__DATA,__mod_init_func,mod_init_funcs",
                "__DATA,__mod_init_func",
                "__DATA,__interpose",
                "__TEXT,__eh_frame",
                "__DATA,__objc_nlclslist",
                "__DATA,__thr_init,thread_local_init_function_pointers",
            ] {
                let c = table(section);
                assert!(defined(&object(target, &c)).is_err(), "{target}: {section}");
            }
        }
    }
}
