//! The declarations of a program by where they are written, for the checks that
//! follow a call into the body that it runs.

use super::*;

pub(super) struct Declarations<'p> {
    pub(super) classes: HashMap<Span, &'p ClassDecl>,
    pub(super) methods: HashMap<Span, &'p MethodDecl>,
    pub(super) functions: HashMap<&'p str, &'p FnDecl>,
}

impl<'p> Declarations<'p> {
    pub(super) fn of(program: &'p Program) -> Self {
        let mut declarations = Declarations {
            classes: HashMap::new(),
            methods: HashMap::new(),
            functions: (program.functions.iter())
                .map(|function| (function.name.name.as_str(), function))
                .collect(),
        };
        for class in &program.classes {
            declarations.add_class(class);
        }
        for contract in &program.contracts {
            declarations.add_methods(&contract.methods);
        }
        declarations
    }

    fn add_class(&mut self, class: &'p ClassDecl) {
        self.classes.insert(class.name.span, class);
        self.classes.insert(class.span, class);
        self.add_methods(&class.methods);
        for nested in &class.nested {
            self.add_class(nested);
        }
    }

    fn add_methods(&mut self, methods: &'p [MethodDecl]) {
        for method in methods {
            self.methods.insert(method.name.span, method);
            self.methods.insert(method.span, method);
        }
    }
}

impl Checker<'_> {
    pub(super) fn class_decl<'p>(
        &self,
        declarations: &Declarations<'p>,
        class: u32,
    ) -> Option<&'p ClassDecl> {
        let span = self.classes[class as usize].span;
        declarations.classes.get(&span).copied()
    }

    /// The constructor of `class` that the call at `at` selected.
    pub(super) fn constructor_at<'p>(
        &self,
        declarations: &Declarations<'p>,
        class: u32,
        at: Span,
    ) -> Option<&'p ConstructDecl> {
        let index = *self.resolved_constructor_indices.get(&at)?;
        self.class_decl(declarations, class)?
            .constructors
            .get(index)
    }
}
