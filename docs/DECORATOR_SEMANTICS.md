# Zirk Decorator Semantics

Status: normative design source for Zirk 1.x. This document defines the language contract that compiler, tooling, framework, and handbook implementations must follow. The status note below identifies implemented language and framework slices and their verified boundaries.

> **Implementation status (2026-11-06):** parsing, typed metadata inspection
> for all five targets, bounded pure compile-time execution, diagnostics,
> erasure, additive public class fields, compatible class contracts, and named
> static typed descriptors are implemented. `Before`/`After`/`Around`
> wrappers are implemented for functions and concrete methods, including
> one-shot result replacement, and typed `Catch` for declared thrown types.
> `Around` preserves generic constraints/defaults and forwards variadic
> arguments with explicit spread. Repeatable runtime wrappers bind bounded
> immutable scalar, list, map, and typed-record values into a separate checked
> layer per application. Class augmentation supports initialized members,
> checked-helper methods, compatible contracts, immutable descriptors, and
> source-ordered typed registries. String validators cover non-empty and
> minimum/maximum length; parameter validators cover built-in integer,
> binary-float, and Decimal families on executable functions, methods,
> initializers, and lambdas. Explicit applications
> in up to three expansion rounds. Project builds persist validated compile-time
> events in an atomic, versioned cache; failures and cancelled snapshots are
> never written. Diagnostics carry decorator application origins through CLI,
> LSP, and browser responses. Native/browser output, diagnostic, and generated
> public-symbol parity is covered for all five targets and supported wrapper
> forms. Source-package clients can import generated public members, and the
> typed package API captures checked generic contracts, callable effects,
> generated declarations, documentation, and structured provenance. The
> deterministic `.zpkg` v1 writer/reader and local `path:` artifact resolution
> verify package/API/IR/source-map/provenance schemas and content integrity
> before importing. A conservative `Around` inliner removes captured-callable
> construction when every layer forwards the full target signature exactly
> once and returns an expression around that result; dynamic wrapper bodies use
> the general callable path. Local package-to-package artifact calls record and
> verify API and ABI identities before object emission. Local-directory and Git
> registries publish immutable `.zpkg` artifacts with detached Ed25519
> signatures. Consumers verify registry trust, identity, version, and raw
> artifact digest before decoding package data; locks and verified caches bind
> the registry and signing key. Imported generated-API diagnostics retain
> package provenance. HTTPS registry publish/install and yank/unyank behavior are covered by deterministic loopback TLS fixtures; interoperability with an independently hosted service remains unverified. Browser package inputs are supported for signed in-memory graphs, generated declarations, generic free functions/methods, and transitive generic calls; non-generic IR linking, generic constructors, and generic contract methods remain excluded.
> Decorators are exported from source packages and `.zpkg` artifacts. Routes
> run on functions and on methods of classes with a provider; a route that the
> generated table cannot serve is a compile error, not a missing route.
> Decorator code has no host permissions and fails closed for unsupported
> builder/wrapper operations.
> Typed framework metadata now feeds static provider graphs and direct factory
> calls, generated HTTP route tables and parameter bindings. Runnable
> FastAPI-like, NestJS-like, and Spring-like vertical demos cover these slices.
> They are capability examples, not claims of compatibility with those
> frameworks: arbitrary syntax generation, runtime reflection, general ORM,
> browser DOM integration, and remote package publishing remain unsupported.
>
> The 2026-10-31 and 2026-11-06 release benchmarks record wrapper runtime,
> framework frontend and generation, loopback route, and artifact
> create/verify/import-link timings in
> [`docs/benchmarks/decorator-runtime-zpkg-2026-10-31.md`](benchmarks/decorator-runtime-zpkg-2026-10-31.md).
> It counts static `MakeCallable` sites and sites with captured environments;
> the inlined function wrappers have none. The framework run measures frontend
> peak live-allocation deltas rather than RSS and fixes its graph at five
> metadata records, three providers, one route, and a two-field mapping.
> Runtime managed-object allocations are separately instrumented from timing
> runs, and a two-million-call native variadic workload passes; the interpreter
> retains a documented work limit.

## 1. Model

A decorator is typed compile-time behavior declared with `fn dec`. It inspects a supported declaration and may add validated syntax or wrap executable behavior. It is not a runtime function value, cannot be assigned to a variable, and does not survive compilation as an object or annotation.

```zirk
fn dec NonEmpty() {
    attribute(target) {
        match target.transform {
            Inspect(context) => {
                if !target.type.implements(Length) {
                    target.error("@NonEmpty requires a value with length.");
                }
            }
            Augment(builder) => {
                builder.add_validator((value): Result<Void, ValidationError> => {
                    if value.length == 0 {
                        return Error(ValidationError("must not be empty"));
                    }
                    return Ok();
                });
            }
            _ => { }
        }
    }
}
```

Expansion results re-enter name resolution, type checking, flow/effect analysis, safety validation, interface emission, and code generation. A decorator cannot bypass those stages or access the compiler's private AST. Zirk 1.x has no general `comptime {}` block.

## 2. Declaration and application

`fn dec Name(parameters) { target-blocks }` declares a non-repeatable decorator. `repeatable fn dec Name(parameters) { target-blocks }` declares a decorator whose contiguous applications are processed as one ordered group.

```zirk
@NonEmpty()
mut display_name: String;

@Route("/users")
fn list_users(): Result<List<User>, HttpError> {
    // ...
}
```

Parameters describe the typed configuration of each application. A `Class<T>`
parameter takes the name of a visible class without type parameters that is
`T`, extends it, or implements it; the decorator reads its `name` and
`package_name`. Effects used while evaluating arguments are build effects and follow section 13.

## 3. Supported targets

Zirk 1.x has exactly five decorator targets:

| Target | Applies to | Important boundary |
| --- | --- | --- |
| `class` | Concrete and abstract class declarations | Module, controller, service, component, and entity remain framework roles expressed by class decorators. |
| `attribute` | Stored class attributes and fields | Zirk has no property/accessor target; controlled access uses ordinary `get_` and `set_` methods. |
| `function` | Free functions | May inspect, augment compatible API, or wrap execution. |
| `method` | Concrete methods and bodyless abstract-class/contract/trait signatures | A bodyless signature can be inspected but not wrapped. |
| `parameter` | Function, method, lambda, and initialization parameters | This expresses initialization injection and parameter binding. |

