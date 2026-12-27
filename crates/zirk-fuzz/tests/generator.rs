//! Properties of the generator that need no engine.

use zirk_fuzz::defects::{Defect, KNOWN_DEFECTS};
use zirk_fuzz::generate::{Config, generate};

fn text(config: &Config) -> String {
    generate(config).render()
}

#[test]
fn equal_seeds_give_equal_text() {
    for seed in 0..50 {
        let config = Config::new(seed, 20);
        assert_eq!(text(&config), text(&config), "seed {seed}");
    }
    assert_ne!(text(&Config::new(1, 20)), text(&Config::new(2, 20)));
}

/// Pins one program, so that a change of the text for a seed is noticed and
/// `GENERATOR_VERSION` raised. It also holds other platforms to the same text.
#[test]
fn a_seed_keeps_its_program() {
    // FNV-1a over the texts of a few seeds.
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for seed in 0..20 {
        for byte in text(&Config::new(seed, 20)).bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
    assert_eq!(hash, PINNED, "new hash: {hash:#x}");
}

const PINNED: u64 = 0xcf92_6e2c_51f9_9767;

/// Text that only the construct with the defect produces.
fn shows(defect: Defect, program: &str) -> bool {
    let has = |test: fn(&str) -> bool| program.lines().any(|line| test(line.trim()));
    match defect {
        Defect::ChannelSendArithmetic => has(|line| line.contains(".send((")),
        Defect::GenericElementReturn => program.contains("fn head_of<T>"),
        Defect::ListSlice => program.contains("[1:3]"),
        // Only lists of strings and integers are sorted; strings are `list`s
        // declared as `List<String>`.
        Defect::StringListSort => program
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("inmut ")?
                    .split_once(": List<String>")
            })
            .any(|(name, _)| program.contains(&format!("{name}.sort();"))),
        Defect::FractionToStringConcat => has(|line| line.ends_with("+ \"?\");")),
        Defect::NarrowedLiteralType => program.contains("&& flag") || program.contains("|| flag"),
        Defect::LessThanReadAsGeneric => program.contains(" < "),
        Defect::ComputedArgumentAcrossBlocks => {
            program.contains("= Shape.Tag(") || program.contains(".insert(0, (")
        }
        // Lists of integers are declared with `[..]` of expressions.
        Defect::EmptyListReverse => program
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("inmut ")?
                    .split_once(": List<Int32>")
            })
            .any(|(name, _)| {
                program
                    .lines()
                    .any(|line| line.trim() == format!("{name}.reverse();"))
            }),
    }
}

#[test]
fn known_defects_are_avoided_until_removed_from_the_list() {
    for defect in Defect::ALL {
        let mut allowed = Config::new(0, 40);
        allowed.avoid.retain(|&other| other != defect);
        let mut emitted = false;
        for seed in 0..300 {
            allowed.seed = seed;
            emitted |= shows(defect, &text(&allowed));
            if KNOWN_DEFECTS.contains(&defect) {
                assert!(
                    !shows(defect, &text(&Config::new(seed, 40))),
                    "{} in seed {seed}",
                    defect.name()
                );
            }
        }
        assert!(emitted, "{} is never generated", defect.name());
    }
}
