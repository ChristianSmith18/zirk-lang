//! Writes the code of a module as several objects, and only the ones that
//! changed since the last time.
//!
//! Without optimization every function is compiled alone, so a function always
//! goes to the same share of the module, by its name, and each share is one
//! object. A share is written again when one of its functions changed, or
//! anything that they took from the module. The shares that are written are
//! written at the same time.
//!
//! What nothing reaches from the entry of the program is left out before any
//! code is generated: a program carries whole the library modules it imports.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use inkwell::targets::FileType;
use zirk_diagnostics::DiagnosticResult;
use zirk_ir::Module;

use crate::emit::{self, FUNCTION_PREFIX, Share, Uses};
use crate::scan::{Hash, Scan, hash_of};
use crate::{CodegenOptimizationLevel, compiler_bug, doors, expect_word_alignment, host_triple};
use crate::{target_machine, verify};

/// With more, less is written again after a change, and more is repeated in
/// all of them when everything is written.
const SHARES: usize = 32;

/// More would leave nothing for the program that is running meanwhile.
const MOST_THREADS: usize = 8;

/// The code of one module, kept between builds.
#[derive(Default)]
pub struct Parts {
    /// The last one is not of functions: it has the tables of the types and
    /// the entry of the program.
    shares: Vec<Option<Written>>,
    /// What each function used when its code was generated.
    uses: HashMap<String, (Hash, Used)>,
    summary: Summary,
}

/// What the objects of a build have, to tell what changed since another.
#[derive(Clone, Default, PartialEq)]
pub struct Summary {
    /// What is not a function: types, globals, and what the code takes from
    /// them without naming it.
    pub tables: Hash,
    /// The classes whose tables are written.
    pub types: BTreeMap<u32, Vec<String>>,
    pub functions: BTreeMap<String, FunctionCode>,
}

/// A function of a [`Summary`].
#[derive(Clone, PartialEq)]
pub struct FunctionCode {
    pub code: Hash,
    /// What a caller has to know of it.
    pub signature: Hash,
    /// The functions it names.
    pub functions: Vec<String>,
    /// The classes it names.
    pub types: Vec<u32>,
}

impl FunctionCode {
    /// The symbols of the slot and the code of the function `name` of
    /// `module`.
    pub fn symbols(&self, module: &str, name: &str) -> (String, String) {
        let symbol = emit::symbol(module, name);
        (
            doors::slot_name(&symbol),
            doors::code_name(&symbol, self.code),
        )
    }
}

/// An object, as it was left.
struct Written {
    key: Hash,
    file: FileState,
}

#[derive(PartialEq)]
struct FileState {
    length: u64,
    modified: SystemTime,
}

impl FileState {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            length: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }
}

/// An object of the program.
pub struct Object {
    pub path: PathBuf,
    /// Whether this build wrote it. Otherwise it is from one before.
    pub written: bool,
    /// Whether it has the types, the globals and the entry of the program,
    /// and not functions.
    pub shared: bool,
}

/// [`Uses`], without the places of this build.
#[derive(Clone, Default)]
struct Used {
    functions: Vec<String>,
    types: BTreeSet<u32>,
}

/// What is known of a function in this build.
struct Known {
    hash: Hash,
    functions: BTreeSet<usize>,
    types: BTreeSet<u32>,
    strings: BTreeSet<u32>,
}

/// What can be reached from the entry of the program.
#[derive(Default)]
struct Reached {
    functions: HashMap<usize, Known>,
    types: BTreeSet<u32>,
}

impl Parts {
    /// What the last build that ended well has.
    pub fn summary(&self) -> &Summary {
        &self.summary
    }