A `construct` parameter that declares a field, such as `public name: String`,
is both a `parameter` and an `attribute`. A decorator applied to it runs its
`parameter` target and its `attribute` target, in that order, or the only one
it has. A rule from the `attribute` target, such as
`builder.require_min_length`, guards the field at the end of the constructor
and at later assignments.

There are no `module`, `abstract_class`, `contract`, `trait`, `enum`, `enum_case`, `property`, `accessor`, or `construct` targets. The removed `record` and `interface` declarations are not decorator targets either. Meaningful member behavior uses the five targets. Class decorators may generate typed factories.

## 4. Expansion phases

Each target block receives a typed immutable `target`. Compiler services arrive only through explicit variant payloads:

```zirk
match target.transform {
    Inspect(context) => { /* validate and diagnose */ }
    Augment(builder) => { /* add compatible typed API */ }
    Wrap(wrapper) => { /* wrap executable behavior */ }
}
```

The global order is `Inspect -> Augment -> Wrap -> normal compiler validation`. If inspection emits an error, no later change from that application is committed. `Inspect` cannot mutate; `Augment` uses target-specific builders; `Wrap` exists only for executable targets with bodies.

No compiler-provided binding is implicit. `context`, `builder`, `wrapper`, and repeatable `applications` exist only where named in a matched payload.

### Decorators of the members of a class

A `class` target describes its public members in `target.members`, and each
member lists the decorators applied to it in `member.decorators`:

| Value | Fields |
| --- | --- |
| Decorator | `name`, `package_name`, `arguments`, `families` |
| Member | `name`, `kind`, `type_name`, `signature`, `visibility`, `mutability`, `is_static`, `has_body`, `has_default`, `decorators`, `parameters` |
| Family | `name`, `package_name` |
| Parameter | `name`, `type_name`, `visibility`, `mutability`, `position`, `is_optional`, `is_variadic`, `has_default`, `decorators` |
| Argument | `name`, `type_name`, `value`, `is_null`, `values`, `package_name`, `package_names` |

`name` is the declared name, even when the file imports the decorator under
another one, and `package_name` is the package that declares it (`local` for
the application). There is one argument per parameter, with defaults applied:
`value` is its text, and `values` holds the elements of a list or of a variadic
parameter. For a class, given to a `Class<T>` parameter, the text is its
declared name, and `package_name` (`package_names` in a list) is the package
that declares it. For a case of an enum the text is the value that it declares,
such as `202` for `HTTPStatus.Accepted`, or its name when it declares none.
Arguments must be constant text, numbers, booleans, class names, cases of an
enum without associated values, or lists of them; another value is an
error at the application, only for classes whose decorator reads them. The
members of other classes are not visible.

A `method` target has the decorators of its class in `target.owner_decorators`,
with the same fields. A decorator that only works with another one can say so:

```zirk
share fn dec Get(path: String = "") {
    method(target) {
        mut served: Boolean = false;
        for applied in target.owner_decorators {
            if applied.name == "Controller" { served = true; }
        }
        if !served { target.error("@Get needs a class with @Controller"); }
    }
}
```

Any target has its own decorators in `target.decorators`, in source order and
with the same fields, including the one that reads them. A controller uses it
to apply to all its routes what another decorator says about the class.

This is how a controller adds its prefix to the routes of its methods:

```zirk
share fn dec Get(path: String = "") { method(target) { } }

share fn dec Controller(prefix: String) {
    class(target) { match target.transform { Augment(builder) => {
                for member in target.members {
                    for applied in member.decorators {
                        if applied.name == "Get" && applied.package_name == "acme.web" {
                            mut path: String = prefix;
                            for argument in applied.arguments { path = path + argument.value; }
                            builder.emit_metadata(
                                "route",
                                RouteDescriptor("GET", path, member.name, "String", "text/plain"),
                            );
                        }
                    }
                }
            } _ => { } } }
}
```

The generated table turns what a handler returns into the response: a class or
a list of a class is written as JSON, by its `JSONCodec` when it has one and
otherwise with its public fields; `String` is text,
`Void` is a 204 without content, and `HTTPResponse` is sent unchanged. An error
that the handler throws and that implements `HTTPResponder` of `std.http`
answers with its own `to_response()`; a `route_error` of the route wins over it,
and any other error is a 500 that tells the client nothing about its cause.
A request creates each of its providers the first time something asks for it.
What the constructor of a provider throws is answered in the same way when the
provider lives for one request; what an application provider throws reaches the
code that asks for the routes.

What the client sends can be missing, not valid or too large. Then the route
answers 400, 413 or 415 with a short text, without calling the handler.
`HTTPRouter.on_rejection` replaces that answer. Its function receives the
request and an `HTTPRejection`:

| Field | Meaning |
|---|---|
| `status` | 400, 413 or 415 |
| `source` | `HTTPRejectionSource`: `Path`, `Query`, `Header`, `Cookie` or `Body` |
| `name` | The name of the value, or the parameter that receives the body. Empty when the server refused the body |
| `message` | The text that the route answers by default |
| `issues` | The rules that failed, each with `path`, `rule` and `message` |

```zirk
router.on_rejection((request: HTTPRequest, rejection: HTTPRejection): HTTPResponse => {
    mut text = rejection.message;
    for issue in rejection.issues { text += "\n" + issue.path + ": " + issue.message; }
    return HTTPResponse.from_text(rejection.status, text);
});
```

A body has issues when a field is missing, has another type or does not follow a
rule of `std.data`. For the first two, `rule` is `Required`, `Type` or `OneOf`:

