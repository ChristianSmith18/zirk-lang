//! Which HTTP routes could run on several threads.
//!
//! `zirk info --routes` tells the answer, and a native build lets the server
//! run the independent ones for several requests at once. A route counts as
//! independent when everything its function may run is known, belongs to a
//! closed list of operations that are safe on any thread, and touches no
//! outside value that anything in the program changes. Whatever is not proven
//! is told as an obstacle, so an operation nobody thought of is one too.

use super::*;
use std::collections::BTreeSet;

/// A function that answers requests, and what keeps it on one thread.
#[derive(Debug, Clone)]
pub struct HttpRoute {
    /// The call that registers the function.
    pub at: Span,
    /// What the source writes before the function: the method and the path.
    pub label: String,
    /// The function as the call gives it. `None` for a middleware, which runs
    /// the rest of the chain and stays on its thread.
    pub handler: Option<Span>,
    /// The pattern as the call gives it, just before the function.
    pub pattern: Option<Span>,
    /// Empty when several threads could run it.
    pub obstacles: Vec<RouteObstacle>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteObstacle {
    /// Where the program causes it, when that is known.
    pub at: Option<Span>,
    pub reason: String,
}

pub(super) struct RouteSite {
    id: u32,
    at: Span,
    label: String,
    handler: Option<Span>,
    pattern: Option<Span>,
    body: Body,
    /// What a server runs for each request, around the functions of its routes.
    is_server: bool,
}

impl RouteSite {
    /// Whether it runs the functions of the routes, as a server or a middleware
    /// does. They choose their thread by themselves, so it is judged apart.
    fn runs_others(&self) -> bool {
        self.handler.is_none()
    }
}

/// The library functions that keep a function to answer requests with it.
const REGISTERS: &[&str] = &[
    "HTTPRouter.route",
    "HTTPRouter.route_result",
    "HTTPRouter.add_middleware",
    "HTTPRouter.add_middleware_result",
    "HTTPRouter.on_rejection",
    "HTTPRouteHandler.create",
    "HTTPRouteHandler.create_with_lifecycle",
];

/// The library leaves that only compute on what they are given.
const PURE_LEAVES: &[&str] = &[
    "std.text.byte_array",
    "std.http.response_text",
    "std.http.response_header_values",
    "std.http.request_header_values",
    "std.http.form_parse",
    "std.http.route_match",
    "std.http.url_normalize",
    "std.http.url_resolve",
    "std.json.stringify_dynamic",
    "std.json.stringify_pretty_dynamic",
    "std.json.stringify_dynamic_with_limits",
    "std.json.canonicalize_dynamic",
    "std.json.null_dynamic",
    "std.json.parse_dynamic",
    "std.json.parse5_dynamic",
    "std.json.parse_dynamic_with_limits",
    "std.json.pointer_dynamic",
    "std.json.pointer_error_kind_dynamic",
    "std.json.jsonpath_dynamic",
    "std.json.schema_validate_dynamic",
    "std.path.Path.display",
    // They read what the terminal is and the variables of the process.
    "std.terminal.color_level",
    "std.terminal.render",
];

/// The library leaves that only write text at once, whole and in order.
const WRITING_LEAVES: &[&str] = &[
    "std.io.stdout.write",
    "std.io.stdout.write_line",
    "std.io.stderr.write",
    "std.io.stderr.write_line",
    "std.io.stdout.print",
    "std.io.stdout.println",
    "std.io.stderr.print",
    "std.io.stderr.println",
];

/// Built-in names whose call only makes a value.
const PURE_CALLS: &[&str] = &[
    "Ok",
    "Error",
    "RuntimeError",
    "JsonConversionError",
    "List",
    "Array",
    "Map",
    "Set",
];

/// The operations, by their number, that only compute, of the leaves that do
/// many things with one function.
const PURE_OPERATIONS: &[(&str, &[u64])] = &[
    // Leaving the files of the request where they are. Only a request that the
    // program receives by parts has any, so on another thread it does nothing.
    ("std.http.server_operation", &[31]),
    // The number of a new resolver, the text of a record, and reading settings.
    ("std.net.dns_operation", &[90, 92, 93]),
];

fn is_pure_operation(binding: &str, call: &CallExpr) -> bool {
    // A jar has a lock of its own, and the rest only reads and writes text.
    if matches!(&*call.callee, Expr::Field(field) if field.name.name == "cookie_operation_native") {
        return true;
    }
    let Some(Expr::Int(number)) = call.args.first().map(|given| &given.value) else {
        return false;
    };
    (PURE_OPERATIONS.iter())
        .filter(|(leaf, _)| *leaf == binding)
        .any(|(_, pure)| pure.iter().any(|&pure| number.value == pure.into()))
}

/// The names of the functions that the library leaves to the runtime.
pub(super) fn stands_for_native(name: &str) -> bool {
    name.ends_with("_native") || name.ends_with("_intrinsic")
}

fn leaf_reason(binding: &str) -> String {
    let what = match binding.split('.').nth(1).unwrap_or_default() {
        "io" | "terminal" => "reads or writes the console",
        "fs" | "path" => "works with files",
        "http" | "net" => "uses a connection",
        "environment" => "reads the environment",
        _ => "uses the system",
    };
    format!("it {what} (`{binding}`)")
}

/// The bodies that answering a request may run.
struct Reachable {
    bodies: Vec<Body>,
    /// The same ones.
    seen: HashSet<Body>,
    /// The function values among them that were made before any request.
    stored: HashSet<Body>,
    /// The calls of function values that nothing in the program can be.
    unknown: Vec<(Span, String)>,
}

/// What the rest of the program does while routes answer.
struct Beside {
    /// The bodies that run outside every request.
    outside: HashSet<Body>,
    /// What is written, by the value, and whether only requests write it.
    writes: HashMap<usize, Vec<(Write, bool)>>,
    /// The operations that need their task, with the bodies around each one.
    operations: Vec<(Vec<Body>, Span, String)>,
}

impl<'a> Walk<'a, '_> {
    /// The running body does something that must stay on its thread, or that
    /// is not known to be safe on another.
    pub(super) fn hinder(&mut self, at: Span, reason: impl Into<String>) {
        let reason = reason.into();
        let of_body = self.flow.obstacles.entry(self.body).or_default();
        of_body.push((at, reason));
    }