    /// Writes the objects of `module` that are not there yet, next to
    /// `output`, and returns all of them. `name` tells what it defines from
    /// what the other modules of the program do.
    pub fn write(
        &mut self,
        module: &Module,
        name: &str,
        output: &Path,
    ) -> DiagnosticResult<Vec<Object>> {
        let places: HashMap<&str, usize> = module
            .functions
            .iter()
            .enumerate()
            .map(|(place, function)| (function.name.as_str(), place))
            .collect();
        let builder = Build {
            module,
            name,
            places: &places,
            tables: tables_hash(module, name, &places),
            signatures: module.functions.iter().map(signature).collect(),
        };
        let objects: Vec<PathBuf> = (0..=SHARES)
            .map(|share| output.with_extension(format!("{share}.o")))
            .collect();
        self.shares.resize_with(objects.len(), || None);

        let mut reached = Reached::default();
        let mut pending: Vec<usize> = builder.roots().collect();
        // What each share had when this build wrote it. Its code depends on
        // nothing else while the module is the same.
        let mut contents: Vec<Option<Planned>> = Vec::new();
        contents.resize_with(objects.len(), || None);
        let shares = loop {
            self.reach(&builder, &mut reached, std::mem::take(&mut pending));
            let shares = builder.shares(&reached);
            let old: Vec<usize> = (0..objects.len())
                .filter(|&share| {
                    let planned = &shares[share];
                    if let Some(content) = &contents[share]
                        && content.functions == planned.functions
                        && content.types == planned.types
                    {
                        if let Some(there) = &mut self.shares[share] {
                            there.key = planned.key;
                        }
                        return false;
                    }
                    !planned.is_empty()
                        && self.shares[share].as_ref().is_none_or(|there| {
                            there.key != planned.key
                                || FileState::of(&objects[share]).as_ref() != Some(&there.file)
                        })
                })
                .collect();
            if old.is_empty() {
                break shares;
            }
            for (share, all_uses) in builder.write(&shares, &old, &objects)? {
                let file = FileState::of(&objects[share]).ok_or_else(|| {
                    let cause = format!("`{}` is not there", objects[share].display());
                    compiler_bug("could not write the machine code", cause)
                })?;
                let key = shares[share].key;
                self.shares[share] = Some(Written { key, file });
                contents[share] = Some(shares[share].clone());
                if share == SHARES {
                    let used = all_uses.iter().flat_map(|uses| &uses.functions);
                    pending.extend(used.filter(|place| !reached.functions.contains_key(place)));
                    continue;
                }
                for (&place, mut uses) in shares[share].functions.iter().zip(all_uses) {
                    let known = &reached.functions[&place];
                    uses.functions.remove(&place);
                    debug_assert!(
                        uses.strings.is_subset(&known.strings),
                        "`{}` uses a literal that was not seen in it",
                        module.functions[place].name
                    );
                    // It used something that it does not mention.
                    if !uses.functions.is_subset(&known.functions)
                        || !uses.types.is_subset(&known.types)
                    {
                        pending.push(place);
                    }
                    let used = Used {
                        functions: (uses.functions.iter())
                            .map(|&place| module.functions[place].name.clone())
                            .collect(),
                        types: uses.types,
                    };
                    let name = module.functions[place].name.clone();
                    self.uses.insert(name, (known.hash, used));
                }
            }
            for place in &pending {
                reached.functions.remove(place);
            }
        };
        self.uses
            .retain(|name, _| places.contains_key(name.as_str()));
        self.summary = builder.summary(&reached);
        Ok(objects
            .into_iter()
            .zip(shares.iter().zip(&contents))
            .filter(|(_, (planned, _))| !planned.is_empty())
            .map(|(path, (planned, content))| Object {
                path,
                written: content.is_some(),
                shared: planned.types.is_some(),
            })
            .collect())
    }