| What the client sends | `path` | `rule` | `message` |
|---|---|---|---|
| No `name` | `name` | `Required` | `is required` |
| `"zip": "x"` in `address`, which is an `Int32` | `address.zip` | `Type` | `must be an integer` |
| A list whose third item has a wrong `name` | `[2].name` | `Type` | `must be text` |
| `"color": "Blue"`, which the enum does not have | `color` | `OneOf` | `must be one of: Red, Green` |

Types are read before rules, and the fields of an object before the ones of what
it holds, so the client can receive other issues after it corrects the first
ones. A body that is a list has the issues of each item, and stops after one
hundred. JSON that cannot be read has no issues. The message of
any other error that reading it throws is not given to the function, because it
can have details that are not for the client. Guards answer before the values
are read, so what they refuse is not a rejection.

The function also answers when the server refuses a body for its size, before the
route can read it. Then `name` and `issues` are empty, and the guards of the
route do not run. The handbook explains it in the limits of `std.http`.

A class without a codec is refused when writing its fields could show more than
its type declares: a subclass that adds public fields, a field whose class has
its own `JSONCodec`, or a field typed as a contract. Give the class a codec, or
return `HTTPResponse`.

A route that a class decorator emits belongs to the public method its `handler`
names.

#### The answer of a route

A `RouteDescriptor` can have two more fields, which come together:

```zirk
class RouteDescriptor {
    construct(
        public method: String,
        public path: String,
        public handler: String,
        public response_type: String,
        public media_types: String,
        public status: String,
        public headers: Array<String>,
    ) { }
}
```

- `status` is the one of a value that the handler returns, from 200 through 399.
  It is text, as `target.decorators` gives the arguments of another decorator.
  An empty text means the usual one: 204 for `Void` and 200 for the others. An answer
  with text or JSON cannot have 204, 205 or 304.
- `headers` has the name and the value of each header, one after the other. They
  replace the ones of an answer that the route creates, such as its
  `Content-Type`.

A handler that returns an `HTTPResponse` decides its status, and a header that it
already has stays. An error, a rejection or the answer of a step does not get
them. `Set-Cookie`, `Content-Length`, `Transfer-Encoding` and `Connection`
cannot be declared.

#### Parameters of a route

`binding` of a `RouteParameterDescriptor` says where the value of a parameter
comes from:

| `binding` | The value | Type of the parameter |
|---|---|---|
| `path` | A part of the path | Text, number or `Boolean` |
| `query`, `header`, `cookie` | One with the name of `key` | The same, which can be null or have a default value |
| `json_body` | The body | A class, `Int32`, or a list of a class, `String`, `Boolean`, `Int32`, `Int64`, `UInt64` or `Float64` |
| `form_body` | The texts of a form, `application/x-www-form-urlencoded` or `multipart/form-data` | A class with only public fields, or `HTTPFormData` |
| `form_file` | The files of a `multipart/form-data` body with the name of `key` | `HTTPMultipartPart`, or a class made of one |
| `form_file_on_disk` | The same, in temporary files that last as long as the request | As `form_file` |
| `form_file_live` | The file with that name, which the handler reads while it arrives | `HTTPMultipartPart`, or a class made of one, with or without `?` |
| `body` | The body as it was sent, of any media type | `String`, which has to be UTF-8, or `Array<Byte>` |
| `dependency` | A provider | Its class |
| `request` | The request that the last `"before"` step passes on | `HTTPRequest` |
| `client_address` | `request.client_address()` | `String?`, or `String`, empty when it is not known |
| `created` | A new object for each request | A shared class with a constructor without parameters |

A class of a `created` parameter that implements `HTTPResponseEditor` of
`std.http` takes part in the answer. The route calls its `edit_response` with the
response that it made from what the handler returned, with the declared status and
headers, and sends the one that it returns. For a `Void` handler that response is
empty, so the object can return the one that the handler prepared. The route adds
the declared headers that a returned response does not have:

```zirk
share class Reply implements HTTPResponseEditor {
    private mut code: Int32?;

    construct() { this.code = null; }

    status(code: Int32): Void { this.code = code; }

    edit_response(response: HTTPResponse): HTTPResponse {
        inmut code = this.code;
        if code != null { _ = response.set_status(code); }
        return response;
    }
}
```

The steps of `"around"` see the changed response. It does not run when the
handler returns an `HTTPResponse`, fails or is not called.

A type alias counts as the type that it names, so with
`share type Request = HTTPRequest;` a `request` parameter can be a `Request`.

A form sends only text. Its class has text, numbers, booleans, enums without
values, and lists of them, and its decorators of `std.data` apply as in JSON. The
text `5` is accepted for a number, `on` and `off` for a `Boolean`, and an empty
one is null where the field can be null and is not text. A box that is not
marked is not sent, so give its field the default value `false`. A list has the
values of a repeated field, or none.

The three kinds of body can be optional. With `T?` the parameter is null when the
request has no body, and also for the JSON `null`; with a default value it has
that one. A body that is there and is not valid is still rejected.

The files of a form go in their own parameters, with `form_file`,
`form_file_on_disk` or `form_file_live`. A route with one of the last two gets its
body while it arrives, once its `"before"` steps have passed, and only what stays
in memory has the limit of 16 MB. The `route_metadata` with the name
`http.body_limit` and one value, a number of bytes, is the largest body of the
route in place of the one of the server; it can be above 16 MB only with files
on disk or a live one. A route has one live file at most, and what the form has
after it is not read. The `route_metadata` `http.file_folders` has pairs of a file
on disk and the folder where it goes instead of the temporary directory; it stays
there when the answer has a status below 400. The type says how many files there can be:

| Type | Files with that name |
|---|---|
| `T` | Exactly one |
| `T?` | One, or null |
| `List<T>` | All of them, or an empty list |

`T` is `HTTPMultipartPart`, or a shared class whose constructor receives only an
`HTTPMultipartPart` and throws nothing. The route creates the object:

```zirk
share class Upload {
    inmut name: String;
    private inmut content: Array<Byte>;
    construct(part: HTTPMultipartPart) {
        this.name = part.filename() ?? "";
        this.content = part.bytes();
    }
}
```

A file input that nobody filled counts as no file. The name of a file is what the
client wrote, so never use it as a path. Several parameters can read the same
form, and the body is read once. A route with files cannot have a `json_body`
or a `body`.

