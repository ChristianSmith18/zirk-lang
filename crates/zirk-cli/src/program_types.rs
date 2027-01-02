//! One number for each type of a program made of several modules.
//!
//! The code of a package is compiled on its own, and there a type is its
//! position in the lists of that module. At run time the number is all that a
//! value says about its type: what one module writes, another one reads. Here
//! each type of a package gets the number that the same type has in the
//! program, or a new one when nothing else has it.
//!
//! A package can come from anyone, so two types are the same only when what
//! they hold is the same too. One taken for another would be read as memory of
//! a different shape.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use zirk_diagnostics::SourceMap;
use zirk_ir::{IrType, Module, ObjectField, Origins, PackageCollections};
use zirk_sema::CheckedProgram;

/// What a package is called, and the folder where its modules start.
pub(crate) struct Package<'a> {
    pub(crate) name: &'a str,
    pub(crate) root: &'a Path,
}

/// The package and the module where each declaration of a lowered program is.
/// Those of an application have none: no package can have them. `own` is the
/// package being created, whose files are still those of a local project.
pub(crate) fn origins(
    module: &Module,
    checked: &CheckedProgram,
    sources: &SourceMap,
    own: Option<&Package<'_>>,
) -> Origins {
    let place = |span: zirk_diagnostics::Span| {
        // The language has some without writing them in any file.
        if span.start == span.end {
            return "std.language/".to_owned();
        }
        let file = sources.file(span.file);
        let Some(identity) = file.identity() else {
            return String::new();
        };
        if identity.package != "local" {
            return format!("{}/{}", identity.package, identity.canonical_module_path);
        }
        let Some(own) = own else {
            return String::new();
        };
        // The program that installs it counts its modules from here.
        let from_project = own.root.display().to_string();
        let from_project = from_project.replace(['/', '\\'], ".");
        let module = (identity.canonical_module_path)
            .strip_prefix(&from_project)
            .and_then(|module| module.strip_prefix('.'))
            .unwrap_or(&identity.canonical_module_path);
        format!("{}/{module}", own.name)
    };
    fn packages(
        names: Vec<&str>,
        declared: Vec<(&str, zirk_diagnostics::Span)>,
        place: &dyn Fn(zirk_diagnostics::Span) -> String,
    ) -> Vec<String> {
        (names.iter().enumerate())
            .map(|(position, name)| {
                if let Some(&(_, span)) = declared.get(position) {
                    return place(span);
                }
                // An instance of a generic declaration comes after all of them.
                let generic = name.split('<').next().unwrap_or(name);
                let mut from = (declared.iter())
                    .filter(|(name, _)| *name == generic)
                    .map(|&(_, span)| place(span));
                let first = from.next();
                first
                    .filter(|first| from.all(|other| other == *first))
                    .unwrap_or_default()
            })
            .collect()
    }
    Origins {
        objects: packages(
            module.objects.iter().map(|it| it.name.as_str()).collect(),
            (checked.classes.iter())
                .map(|it| (it.name.as_str(), it.span))
                .collect(),
            &place,
        ),
        contracts: packages(
            module.contracts.iter().map(|it| it.name.as_str()).collect(),
            (checked.contracts.iter())
                .map(|it| (it.name.as_str(), it.span))
                .collect(),
            &place,
        ),
        enums: packages(
            module.enums.iter().map(|it| it.name.as_str()).collect(),
            (checked.enums.iter())
                .map(|it| (it.name.as_str(), it.span))
                .collect(),
            &place,
        ),
    }
}

/// The lists of a module whose positions are types.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
enum Kind {
    Object,
    Contract,
    Enum,
    Value,
    Closure,
    Union,
    Array,
    List,
    Set,
    Map,
    Channel,
    Mutex,
}

