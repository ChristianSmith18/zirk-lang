//! What a constructor calls may read a field of the object it is building
//! before the constructor gives it a value.
//!
//! The checker follows the fields that a constructor writes itself, and reports
//! `this.pet` read too early. A method called from there reads it somewhere
//! else, so each use of `this` with empty fields is kept, and what it reaches
//! is looked at here, when every declaration is known. Only a field whose type
//! has no default is asked: the others hold that default from the start.
//!
//! What runs later, such as a stored function value, is not followed.

use super::declarations::Declarations;
use super::*;

/// A use of `this`, or a `super(...)`, while the object has empty fields.
pub(super) struct EarlyUse {
    class: u32,
    empty: Vec<String>,
}

/// The value that is being built, as a body names it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Subject<'p> {
    This,
    Param(&'p str),
}

impl Subject<'_> {
    fn is(self, expr: &Expr) -> bool {
        match (self, expr) {
            (Subject::This, Expr::This(_)) => true,
            (Subject::Param(name), Expr::Path(path)) => path.name == name,
            _ => false,
        }
    }
}

/// A body, with the class that declares it when it is a member.
#[derive(Clone, Copy)]
struct Reached<'p> {
    name: &'p str,
    declaring: Option<u32>,
    body: &'p Block,
    subject: Subject<'p>,
}