    /// Whether every operation of a built-in type is safe on any thread, other
    /// than writing to it.
    fn is_safe_receiver(&self, ty: Type) -> bool {
        match ty.base {
            Base::Union(id) => self.checker.unions[id as usize]
                .iter()
                .all(|&member| self.is_safe_receiver(Type::of(member))),
            Base::Void
            | Base::Never
            | Base::Null
            | Base::Int(_)
            | Base::Float(_)
            | Base::Decimal
            | Base::Char
            | Base::Boolean
            | Base::String
            // Compiled once, and nothing changes it.
            | Base::Regex
            | Base::Duration
            | Base::Instant
            | Base::Period
            | Base::Date
            | Base::Time
            | Base::DateTime
            | Base::Atomic(_)
            | Base::Enum(_)
            | Base::EnumInstance(_)
            | Base::Tuple(_)
            | Base::Array(_)
            | Base::List(_)
            | Base::Map(_)
            | Base::Set(_)
            | Base::Dynamic
            // It has only what its constraint promises, and the bodies that
            // supply it are walked.
            | Base::Param(_) => true,
            _ => false,
        }
    }

    /// The library leaf that this call runs.
    pub(super) fn leaf_of(&self, at: Span) -> Option<&'a String> {
        let checker = self.checker;
        [
            &checker.standard_stream_calls,
            &checker.standard_environment_calls,
            &checker.standard_network_calls,
            &checker.standard_http_calls,
            &checker.standard_json_calls,
            &checker.standard_filesystem_calls,
            &checker.standard_path_calls,
            &checker.standard_terminal_calls,
        ]
        .into_iter()
        .find_map(|calls| calls.get(&at))
    }

    /// Notes what a call does by itself, apart from the bodies it runs.
    pub(super) fn note_call(
        &mut self,
        call: &CallExpr,
        known: bool,
        namespace: bool,
        receiver: Option<Type>,
    ) {
        let checker = self.checker;
        let at = call.span;
        if let Some(binding) = self.leaf_of(at) {
            if binding.starts_with("std.http.server.") && binding.contains("serve") {
                self.flow.serving.insert(self.body);
                if binding.ends_with("serve_listener") || binding.ends_with("serve_tls_listener") {
                    self.note_server(call);
                }
            }
            if !PURE_LEAVES.contains(&binding.as_str())
                && !WRITING_LEAVES.contains(&binding.as_str())
                && !binding.starts_with("std.json.tape.")
                && !is_pure_operation(binding, call)
            {
                self.hinder(at, leaf_reason(binding));
            }
            return;
        }
        if let Some(leaf) = checker.host_clock_reads.get(&at) {
            if !matches!(
                *leaf,
                "zirk_rt_monotonic_nanos" | "zirk_rt_local_offset_seconds"
            ) {
                self.hinder(at, format!("it uses the system (`{leaf}`)"));
            }
            return;
        }
        if checker.sync_constructions.contains(&at) || checker.sync_gate_calls.contains_key(&at) {
            self.hinder(at, "it uses a lock or a gate, which belongs to one thread");
            return;
        }
        let called = match &*call.callee {
            Expr::Path(name) => name.name.as_str(),
            Expr::Field(field) => field.name.name.as_str(),
            _ => "",
        };
        // A leaf the tables above do not name.
        let stands_for_native = stands_for_native(called);
        if known && !stands_for_native {
            return;
        }
        if let Some(ty) = receiver {
            if !self.is_safe_receiver(ty) {
                let ty = checker.name(ty);
                self.hinder(at, format!("it calls `{called}` on a `{ty}`"));
            }
            return;
        }
        let named = match &*call.callee {
            Expr::Field(field) if namespace => match &*field.object {
                Expr::Path(namespace) => namespace.name.as_str(),
                _ => "",
            },
            _ => called,
        };
        let is_variant = self.class_named(named).is_none() && self.makes_variant(called, call);
        let is_value =
            is_variant || Type::from_name(named).is_some_and(|ty| self.is_safe_receiver(ty));
        if stands_for_native || !(is_value || PURE_CALLS.contains(&named)) {
            self.hinder(at, format!("it calls `{called}`, which is not checked"));
        }
    }

    /// Whether `call` makes the variant `name` of an enum, which may be of
    /// another module.
    fn makes_variant(&self, name: &str, call: &CallExpr) -> bool {
        let checker = self.checker;
        let Some(ty) = checker.expr_types.get(&call.span) else {
            return false;
        };
        let made = match ty.base {
            Base::Enum(id) => &checker.enums[id as usize],
            _ => return false,
        };
        made.discriminant(name).is_some()
    }

    /// Records what this call of the library gives to the runtime to answer
    /// every request of a server.
    fn note_server(&mut self, call: &CallExpr) {
        let given = (call.args.iter()).find(|argument| {
            matches!(argument.value, Expr::Lambda(_))
                || (self.ty(&argument.value)).is_some_and(|ty| matches!(ty.base, Base::Function(_)))
        });
        let body = given.and_then(|argument| self.body_of(&argument.value));
        let id = self.route_id(call.span);
        self.strict = true;
        self.flow.routes.push(RouteSite {
            id,
            at: call.span,
            label: "server".to_owned(),
            handler: None,
            pattern: None,
            body,
            is_server: true,
        });
    }

    fn route_id(&mut self, at: Span) -> u32 {
        let next = self.route_ids.len() as u32;
        *self.route_ids.entry(at).or_insert(next)
    }

    /// Records the function that this call gives to the library to answer
    /// requests.
    pub(super) fn note_route(&mut self, call: &CallExpr, callees: &[Rc<Callee>]) {
        if self.graph.library.contains(&call.span.file) {
            return;
        }
        let Some(callee) = callees.iter().find(|callee| {
            self.graph.library.contains(&callee.span.file)
                && REGISTERS.contains(&zirk_ast::declared_name(&callee.name))
        }) else {
            return;
        };
        let place = |names: &[&str]| {
            (callee.params.iter()).position(|param| names.contains(&param.name.name.as_str()))
        };
        let handler = place(&["handler", "callback"]);
        // Named arguments may come in another order, so those are not followed.
        let pattern = place(&["pattern"])
            .filter(|_| call.args.iter().all(|argument| argument.name.is_none()))
            .and_then(|pattern| call.args.get(pattern))
            .map(|argument| argument.value.span());
        let given = call.args.iter().enumerate().find(|(index, argument)| {
            match (&argument.name, handler) {
                (Some(name), Some(handler)) => name.name == callee.params[handler].name.name,
                (None, Some(handler)) => *index == handler,
                _ => false,
            }
        });
        let is_middleware = callee.name.contains("middleware");
        let label = if is_middleware {
            "middleware".to_owned()
        } else {
            let sources = &self.checker.sources;
            let shown: Vec<&str> = (call.args.iter().take(2))
                .map(|argument| sources.slice(argument.value.span()))
                .map(|text| text.trim_start_matches("HTTPMethod.").trim_matches('"'))
                .collect();
            shown.join(" ")
        };
        let body = given.and_then(|(_, argument)| self.body_of(&argument.value));
        let id = self.route_id(call.span);
        // What the function shares is only settled at the fixed point.
        self.strict = true;
        self.flow.routes.push(RouteSite {
            id,
            at: call.span,
            label,
            handler: given
                .filter(|_| !is_middleware)
                .map(|(_, argument)| argument.value.span()),
            pattern,
            body,
            is_server: false,
        });
    }

    /// The bodies that run without a request: those the program reaches, other
    /// than through a route, a middleware or a server. A function that one of
    /// them makes is there too if one of them calls it or the library is given
    /// it, and not if only what answers requests does.
    fn outside_routes(&self, program: Body) -> HashSet<Body> {
        let routes: HashSet<Body> = self.flow.routes.iter().map(|route| route.body).collect();
        let mut found: Vec<Body> = vec![program];
        found.extend(self.flow.roots.iter().map(|(_, body, ..)| *body));
        // What a class starts its static fields with runs in no body of its own.
        found.push(None);
        let mut seen: HashSet<Body> = found.iter().copied().collect();
        // By the body that makes them, the functions that something runs.
        let mut run: HashMap<Body, Vec<Body>> = HashMap::new();
        let mut is_run = vec![false; self.escapes.len()];
        let mut next = 0;
        let mut values: Vec<(Type, &[held::Source])> = (self.flow.given_to_library.iter())
            .map(|(ty, sources)| (*ty, sources.as_slice()))
            .collect();
        loop {
            for (ty, sources) in values.drain(..) {
                for &number in self.candidates(ty, sources).iter() {
                    let escape = &self.escapes[number];
                    if routes.contains(&escape.body) || std::mem::replace(&mut is_run[number], true)
                    {
                        continue;
                    }
                    run.entry(escape.made_in).or_default().push(escape.body);
                    if seen.contains(&escape.made_in) && seen.insert(escape.body) {
                        found.push(escape.body);
                    }
                }
            }
            let Some(&body) = found.get(next) else {
                return seen;
            };
            next += 1;
            // `None` stands for every function value, and those are followed.
            let called =
                (self.flow.calls.get(&body).into_iter().flatten()).filter(|_| body.is_some());
            for &callee in called.chain(run.get(&body).into_iter().flatten()) {
                if seen.insert(callee) {
                    found.push(callee);
                }
            }
            let of_body = self.flow.value_calls.get(&body).into_iter().flatten();
            values.extend(of_body.map(|call| (call.ty, call.sources.as_slice())));
        }
    }

    /// The functions that these sources can be.
    pub(super) fn run_by(&self, ty: Type, sources: &[held::Source]) -> Vec<Body> {
        match self.bodies_of(sources) {
            Some(bodies) => bodies.into_iter().map(Some).collect(),
            None => (self.candidates(ty, sources).iter())
                .map(|&number| self.escapes[number].body)
                .collect(),
        }
    }

    /// The bodies that may run while the program serves: those of its tasks,
    /// those that answer requests, those the library keeps, and whatever they
    /// call. The rest only runs one after the other, before the program serves
    /// or after it has, so no request can be reading what it changes. `None`
    /// when one of these is what serves, because the program goes on beside it.
    fn while_serving(&self) -> Option<HashSet<Body>> {
        let mut found: Vec<Body> = Vec::new();
        for (_, body, _, at) in &self.flow.roots {
            match body {
                Some(_) => found.push(*body),
                // The library runs what it was given.
                None if self.leaf_of(*at).is_some() => {}
                None => found.extend(self.escapes.iter().map(|escape| escape.body)),
            }
        }
        found.extend(self.flow.routes.iter().map(|route| route.body));
        for (ty, sources) in &self.flow.given_to_library {
            found.extend(self.run_by(*ty, sources));
        }
        found.retain(Option::is_some);
        let mut seen: HashSet<Body> = found.iter().copied().collect();
        while let Some(body) = found.pop() {
            let called = self.flow.calls.get(&body).into_iter().flatten().copied();
            let values = (self.flow.value_calls.get(&body).into_iter().flatten())
                .flat_map(|call| self.run_by(call.ty, &call.sources));
            for callee in called.chain(values) {
                if callee.is_some() && seen.insert(callee) {
                    found.push(callee);
                }
            }
        }
        (!self.flow.serving.iter().any(|body| seen.contains(body))).then_some(seen)
    }

    /// `body` and every body it may run, with the calls of function values that
    /// nothing in the program can be. A function value is one that the route
    /// makes, or one made before it that it can get hold of, by the types, from
    /// what it is given and what it shares. One that another route makes
    /// reaches this one only through a place that both use.
    /// What a server runs ends where a function of `apart` begins.
    fn known_reachable(
        &self,
        body: Body,
        outside: &HashSet<Body>,
        apart: &HashSet<Body>,
    ) -> Reachable {
        let mut reachable = Reachable {
            bodies: vec![body],
            seen: std::iter::once(body).collect(),
            stored: HashSet::new(),
            unknown: Vec::new(),
        };
        let mut starts: BTreeSet<Start> = BTreeSet::new();
        let mut reached = places::Reached::default();
        loop {
            let before = (reachable.seen.len(), reachable.stored.len());
            let mut next = 0;
            while let Some(found) = reachable.bodies.get(next) {
                for &callee in self.flow.calls.get(found).into_iter().flatten() {
                    if callee.is_some() && reachable.seen.insert(callee) {
                        reachable.bodies.push(callee);
                    }
                }
                next += 1;
            }
            let more = self.starts_of_route(body, &reachable, outside);
            if more != starts {
                reached = self.reached_from(&more);
                starts = more;
            }
            reachable.unknown.clear();
            for at in 0..reachable.bodies.len() {
                let called = self.flow.value_calls.get(&reachable.bodies[at]);
                for call in called.into_iter().flatten() {
                    let mut is_known = false;
                    for &number in self.candidates(call.ty, &call.sources).iter() {
                        let escape = &self.escapes[number];
                        if apart.contains(&escape.body) {
                            is_known = true;
                            continue;
                        }
                        let before =
                            outside.contains(&escape.made_in) && self.can_reach(&reached, escape);
                        if before {
                            reachable.stored.insert(escape.body);
                        }
                        if before || reachable.seen.contains(&escape.made_in) {
                            is_known = true;
                            if reachable.seen.insert(escape.body) {
                                reachable.bodies.push(escape.body);
                            }
                        }
                    }
                    // A value that was followed and is none of them is not there.
                    if !is_known && !self.is_followed(&call.sources) {
                        (reachable.unknown).push((call.at, unknown_code(&call.name)));
                    }
                }
            }
            if before == (reachable.seen.len(), reachable.stored.len()) {
                return reachable;
            }
        }
    }

    /// The types of what the route is given and of what it shares so far.
    fn starts_of_route(
        &self,
        route: Body,
        reachable: &Reachable,
        outside: &HashSet<Body>,
    ) -> BTreeSet<Start> {
        let mut starts = BTreeSet::new();
        for (node, _) in self.shared_by_route(route, reachable, outside) {
            match self.flow.starts.get(&node) {
                Some(known) => starts.extend(known),
                None => {
                    starts.insert(Start::Unknown);
                }
            }
        }
        // One that nothing reads gives nothing.
        let this = route.and_then(|span| self.graph.keys.get(&Key::This(span)));
        let given = self.flow.parameters.get(&route).into_iter().flatten();
        for node in given.chain(this) {
            starts.extend(self.flow.starts.get(node).into_iter().flatten());
        }
        starts
    }

    /// The values the bodies of a route share with whatever is outside it.
    fn shared_by_route(
        &self,
        route: Body,
        reachable: &Reachable,
        outside: &HashSet<Body>,
    ) -> Captured {
        let reached = &reachable.seen;
        let mut shared = Vec::new();
        // Most bodies read what others already did, and only for a function
        // made before the route does the answer depend on which one reads it.
        let mut looked = self.looked_at.borrow_mut();
        let (last, looks) = &mut *looked;
        *last += 1;
        looks.resize(self.graph.nodes.len(), 0);
        for &body in &reachable.bodies {
            let is_stored = !reachable.stored.is_empty()
                && self
                    .around(body)
                    .any(|outer| reachable.stored.contains(&outer));
            for (node, name) in self.flow.uses.get(&body).into_iter().flatten() {
                if !is_stored {
                    if looks[*node] == *last {
                        continue;
                    }
                    looks[*node] = *last;
                }
                // Its own variables, and those of a function it calls, which
                // each call makes anew. A function value made before keeps the
                // variables of the call that made it.
                let own = self.flow.declared_by.get(node).is_some_and(|&declared| {
                    self.written_inside(declared, route)
                        || (reached.contains(&declared)
                            && declared.is_some()
                            && !self.written_inside(route, declared)
                            && !(is_stored
                                && outside.contains(&declared)
                                && !self.around(declared).any(|kept| {
                                    reachable.stored.contains(&kept)
                                        && self.written_inside(body, kept)
                                })))
                });
                if !own {
                    shared.push((*node, name.clone()));
                }
            }
        }
        shared
    }

    /// `body` and each one it is written in, without the file body.
    fn around(&self, body: Body) -> impl Iterator<Item = Body> + '_ {
        std::iter::successors(body, |span| self.flow.parents.get(span).copied().flatten()).map(Some)
    }

    /// The functions of routes that exist only where the program registers them.
    /// The lowering wraps each one, so it chooses its thread by itself whoever
    /// calls it.
    fn apart(&self) -> HashSet<Body> {
        (self.flow.routes.iter())
            .filter(|route| route.handler.is_some() && route.body == route.handler)
            .map(|route| route.body)
            .collect()
    }

    /// Marks what each route shares. Calls carry the marks to the caller's
    /// values in the next round.
    pub(super) fn mark_routes(&mut self, program: Body) {
        let outside = self.outside_routes(program);
        let apart = self.apart();
        let none = HashSet::new();
        let mut marks: HashMap<usize, Bits> = HashMap::new();
        for route in self.flow.routes.iter().filter(|route| route.body.is_some()) {
            let apart = if route.runs_others() { &apart } else { &none };
            let reachable = self.known_reachable(route.body, &outside, apart);
            for (node, _) in self.shared_by_route(route.body, &reachable, &outside) {
                marks.entry(node).or_default().insert(route.id);
            }
        }
        for (node, routes) in marks {
            self.graph.share_with_routes(node, &routes);
        }
    }

    /// The routes, and what the servers run for each request around them.
    pub(super) fn route_answers(&mut self, program: Body) -> (Vec<HttpRoute>, Vec<HttpRoute>) {
        let outside = self.outside_routes(program);
        let during = self.while_serving();
        // With whether only requests make each one.
        let mut others: HashMap<usize, Vec<(Write, bool)>> = HashMap::new();
        for (body, writes) in &self.flow.placed {
            if during.as_ref().is_none_or(|during| during.contains(body)) {
                let in_request = !outside.contains(body);
                for write in writes {
                    let node = self.graph.find(write.node);
                    (others.entry(node).or_default()).push((write.clone(), in_request));
                }
            }
        }
        // The bodies that each operation of a task is written in.
        let bodies: HashSet<Span> = (self.flow.calls.iter())
            .flat_map(|(caller, callees)| std::iter::once(caller).chain(callees))
            .chain(self.flow.routes.iter().map(|route| &route.body))
            .chain(self.escapes.iter().map(|escape| &escape.body))
            .copied()
            .flatten()
            .collect();
        let operations: Vec<(Vec<Body>, Span, String)> = (self.checker.worker_operation_sites)
            .iter()
            .map(|(&at, operation)| {
                let around = (bodies.iter())
                    .filter(|body| self.checker.places.encloses(**body, at))
                    .map(|body| Some(*body))
                    .collect();
                (around, at, operation.to_string())
            })
            .collect();
        let beside = Beside {
            outside,
            writes: others,
            operations,
        };
        let apart = self.apart();
        let none = HashSet::new();
        let mut servers = Vec::new();
        let captured = (self.flow.uses.values().flatten())
            .map(|(node, _)| *node)
            .collect();
        let mut answered = places::Answered::new(captured);
        let mut answers = Vec::new();
        for route in std::mem::take(&mut self.flow.routes) {
            let obstacles = self.obstacles_of(
                &route,
                if route.runs_others() { &apart } else { &none },
                &beside,
                &mut answered,
            );
            let answers = if route.is_server {
                &mut servers
            } else {
                &mut answers
            };
            answers.push(HttpRoute {
                at: route.at,
                label: route.label,
                handler: route.handler,
                pattern: route.pattern,
                obstacles,
            });
        }
        answers.sort_by_key(|route| self.checker.places.order(route.at));
        (answers, servers)
    }

    /// What keeps the function of `route` on the thread of the program, without
    /// what the functions of `apart` do.
    fn obstacles_of(
        &mut self,
        route: &RouteSite,
        apart: &HashSet<Body>,
        beside: &Beside,
        answered: &mut places::Answered,
    ) -> Vec<RouteObstacle> {
        let program_side =
            |walk: &Self, at: Span| (!walk.graph.library.contains(&at.file)).then_some(at);
        let mut obstacles: Vec<RouteObstacle> = Vec::new();
        if route.body.is_none() {
            obstacles.push(RouteObstacle {
                at: program_side(self, route.at),
                reason: "its function is a value the compiler cannot follow".to_owned(),
            });
        } else {
            let mut reachable = self.known_reachable(route.body, &beside.outside, apart);
            for (at, reason) in std::mem::take(&mut reachable.unknown) {
                obstacles.push(RouteObstacle {
                    at: program_side(self, at),
                    reason,
                });
            }
            for body in &reachable.bodies {
                for (at, reason) in self.flow.obstacles.get(body).into_iter().flatten() {
                    obstacles.push(RouteObstacle {
                        at: program_side(self, *at),
                        reason: reason.clone(),
                    });
                }
            }
            for (around, at, operation) in &beside.operations {
                if around.iter().any(|body| reachable.seen.contains(body)) {
                    obstacles.push(RouteObstacle {
                        at: program_side(self, *at),
                        reason: format!("it uses {operation}, which needs its task"),
                    });
                }
            }
            let shared = self.shared_by_route(route.body, &reachable, &beside.outside);
            self.shared_writes(
                route,
                &reachable.bodies,
                shared,
                beside,
                answered,
                &mut obstacles,
            );
        }
        // Those with a place in the program first, in reading order.
        obstacles.sort_by_key(|obstacle| {
            let at = obstacle.at.map(|at| self.checker.places.order(at));
            (at.is_none(), at, obstacle.reason.clone())
        });
        obstacles.dedup();
        obstacles
    }

    /// Every value the route shares and something writes, whoever it is: other
    /// requests may be reading it.
    fn shared_writes(
        &mut self,
        route: &RouteSite,
        bodies: &[Body],
        shared: Captured,
        beside: &Beside,
        answered: &mut places::Answered,
        obstacles: &mut Vec<RouteObstacle>,
    ) {
        let mut names: HashMap<usize, (Arc<str>, BTreeSet<Start>)> = HashMap::new();
        let mut everything: BTreeSet<Start> = BTreeSet::new();
        for (node, name) in shared {
            let starts = match self.flow.starts.get(&node) {
                Some(starts) => starts.clone(),
                None => [Start::Unknown].into(),
            };
            everything.extend(&starts);
            let inner = self.graph.inner(node);
            for class in [self.graph.find(node), self.graph.find(inner)] {
                let named = names.entry(class);
                let (_, known) = named.or_insert_with(|| (name.clone(), BTreeSet::new()));
                known.extend(&starts);
            }
        }
        let mut accesses = Bits::default();
        for body in bodies {
            if let Some(of_body) = self.flow.accesses.get(body) {
                accesses.add(of_body);
            }
        }
        let mut own: HashSet<usize> = HashSet::new();
        let placed = std::mem::take(&mut self.flow.placed);
        for body in bodies {
            let Some(writes) = placed.get(body) else {
                continue;
            };
            let in_request = !beside.outside.contains(body);
            for write in writes {
                let class = self.graph.find(write.node);
                if let Some((name, starts)) = names.get(&class)
                    && !write.guarded
                    && self.touches(&write.places, &accesses, starts, in_request, answered)
                {
                    own.insert(class);
                    obstacles.push(RouteObstacle {
                        at: (!self.graph.library.contains(&write.at.file)).then_some(write.at),
                        reason: format!("it changes `{name}`, which other requests share"),
                    });
                }
            }
        }
        self.flow.placed = placed;
        let of_route = |(node, _): &(&usize, &Vec<(Write, bool)>)| {
            !own.contains(node) && self.graph.nodes[**node].routes.contains(route.id)
        };
        for (&node, (write, in_request)) in (beside.writes.iter().filter(of_route))
            .flat_map(|(node, writes)| writes.iter().map(move |write| (node, write)))
        {
            let named = names.get(&node);
            let starts = named.map_or(&everything, |(_, starts)| starts);
            if !self.touches(&write.places, &accesses, starts, *in_request, answered) {
                continue;
            }
            let reason = match named {
                Some((name, _)) => format!("it reads `{name}`, which the program changes here"),
                None => "it reads a value it shares, which the program changes here".to_owned(),
            };
            obstacles.push(RouteObstacle {
                at: (!self.graph.library.contains(&write.at.file)).then_some(write.at),
                reason,
            });
        }
    }
}

impl Graph {
    /// These routes reach the value and everything inside it.
    pub(super) fn share_with_routes(&mut self, id: usize, routes: &Bits) {
        if routes.is_empty() {
            return;
        }
        for id in [self.find(id), self.inner(id)] {
            self.changed |= self.nodes[id].routes.add(routes);
        }
    }
}