#### The document of a module

A `route_document` record on the class of a module puts in the program the
OpenAPI document that `zirk openapi` writes, only with the routes that the module
reaches:

```zirk
class RouteDocumentDescriptor {
    construct(public path: String, public title: String, public version: String) { }
}
```

An empty `title` or `version` is the one of the project. `document()` of an
`HTTPModule` gives the `path` and the `json`, or null for a module without the
record. No route serves it by itself: the framework adds one, and decides who can
read it, because the document lists every route.

The document follows `std.data::transform`: a field has the name that `@Name`
gives it, one with `@Ignore` is in no schema, and a class that is not read as it
is written has two schemas, `Account` for the answers and `AccountInput` for what
the client sends.

#### Steps of a route

A `route_step` record adds an `HTTPRouteStep` of `std.http` to a route. Its
`run` can answer by itself, as a guard does, or call `next.proceed(request)` and
change the result, as an interceptor does:

```zirk
class RouteStepDescriptor {
    construct(
        public handler: String,
        public step: String,
        public stage: String,
        public order: Int32,
    ) { }
}
```

`stage` is `"before"` or `"around"`. The steps of `"before"` run before any
parameter is read; the ones of `"around"` run when the parameters are read and
valid, around the call to the handler, so they do not see a rejected request.
The rules of `std.data` on those parameters run before them too, and once more
when the handler is called.
The parameters come from the request that the last `"before"` step passes on, and
another request passed on by an `"around"` step does not change them.

`step` is the declared name of the class, which needs a provider. On a function
or a method, the step belongs to that route. On a class, `handler` names the
method, and an empty one means every route of the class; a name the class does
not have is an error. Within a stage, a lower `order` runs first; between equal ones, the steps
of the class run before the steps of the method, and then in source order. An
error of a step gets its answer as an error of the route does, except that
`route_error` does not apply to it.

#### What a step knows about its route

`request.route()` gives a step the route that answers the request, with its
`method()` and its `path()` as it is declared. A `route_metadata` record adds
text that a step can read by name, such as the roles that a route asks for:

```zirk
class RouteMetadataDescriptor {
    construct(public handler: String, public name: String, public values: Array<String>) { }
}
```

`handler` works as in a `route_step`. `route.metadata(name)` returns the values,
or null when no record has that name. What a method says under a name replaces
what its class says, and two records of the same target with one name are an
error. A framework can emit a record for each decorator that `member.decorators`
shows, so that an application declares its own:

```zirk
share fn dec Roles(...roles: Role) implements RouteDecorator { method(target) { } }

share class RolesGuard implements HTTPRouteStep {
    construct() { }

    run(request: HTTPRequest, next: HTTPNext): HTTPResponse {
        inmut route = request.route();
        // Without a route, the guard cannot know whom to let in.
        if route == null { return HTTPResponse.from_text(403, "Forbidden"); }
        inmut roles = route.metadata("Roles");
        if roles == null || has_one_of(request, roles) { return next.proceed(request); }
        return HTTPResponse.from_text(403, "Forbidden");
    }
}
```

`request.route()` is null until the router chooses the route, so a step of
`HTTPRouter.add_step` reads it only after it calls `next.proceed(request)`. A
guard for the whole application that depends on the route needs
`HTTPRouter.add_route_step`.

#### Routes of a module

A `route_group` record on a class makes it a module: it lists the classes that
declare its routes, the other modules it imports, the providers it owns, and
what it offers to the modules that import it.

```zirk
class RouteGroupDescriptor {
    construct(
        public controllers: Array<String>,
        public imports: Array<String>,
        public providers: Array<String>,
        public exports: Array<String>,
        public global: Boolean = false,
    ) { }
}
```

`global` is optional. Once any module imports a global one, every module
receives what it exports, as if it imported it too. Its other providers stay
private.

`HTTPModule.create(AppModule)` of `std.http` creates the application providers
once and keeps them. Any package can call it, also with a parameter of type
`Class<T>`. A class that is not a module throws `InvalidArgumentError`.

- `routes()` returns the routes of the classes that `AppModule` reaches, each
  one once.
- `step(LoginGuard)` returns a step that runs the injected class, for
  `HTTPRouter.add_step`. It runs around every request, also when no route
  answers. `AppModule` must have the class in its `providers` or receive it from
  a module it imports, as a class or from a function; otherwise it throws
  `InvalidArgumentError`, which names the class and the module.

`HTTPRouter.add_route_step(step, stage)` runs the same kind of step in every
route, and not when none answers. With `HTTPRouteStage.Before` it runs before the
parameters are read; with `HTTPRouteStage.Around` it runs around the handler,
once they are valid, so it does not see a rejected request. They are outside the
steps of the route. A route that is not of a module runs them too, and reads its
own parameters inside both.

Both calls take an observer, `(event: HTTPModuleEvent): Void => { ... }`, that
runs while the application starts. A module is announced after the ones it
imports and before its own classes. An object is announced twice, in the order
of creation: just before its constructor, with a null `elapsed`, and after it,
with the time it took. An event also has its `kind` (`Module`, `Provider` or
`Controller`), the `name`, the `module` that declares it, and whether that module
is `global`. What each request creates is not announced. When a constructor
throws, the call throws an `HTTPModuleError` that names the class and its module
and has the original error in `cause()`.

`create` also takes `replacements`, for a test that needs another object in place
of an application provider:

```zirk
inmut module = HTTPModule.create(
    AppModule,
    replacements: [HTTPModuleObject.of(Clock, StoppedClock())],
);
```

The object is of the class or of one that extends it, and its constructor is the
only one that runs: the provider is not created. Every class that asks for
`Clock` receives it. A class that has no object in the application throws
`InvalidArgumentError`.

`HTTPModuleRoutes.of(AppModule)` returns only the routes, and every call creates
the providers again. A router serves the routes and the steps of one
application.

The steps of the application and the route of a request receive the same
`request` providers, which are closed when the first step ends. The errors of a
step get their answer as in a route.