/// Where the value that is being built reads each field.
struct Reads<'p> {
    /// The class of the object, which decides what an overridden method does.
    class: u32,
    seen: HashSet<(Span, Subject<'p>)>,
    fields: BTreeMap<String, (&'p str, Span)>,
}

impl Checker<'_> {
    /// Keeps a use of the object that a constructor is building, at `at`.
    pub(super) fn note_early_use(&mut self, at: Span) {
        if !self.in_constructor || self.decorator_expansion_mode {
            return;
        }
        let class = match self.this_type.map(|ty| ty.base) {
            Some(Base::Class(class)) => class,
            Some(Base::Instance(instance)) => self.generic_instances[instance as usize].class,
            _ => return,
        };
        let empty = self.scopes.empty_fields();
        if !empty.is_empty() {
            self.early_uses.insert(at, EarlyUse { class, empty });
        }
    }

    pub(super) fn report_early_reads(&mut self, program: &Program) {
        let uses = std::mem::take(&mut self.early_uses);
        if uses.is_empty() {
            return;
        }
        let declarations = Declarations::of(program);
        for (at, early) in uses {
            let Some((field, reader, read_at)) = self.early_read(&declarations, at, &early) else {
                continue;
            };
            let place = self.declared_at(read_at, at);
            self.error(
                codes::USE_BEFORE_INITIALIZATION,
                at,
                format!("`{field}` is read before it holds a value"),
                format!("`{reader}` runs from here and reads it {place}"),
                Some(format!("assign `this.{field}` before this call")),
            );
        }
    }

    fn early_read<'p>(
        &self,
        declarations: &Declarations<'p>,
        at: Span,
        early: &EarlyUse,
    ) -> Option<(String, &'p str, Span)> {
        let class = self.class_decl(declarations, early.class)?;
        let constructor = class.constructors.iter().find(|constructor| {
            let body = constructor.body.span;
            body.file == at.file && body.start <= at.start && at.end <= body.end
        })?;
        let mut calls = Vec::new();
        each_expression_of_block(&constructor.body, &mut |expr| {
            if let Expr::Call(call) = expr {
                let is_use = |expr: &Expr| matches!(expr, Expr::This(this) if this.span == at);
                let uses = call.span == at && matches!(&*call.callee, Expr::Super(_))
                    || matches!(&*call.callee, Expr::Field(field) if is_use(&field.object))
                    || call.args.iter().any(|argument| is_use(&argument.value));
                if uses {
                    calls.push(call.clone());
                }
            }
        });
        // A subclass can override what the constructor calls.
        let subclasses = (0..self.classes.len() as u32)
            .filter(|&class| lineage(&self.classes, class).any(|base| base == early.class));
        for class in subclasses {
            let mut reads = Reads {
                class,
                seen: HashSet::new(),
                fields: BTreeMap::new(),
            };
            for call in &calls {
                let from = Some(early.class);
                for reached in self.reached(declarations, class, from, Subject::This, call) {
                    self.collect_reads(declarations, reached, &mut reads);
                }
            }
            for field in &early.empty {
                if let Some((reader, read_at)) = reads.fields.remove(field) {
                    return Some((field.clone(), reader, read_at));
                }
            }
        }
        None
    }

    /// The bodies that `call` runs with the value being built, which the code
    /// around the call names `subject`.
    fn reached<'p>(
        &self,
        declarations: &Declarations<'p>,
        class: u32,
        declaring: Option<u32>,
        subject: Subject<'_>,
        call: &CallExpr,
    ) -> Vec<Reached<'p>> {
        let mut reached = Vec::new();
        let base = || declaring.and_then(|class| self.classes[class as usize].base);
        let mut params: &'p [Param] = &[];
        let mut callee = None;
        match &*call.callee {
            Expr::Super(_) if subject == Subject::This => {
                if let Some(base) = base()
                    && let Some(constructor) = self.constructor_at(declarations, base, call.span)
                {
                    params = &constructor.params;
                    callee = Some((Some(base), &constructor.body));
                    reached.push(Reached {
                        name: "super",
                        declaring: Some(base),
                        body: &constructor.body,
                        subject: Subject::This,
                    });
                }
            }
            Expr::Field(field) => {
                let receiver = match &*field.object {
                    Expr::Super(_) if subject == Subject::This => base(),
                    object if subject.is(object) => Some(class),
                    _ => None,
                };
                let method = receiver
                    .and_then(|class| self.classes[class as usize].method(&field.name.name))
                    .filter(|method| !method.is_static);
                if let Some(method) = method
                    && let Some(decl) = declarations.methods.get(&method.span)
                    && let Some(body) = &decl.body
                {
                    params = &decl.params;
                    callee = Some((Some(method.owner), body));
                    reached.push(Reached {
                        name: &decl.name.name,
                        declaring: Some(method.owner),
                        body,
                        subject: Subject::This,
                    });
                }
            }
            Expr::Path(path) => {
                let name = self.aliases.get(&path.span).unwrap_or(&path.name);
                let class = (self.resolved_constructions.get(&call.span).copied())
                    .or_else(|| self.class_id(name));
                if let Some(function) = declarations.functions.get(name.as_str()) {
                    params = &function.params;
                    callee = Some((None, &function.body));
                } else if let Some(class) = class
                    && let Some(built) = self.constructor_at(declarations, class, call.span)
                {
                    params = &built.params;
                    callee = Some((Some(class), &built.body));
                }
            }
            _ => {}
        }
        let Some((declaring, body)) = callee else {
            return reached;
        };
        for (position, argument) in call.args.iter().enumerate() {
            let param = match &argument.name {
                Some(name) => params.iter().find(|param| param.name.name == name.name),
                None => params.get(position),
            };
            if let Some(param) = param
                && subject.is(&argument.value)
            {
                reached.push(Reached {
                    name: source_name(&call.callee, declarations),
                    declaring,
                    body,
                    subject: Subject::Param(&param.name.name),
                });
            }
        }
        reached
    }

    fn collect_reads<'p>(
        &self,
        declarations: &Declarations<'p>,
        from: Reached<'p>,
        reads: &mut Reads<'p>,
    ) {
        if !reads.seen.insert((from.body.span, from.subject)) {
            return;
        }
        let mut later: Vec<Span> = Vec::new();
        let mut next = Vec::new();
        let mut found = Vec::new();
        each_expression_of_block(from.body, &mut |expr| {
            let span = expr.span();
            let inside = |later: &Span| later.start <= span.start && span.end <= later.end;
            if later.iter().any(inside) {
                return;
            }
            match expr {
                Expr::Lambda(_) => later.push(span),
                Expr::Field(field) if from.subject.is(&field.object) => {
                    found.push((field.name.name.clone(), field.name.span));
                }
                Expr::Call(call) => next.extend(self.reached(
                    declarations,
                    reads.class,
                    from.declaring,
                    from.subject,
                    call,
                )),
                _ => {}
            }
        });
        // A body that gives the field a value first does not read it empty.
        let assigned = match from.subject {
            Subject::This => assigned_fields(from.body),
            Subject::Param(_) => Default::default(),
        };
        for (field, at) in found {
            if !assigned.contains(&field) {
                reads.fields.entry(field).or_insert((from.name, at));
            }
        }
        for reached in next {
            self.collect_reads(declarations, reached, reads);
        }
    }
}

fn source_name<'p>(callee: &Expr, declarations: &Declarations<'p>) -> &'p str {
    let Expr::Path(path) = callee else {
        return "the call";
    };
    declarations
        .functions
        .get_key_value(path.name.as_str())
        .map_or("the constructor", |(name, _)| name)
}
