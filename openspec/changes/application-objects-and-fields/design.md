## Context

A package cannot name the classes of the application, and a decorator runs
before the program does. So the compiler, which sees both, writes the code that
joins them, as it already does for routes and providers.

## Decisions

### One object holds the application
`HTTPModuleRoutes.of` creates the application providers and returns only the
routes. A second call for the guards would create every provider again, and a
singleton would stop being one. `HTTPModule.create(module)` creates them once
and keeps them:

- `routes()` gives what `HTTPModuleRoutes.of` gives.
- `step(LoginGuard)` gives an `HTTPModuleStep` that runs the injected class.

The step respects the scope of its class: an `application` one is always the
same object, a `request` one is created for each request and closed after it,
and a `transient` one is created each time.

The steps and the route of one request share its `request` objects: a guard can
write the user in a service that the controller receives. The request keeps
them, because a step runs before the route is known. The first step creates
them and closes them, and a route without steps does it itself.

The step answers for its errors as a route does, so `HTTPRouter.add_step`
receives it directly.

A framework makes its guards and its middleware from `HTTPRouteStep`, so one
operation serves both. An operation that gives any provider by its class was
rejected: its result would need a type that only exists after the program is
expanded, and it would invite looking up services instead of asking for them in
a constructor.

### A step out of reach is an error when the program starts
The compiler does not follow which class reaches `step`, because the call is
inside the package. The error comes before the first request, and names the
class and the module.

### A class decorator fills the fields
`builder.initialize_field(FieldInitializerDescriptor(field, function, arguments))`
makes the constructor call `function(...arguments)` and store the result.

- It is an operation of the class and not of the field, so that `@Config(files)`
  can combine its own arguments with the ones of each `@Env`, which it reads in
  `target.members`.
- The arguments are text. A helper with a single type parameter that it returns
  receives the type of the field, so one helper reads every type.
- What the helper throws is thrown by the constructor, and a provider can
  already throw.
- The value that the field declares is the default: the function returns null to
  keep it. `has_default` tells the decorator whether there is one, to choose a
  function that throws for a missing value.