A class of a module, or a step of its routes, receives only providers that are in
the `providers` of that module or in the `exports` of a module it imports or of a
global one. A module can also export a module it imports. A provider belongs to one module, so
an `application` one is a single object however many modules import it. Anything
else is an error that names the list to complete. A function
that provides a contract belongs to no module, and all can receive it.

A class can also ask for a contract that no provider declares. It receives the
provider that implements it, among the ones its module can receive, so choosing
an implementation is listing its class. The providers of the module and of its
imports come before the ones of the global modules. When two of the same group
implement it, the program does not compile. Without modules, every provider counts. A program that does not ask for
the routes of a module has none of these rules.

Constructors and methods also list their parameters in `member.parameters`, and
each parameter lists its own decorators. The constructor is the member whose
`kind` is `"constructor"`. A `function` or `method` target reads the same from
`target.parameters`. This is how a framework finds what to inject:

```zirk
share fn dec Named(value: String) { parameter(target) { } }

share fn dec Injectable() {
    class(target) { match target.transform { Inspect(context) => {
                for member in target.members {
                    if member.kind == "constructor" {
                        for parameter in member.parameters {
                            target.note(parameter.name + ": " + parameter.type_name);
                        }
                    }
                }
            } _ => { } } }
}
```

### Families

A decorator says what it is for with `implements`, followed by one or more
contracts. They are its families:

```zirk
share contract WebDecorator { }
share contract RouteDecorator implements WebDecorator { }

share fn dec Get(path: String = "") implements RouteDecorator { method(target) { } }
```

A family is a contract without methods, properties, or type parameters, because
a decorator has nowhere to implement them. `applied.families` lists the families
in the order written, each followed by the ones its contract implements: `Get`
is in `RouteDecorator` and in `WebDecorator`. The compiler does not give
families a meaning; a framework reads them to recognize its own decorators and
to report the ones it does not know.

### Decorators from a package

`share fn dec` exports a decorator, and the application imports it like any
other name. It behaves the same from a source package and from a `.zpkg`. The
artifact carries the text of the exported decorators and of the private
declarations they use, in a versioned section; the rest of the source stays
out. The consumer's compiler checks that text again, including its purity and
limits, and rejects a section version it does not know. Only decorators at the
top level of a file can be exported in an artifact.

### Implemented augmentation subset

The current builder surface is intentionally smaller than this normative
contract:

- `builder.add_member(MemberDescriptor(...))` adds one public, non-initialized
  class field with a simple declared type name. The additive
  `InitializedMemberDescriptor(name, type_name, visibility, mutability,
  is_static, initializer)` form accepts a detached scalar, sequence, or typed
  record initializer; the resulting instance or static field is rechecked with
  the ordinary declared type and storage rules. The five-field legacy
  `MemberDescriptor` form remains valid.
- `builder.add_method(MethodDescriptor(name, function_name))` adds one public
  instance method by copying the checked callable contract of a top-level
  helper, including generic constraints, parameter labels, defaults,
  variadics, return type, declared errors, and typed body. The legacy
  descriptor contains exactly two `String` fields. The additive
  `VisibleMethodDescriptor(name, function_name, visibility)` form currently
  accepts only `public`; private or protected generated identities fail with
  `E0497`. Method documentation is not represented by the current declaration
  AST and is not accepted by either closed descriptor. Method bodies cannot be
  supplied as source text or arbitrary syntax trees.
- `builder.add_contract(ContractDescriptor(name))` adds a named contract to a
  class. Ordinary semantic checking verifies conformance before expansion is
  returned.
- `builder.add_descriptor(name, value)` adds an immutable public static class
  field initialized from a detached typed record. The generated value is
  ordinary runtime data; it does not retain decorator metadata.
- `builder.add_registry_entry(name, value)` aggregates detached typed records
  in source order into one immutable public static `List<T>` field. Every
  entry in a named registry must have the same declared record type; the
  generated field goes through normal collision and semantic checks.

- `builder.initialize_field(FieldInitializerDescriptor(field, function,
  arguments, together))` gives a field its value: every constructor of the class calls the
  top-level `function` with the texts of `arguments`, and throws what it throws.
  A class without a constructor receives one without parameters. A function with
  one type parameter, which it returns, receives the type of the field. When the
  function returns null, the field keeps the value it declares; without one, it
  is null if its type allows it, and otherwise the constructor throws
  `InvalidArgumentError`. A package finds its own function by its declared name
  and does not have to share it. `together` is optional: it names a top-level
  function that receives a `List` of one kind of error and returns one. The
  fields of a class with the same `together` are all read before any of them
  gets its value, so a constructor throws one error that tells everything that is
  wrong, and not only the first. An error of another kind goes out at once.
  An artifact includes the functions that a text
  of the decorator names.

All additions are staged and checked for public-name collisions before the AST
is changed. Unsupported descriptor values and other builder operations fail
closed. The implemented validation builders are `builder.require_nonempty()`,
`builder.require_min_length(minimum)`, and `builder.require_max_length(maximum)`
for non-static `String` attributes, plus `builder.require_at_least(minimum)`
and `builder.require_at_most(maximum)` for integer, binary-float, and Decimal
parameters and non-static attributes. Numeric bounds must be detached finite constants from the matching
numeric family; binary-float bounds must match the target width, integer bounds
must fit the target integer range or be exactly representable by the target
float, and integer bounds are limited to the signed 128-bit literal payload.
String lengths
count graphemes. Constructor checks run before normal exit, and simple stored-
field assignments in executable statement blocks and value-producing
expressions are checked before the field is written. This includes expression
branches and match arms nested in initializers, returns, and other expressions.
Assignment receivers must be `this` or a local name; multi-assignment and
effectful receiver expressions fail with `E0497` instead of bypassing
validation, and so does `field++` inside a larger expression; as a statement it
is checked like an assignment.
Parameter builders generate ordinary checked entry validation. A violation
raises `InvalidArgumentError`, or `ParameterError` of `std.data::validate` when
the program uses that library. That error has every rule that the parameter does
not follow. On a file of a form, the path of each failure starts with the name of
the field, such as `photos[1]` for the second file of `photos[]`.