/// What a declaration is known by, before looking at what it holds.
const DECLARED: [Kind; 3] = [Kind::Object, Kind::Contract, Kind::Enum];
/// What only what it holds tells apart.
const COMPOSED: [Kind; 9] = [
    Kind::Value,
    Kind::Closure,
    Kind::Union,
    Kind::Array,
    Kind::List,
    Kind::Set,
    Kind::Map,
    Kind::Channel,
    Kind::Mutex,
];

impl Kind {
    fn count(self, module: &Module) -> usize {
        match self {
            Self::Object => module.objects.len(),
            Self::Contract => module.contracts.len(),
            Self::Enum => module.enums.len(),
            Self::Value => module.values.len(),
            Self::Closure => module.closures.len(),
            Self::Union => module.union_types.len(),
            Self::Array => module.array_types.len(),
            Self::List => module.list_types.len(),
            Self::Set => module.set_types.len(),
            Self::Map => module.map_types.len(),
            Self::Channel => module.channel_types.len(),
            Self::Mutex => module.mutex_types.len(),
        }
    }

    /// The types written with a position of this list.
    fn types(self, id: u32) -> Vec<IrType> {
        match self {
            Self::Object => vec![IrType::Object(id)],
            Self::Contract => vec![IrType::Contract(id)],
            Self::Enum => vec![IrType::Enum(id)],
            Self::Value => vec![IrType::Value(id)],
            Self::Closure => vec![IrType::Callable(id), IrType::Closure(id)],
            Self::Union => vec![IrType::Union(id)],
            Self::Array => vec![IrType::Array(id)],
            Self::List => vec![IrType::List(id)],
            Self::Set => vec![IrType::Set(id)],
            Self::Map => vec![IrType::Map(id)],
            Self::Channel => vec![IrType::Channel(id)],
            Self::Mutex => vec![IrType::Mutex(id)],
        }
    }
}

/// The name and package of a declaration. `None` when its package is not known.
fn declaration(module: &Module, kind: Kind, id: u32) -> Option<(Kind, String, String)> {
    let at = id as usize;
    let (origins, name) = match kind {
        Kind::Object => (&module.origins.objects, &module.objects[at].name),
        Kind::Contract => (&module.origins.contracts, &module.contracts[at].name),
        _ => (&module.origins.enums, &module.enums[at].name),
    };
    let origin = origins.get(at).filter(|origin| !origin.is_empty())?;
    Some((kind, origin.clone(), written_name(Some(origin), name)))
}

/// The name of a declaration in its source. A module that has another one with
/// that name puts the package before it.
pub(crate) fn written_name(origin: Option<&String>, name: &str) -> String {
    let package = (origin.and_then(|origin| origin.split_once('/'))).map(|(package, _)| package);
    match package {
        Some(package) => name.replace(&zirk_sema::isolation::qualified_name(package, ""), ""),
        None => name.to_owned(),
    }
}

/// A module with the number of each of its types.
struct Numbered<'a> {
    module: &'a Module,
    numbers: HashMap<(Kind, u32), u32>,
}

