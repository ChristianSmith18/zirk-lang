//! Builds typed programs that are valid by construction and always end.
//!
//! What keeps a generated program bounded:
//!
//! - every integer value stays below [`IntTy::modulus`] in magnitude, so
//!   arithmetic cannot overflow by accident;
//! - loops run a small constant number of times and nest twice at most;
//! - recursion has a small constant depth, and a function calls only functions
//!   declared before it, never from inside its own loops;
//! - a loop never grows the collection it walks, and strings only grow by
//!   short pieces;
//! - nothing reads files, the network, the clock, the environment, randomness,
//!   or native code.
//!
//! Some programs end on purpose with a defined runtime failure, so that the
//! kind of failure is compared too.

use crate::defects::{Defect, KNOWN_DEFECTS};
use crate::program::{Expr, IntTy, Item, Part, Program, Stmt, Ty};
use crate::rng::Rng;

/// Change this when the same seed and size start to give other text.
pub const GENERATOR_VERSION: u32 = 2;

#[derive(Debug, Clone)]
pub struct Config {
    pub seed: u64,
    /// Number of top-level statements to aim for.
    pub size: usize,
    /// Constructs not to emit, see [`KNOWN_DEFECTS`].
    pub avoid: Vec<Defect>,
}

impl Config {
    pub fn new(seed: u64, size: usize) -> Self {
        Self {
            seed,
            size,
            avoid: KNOWN_DEFECTS.to_vec(),
        }
    }
}

const WORDS: [&str; 8] = ["ant", "Bee", "cedar", "Dune", "elm", "fig", "Ñandú", "crab"];
const INT_TYPES: [IntTy; 8] = [
    IntTy::I32,
    IntTy::I32,
    IntTy::I32,
    IntTy::I64,
    IntTy::I8,
    IntTy::I16,
    IntTy::U8,
    IntTy::U32,
];
/// Longest string a variable may hold.
const MAX_TEXT: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Int(IntTy),
    Bool,
    /// The longest the text can get.
    Str(usize),
    /// `List<Int32>`.
    Ints,
    /// `List<String>`.
    Words,
    /// `Map<String, Int32>`.
    Table,
    /// An instance of the class with this index.
    Object(usize),
    /// The enum.
    Shape,
}

#[derive(Debug, Clone)]
struct Var {
    name: String,
    kind: Kind,
    mutable: bool,
    /// Being walked by a loop, so it must not change.
    frozen: bool,
}

#[derive(Debug, Clone)]
struct Function {
    name: String,
    params: Vec<IntTy>,
    result: IntTy,
}

struct Gen {
    rng: Rng,
    avoid: Vec<Defect>,
    scope: Vec<Var>,
    names: usize,
    functions: Vec<Function>,
    classes: usize,
    /// How many times the current statement can run.
    repeat: usize,
    loop_depth: usize,
    block_depth: usize,
    /// Calls the current function body may still make.
    calls: usize,
    in_function: bool,
}

/// The program for `config`.
pub fn generate(config: &Config) -> Program {
    let mut generator = Gen {
        rng: Rng::new(config.seed ^ 0x5A49_524B),
        avoid: config.avoid.clone(),
        scope: Vec::new(),
        names: 0,
        functions: Vec::new(),
        classes: 0,
        repeat: 1,
        loop_depth: 0,
        block_depth: 0,
        calls: usize::MAX,
        in_function: false,
    };
    generator.program(config.size)
}

fn int(ty: IntTy) -> Ty {
    Ty::Int(ty)
}

impl Gen {
    fn avoids(&self, defect: Defect) -> bool {
        self.avoid.contains(&defect)
    }