`builder.require_that(kinds, condition, requirement, message, each, ...values)`
writes the check as Zirk source, for a rule that the others do not cover:

```zirk
fn dec Even() {
    attribute(target) {
        match target.transform {
            Augment(builder) => { builder.require_that(
                    "integer",
                    "$value % $0 == 0",
                    "must be even",
                    "",
                    false,
                    2,
                ); }
            _ => { }
        }
    }
}
```

- `kinds` are the types that it accepts, separated by `|`: `text`, `integer`,
  `float`, `decimal`, `list`, `set`, `map`, `date`, `datetime`, `instant` or
  `any`. A `=` at the start also asks that the values have the type of the
  field.
- `condition` is true for a good value. `$value` is the value and `$0`, `$1`…
  the values of the rule; `$re0` is the first one as a regular expression for
  the whole text, `$in0` compares with each one of a list, and `$now` is the
  current date or time.
- `requirement` is the message, where `$0` shows a value. `message` replaces it
  when it is not empty.
- With `each`, the rule is for each element of a list.

`builder.validate_with(name, package, message, each)` runs the `check` method of
a class that implements `Validator<T>`, and is the only one that a whole class
accepts. Both report through `std.data`: the file of the decorator has to import
`ValidationError` from `std.data::validate`. The other operation of that library
is `builder.data_option(option, value, package)`, which its own decorators of
`transform` use.

| Operation | Accepted target | Typed input | Generated form | Current limit and rejection |
| --- | --- | --- | --- | --- |
| `builder.add_member` | `class` | `MemberDescriptor(name, type_name, visibility, mutability, is_static)` | One public class field | Simple declared type name; initialized and private generated fields are rejected; non-class use and collisions fail before commit. |
| `builder.add_method` | `class` | `MethodDescriptor(name, function_name)` or `VisibleMethodDescriptor(name, function_name, visibility)` naming a top-level typed helper | One public instance method with the helper's full checked callable contract and body | Public visibility only; documentation metadata is unsupported because it is absent from the AST; helper must exist; duplicate names and collisions fail before commit. The body is copied from a declared helper, not injected as source or arbitrary syntax. |
| `builder.add_contract` | `class` | `ContractDescriptor(name)` | One compatible contract conformance | Named existing contract only; ordinary conformance checking applies; unsupported target or missing/incompatible contract fails. |
| `builder.add_descriptor` | `class` | Name plus detached typed record | One immutable public static field | Record values only; unsupported value shapes, invalid names, or collisions fail. |
| `builder.add_registry_entry` | `class` | Registry name plus detached typed record | One immutable public static `List<T>` aggregated in source order | Entries for one registry must have the same record type; unsupported values or collisions fail transactionally. |
| `builder.initialize_field` | `class` | `FieldInitializerDescriptor(field, function, arguments[, together])` | One assignment in every constructor, before its own code | The field is not static and is initialized once; the function declares its return type; a field with a value needs a function that can return null; a subclass must declare its constructor. |
| `builder.require_nonempty` | Non-static `String` attribute | No arguments | Checked constructor and single-assignment validation in statement and expression blocks | Other types and static fields are rejected; multi-assignment and effectful receivers fail with `E0497`. |
| `builder.require_min_length` | Non-static `String` attribute | One non-negative `Int32` grapheme count | Checked constructor and single-assignment validation in statement and expression blocks | Other types and static fields are rejected; multi-assignment and effectful receivers fail with `E0497`. |
| `builder.require_max_length` | Non-static `String` attribute | One non-negative `Int32` grapheme count | Checked constructor and single-assignment validation in statement and expression blocks | Other types and static fields are rejected; multi-assignment and effectful receivers fail with `E0497`. |
| `builder.require_at_least` | Non-variadic integer (`Int8`…`UInt128`), binary-float (`Float16`…`Float128`), or `Decimal` parameter on an executable function, method, initializer, or lambda, or non-static attribute of those types | One detached finite numeric bound from the same family | Checked entry validation; for an attribute, checked constructor and single-assignment validation | Variadic, nullable, unsupported, out-of-range, and mismatched bounds fail with `E0497`; failure raises `InvalidArgumentError`. |
| `builder.require_at_most` | Non-variadic integer (`Int8`…`UInt128`), binary-float (`Float16`…`Float128`), or `Decimal` parameter on an executable function, method, initializer, or lambda, or non-static attribute of those types | One detached finite numeric bound from the same family | Checked entry validation; for an attribute, checked constructor and single-assignment validation | Variadic, nullable, unsupported, out-of-range, and mismatched bounds fail with `E0497`; failure raises `InvalidArgumentError`. |
| `builder.require_that` | Non-variadic parameter that is not optional, or non-static attribute | Four texts, a `Boolean` and the values of the rule | The same checks, written from the condition | The declared type has to be one of `kinds`; without `std.data`, or with a value that cannot be written in the source, it fails with `E0497`. |
| `builder.validate_with` | The same, or a `class` | The name and the package of a class, a message and a `Boolean` | The same checks, which call the class | The class has to take the type of the value. |

This table describes the delivered builder API, not the entire future design
surface. Operation names, target restrictions, generated forms, and diagnostics
are compiler-enforced; a rejected operation leaves the target unchanged.

One case is not supported yet: a parameter default that calls a generated
method, as in `fn greet(name: String = User().describe())`, stops the compiler
with an internal error. Call the method in the body instead.

## 5. Wrapper phases

Within `Wrap`, behavior is selected through the normal match syntax:

```zirk
Wrap(wrapper) => {
    match target.wrap {
        Before() => { audit.start(target.name); }
        After(result) => { audit.success(target.name); }
        Catch(error) => { audit.failure(target.name, error); throw error; }
        _ => {}
    }
}
```

- `Before()` runs before the target.
- `After(result)` observes a non-`Void` result without replacing it; `Void` uses `After()`.
- `After(result, transform)` exposes a non-escaping, one-shot replacement capability. `transform(value)` requires a compatible type.
- `Catch(error)` may rethrow, throw another visible error, or recover with a compatible value. Unhandled errors remain visible.
- `Around(next)` controls the whole invocation and cannot coexist ambiguously with the other wrapper forms.