impl Numbered<'_> {
    fn number(&self, kind: Kind, id: u32) -> String {
        match self.numbers.get(&(kind, id)) {
            Some(number) => format!("{kind:?}#{number}"),
            None => format!("{kind:?}?"),
        }
    }

    /// A type written the same way in every module.
    fn written(&self, ty: IrType) -> String {
        let inner = |list: &[IrType], id: u32| {
            (list.get(id as usize)).map_or_else(|| "?".to_owned(), |&item| self.written(item))
        };
        let module = self.module;
        match ty {
            IrType::Object(id) => self.number(Kind::Object, id),
            IrType::Contract(id) => self.number(Kind::Contract, id),
            IrType::Enum(id) => self.number(Kind::Enum, id),
            IrType::Value(_)
            | IrType::Closure(_)
            | IrType::Union(_)
            | IrType::Array(_)
            | IrType::List(_)
            | IrType::Set(_)
            | IrType::Map(_)
            | IrType::Channel(_)
            | IrType::Mutex(_) => {
                let (kind, id) = match ty {
                    IrType::Value(id) => (Kind::Value, id),
                    IrType::Closure(id) => (Kind::Closure, id),
                    IrType::Union(id) => (Kind::Union, id),
                    IrType::Array(id) => (Kind::Array, id),
                    IrType::List(id) => (Kind::List, id),
                    IrType::Set(id) => (Kind::Set, id),
                    IrType::Map(id) => (Kind::Map, id),
                    IrType::Channel(id) => (Kind::Channel, id),
                    IrType::Mutex(id) => (Kind::Mutex, id),
                    _ => unreachable!("the arm lists them"),
                };
                if (id as usize) < kind.count(module) {
                    self.contents(kind, id)
                } else {
                    "?".to_owned()
                }
            }
            IrType::Callable(id) => match module.closures.get(id as usize) {
                Some(layout) => format!("Callable{}", self.signature(layout)),
                None => "?".to_owned(),
            },
            IrType::Nullable(value) => format!("{}?", self.written(value.inner())),
            IrType::Weak(id) => format!("Weak({})", inner(&module.weak_types, id)),
            IrType::Pin(id) => format!("Pin({})", inner(&module.pin_types, id)),
            IrType::Dependent(id) => format!("Dependent({})", inner(&module.dependent_types, id)),
            IrType::Pointer(id) => format!("Pointer({})", inner(&module.pointer_types, id)),
            IrType::NativeSlice(id) => format!("Slice({})", inner(&module.native_slice_types, id)),
            IrType::NativeSliceMut(id) => {
                format!("SliceMut({})", inner(&module.native_slice_mut_types, id))
            }
            IrType::BorrowedView { mutex_type, .. } => {
                format!("View({})", inner(&module.mutex_types, mutex_type))
            }
            _ => format!("{ty:?}"),
        }
    }

    fn signature(&self, layout: &zirk_ir::ClosureLayout) -> String {
        format!(
            "({}):{} {:?}",
            self.list(&layout.params),
            self.written(layout.returns),
            layout.variadic
        )
    }

    fn list(&self, types: &[IrType]) -> String {
        let types: Vec<_> = types.iter().map(|&ty| self.written(ty)).collect();
        types.join(",")
    }

    fn fields(&self, fields: &[ObjectField]) -> String {
        let fields: Vec<_> = (fields.iter())
            .map(|field| format!("{:?}:{}", field.name, self.written(field.ty)))
            .collect();
        fields.join(",")
    }

    /// What a type holds.
    fn contents(&self, kind: Kind, id: u32) -> String {
        let (module, at) = (self.module, id as usize);
        let held = match kind {
            Kind::Object => {
                let layout = &module.objects[at];
                let ancestors: Vec<_> = (layout.ancestors.iter())
                    .map(|&ancestor| self.number(Kind::Object, ancestor))
                    .collect();
                let fields = self.fields(&layout.fields);
                format!("{fields};{};{}", ancestors.join(","), layout.methods.len())
            }
            Kind::Contract => format!("{:?}", module.contracts[at].methods),
            Kind::Enum => {
                let layout = &module.enums[at];
                format!("{};{:?}", self.fields(&layout.fields), layout.variants)
            }
            Kind::Value => {
                let layout = &module.values[at];
                // A tuple is called by its position in this module.
                let name = Some(&layout.name).filter(|name| !name.starts_with("Tuple("));
                format!("{name:?};{}", self.fields(&layout.fields))
            }
            Kind::Closure => {
                let layout = &module.closures[at];
                format!("{};{}", self.list(&layout.captures), self.signature(layout))
            }
            Kind::Union => self.list(&module.union_types[at].alternatives),
            Kind::Array => self.written(module.array_types[at]),
            Kind::List => self.written(module.list_types[at]),
            Kind::Set => self.written(module.set_types[at]),
            Kind::Map => {
                let (key, value) = module.map_types[at];
                self.list(&[key, value])
            }
            Kind::Channel => self.written(module.channel_types[at]),
            Kind::Mutex => self.written(module.mutex_types[at]),
        };
        format!("{kind:?}({held})")
    }
}