    /// Adds `pending` to what is reached, and everything that it leads to.
    fn reach(&self, builder: &Build<'_>, reached: &mut Reached, mut pending: Vec<usize>) {
        let module = builder.module;
        while let Some(place) = pending.pop() {
            if reached.functions.contains_key(&place) {
                continue;
            }
            let function = &module.functions[place];
            let mut scan = Scan::new(module, builder.places);
            scan.read(function);
            let mut known = Known {
                hash: scan.hash(),
                functions: scan.functions,
                types: scan.types,
                strings: scan.strings,
            };
            known.functions.remove(&place);
            if let Some((hash, used)) = self.uses.get(&function.name)
                && *hash == known.hash
            {
                let places = used.functions.iter();
                known
                    .functions
                    .extend(places.filter_map(|name| builder.places.get(name.as_str())));
                known.types.extend(&used.types);
            }
            pending.extend(&known.functions);
            for &id in &known.types {
                if reached.types.insert(id) {
                    pending.extend(builder.methods(id));
                }
            }
            reached.functions.insert(place, known);
        }
    }
}

/// A share of the module in this build.
#[derive(Clone)]
struct Planned {
    functions: Vec<usize>,
    /// What each function says.
    hashes: Vec<Hash>,
    /// In the last share, the classes whose tables it has.
    types: Option<Vec<u32>>,
    /// What its object depends on.
    key: Hash,
}

impl Planned {
    fn is_empty(&self) -> bool {
        self.functions.is_empty() && self.types.is_none()
    }
}

struct Build<'a> {
    module: &'a Module,
    name: &'a str,
    places: &'a HashMap<&'a str, usize>,
    tables: Hash,
    /// What a caller has to know of each function.
    signatures: Vec<Hash>,
}