Variant arity is exact. `_` consumes one payload without binding it, including `After(result, _)` or `After(result, _, error)`.

### Implemented wrapper behavior

The coordinator currently materializes `Before()`, `After()`, and `Around()`
for functions and concrete methods. `After(result, transform)` supports one
direct `transform(value);` statement, which replaces the pending return value.
These bodies are copied into typed callable layers, then checked with the
ordinary frontend; their runtime effects therefore remain subject to normal
effect and safety rules. Layers compose in source order with the closest
decorator innermost. Generated `Around` layers stay inside the target's
generic scope, retain type parameters, constraints, defaults, labels, and
checked effects, and forward variadic parameters with explicit spread.
Synthetic wrapper spans and private names are unique per application, so
native and interpreter lowering see distinct typed layers.
`Catch(error)` is materialized for callables with checked `throws` types. Its
handler is checked against each declared error type; it may recover or rethrow
that exact caught error, and any rethrown or newly thrown effect remains
visible after ordinary semantic rechecking. A target without a declared
`throws` type cannot use `Catch`. A repeatable wrapper receives one distinct
runtime layer per source application. Supported bound values are detached
String, Boolean, integer, Char, Duration, and null literals, including
supported literal defaults; aggregate, handle, spread, and dynamic values fail
at the application before the group commits. No decorator object or metadata
lookup survives at runtime.

Inside `Around(next)`, `next(...)` calls `next` with every argument the target
received, in order. Defaults are already applied and variadic arguments are
kept, so one decorator works on any signature, including one without
parameters. The form is accepted only as the whole argument list of a call to
`next`. `next()` still calls it without arguments.

```zirk
share fn dec Timed() {
    function(target) { match target.transform { Wrap(wrapper) => { match target.wrap {
                    Around(next) => {
                        start_timer(target.name);
                        return next(...);
                    }
                    _ => { }
                } } _ => { } } }
}
```

Each layer becomes a private function that calls the next one directly, so a
wrapper that only calls `next` creates no callable value, whether the call is
conditional, repeated, or has its result stored. A callable value is created
only when `next` itself is stored, passed, returned, or captured by a lambda.
A wrapper can call the private functions of the file that declares it. It
cannot read the local variables of its target block, which exist only during
compilation. Every part of a wrapped function asks for permissions as the package that
wrote it: the wrapper as the package of the decorator, and the target as its
own.

### Result transformation

```zirk
fn dec NormalizeName() {
    function(target) {
        match target.transform {
            Wrap(wrapper) => {
                match target.wrap {
                    After(result, transform) => {
                        transform(result.trim());
                    }
                    _ => { }
                }
            }
            _ => { }
        }
    }
}
```

### Recovery

```zirk
fn dec RecoverMissing(default_user: User) {
    function(target) {
        match target.transform {
            Wrap(wrapper) => {
                match target.wrap {
                    Catch(error) => {
                        match error {
                            UserError.NotFound => return default_user;
                            _ => throw error;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
```

## 6. Contract preservation

Wrapping preserves name, visibility, parameters, labels, defaults, variadics, generics, constraints, return type, receiver mutability, override slot, documentation, source mapping, and callable identity. Additional inferred errors and capability requirements remain visible.

Augmentation may add compatible declarations or contracts. It cannot delete or silently rename user declarations, reduce visibility, change an existing public signature, remove errors or capability requirements, replace a body without provenance, or weaken typing, mutability, ownership, capability, or safety rules.

Generated public API appears in documentation, `public.api`, compatibility analysis, language tooling, and source maps.

## 7. Composition order

Expressions evaluate top-to-bottom; the closest decorator is the innermost wrapper:

```zirk
@Authorized(Role.Admin)
@Cached(5.minutes)
fn report(): Result<Report, ReportError> { /* ... */ }
```

This composes as `Authorized(Cached(report))`; authorization receives the invocation before cache access. The compiler never silently reorders applications.

## 8. Dependencies and ordering

```zirk
fn dec OpenApi()
requires decorators [Route]
{
    function(target) { /* ... */ }
}

fn dec Authorized(role: Role)
before decorators [Cached]
{
    function(target) { /* ... */ }
}
```

`requires` demands presence on the same target. `before` demands appearance above the named decorator; `after` demands appearance below it. A contradiction is a compile-time error with a source-reordering suggestion.

A decorator cannot name itself in these clauses. Direct and indirect cycles are rejected with the complete cycle and declaration spans. Same-decorator cardinality belongs to repeatable inspection, not `requires`.

## 9. Repeatable decorators

Contiguous applications form one logical expansion:

```zirk
@Middleware("auth")
@Middleware("cache")
@Middleware("logging")
fn handler(): Result<Response, HttpError> { /* ... */ }
```

```zirk
repeatable fn dec Middleware(name: String) {
    function(target) {
        match target.transform {
            Inspect(context, applications) => {
                for application in applications {
                    validate_name(application.arguments.name);
                }
            }
            Wrap(wrapper, applications) => {
                for application in applications {
                    wrapper.add(application.arguments.name);
                }
            }
            _ => { }
        }
    }
}
```

`applications` is immutable, source-ordered, and typed from the declaration. `application` is introduced by `for`; concrete values use `application.arguments.name`. No free `applications` or ambiguous singular configuration value is injected.

Applications must be contiguous. The decorator decides whether duplicates are meaningful, combined, ignored, warned about, or rejected, and validates cardinality from `applications`.

## 10. Hygiene, conflicts, and recursive expansion

Private generated bindings receive hygienic identities. Public names require explicit builder operations. A collision with user API or another decorator is an error naming both origins; there is no last-writer-wins rule.

Generated declarations do not acquire decorators implicitly. Explicit generated applications enter a later bounded round. Structural cycle detection rejects self-regeneration before hard time, memory, and round limits.

### Code for the whole program

