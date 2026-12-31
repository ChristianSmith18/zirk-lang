## ADDED Requirements

### Requirement: Routes run their steps

The generated table SHALL run each `route_step` of a route in its stage: `before` runs before any parameter is read, and `around` runs around the call to the handler once every parameter is valid. Within a stage, a lower `order` SHALL run first, and between equal ones the steps of the class SHALL run before those of the method. An error thrown by a step that implements `HTTPResponder` SHALL answer with its `to_response()`, and any other SHALL answer 500 without details. A step that has no provider, does not implement `HTTPRouteStep`, or names a method its class does not have SHALL be a compile-time error.

#### Scenario: Guard that refuses

- **WHEN** a `before` step throws an error whose `to_response()` has status 403 and the request also has an invalid parameter
- **THEN** the client receives 403 and the handler does not run

#### Scenario: Interceptor and an invalid parameter

- **WHEN** a request for a route with an `around` step has an invalid parameter
- **THEN** the client receives 400 and the step does not run

### Requirement: Classes group routes

A `route_group` record SHALL name the classes that declare the routes of a group, the groups it imports, the providers it owns and what it exports. The routes of a group SHALL be those of its classes and of every group it reaches, each one once, also when the imports are circular. Importing a class that is not a group SHALL be a compile-time error.

#### Scenario: Class outside the group

- **WHEN** a program asks for the routes of `AppModule`, which does not reach `Hidden`
- **THEN** the result has no route of `Hidden`

### Requirement: Modules own their providers

In a program that serves a group, a class of the group or a step of its routes SHALL receive only providers of that group or exported by a group it imports. A group SHALL be able to export a group it imports. A provider listed by two groups, an export that the group neither owns nor imports, and a provider out of reach SHALL be compile-time errors that name the list to complete.

#### Scenario: Provider that is not exported

- **WHEN** `Users` of `AppModule` receives `Store`, and the imported `StoreModule` owns `Store` without exporting it
- **THEN** the program does not compile, and the help says to add `Store` to the `exports` of `StoreModule`

#### Scenario: Provider shared by two modules

- **WHEN** two modules import the module that exports an application provider
- **THEN** both receive the same object

### Requirement: A request creates what it uses

A request provider SHALL be created the first time the route, one of its steps or another provider asks for it, and at most once for each request. The steps of `before` SHALL run before the class of the handler is created.

#### Scenario: Provider of another route

- **WHEN** a request provider that only `/faulty` uses throws
- **THEN** a request to any other route is answered as usual

### Requirement: Providers can fail

A provider SHALL be able to throw from its constructor or function. For an application provider, the error SHALL reach the code that asks for the routes. For any other scope, it SHALL be answered as an error of the route. The resources of the same scope that were already created SHALL be closed.

#### Scenario: Provider of a request

- **WHEN** a request provider throws an error that is not an `HTTPResponder`
- **THEN** the client receives 500 without details and the server continues

### Requirement: Functions provide contracts

A function SHALL be able to provide a value of a contract, and a class SHALL receive it by naming the contract. Because the lists of a group name classes, a provider of a contract that no group lists SHALL be available to every group.

#### Scenario: Storage behind a contract

- **WHEN** a function provides `Pages` and a controller of a module receives `Pages`
- **THEN** the program compiles and the controller uses the value of the function

### Requirement: Classes answer for contracts

When a class asks for a contract that no provider declares, it SHALL receive the provider whose class implements it, among those its group can receive, or among all of them when the class belongs to no group. Two such providers SHALL be a compile-time error that names both.

#### Scenario: Choosing an implementation

- **WHEN** `Reader` receives the contract `Pages` and its module lists only `MemoryPages`, which implements it
- **THEN** `Reader` receives the `MemoryPages` of the application

#### Scenario: Two implementations

- **WHEN** the module lists `MemoryPages` and `FilePages`, and both implement `Pages`
- **THEN** the program does not compile

### Requirement: Transient providers belong to who asks

A provider of any scope SHALL be able to depend on a transient one, and each class that asks for it SHALL receive its own copy. A transient provider SHALL NOT depend on a request one. Asking for a transient provider that is a `Resource`, from a provider, a route or a step, SHALL be a compile-time error, because nothing would close it.

#### Scenario: Two classes ask for the same transient provider

- **WHEN** a controller and an application service receive the transient class `Stamp`
- **THEN** each one has a different object

### Requirement: Generated codecs apply the rules of attributes

A generated `JSONCodec` SHALL apply `require_nonempty`, `require_min_length` and `require_max_length` to every value it decodes, also in fields with a default. A value that breaks a rule, or that a constructor rejects, SHALL throw `JsonConversionError`.

#### Scenario: Short name in a body

- **WHEN** a route receives `{"name":"a"}` for a class whose `name` requires three characters
- **THEN** the client receives 400