impl Build<'_> {
    /// Where the program starts, and what the other modules call here.
    fn roots(&self) -> impl Iterator<Item = usize> {
        let outside = self.module.called_from_outside.as_ref();
        let entry = [emit::ENTRYPOINT, zirk_ir::UNCAUGHT_REPORT];
        let has_entry = self.places.contains_key(emit::ENTRYPOINT);
        self.module
            .functions
            .iter()
            .enumerate()
            .filter(move |(_, function)| {
                outside.is_none_or(|names| {
                    names.contains(&format!("{FUNCTION_PREFIX}{}", function.name))
                }) || has_entry && entry.contains(&function.name.as_str())
            })
            .map(|(place, _)| place)
    }

    /// The functions in the tables of a class.
    fn methods(&self, id: u32) -> impl Iterator<Item = usize> {
        let layout = &self.module.objects[id as usize];
        let contracts = (layout.contracts.iter())
            .flat_map(|table| table.methods.iter().chain(&table.specializations));
        (layout.methods.iter())
            .chain(contracts)
            .chain(layout.abstracts.iter().flat_map(|table| &table.methods))
            .filter_map(|name| self.places.get(name.as_str()).copied())
    }

    fn summary(&self, reached: &Reached) -> Summary {
        let name = |place: usize| self.module.functions[place].name.clone();
        let types = (reached.types.iter())
            .map(|&id| (id, self.methods(id).map(name).collect()))
            .collect();
        let functions = (reached.functions.iter())
            .map(|(&place, known)| {
                let code = FunctionCode {
                    code: known.hash,
                    signature: self.signatures[place],
                    functions: known.functions.iter().map(|&place| name(place)).collect(),
                    types: known.types.iter().copied().collect(),
                };
                (name(place), code)
            })
            .collect();
        Summary {
            tables: self.tables,
            types,
            functions,
        }
    }

    fn shares(&self, reached: &Reached) -> Vec<Planned> {
        let mut shares: Vec<Vec<usize>> = vec![Vec::new(); SHARES];
        for &place in reached.functions.keys() {
            let name = self.module.functions[place].name.as_bytes();
            shares[(hash_of(name) % SHARES as u64) as usize].push(place);
        }
        let mut planned: Vec<Planned> = shares
            .into_iter()
            .map(|mut functions: Vec<usize>| {
                // In the order of the module, so that a program always gives
                // the same objects.
                functions.sort_unstable();
                let mut key = Key::new(self.tables);
                let mut callees = HashSet::new();
                for place in &functions {
                    let known = &reached.functions[place];
                    key.add(known.hash);
                    key.add(known.functions.len() as u64);
                    for &callee in &known.functions {
                        if callees.insert(callee) {
                            key.add(self.signatures[callee]);
                        }
                    }
                }
                Planned {
                    hashes: (functions.iter())
                        .map(|place| reached.functions[place].hash)
                        .collect(),
                    functions,
                    types: None,
                    key: key.finish(),
                }
            })
            .collect();
        let mut key = Key::new(self.tables);
        for &id in &reached.types {
            key.add(u64::from(id));
            for method in self.methods(id) {
                key.add(self.signatures[method]);
            }
        }
        planned.push(Planned {
            functions: Vec::new(),
            hashes: Vec::new(),
            types: Some(reached.types.iter().copied().collect()),
            key: key.finish(),
        });
        planned
    }

    /// Writes the shares `which`, several at the same time. Returns what each
    /// function of each of them used.
    fn write(
        &self,
        shares: &[Planned],
        which: &[usize],
        objects: &[PathBuf],
    ) -> DiagnosticResult<Vec<(usize, Vec<Uses>)>> {
        let next = AtomicUsize::new(0);
        let done = Mutex::new(Ok(Vec::with_capacity(which.len())));
        let work = || {
            while let Some(&share) = which.get(next.fetch_add(1, Ordering::Relaxed)) {
                let uses = self.write_share(&shares[share], &objects[share]);
                let mut done = done.lock().expect("no thread stops while it has the list");
                match (&mut *done, uses) {
                    (Ok(list), Ok(uses)) => list.push((share, uses)),
                    (Ok(_), Err(error)) => *done = Err(error),
                    (Err(_), _) => return,
                }
            }
        };
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        std::thread::scope(|scope| {
            for _ in 1..threads.min(which.len()).min(MOST_THREADS) {
                scope.spawn(work);
            }
            work();
        });
        done.into_inner().expect("every thread ended well")
    }

    fn write_share(&self, planned: &Planned, object: &Path) -> DiagnosticResult<Vec<Uses>> {
        let context = inkwell::context::Context::create();
        let share = Share {
            name: self.name,
            places: self.places,
            functions: &planned.functions,
            doors: doors::SUPPORTED.then_some(&planned.hashes),
            shared: planned.types.as_deref(),
        };
        let (llvm, uses) = emit::emit_share(&context, self.module, &share);
        expect_word_alignment(&llvm);
        let machine = target_machine(&host_triple(), CodegenOptimizationLevel::None)?;
        verify(&llvm, &machine)?;
        machine
            .write_to_file(&llvm, FileType::Object, object)
            .map_err(|error| compiler_bug("could not write the machine code", error.to_string()))?;
        Ok(uses)
    }
}

/// A hash of what the code of a function takes from the module without naming
/// it.
fn tables_hash(module: &Module, name: &str, places: &HashMap<&str, usize>) -> Hash {
    let mut scan = Scan::new(module, places);
    scan.read_tables();
    scan.read(&name);
    for raiser in [zirk_ir::SERVICE_RETURNED_EARLY, zirk_ir::SERVICE_RETURNED] {
        scan.read(&emit::raiser(module, raiser));
    }
    scan.hash()
}

fn signature(function: &zirk_ir::Function) -> Hash {
    let mut bytes = Vec::new();
    let types = (function.params.iter())
        .map(|slot| function.slots[slot.0 as usize].ty)
        .chain([function.return_type]);
    for ty in types {
        write!(bytes, "{ty:?};").expect("write to memory");
    }
    hash_of(&bytes)
}

struct Key(Vec<u8>);

impl Key {
    fn new(tables: Hash) -> Self {
        Self(tables.to_le_bytes().to_vec())
    }

    fn add(&mut self, hash: Hash) {
        self.0.extend_from_slice(&hash.to_le_bytes());
    }

    fn finish(self) -> Hash {
        hash_of(&self.0)
    }
}