/// The types that the modules before have.
#[derive(Default)]
struct Known {
    next: HashMap<Kind, u32>,
    /// The number and the contents of each declaration.
    declared: HashMap<(Kind, String, String), (u32, String)>,
    composed: HashMap<(Kind, String), u32>,
}

impl Known {
    fn new_number(&mut self, kind: Kind) -> u32 {
        let next = self.next.entry(kind).or_default();
        *next += 1;
        *next - 1
    }

    /// The declaration of the standard library that a package made before they
    /// had an origin can mean. Its own ones stay apart from everything.
    fn standard(&self, module: &Module, kind: Kind, id: u32) -> Option<(Kind, String, String)> {
        if !module.origins.is_empty() {
            return None;
        }
        let at = id as usize;
        let name = match kind {
            Kind::Object => &module.objects[at].name,
            Kind::Contract => &module.contracts[at].name,
            _ => &module.enums[at].name,
        };
        let mut found = (self.declared.keys()).filter(|(of, origin, known)| {
            *of == kind && known == name && origin.starts_with("std.")
        });
        let first = found.next()?;
        found.next().is_none().then(|| first.clone())
    }

    fn keep(&mut self, module: &Numbered<'_>) {
        for kind in DECLARED {
            for id in 0..kind.count(module.module) as u32 {
                if let Some(name) = declaration(module.module, kind, id) {
                    let number = module.numbers[&(kind, id)];
                    (self.declared.entry(name))
                        .or_insert_with(|| (number, module.contents(kind, id)));
                }
            }
        }
        for kind in COMPOSED {
            for id in 0..kind.count(module.module) as u32 {
                let number = module.numbers[&(kind, id)];
                (self.composed.entry((kind, module.contents(kind, id)))).or_insert(number);
            }
        }
    }

    /// Gives every type of a package its number.
    fn number<'a>(&mut self, module: &'a Module) -> Numbered<'a> {
        let mut numbered = Numbered {
            module,
            numbers: HashMap::new(),
        };
        // By name first. What turns out to hold something else gets a number
        // of its own, which can make what holds it different too.
        let mut same = Vec::new();
        for kind in DECLARED {
            let mut taken = std::collections::HashSet::new();
            for id in 0..kind.count(module) as u32 {
                let known = declaration(module, kind, id)
                    .or_else(|| self.standard(module, kind, id))
                    .and_then(|name| self.declared.get(&name))
                    .filter(|(number, _)| taken.insert(*number));
                let number = match known {
                    Some((number, contents)) => {
                        same.push((kind, id, contents.clone()));
                        *number
                    }
                    None => self.new_number(kind),
                };
                numbered.numbers.insert((kind, id), number);
            }
        }
        loop {
            let (equal, different): (Vec<_>, Vec<_>) = (same.into_iter())
                .partition(|(kind, id, contents)| numbered.contents(*kind, *id) == *contents);
            same = equal;
            for (kind, id, _) in &different {
                let number = self.new_number(*kind);
                numbered.numbers.insert((*kind, *id), number);
            }
            if different.is_empty() {
                break;
            }
        }
        for kind in COMPOSED {
            for id in 0..kind.count(module) as u32 {
                let known = self.composed.get(&(kind, numbered.contents(kind, id)));
                let number = known.copied().unwrap_or_else(|| self.new_number(kind));
                numbered.numbers.insert((kind, id), number);
            }
        }
        numbered
    }
}

