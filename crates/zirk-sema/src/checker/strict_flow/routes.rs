//! Which HTTP routes could run on several threads.
//!
//! `zirk info --routes` tells the answer, and a native build lets the server
//! run the independent ones for several requests at once. A route counts as
//! independent when everything its function may run is known, belongs to a
//! closed list of operations that are safe on any thread, and touches no
//! outside value that anything in the program changes. Whatever is not proven
//! is told as an obstacle, so an operation nobody thought of is one too.

use super::*;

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
    body: Body,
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
];

/// Built-in names whose call only makes a value.
const PURE_CALLS: &[&str] = &["Ok", "Error", "List", "Array", "Map", "Set"];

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

impl Walk<'_, '_> {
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
        let leaf = [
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
        .find_map(|calls| calls.get(&at));
        if let Some(binding) = leaf {
            if !PURE_LEAVES.contains(&binding.as_str()) && !binding.starts_with("std.json.tape.") {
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
        let stands_for_native = called.ends_with("_native") || called.ends_with("_intrinsic");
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
        let is_value = Type::from_name(named).is_some_and(|ty| self.is_safe_receiver(ty));
        if stands_for_native || !(is_value || PURE_CALLS.contains(&named)) {
            self.hinder(at, format!("it calls `{called}`, which is not checked"));
        }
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
        let handler = callee
            .params
            .iter()
            .position(|param| matches!(param.name.name.as_str(), "handler" | "callback"));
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
        let next = self.route_ids.len() as u32;
        let id = *self.route_ids.entry(call.span).or_insert(next);
        // What the function shares is only settled at the fixed point.
        self.strict = true;
        self.flow.routes.push(RouteSite {
            id,
            at: call.span,
            label,
            handler: given
                .filter(|_| !is_middleware)
                .map(|(_, argument)| argument.value.span()),
            body,
        });
    }

    /// `body` and every known body it may run. A call of an unknown one is an
    /// obstacle where it is made.
    fn known_reachable(&self, body: Body) -> Vec<Body> {
        let mut found = vec![body];
        let mut seen: HashSet<Body> = found.iter().copied().collect();
        let mut next = 0;
        while next < found.len() {
            for &callee in self.flow.calls.get(&found[next]).into_iter().flatten() {
                if callee.is_some() && seen.insert(callee) {
                    found.push(callee);
                }
            }
            next += 1;
        }
        found
    }

    /// The values the bodies of a route share with whatever is outside it.
    fn shared_by_route(&self, route: Body, bodies: &[Body]) -> Captured {
        let reached: HashSet<Body> = bodies.iter().copied().collect();
        self.captures(bodies)
            .into_iter()
            .filter(|(node, _)| {
                // Its own variables, and those of a function it calls, which
                // each call makes anew.
                !self.flow.declared_by.get(node).is_some_and(|&declared| {
                    self.written_inside(declared, route)
                        || (reached.contains(&declared)
                            && declared.is_some()
                            && !self.written_inside(route, declared))
                })
            })
            .collect()
    }

    /// Marks what each route shares. Calls carry the marks to the caller's
    /// values in the next round.
    pub(super) fn mark_routes(&mut self) {
        let mut marks = Vec::new();
        for route in self.flow.routes.iter().filter(|route| route.body.is_some()) {
            let bodies = self.known_reachable(route.body);
            for (node, _) in self.shared_by_route(route.body, &bodies) {
                marks.push((node, route.id));
            }
        }
        for (node, route) in marks {
            self.graph.share_with_route(node, route);
        }
    }

    pub(super) fn route_answers(&mut self) -> Vec<HttpRoute> {
        let program_side =
            |walk: &Self, at: Span| (!walk.graph.library.contains(&at.file)).then_some(at);
        let mut answers = Vec::new();
        for route in std::mem::take(&mut self.flow.routes) {
            let mut obstacles: Vec<RouteObstacle> = Vec::new();
            if route.body.is_none() {
                obstacles.push(RouteObstacle {
                    at: program_side(self, route.at),
                    reason: "its function is a value the compiler cannot follow".to_owned(),
                });
            } else {
                let bodies = self.known_reachable(route.body);
                for body in &bodies {
                    for (at, reason) in self.flow.obstacles.get(body).into_iter().flatten() {
                        obstacles.push(RouteObstacle {
                            at: program_side(self, *at),
                            reason: reason.clone(),
                        });
                    }
                }
                for (&at, operation) in &self.checker.worker_operation_sites {
                    if (bodies.iter().flatten()).any(|body| {
                        body.file == at.file && body.start <= at.start && at.end <= body.end
                    }) {
                        obstacles.push(RouteObstacle {
                            at: program_side(self, at),
                            reason: format!("it uses {operation}, which needs its task"),
                        });
                    }
                }
                self.shared_writes(&route, &bodies, &mut obstacles);
            }
            // Those with a place in the program first, in reading order.
            obstacles.sort_by_key(|obstacle| {
                let at = obstacle.at.map(|at| (at.file.0, at.start));
                (at.is_none(), at, obstacle.reason.clone())
            });
            obstacles.dedup();
            answers.push(HttpRoute {
                at: route.at,
                label: route.label,
                handler: route.handler,
                obstacles,
            });
        }
        answers.sort_by_key(|route| (route.at.file.0, route.at.start));
        answers
    }

    /// Every value the route shares and something writes, whoever it is: other
    /// requests may be reading it.
    fn shared_writes(
        &mut self,
        route: &RouteSite,
        bodies: &[Body],
        obstacles: &mut Vec<RouteObstacle>,
    ) {
        let mut names: HashMap<usize, Arc<str>> = HashMap::new();
        for (node, name) in self.shared_by_route(route.body, bodies) {
            let inner = self.graph.inner(node);
            for class in [self.graph.find(node), self.graph.find(inner)] {
                names.entry(class).or_insert_with(|| name.clone());
            }
        }
        let mut own: HashSet<usize> = HashSet::new();
        for body in bodies {
            for (node, written) in self.flow.writes.get(body).cloned().unwrap_or_default() {
                let class = self.graph.find(node);
                if let Some(name) = names.get(&class) {
                    own.insert(class);
                    obstacles.push(RouteObstacle {
                        at: (!self.graph.library.contains(&written.at.file)).then_some(written.at),
                        reason: format!("it changes `{name}`, which other requests share"),
                    });
                }
            }
        }
        for node in 0..self.graph.nodes.len() {
            if self.graph.find(node) != node
                || own.contains(&node)
                || !self.graph.nodes[node].routes.contains(&route.id)
            {
                continue;
            }
            let Some(written) = self.graph.written(node) else {
                continue;
            };
            let name = names.get(&node).map_or("a value it shares", |name| name);
            let reason = match names.contains_key(&node) {
                true => format!("it reads `{name}`, which the program changes here"),
                false => format!("it reads {name}, which the program changes here"),
            };
            obstacles.push(RouteObstacle {
                at: (!self.graph.library.contains(&written.at.file)).then_some(written.at),
                reason,
            });
        }
    }
}

impl Graph {
    /// A route reaches the value and everything inside it.
    pub(super) fn share_with_route(&mut self, id: usize, route: u32) {
        for id in [self.find(id), self.inner(id)] {
            if !self.nodes[id].routes.contains(&route) {
                self.nodes[id].routes.push(route);
                self.changed = true;
            }
        }
    }
}