`target.attach(value)` keeps a copy of an object with its target, and a `program(name) { .. }` block in a `fn dec` runs once, after the last round, if that decorator was applied or a value that it asks for was attached. It is pure and bounded: 20,000,000 instructions and 64 MB.

The block adds declarations with `program.add`, gives the body of a function of its own package with `program.write_body`, and reports with `program.error`. In a package, `write_body` needs a `share fn`. Two blocks that write one function are an error that names both, and so is the body of a function with rules on its parameters or a wrapper, which the new body would leave out.

Each name in `code { .. }` means what it means in the file of the block, and what the code does is done by the package that wrote it, with the permissions of that package. A text, a number or a boolean in `$(..)` is a literal. The default value of a parameter is made by the package that declares it. A `code` block of another package is an error, because it would act in the name of this one. Code written cannot have decorators, and no block sees what another one wrote. See [`std.decorators`](handbook/04-standard-library/18b-std-decorators.md).

## 11. Generics, inheritance, and overrides

A decorator expands once on a generic declaration and its constraints. The validated form then specializes normally; it is not expanded per monomorphization.

An inherited, non-overridden method retains its wrapper. A new overriding method — written under the `#override` member marker — does not inherit decorator applications and must reapply desired behavior explicitly.

`#` member markers such as `#override` are a built-in surface, not decorator applications: they are never resolved through `fn dec` lookup, do not participate in expansion, and do not collide with the `@` decorator syntax described here.

## 12. Diagnostics and provenance

Decorators emit `target.error`, `target.warning`, and `target.note` against concrete target or argument spans. They cannot suppress compiler errors. Generated-code diagnostics identify the generated declaration, decorator declaration and application, target, expansion path, actionable source span, and repair when known.

```text
error[E72xx]: generated method `validate` returns the wrong type
  --> src/user.zrk:3:1
   |
 3 | @Validated()
   | ^^^^^^^^^^^^ generated by this application
   = target: class `User`
   = generated return: Boolean
   = required return: Result<Void, ValidationError>
```

## 13. Build effects, requirements, and caching

Decorator expansion is checked and validated before generated code can run.
`.zkinit` has one `requires` list and no `during: build` permission phase.
Requirements declare possible capability needs; they are not consent to perform
an external effect. The current bounded decorator executor has no filesystem,
network, process, clock, randomness, FFI, unsafe, or concurrency operations. If a future
compiler-time API performs a protected effect, it must use the same finite
capability vocabulary and a separately specified explicit operation boundary;
this specification does not imply ambient build access or a build-time grant.

Each project stores validated compile-time intrinsic events under
`.zirk/cache/decorators`. A versioned SHA-256 key covers the compiler and
compile-time API versions, decorator and reachable helper source, typed
arguments, target metadata, project identity, and project-global configuration.
Entries are staged until final semantic rechecking succeeds and published from
a temporary file by rename. On platforms that cannot replace an existing file
with rename, the old entry is removed first, so a concurrent reader can see a
cache miss but never partial JSON. Entries are discarded on errors or
cancellation. Missing, corrupt,
wrong-project, oversized, and unknown-schema entries are cache misses; normal
builder validation and semantic checking still run after a hit. A changed
target invalidates its own entry and semantic dependents. Compile-time code
cannot read environment secrets or other host state; projects must not pass
secret material as source-authored decorator arguments or generated values.

The cache also keeps, of each `program` block, its compiled code and what it
wrote, under a key of everything that the block read. Every entry is
authenticated with a secret of the user, which is in
`~/.local/share/zirk/expansions` and never in the project. An entry that came
with a project from somewhere else, or that something changed, is a cache miss.
When there is nowhere private to keep the secret, nothing is kept.

Initial cache-path measurements and deterministic limits are recorded in
[`docs/benchmarks/decorator-cache-2026-10-31.md`](benchmarks/decorator-cache-2026-10-31.md).

## 14. Runtime behavior and framework generation

Zirk 1.x has no `runtime fn dec`, automatic decorator retention, or `Reflection.decorators(...)`. Runtime needs are met by explicitly generated ordinary typed descriptors or registries. The builder supports `builder.add_descriptor(name, typed_value)` and source-ordered `builder.add_registry_entry(name, typed_value)` on class targets. A registry becomes one immutable public static `List<T>` field and is checked for element-type consistency and API collisions before normal semantic validation.

### Routing and injection

```zirk
@Controller("/users")
class UserController {
    @Get("/:id")
    find(@Path("id") id: UserId, @Inject() service: UserService): Result<User, HttpError> {
        return service.find(id);
    }
}
```

A route parameter is written `:name`, the form `HTTPRouter` reads. Braces are rejected with `E0497`; only the generated OpenAPI document writes `{name}`, as that format requires.

Expansion can generate:

```zirk
HttpRouter.register(
    method: HttpMethod.Get,
    path: "/users/:id",
    handler: UserController::find,
    parameters: [
        HttpParameter.path("id", UserId),
        HttpParameter.inject(UserService),
    ],
);
```

```zirk
@Service()
class UserService {
    init(@Inject() repository: UserRepository) {
        // Parameter target, not a construct target.
    }
}
```

### Validation and serialization

```zirk
class CreateUser {
    @Length(min: 2, max: 100)
    mut name: String;

    @Email()
    @SerializedName("email_address")
    mut email: String;
}
```

Decorators may generate validators and a typed `TypeDescriptor(CreateUser)` containing only required data. NestJS-like modules/controllers, Spring-like services/entities, FastAPI-like handlers, and Angular-like components/directives all fit the five targets. Framework build tools may consume generated API without new language targets.

## 15. Normative exclusions

Zirk 1.x excludes arbitrary AST mutation, general compile-time blocks, automatic override inheritance, implicit compiler bindings, automatic ordering repair, self/circular dependencies, noncontiguous repeatable grouping, silent public conflicts, automatic decorator metadata, and reflection that bypasses visibility, mutability, permissions, or safety.

## 16. Implementation reading order

Read this document first, then the OpenSpec decorator requirements, grammar/compiler/permission specifications, and metaprogramming handbook. If historical examples conflict, this document wins until specialized specifications are synchronized.