/// Numbers the types of a program. Those of `main` keep their positions. Each
/// package comes with the name that its object goes by.
pub(crate) fn number(
    main: &mut Module,
    packages: &mut [(&str, &mut Module)],
) -> Result<(), String> {
    if packages.is_empty() {
        return Ok(());
    }
    let mut known = Known::default();
    let mut numbered = Numbered {
        module: main,
        numbers: HashMap::new(),
    };
    for kind in DECLARED.into_iter().chain(COMPOSED) {
        for id in 0..kind.count(main) as u32 {
            let number = known.new_number(kind);
            numbered.numbers.insert((kind, id), number);
        }
    }
    known.keep(&numbered);
    drop(numbered);
    for (name, module) in packages {
        let numbered = known.number(module);
        known.keep(&numbered);
        let mut tags = BTreeMap::new();
        for ((kind, id), number) in numbered.numbers {
            // A tag has this much room for the position.
            if number > 0xffff {
                return Err("the program and its packages have too many types".to_owned());
            }
            for (own, program) in kind.types(id).into_iter().zip(kind.types(number)) {
                if let (Some(own), Some(program)) = (own.dynamic_tag(), program.dynamic_tag())
                    && own != program
                {
                    tags.insert(own, program);
                }
            }
        }
        module.program_types.tags = tags;
        module.program_types.name = Some((*name).to_owned());
        main.program_types.packages.push(PackageCollections {
            name: (*name).to_owned(),
            lists: module.list_types.len(),
            arrays: module.array_types.len(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zirk_ir::{IntWidth, ObjectLayout};

    fn object(name: &str, id: u32, ty: IrType) -> ObjectLayout {
        ObjectLayout {
            name: name.into(),
            fields: vec![ObjectField {
                name: "value".into(),
                ty,
                unlisted: false,
                json_name: None,
            }],
            methods: Vec::new(),
            contracts: Vec::new(),
            ancestors: vec![id],
            abstracts: Vec::new(),
        }
    }

    fn module(objects: &[(&str, &str, IrType)]) -> Module {
        let mut module = Module::default();
        for (id, (origin, name, ty)) in (0..).zip(objects) {
            module.objects.push(object(name, id, *ty));
            module.origins.objects.push((*origin).to_owned());
        }
        module
    }

    const NUMBER: IrType = IrType::Int(IntWidth::I64);

    #[test]
    fn two_types_are_one_only_with_the_same_origin_name_and_contents() {
        let mut main = module(&[
            ("", "Item", NUMBER),
            ("acme/package", "Shared", NUMBER),
            ("acme/package", "Changed", NUMBER),
            ("acme/package", "Holder", IrType::Object(2)),
        ]);
        main.list_types = vec![IrType::String, IrType::Object(1)];
        let mut package = module(&[
            ("acme/package", "Shared", NUMBER),
            ("acme/package", "Item", NUMBER),
            ("acme/package", "Changed", IrType::String),
            ("acme/package", "Holder", IrType::Object(2)),
        ]);
        package.list_types = vec![IrType::Object(0), IrType::Object(1), IrType::String];
        number(&mut main, &mut [("p", &mut package)]).unwrap();

        assert_eq!(package.program_class(0), 1);
        // The same name and contents, from somewhere else.
        assert_eq!(package.program_class(1), 4);
        // Says that it is the same one, but holds something else.
        assert!(package.program_class(2) > 4);
        // And so does what holds it.
        assert!(package.program_class(3) > 4);
        assert_eq!([0, 1, 2].map(|list| package.program_list(list)), [1, 2, 0]);
    }

    #[test]
    fn a_package_without_origins_shares_only_the_standard_library() {
        let mut main = module(&[
            ("std.language/", "Failure", NUMBER),
            ("acme/package", "Shared", NUMBER),
        ]);
        let mut package = module(&[("", "Shared", NUMBER), ("", "Failure", NUMBER)]);
        package.origins = Origins::default();
        number(&mut main, &mut [("p", &mut package)]).unwrap();
        assert_eq!(package.program_class(0), 2);
        assert_eq!(package.program_class(1), 0);
    }
}
