## Decisions

### One contract for guards and interceptors
Both receive the request and what comes next, so `HTTPRouteStep.run(request, next)` serves both, like a middleware. A framework gives each its own shape with a trait that implements `run`.

### Two stages
The owner decided that guards run before the parameters are read, and interceptors after they are valid. The record therefore names its stage: `before` or `around`. With one stage, an interceptor would also run for requests that end in a 400.

### Steps are objects of the application
The compiler resolves a step like any provider and writes the call in the route. There is no search at run time, and a step without a provider does not compile. A step that names an unknown method is an error too: ignoring it could leave a route open.

### Groups belong to the compiler, modules to the framework
The record lists classes and other groups. The compiler follows them and writes one function per route and one list per group, so a route in several groups is written once.

### The routes of a group come through `std.http`
A package cannot name a function that exists only in the application. `HTTPModuleRoutes.of` is an ordinary function of the library, and the compiler replaces the body behind it when the program has groups. It declares `throws Throwable`, because a package is checked before anyone knows what the providers of an application throw.

### Rules in generated codecs
Decorators add their checks to constructors. A generated codec also writes fields after construction, or through its own constructor, so it repeats those checks at the end. A rejected value becomes `JsonConversionError`. A class whose constructors do not throw keeps the code it has today.

### A module lists its providers
The owner chose explicit lists, as in NestJS, over deducing the module from the folder of a file. A class of a module receives what its module has in `providers` and what the modules it imports have in `exports`. A provider belongs to one module: NestJS would silently create one copy per module, and here an application provider is always a single object. The check runs only for programs that serve a module.

### A listed class answers for its contracts
The owner preferred plain classes in `providers` over a `Bind(contract, class)` entry. The compiler knows which classes implement a contract, so listing the class already says which one to use. Only the providers in reach count, and two candidates are an error. A provider that declares the contract itself wins.