    fn name(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    fn declare(&mut self, name: &str, kind: Kind, mutable: bool) {
        self.scope.push(Var {
            name: name.to_owned(),
            kind,
            mutable,
            frozen: false,
        });
    }

    fn vars(&self, accept: impl Fn(&Var) -> bool) -> Vec<Var> {
        self.scope
            .iter()
            .filter(|var| accept(var))
            .cloned()
            .collect()
    }

    fn some_var(&mut self, accept: impl Fn(&Var) -> bool) -> Option<Var> {
        let found = self.vars(accept);
        (!found.is_empty()).then(|| self.rng.pick(&found).clone())
    }

    // ---- expressions ----

    fn literal(&mut self, ty: IntTy) -> Expr {
        let top = ty.modulus().min(100) - 1;
        let low = if ty.signed() { -top / 2 } else { 0 };
        let value = self.rng.range(low, top);
        let text = if value < 0 {
            format!("({value})")
        } else {
            value.to_string()
        };
        // A bare literal is an `Int32`, which some places, such as the branches
        // of a ternary, do not convert.
        let text = if ty == IntTy::I32 {
            text
        } else {
            format!("{}({text})", ty.name())
        };
        Expr::atom(int(ty), text)
    }

    /// An integer of type `ty` below its modulus in magnitude.
    fn integer(&mut self, ty: IntTy, depth: usize) -> Expr {
        let m = ty.modulus();
        if depth == 0 || self.rng.chance(30) {
            return match self.some_var(|var| var.kind == Kind::Int(ty)) {
                Some(var) if self.rng.chance(75) => Expr::atom(int(ty), var.name),
                _ => self.literal(ty),
            };
        }
        let d = depth - 1;
        match self.rng.below(14) {
            0 | 1 => {
                let children = vec![self.integer(ty, d), self.integer(ty, d)];
                Expr::node(int(ty), &format!("((@ + @) % {m})"), children)
            }
            2 => {
                let children = vec![self.integer(ty, d), self.integer(ty, d)];
                if ty.signed() {
                    Expr::node(int(ty), &format!("((@ - @) % {m})"), children)
                } else {
                    Expr::node(int(ty), &format!("((@ + {m} - @) % {m})"), children)
                }
            }
            3 => {
                let children = vec![self.integer(ty, d), self.integer(ty, d)];
                let f = ty.factor();
                if f < m {
                    let template = format!("(((@ % {f}) * (@ % {f})) % {m})");
                    Expr::node(int(ty), &template, children)
                } else {
                    Expr::node(int(ty), &format!("((@ * @) % {m})"), children)
                }
            }
            4 => {
                // The divisor is never zero.
                let children = vec![self.integer(ty, d), self.integer(ty, d)];
                let divisor = if ty.signed() {
                    "@ % 7 + 8"
                } else {
                    "@ % 7 + 1"
                };
                let template = format!("{}(@ / ({divisor}))", ty.name());
                Expr::node(int(ty), &template, children)
            }
            5 => {
                let children = vec![self.integer(ty, d), self.integer(ty, d)];
                Expr::node(int(ty), "(@ % (@ % 5 + 9))", children)
            }
            6 => {
                let children = vec![self.boolean(d), self.integer(ty, d), self.integer(ty, d)];
                Expr::node(int(ty), "(@ ? @ : @)", children)
            }
            7 => {
                // A conversion, reduced into the range of both types.
                let source = *self.rng.pick(&INT_TYPES);
                if source == ty {
                    return self.integer(ty, d);
                }
                let value = self.integer(source, d);
                let limit = m.min(source.modulus());
                let template = if ty.signed() || !source.signed() {
                    format!("{}(@ % {limit})", ty.name())
                } else {
                    format!("{}((@ % {limit} + {limit}) % {limit})", ty.name())
                };
                Expr::node(int(ty), &template, vec![value])
            }
            8 | 9 => self.call(ty, d).unwrap_or_else(|| self.literal(ty)),
            10 if ty == IntTy::I32 => match self.some_var(|var| var.kind == Kind::Ints) {
                Some(var) => {
                    let index = self.rng.below(5);
                    let fallback = self.integer(ty, d);
                    let template = if self.rng.chance(50) {
                        format!("({}.get({index}) ?? @)", var.name)
                    } else {
                        format!("(Int32({}.length) + @) % {m}", var.name)
                    };
                    Expr::node(int(ty), &format!("({template})"), vec![fallback])
                }
                None => self.literal(ty),
            },
            11 if ty == IntTy::I32 => match self.some_var(|var| var.kind == Kind::Table) {
                Some(var) => {
                    let key = *self.rng.pick(&WORDS);
                    let fallback = self.integer(ty, d);
                    let template = format!("({}.get(\"{key}\") ?? @)", var.name);
                    Expr::node(int(ty), &template, vec![fallback])
                }
                None => self.literal(ty),
            },
            12 if ty == IntTy::I32 => match self.some_var(|var| matches!(var.kind, Kind::Str(_))) {
                Some(var) => Expr::atom(int(ty), format!("{}.length", var.name)),
                None => self.literal(ty),
            },
            13 if ty == IntTy::I32 => {
                match self.some_var(|var| matches!(var.kind, Kind::Object(_))) {
                    Some(var) if self.rng.chance(50) => {
                        Expr::atom(int(ty), format!("{}.total", var.name))
                    }
                    Some(var) => Expr::atom(int(ty), format!("{}.score()", var.name)),
                    None => self.literal(ty),
                }
            }
            _ => self.literal(ty),
        }
    }

    fn call(&mut self, ty: IntTy, depth: usize) -> Option<Expr> {
        if self.calls == 0 || (self.in_function && self.loop_depth > 0) {
            return None;
        }
        let found: Vec<Function> = self
            .functions
            .iter()
            .filter(|function| function.result == ty)
            .cloned()
            .collect();
        if found.is_empty() {
            return None;
        }
        let function = self.rng.pick(&found).clone();
        self.calls = self.calls.saturating_sub(1);
        let args: Vec<Expr> = function
            .params
            .iter()
            .map(|&param| self.integer(param, depth.min(1)))
            .collect();
        let holes = vec!["@"; args.len()].join(", ");
        Some(Expr::node(
            int(ty),
            &format!("{}({holes})", function.name),
            args,
        ))
    }

    fn boolean(&mut self, depth: usize) -> Expr {
        if depth == 0 || self.rng.chance(20) {
            return match self.some_var(|var| var.kind == Kind::Bool) {
                Some(var) => self.read_flag(var.name),
                None => {
                    let value = self.rng.chance(50);
                    Expr::atom(Ty::Bool, value.to_string())
                }
            };
        }
        let d = depth - 1;
        match self.rng.below(7) {
            0..=2 => {
                let ty = *self.rng.pick(&INT_TYPES);
                let op = *self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
                let mut children = vec![self.integer(ty, d), self.integer(ty, d)];
                let op = if op == "<" && self.avoids(Defect::LessThanReadAsGeneric) {
                    children.reverse();
                    ">"
                } else {
                    op
                };
                Expr::node(Ty::Bool, &format!("(@ {op} @)"), children)
            }
            3 => {
                let op = *self.rng.pick(&["&&", "||"]);
                let children = vec![self.boolean(d), self.boolean(d)];
                Expr::node(Ty::Bool, &format!("(@ {op} @)"), children)
            }
            4 => {
                let child = self.boolean(d);
                Expr::node(Ty::Bool, "!@", vec![child])
            }
            5 => match self.some_var(|var| matches!(var.kind, Kind::Str(_))) {
                Some(var) => {
                    let word = *self.rng.pick(&WORDS);
                    let text = match self.rng.below(4) {
                        0 => format!("{}.contains(\"{word}\")", var.name),
                        1 => format!("{}.starts_with(\"{word}\")", var.name),
                        2 if self.avoids(Defect::NarrowedLiteralType) => {
                            format!("({}.trim() == \"{word}\")", var.name)
                        }
                        2 => format!("({} == \"{word}\")", var.name),
                        _ => format!("{}.is_empty()", var.name),
                    };
                    Expr::atom(Ty::Bool, text)
                }
                None => self.boolean(d),
            },
            _ => match self.some_var(|var| matches!(var.kind, Kind::Ints | Kind::Table)) {
                Some(var) if var.kind == Kind::Ints => {
                    let value = self.integer(IntTy::I32, d);
                    let template = format!("{}.contains(@)", var.name);
                    Expr::node(Ty::Bool, &template, vec![value])
                }
                Some(var) => {
                    let key = *self.rng.pick(&WORDS);
                    Expr::atom(Ty::Bool, format!("{}.contains_key(\"{key}\")", var.name))
                }
                None => self.boolean(d),
            },
        }
    }

    /// Reads a `Boolean` variable. A call result is not narrowed by the
    /// conditions around it.
    fn read_flag(&self, name: String) -> Expr {
        let read = Expr::atom(Ty::Bool, name);
        if self.avoids(Defect::NarrowedLiteralType) {
            Expr::node(Ty::Bool, "same(@)", vec![read])
        } else {
            read
        }
    }

    /// Text of at most `cap` characters, with its bound.
    fn text(&mut self, cap: usize, depth: usize) -> (Expr, usize) {
        let word = *self.rng.pick(&WORDS);
        let atom = |text: &str| (Expr::atom(Ty::Str, format!("\"{text}\"")), 8);
        if depth == 0 || self.rng.chance(30) {
            return match self.some_var(|var| matches!(var.kind, Kind::Str(n) if n <= cap)) {
                Some(var) if self.rng.chance(70) => {
                    let Kind::Str(bound) = var.kind else {
                        unreachable!()
                    };
                    (Expr::atom(Ty::Str, var.name), bound)
                }
                _ => atom(word),
            };
        }
        match self.rng.below(4) {
            0 if cap >= 40 => {
                let ty = *self.rng.pick(&INT_TYPES);
                let number = self.integer(ty, depth - 1);
                let flag = self.boolean(depth - 1);
                let template = format!("\"{word} {{@}}/{{@}}\"");
                (Expr::node(Ty::Str, &template, vec![number, flag]), 24)
            }
            1 => {
                let (inner, bound) = self.text(cap, depth - 1);
                let method = *self.rng.pick(&["to_uppercase", "to_lowercase", "trim"]);
                // Changing the case can make text longer.
                (
                    Expr::node(Ty::Str, &format!("@.{method}()"), vec![inner]),
                    bound * 2,
                )
            }
            2 => {
                let (inner, bound) = self.text(cap / 4, depth - 1);
                let other = *self.rng.pick(&WORDS);
                let from = word.chars().last().unwrap_or('a');
                let template = format!("@.replace(\"{from}\", \"{other}\")");
                (Expr::node(Ty::Str, &template, vec![inner]), bound * 8)
            }
            _ => atom(word),
        }
    }

    /// A printable expression of a simple type.
    fn shown(&mut self) -> Expr {
        match self.rng.below(4) {
            0 => self.boolean(3),
            1 => self.text(MAX_TEXT, 2).0,
            _ => {
                let ty = *self.rng.pick(&INT_TYPES);
                self.integer(ty, 3)
            }
        }
    }

    // ---- statements ----

    fn print(&mut self) -> Stmt {
        let value = self.shown();
        Stmt::line("println(@);", vec![value])
    }

    fn show_var(var: &Var) -> Stmt {
        let name = &var.name;
        match var.kind {
            Kind::Int(_) | Kind::Bool | Kind::Str(_) | Kind::Ints | Kind::Words => {
                Stmt::text(format!("println(\"{name}={{{name}}}\");"))
            }
            Kind::Table => Stmt::text(format!(
                "for key in {name}.keys() {{ println(\"{name} {{key}} {{{name}.get(key) ?? 0}}\"); }}"
            )),
            Kind::Object(_) => Stmt::text(format!("println({name}.describe());")),
            Kind::Shape => Stmt::text(format!(
                "match {name} {{ Shape.Dot => println(\"dot\"); Shape.Line(length) => println(length); Shape.Tag(label, weight) => println(\"{{label}} {{weight}}\"); }}"
            )),
        }
    }

    fn let_statement(&mut self) -> Stmt {
        let mutable = self.rng.chance(60);
        let keyword = if mutable { "mut" } else { "inmut" };
        match self.rng.below(6) {
            0 => {
                let value = self.boolean(3);
                let name = self.name("flag");
                self.declare(&name, Kind::Bool, mutable);
                Stmt::line(&format!("{keyword} {name}: Boolean = @;"), vec![value]).defining(&name)
            }
            1 => {
                let (value, bound) = self.text(MAX_TEXT / 4, 3);
                let name = self.name("text");
                self.declare(&name, Kind::Str(bound), mutable);
                Stmt::line(&format!("{keyword} {name}: String = @;"), vec![value]).defining(&name)
            }
            _ => {
                let ty = *self.rng.pick(&INT_TYPES);
                let value = self.integer(ty, 3);
                let name = self.name("n");
                self.declare(&name, Kind::Int(ty), mutable);
                Stmt::line(
                    &format!("{keyword} {name}: {} = @;", ty.name()),
                    vec![value],
                )
                .defining(&name)
            }
        }
    }

    fn assign(&mut self) -> Option<Stmt> {
        let var = self.some_var(|var| {
            var.mutable && matches!(var.kind, Kind::Int(_) | Kind::Bool | Kind::Str(_))
        })?;
        let name = var.name.clone();
        Some(match var.kind {
            Kind::Int(ty) => {
                let value = self.integer(ty, 3);
                Stmt::line(&format!("{name} = @;"), vec![value])
            }
            Kind::Bool => {
                let value = self.boolean(3);
                Stmt::line(&format!("{name} = @;"), vec![value])
            }
            Kind::Str(bound) => {
                // Only a short number is appended, so growth stays linear.
                let grown = bound + 12 * self.repeat;
                if grown > MAX_TEXT {
                    return None;
                }
                for other in &mut self.scope {
                    if other.name == name {
                        other.kind = Kind::Str(grown);
                    }
                }
                let value = self.integer(IntTy::I32, 2);
                Stmt::line(&format!("{name} = \"{{{name}}};{{@}}\";"), vec![value])
            }
            _ => return None,
        })
    }

    fn block(&mut self, statements: usize) -> Vec<Stmt> {
        let mark = self.scope.len();
        self.block_depth += 1;
        let body: Vec<Stmt> = (0..statements).map(|_| self.statement()).collect();
        self.block_depth -= 1;
        self.truncate(mark);
        body
    }

    /// Drops the variables of an inner block, keeping what was learnt about
    /// the outer ones.
    fn truncate(&mut self, mark: usize) {
        self.scope.truncate(mark);
    }

    fn if_statement(&mut self) -> Stmt {
        let condition = self.boolean(3);
        let count = 1 + self.rng.below(2);
        let then = self.block(count);
        let mut stmt = Stmt::line("if @ ", vec![condition]);
        stmt.parts.push(Part::Block(then));
        if self.rng.chance(50) {
            let otherwise = self.block(1);
            stmt.parts.push(Part::Text(" else ".into()));
            stmt.parts.push(Part::Block(otherwise));
        }
        stmt
    }

    fn loop_body(&mut self, times: usize, statements: usize) -> Vec<Stmt> {
        self.loop_depth += 1;
        self.repeat *= times;
        let body = self.block(statements);
        self.repeat /= times;
        self.loop_depth -= 1;
        body
    }

    fn for_statement(&mut self) -> Stmt {
        let times = 2 + self.rng.below(4);
        let index = self.name("i");
        let mark = self.scope.len();
        self.declare(&index, Kind::Int(IntTy::I32), false);
        let count = 1 + self.rng.below(2);
        let mut body = self.loop_body(times, count);
        self.truncate(mark);
        if self.rng.chance(20) {
            let word = *self.rng.pick(&["continue", "break"]);
            let at = self.rng.below(times);
            body.insert(0, Stmt::text(format!("if {index} == {at} {{ {word}; }}")));
        }
        let mut stmt = Stmt::text(format!("for {index} in 0..{times} "));
        stmt.parts.push(Part::Block(body));
        stmt
    }

    fn while_statement(&mut self) -> Stmt {
        let times = 2 + self.rng.below(4);
        let counter = self.name("w");
        let count = 1 + self.rng.below(2);
        let body = self.loop_body(times, count);
        // The counter advances first, so `continue` cannot skip it.
        let mut full = vec![Stmt::text(format!("{counter} += 1;"))];
        full.extend(body);
        let condition = if self.avoids(Defect::LessThanReadAsGeneric) {
            format!("{times} > {counter}")
        } else {
            format!("{counter} < {times}")
        };
        let mut stmt = Stmt::text(format!("mut {counter}: Int32 = 0;\nwhile {condition} "));
        stmt.parts.push(Part::Block(full));
        stmt
    }

    fn new_list(&mut self) -> Stmt {
        let name = self.name("list");
        let count = 1 + self.rng.below(4);
        if self.rng.chance(70) {
            let values: Vec<Expr> = (0..count).map(|_| self.integer(IntTy::I32, 2)).collect();
            let holes = vec!["@"; count].join(", ");
            self.declare(&name, Kind::Ints, false);
            Stmt::line(&format!("inmut {name}: List<Int32> = [{holes}];"), values).defining(&name)
        } else {
            let values: Vec<String> = (0..count)
                .map(|_| format!("\"{}\"", self.rng.pick(&WORDS)))
                .collect();
            self.declare(&name, Kind::Words, false);
            Stmt::text(format!(
                "inmut {name}: List<String> = [{}];",
                values.join(", ")
            ))
            .defining(&name)
        }
    }

    fn list_statement(&mut self) -> Stmt {
        let Some(var) = self.some_var(|var| matches!(var.kind, Kind::Ints | Kind::Words)) else {
            return if self.block_depth == 0 {
                self.new_list()
            } else {
                self.print()
            };
        };
        let name = var.name.clone();
        if var.kind == Kind::Words {
            let word = *self.rng.pick(&WORDS);
            return match self.rng.below(5) {
                0 if !var.frozen => Stmt::text(format!("{name}.add(\"{word}\");")),
                1 if !var.frozen => Stmt::text(format!("{name}.reverse();")),
                2 if !var.frozen && !self.avoids(Defect::StringListSort) => {
                    Stmt::text(format!("{name}.sort();"))
                }
                3 => Stmt::text(format!("println({name}.get(1) ?? \"{word}\");")),
                _ => Stmt::text(format!("println({name});")),
            };
        }
        match self.rng.below(14) {
            0 if !var.frozen => {
                let value = self.integer(IntTy::I32, 2);
                Stmt::line(&format!("{name}.add(@);"), vec![value])
            }
            1 if !var.frozen => {
                let value = self.integer(IntTy::I32, 2);
                if self.avoids(Defect::ComputedArgumentAcrossBlocks) {
                    let held = self.name("held");
                    let template = format!("inmut {held}: Int32 = @;\n{name}.insert(0, {held});");
                    Stmt::line(&template, vec![value])
                } else {
                    Stmt::line(&format!("{name}.insert(0, @);"), vec![value])
                }
            }
            2 if !var.frozen => Stmt::text(format!("println({name}.pop() ?? -1);")),
            3 if !var.frozen => {
                let value = self.integer(IntTy::I32, 1);
                Stmt::line(&format!("println({name}.remove(@));"), vec![value])
            }
            4 if !var.frozen => {
                if self.rng.chance(50) {
                    Stmt::text(format!("{name}.sort();"))
                } else if self.avoids(Defect::EmptyListReverse) {
                    Stmt::text(format!("if {name}.length > 0 {{ {name}.reverse(); }}"))
                } else {
                    Stmt::text(format!("{name}.reverse();"))
                }
            }
            5 if !var.frozen => {
                let value = self.integer(IntTy::I32, 2);
                Stmt::line(
                    &format!("if {name}.length > 1 {{ {name}[1] = @; }}"),
                    vec![value],
                )
            }
            6 => Stmt::text(format!(
                "println({name}.first() ?? -1);\nprintln({name}.last() ?? -1);"
            )),
            7 => {
                let value = self.integer(IntTy::I32, 1);
                Stmt::line(
                    &format!(
                        "println({name}.map((v: Int32): Int32 => ((v % 100) * 3 + @) % 10000));"
                    ),
                    vec![value],
                )
            }
            8 => {
                let value = self.integer(IntTy::I32, 1);
                Stmt::line(
                    &format!("println({name}.filter((v: Int32): Boolean => v > @));"),
                    vec![value],
                )
            }
            9 => Stmt::text(format!(
                "println({name}.reduce(0, (total: Int32, v: Int32): Int32 => (total * 3 + v) % 10000));"
            )),
            10 if self.loop_depth < 2 => {
                let item = self.name("item");
                let mark = self.scope.len();
                let was = var.frozen;
                self.freeze(&name, true);
                self.declare(&item, Kind::Int(IntTy::I32), false);
                let body = self.loop_body(6, 2);
                self.truncate(mark);
                self.freeze(&name, was);
                // The list may be long after many additions: stop early.
                let guard = self.name("seen");
                let mut full = vec![Stmt::text(format!(
                    "{guard} += 1;\nif {guard} > 6 {{ break; }}"
                ))];
                full.extend(body);
                let mut stmt =
                    Stmt::text(format!("mut {guard}: Int32 = 0;\nfor {item} in {name} "));
                stmt.parts.push(Part::Block(full));
                stmt
            }
            11 if !self.avoids(Defect::ListSlice) => {
                Stmt::text(format!("if {name}.length > 3 {{ println({name}[1:3]); }}"))
            }
            12 => {
                if self.avoids(Defect::GenericElementReturn) {
                    Stmt::text(format!("println(head_int({name}));"))
                } else {
                    Stmt::text(format!(
                        "if {name}.length > 0 {{ println(head_of({name})); }}"
                    ))
                }
            }
            13 => Stmt::text(format!(
                "if {name}.length > 2 {{ println({name}[2] + {name}[-1]); }}"
            )),
            _ => Stmt::text(format!("println({name});")),
        }
    }

    fn freeze(&mut self, name: &str, frozen: bool) {
        for var in &mut self.scope {
            if var.name == name {
                var.frozen = frozen;
            }
        }
    }

    fn table_statement(&mut self) -> Stmt {
        let Some(var) = self.some_var(|var| var.kind == Kind::Table) else {
            if self.block_depth > 0 {
                return self.print();
            }
            let name = self.name("table");
            self.declare(&name, Kind::Table, false);
            return Stmt::text(format!("inmut {name}: Map<String, Int32> = Map();"))
                .defining(&name);
        };
        let name = var.name;
        let key = *self.rng.pick(&WORDS);
        match self.rng.below(5) {
            0 | 1 => {
                let value = self.integer(IntTy::I32, 2);
                Stmt::line(&format!("{name}.set(\"{key}\", @);"), vec![value])
            }
            2 => Stmt::text(format!("println({name}.remove(\"{key}\"));")),
            3 => Stmt::text(format!(
                "println({name}.length);\nprintln({name}.values());"
            )),
            _ => Self::show_var(&Var {
                name,
                kind: Kind::Table,
                mutable: false,
                frozen: false,
            }),
        }
    }

    fn object_statement(&mut self) -> Stmt {
        if self.classes == 0 {
            return self.print();
        }
        match self.some_var(|var| matches!(var.kind, Kind::Object(_))) {
            Some(var) if self.rng.chance(70) => {
                let name = var.name;
                match self.rng.below(3) {
                    0 => {
                        let value = self.integer(IntTy::I32, 2);
                        Stmt::line(&format!("{name}.bump(@);"), vec![value])
                    }
                    1 => Stmt::text(format!("println(score_of({name}));")),
                    _ => Stmt::text(format!("println({name}.describe());")),
                }
            }
            _ if self.block_depth == 0 => {
                let class = self.rng.below(self.classes);
                let name = self.name("cell");
                let total = self.integer(IntTy::I32, 2);
                let (label, _) = self.text(16, 1);
                self.declare(&name, Kind::Object(class), false);
                Stmt::line(
                    &format!("inmut {name}: Cell{class} = Cell{class}(@, @);"),
                    vec![total, label],
                )
                .defining(&name)
            }
            _ => self.print(),
        }
    }

    fn shape_value(&mut self) -> Expr {
        match self.rng.below(3) {
            0 => Expr::atom(Ty::Other, "Shape.Dot"),
            1 => {
                let value = self.integer(IntTy::I32, 2);
                Expr::node(Ty::Other, "Shape.Line(@)", vec![value])
            }
            _ => {
                let (label, _) = self.text(16, 1);
                let weight = self.integer(IntTy::I32, 2);
                let constructor = if self.avoids(Defect::ComputedArgumentAcrossBlocks) {
                    "tagged(@, @)"
                } else {
                    "Shape.Tag(@, @)"
                };
                Expr::node(Ty::Other, constructor, vec![label, weight])
            }
        }
    }

    fn shape_statement(&mut self) -> Stmt {
        match self.some_var(|var| var.kind == Kind::Shape) {
            Some(var) if self.rng.chance(60) => {
                let name = var.name.clone();
                match self.rng.below(3) {
                    0 if var.mutable => {
                        let value = self.shape_value();
                        Stmt::line(&format!("{name} = @;"), vec![value])
                    }
                    1 => Stmt::text(format!("println(weigh({name}));")),
                    _ => Self::show_var(&var),
                }
            }
            _ => {
                let value = self.shape_value();
                let name = self.name("shape");
                let mutable = self.rng.chance(50);
                let keyword = if mutable { "mut" } else { "inmut" };
                self.declare(&name, Kind::Shape, mutable);
                Stmt::line(&format!("{keyword} {name}: Shape = @;"), vec![value]).defining(&name)
            }
        }
    }

    /// Absent values, `Result`, and a caught overflow.
    fn fallible_statement(&mut self) -> Stmt {
        let value = self.integer(IntTy::I32, 2);
        match self.rng.below(4) {
            0 => {
                let fallback = self.integer(IntTy::I32, 1);
                Stmt::line("println(maybe(@) ?? @);", vec![value, fallback])
            }
            1 => Stmt::line(
                "match half(@) { Ok(result) => println(result); Error(problem) => println(problem); }",
                vec![value],
            ),
            2 => Stmt::line(
                "try { inmut big: Int32 = 2147483600; println(big + @); } catch RuntimeError(problem) { println(problem.code()); }",
                vec![value],
            ),
            _ => Stmt::line(
                "match maybe(@) { null => println(\"none\"); found => println(found); }",
                vec![value],
            ),
        }
    }

    /// The constructs with a reported defect, or the form that avoids it.
    fn defect_statement(&mut self) -> Stmt {
        let value = self.integer(IntTy::I32, 2);
        // The interpreter has no channels, so none are generated while the
        // channel defect is listed.
        if !self.avoids(Defect::ChannelSendArithmetic) && self.rng.chance(50) {
            let channel = self.name("channel");
            Stmt::line(
                &format!(
                    "inmut {channel}: Channel<Int32> = Channel(1);\n{channel}.send((@ * 3) % 10000);\nprintln({channel}.receive() ?? -1);"
                ),
                vec![value],
            )
        } else {
            let text = self.name("shown");
            let whole = self.rng.below(100);
            if self.avoids(Defect::FractionToStringConcat) {
                // Any use of the converted value shows the defect.
                Stmt::text(format!("println(\"{whole}.5?\");"))
            } else {
                Stmt::text(format!(
                    "inmut {text} = String({whole}.5);\nprintln({text} + \"?\");"
                ))
            }
        }
    }

    fn statement(&mut self) -> Stmt {
        let nest = self.block_depth < 2 && self.loop_depth < 2;
        match self.rng.below(24) {
            0..=2 => self.let_statement(),
            3 | 4 => self.assign().unwrap_or_else(|| self.let_statement()),
            5 | 6 => self.print(),
            7 if nest => self.if_statement(),
            8 if nest => self.for_statement(),
            9 if nest => self.while_statement(),
            10..=13 => self.list_statement(),
            14 | 15 => self.table_statement(),
            16 | 17 => self.object_statement(),
            18 | 19 => self.shape_statement(),
            20 | 21 => self.fallible_statement(),
            22 if self.rng.chance(40) => self.defect_statement(),
            _ => self.print(),
        }
    }

    // ---- declarations ----

    fn fixed_items(&mut self) -> Vec<Item> {
        let item = |name: &str, header: &str, body: Vec<Stmt>| {
            let mut stmt = Stmt::text(header.to_owned());
            stmt.parts.push(Part::Block(body));
            Item {
                name: name.to_owned(),
                body: stmt,
            }
        };
        let lines = |texts: &[&str]| texts.iter().map(|text| Stmt::text(*text)).collect();
        let mut items = vec![
            item(
                "Shape",
                "enum Shape ",
                lines(&[
                    "Dot,",
                    "Line(length: Int32),",
                    "Tag(label: String, weight: Int32),",
                ]),
            ),
            item(
                "weigh",
                "fn weigh(shape: Shape): Int32 ",
                lines(&[
                    "return match shape {",
                    "    Shape.Dot => 1,",
                    "    Shape.Line(length) => (length + 2) % 10000,",
                    "    Shape.Tag(label, weight) => (label.length + weight) % 10000,",
                    "};",
                ]),
            ),
            item(
                "maybe",
                "fn maybe(n: Int32): Int32? ",
                lines(&["if n % 3 == 0 { return null; }", "return (n + 1) % 10000;"]),
            ),
            item(
                "half",
                "fn half(n: Int32): Result<Int32, String> ",
                lines(&[
                    "if n % 2 != 0 { return Error(\"{n} is odd\"); }",
                    "return Ok(Int32(n / 2));",
                ]),
            ),
        ];
        if self.avoids(Defect::ComputedArgumentAcrossBlocks) {
            items.push(item(
                "tagged",
                "fn tagged(label: String, weight: Int32): Shape ",
                lines(&["return Shape.Tag(label, weight);"]),
            ));
        }
        if self.avoids(Defect::NarrowedLiteralType) {
            items.push(item(
                "same",
                "fn same(value: Boolean): Boolean ",
                lines(&["return value;"]),
            ));
        }
        if self.avoids(Defect::GenericElementReturn) {
            items.push(item(
                "head_int",
                "fn head_int(items: List<Int32>): Int32 ",
                lines(&["if items.length > 0 { return items[0]; }", "return -1;"]),
            ));
        } else {
            items.push(item(
                "head_of",
                "fn head_of<T>(items: List<T>): T ",
                lines(&["return items[0];"]),
            ));
        }
        items
    }

    /// A function of one to three integers, or a recursive one.
    fn function(&mut self) -> Item {
        let name = self.name("f");
        let result = *self
            .rng
            .pick(&[IntTy::I32, IntTy::I32, IntTy::I64, IntTy::I8]);
        self.scope.clear();
        self.calls = 2;
        self.in_function = true;
        if self.rng.chance(30) {
            let ty = result;
            let m = ty.modulus();
            self.declare("depth", Kind::Int(IntTy::I32), false);
            self.declare("acc", Kind::Int(ty), false);
            // No calls in the step, which runs once per level.
            self.calls = 0;
            let step = self.integer(ty, 2);
            let tail = name.clone();
            let body = vec![
                Stmt::text("if depth <= 0 { return acc; }"),
                Stmt::line(
                    &format!("return {tail}(depth - 1, (acc + @) % {m});"),
                    vec![step],
                ),
            ];
            let inner = format!("{name}_step");
            let mut recursive = Stmt::text(format!(
                "fn {name}(depth: Int32, acc: {t}): {t} ",
                t = ty.name()
            ));
            recursive.parts.push(Part::Block(body));
            // Callers pass any integer, so the depth is fixed by a wrapper.
            let depth = 1 + self.rng.below(8);
            let wrapper = format!(
                "\nfn {inner}(start: {t}): {t} {{\n    return {name}({depth}, start);\n}}",
                t = ty.name()
            );
            recursive.parts.push(Part::Text(wrapper));
            self.functions.push(Function {
                name: inner,
                params: vec![ty],
                result: ty,
            });
            self.in_function = false;
            return Item {
                name,
                body: recursive,
            };
        }
        let params: Vec<IntTy> = (0..1 + self.rng.below(3))
            .map(|_| *self.rng.pick(&INT_TYPES))
            .collect();
        let mut header = Vec::new();
        for (index, &ty) in params.iter().enumerate() {
            let param = format!("p{index}");
            header.push(format!("{param}: {}", ty.name()));
            self.declare(&param, Kind::Int(ty), false);
        }
        let count = 1 + self.rng.below(4);
        let mut body: Vec<Stmt> = (0..count).map(|_| self.statement()).collect();
        let value = self.integer(result, 3);
        body.push(Stmt::line("return @;", vec![value]));
        let mut stmt = Stmt::text(format!(
            "fn {name}({}): {} ",
            header.join(", "),
            result.name()
        ));
        stmt.parts.push(Part::Block(body));
        self.functions.push(Function {
            name: name.clone(),
            params,
            result,
        });
        self.in_function = false;
        Item { name, body: stmt }
    }

    fn class(&mut self, index: usize) -> Item {
        let name = format!("Cell{index}");
        self.scope.clear();
        self.calls = 0;
        self.in_function = true;
        self.declare("value", Kind::Int(IntTy::I32), false);
        let bumped = self.integer(IntTy::I32, 2);
        self.scope.clear();
        let extra = self.rng.below(100);
        let mut stmt = Stmt::text(format!("class {name} implements Scored "));
        let method = |header: &str, body: Vec<Stmt>| {
            let mut stmt = Stmt::text(header.to_owned());
            stmt.parts.push(Part::Block(body));
            stmt
        };
        stmt.parts.push(Part::Block(vec![
            Stmt::text("mut total: Int32;"),
            Stmt::text("inmut label: String;"),
            method(
                "construct(total: Int32, label: String) ",
                vec![
                    Stmt::text("this.total = total;"),
                    Stmt::text("this.label = label;"),
                ],
            ),
            method(
                "bump(value: Int32): Void ",
                vec![Stmt::line(
                    "this.total = (this.total + @) % 10000;",
                    vec![bumped],
                )],
            ),
            method(
                "score(): Int32 ",
                vec![Stmt::text(format!(
                    "return (this.total + this.label.length + {extra}) % 10000;"
                ))],
            ),
            method(
                "describe(): String ",
                vec![Stmt::text("return \"{this.label}:{this.total}\";")],
            ),
        ]));
        self.in_function = false;
        Item { name, body: stmt }
    }

    fn program(&mut self, size: usize) -> Program {
        let mut items = self.fixed_items();
        self.classes = 1 + self.rng.below(2);
        items.push(Item {
            name: "Scored".into(),
            body: Stmt::text("contract Scored {\n    score(): Int32;\n}"),
        });
        items.push(Item {
            name: "score_of".into(),
            body: Stmt::text("fn score_of(item: Scored): Int32 {\n    return item.score();\n}"),
        });
        // Class and function bodies are generated before anything can use them.
        let classes = self.classes;
        self.classes = 0;
        for index in 0..classes {
            items.push(self.class(index));
        }
        self.classes = classes;
        for _ in 0..1 + self.rng.below(4) {
            items.push(self.function());
        }

        self.scope.clear();
        self.calls = usize::MAX;
        self.in_function = false;
        let mut main: Vec<Stmt> = (0..size).map(|_| self.statement()).collect();
        // The final state, so that a wrong value shows even if never printed.
        let finals = self.vars(|_| true);
        main.extend(finals.iter().map(Self::show_var));
        if self.rng.chance(8) {
            main.extend(self.failure());
        }
        Program { items, main }
    }

    /// A defined runtime failure as the last thing the program does.
    fn failure(&mut self) -> Vec<Stmt> {
        match self.rng.below(3) {
            0 => vec![Stmt::text(
                "inmut short: List<Int32> = [1];\nprintln(short[5]);",
            )],
            1 => vec![Stmt::text(
                "inmut top: Int32 = 2147483647;\nprintln(top + 1);",
            )],
            _ => vec![Stmt::text("mut none: Int32 = 0;\nprintln(10 % none);")],
        }
    }
}
