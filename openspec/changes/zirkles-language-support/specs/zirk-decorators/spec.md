## ADDED Requirements

### Requirement: Decorators read the parameters of members

Each constructor and method in `target.members` SHALL list its parameters in source order, and each parameter SHALL list the decorators applied to it with their evaluated arguments. Arguments SHALL be evaluated only for decorators that read them.

#### Scenario: Constructor injection

- **WHEN** a class decorator reads the members of a class with `construct(private store: Store, @Named("audit") log: Log)`
- **THEN** the constructor lists `store` of type `Store` and `log` of type `Log`, and `log` lists `Named` with the value `audit`

### Requirement: Decorators declare families

A decorator MAY declare with `implements` one or more visible contracts that have no methods, properties, or type parameters. Any other name SHALL be a compile-time error. Decorator metadata SHALL list every family, inherited ones included, with its declared name and package, and SHALL be the same for a decorator from a source package or an artifact.

#### Scenario: Family inherited through a contract

- **WHEN** `Get` implements `RouteDecorator`, which implements `ZirklesDecorator`
- **THEN** a class decorator that reads `Get` on a method sees both families

#### Scenario: Contract with methods

- **WHEN** a decorator implements a contract that requires a method
- **THEN** compilation fails at that name and explains that a family has no members

### Requirement: Decorators are imported from the modules of a package

A shared decorator in a module that a package publishes with `share mod` SHALL be importable from that module, like any other shared declaration.

#### Scenario: Decorator in a module

- **WHEN** a package publishes `share mod routing from "./routing"`, and an application writes `import { Get } from zirkles::routing`
- **THEN** `@Get` resolves, from the source package and from its artifact

### Requirement: Routes accept the QUERY method

A route descriptor SHALL accept `QUERY` as its method. The API document SHALL declare a version that describes it.

#### Scenario: Search route

- **WHEN** a decorator emits a route with the method `QUERY`
- **THEN** the generated table registers it and `zirk openapi` lists it under its path

### Requirement: Routes convert the value a handler returns

The generated table SHALL answer a class or a list of a class as JSON with status 200, `String` as text with status 200, `Void` with status 204, and `HTTPResponse` unchanged. A class SHALL be written by its `JSONCodec` when it has one, and otherwise by its public fields, only when they cannot show more than its type declares. Any other type SHALL be a compile-time error at the route.

#### Scenario: Route that returns a class

- **WHEN** a handler returns `Item`
- **THEN** the client receives its public fields as JSON

#### Scenario: Subclass with more fields

- **WHEN** a handler returns `User`, which has no codec, and `Admin` extends it with another public field
- **THEN** compilation fails at the route and asks for a codec or an `HTTPResponse`

### Requirement: Errors choose their answer

A thrown error that implements `HTTPResponder` SHALL answer with its `to_response()`, unless the route maps that error. An error SHALL be tried before the class it extends. Any other error SHALL answer 500 without details.

#### Scenario: Not found

- **WHEN** a handler throws `NotFoundException`, whose `to_response()` has status 404
- **THEN** the client receives that response

### Requirement: Promoted parameters are parameters and fields

A decorator on a `construct` parameter that declares a field SHALL run its `parameter` target and its `attribute` target, or the only one it has. The rules of the `attribute` target SHALL guard the field as they do for a field written in the class. A decorator with neither target SHALL be a compile-time error.

#### Scenario: Length rule on a promoted parameter

- **WHEN** a class declares `construct(@Length(3, 40) public name: String)`, and `Length` has both targets
- **THEN** building it with `"la"`, or reading it from JSON, fails with `InvalidArgumentError` or `JsonConversionError`

### Requirement: A framework can write rejections

A generated route that cannot use a value of the request SHALL answer with what `HTTPRouter.on_rejection` returns, when it is set, and with its short text otherwise. The function MUST receive the status, the source, the name and every failed rule of `std.data`. It MUST NOT receive the message of any other error.

#### Scenario: Two rules fail in a body

- **WHEN** a body does not follow the rules of two fields
- **THEN** the function receives both, in the order of the fields of the class

#### Scenario: A codec written by hand fails

- **WHEN** the codec of a body throws an error with a message
- **THEN** the function receives no issue and not that message

#### Scenario: The server refuses a body for its size

- **WHEN** a body is over the limit of the server and the router has `on_rejection`
- **THEN** the middleware receives the request without its body, and the function writes the answer with the status 413

### Requirement: An application can be tested without a server

`HTTPRequest.create` SHALL make a request that `HTTPRouter.dispatch` accepts, and MUST refuse a target, a body or a `QUERY` that the server would refuse. `HTTPModule.service` SHALL return the application object of a class, the same one that the routes receive, and MUST throw `InvalidArgumentError` when there is none.

#### Scenario: Request in memory

- **WHEN** a program dispatches a request made with `HTTPRequest.create`
- **THEN** it receives the answer that a client would, without a listener or a permission

#### Scenario: Object of an imported module

- **WHEN** a program asks for a provider that an imported module does not export
- **THEN** it receives the object that the routes of that module use

### Requirement: A route declares its answer

A `RouteDescriptor` SHALL accept the status and the headers of what its handler returns. The status MUST be from 200 through 399, and one without content MUST NOT go with text or JSON. An `HTTPResponse` that the handler returns keeps its status and the headers it already has. An error or a rejection MUST NOT receive them.

#### Scenario: Created

- **WHEN** a route declares the status `201` and its handler returns an object
- **THEN** the answer has 201 and the JSON of the object, and OpenAPI names 201

#### Scenario: Status of a failure

- **WHEN** a route declares the status `404`
- **THEN** the program does not compile, and the error names the route

### Requirement: A parameter of a route can be the request

A generated route SHALL give a parameter the request, the address of the client, an object created for the request, or the fields of a form, as its binding says. A form MUST be read as the class of the parameter with the rules of its fields.

#### Scenario: Rule of a form

- **WHEN** a form has the field `amount` as `0` and the class asks for at least 1
- **THEN** the request is rejected with the name of the field and the rule

#### Scenario: Another kind of body

- **WHEN** a route that reads a form receives JSON
- **THEN** it answers 415

### Requirement: A parameter can change the answer

A `created` parameter whose class implements `HTTPResponseEditor` SHALL receive the response that the route made, and the route MUST send the one that it returns. It MUST NOT receive a response that the handler returned, an error or a rejection.

#### Scenario: Status chosen in the handler

- **WHEN** a handler sets 201 in that object and returns a class
- **THEN** the answer has 201 and the JSON of the class

#### Scenario: Handler without a result

- **WHEN** a `Void` handler prepares a response in that object
- **THEN** the client receives it, and a handler that prepares none answers 204

### Requirement: Rules go before the steps around a call

The rules of the parameters of a handler SHALL run before the `"around"` steps of its route, and a request that does not follow them MUST NOT reach those steps.

#### Scenario: Parameter below its minimum

- **WHEN** a route with an `"around"` step receives `1` for a parameter with `@Min(2)`
- **THEN** it answers 400 and the step does not run

### Requirement: Cases of enums and aliases in a route

The argument of another decorator SHALL give, for the case of an enum without associated values, the value that the case declares, or its name when it declares none. An alias in the type of a route parameter SHALL count as the type that it names.

#### Scenario: Status by name

- **WHEN** a route has `@Status(HTTPStatus.Accepted)` and its controller reads that argument
- **THEN** it reads `202`

#### Scenario: Another name for the request

- **WHEN** a program declares `type Request = HTTPRequest` and a handler takes the request as `Request`
- **THEN** the handler receives the request

### Requirement: A decorator of a method knows its class

`target.owner_decorators` SHALL list the decorators of the class that declares the method, so that a decorator can refuse a method of another class.

#### Scenario: Route outside a controller

- **WHEN** a decorator of a route reports an error because its class has no controller decorator
- **THEN** the program does not compile, and the error is at the method

### Requirement: A test replaces an object of an application

`HTTPModule.create` SHALL accept an object for a class of its `providers`, and the class that it replaces MUST NOT be created. An object that replaces nothing MUST throw `InvalidArgumentError`.

#### Scenario: Clock of a test

- **WHEN** a test gives an object of a class that extends `Clock` for `Clock`
- **THEN** every object that needs `Clock` receives it

### Requirement: A step knows the route of its request
`HTTPRequest.route` SHALL give a step the method, the declared path and the `route_metadata` of the route that answers the request, and null until the router chooses one. What a method says under a name SHALL replace what its class says. Two records of the same target with one name SHALL be an error. A step that passes on another request MUST NOT lose the route.

#### Scenario: A guard reads roles
- **WHEN** a route has the roles `Reader` and `Admin` and the request has neither
- **THEN** a guard of the whole application refuses it before its parameters are read

#### Scenario: A program without modules
- **WHEN** a route of a program without modules has `route_metadata`
- **THEN** its steps read it in the same way

### Requirement: An application adds steps to every route
`HTTPRouter.add_route_step` SHALL run a step in every route, before its parameters are read or around its handler once they are valid, and not when no route answers.

#### Scenario: A rejected request
- **WHEN** a parameter is not valid
- **THEN** the steps around the handlers do not run

### Requirement: A module can carry its API document
A `route_document` record on a module SHALL put in the program the OpenAPI document of the routes that the module reaches. No route SHALL serve it by itself.

#### Scenario: A module that does not ask for it
- **WHEN** a module has no `route_document`
- **THEN** `HTTPModule.document` returns null and the program does not contain the document

### Requirement: Fields read together fail together
The fields of a class whose initializers name the same `together` function SHALL all be read before any of them gets its value, and the constructor SHALL throw the one error that the function makes of all that failed.

#### Scenario: Several variables are missing
- **WHEN** three fields of a configuration cannot be read
- **THEN** the constructor throws one error that can name the three

### Requirement: A parameter can be the body as it was sent
The binding `body` SHALL give a `String` or an `Array<Byte>` with the body of any media type. Text that is not UTF-8 SHALL be rejected.

#### Scenario: The signature of a message
- **WHEN** a route receives JSON in a parameter `Array<Byte>` with the binding `body`
- **THEN** it gets the same bytes that the client sent

### Requirement: The OpenAPI document follows the JSON of a class

The OpenAPI document SHALL give the fields of a class the names, and only the fields, that its generated codec reads and writes. When the form that is read differs from the one that is written, the document SHALL have a component for each.

#### Scenario: A field only for the answer

- **WHEN** a body class has a renamed field, an ignored field and a method marked as output only
- **THEN** the component of the answer has the new name and the method, the component of the body has the new name without the method, and neither has the ignored field

### Requirement: A decorator reads the other decorators of its target

`target.decorators` SHALL list the decorators applied to the target, in source order, with the same fields as `member.decorators`. Reading it SHALL NOT read the arguments of the decorators of the members.

#### Scenario: Roles on a controller

- **WHEN** a class has `@Controller` and `@Roles(Role.Admin)`
- **THEN** `@Controller` finds `Roles` and its values in `target.decorators`

### Requirement: A body can be optional or a list

A `json_body`, `form_body` or `body` parameter with a nullable type SHALL be null when the request has no body, and one with a default value SHALL have it. A body that is present MUST be read as a required one. A `json_body` SHALL accept a list of a class, of text, of numbers or of `Boolean`.

#### Scenario: No body

- **WHEN** a route with `data: NewItem?` receives a request without a body
- **THEN** the handler receives null

#### Scenario: A wrong body where it is optional

- **WHEN** the same route receives `{`
- **THEN** it answers 400 without calling the handler

#### Scenario: A list with two wrong items

- **WHEN** a `List<NewItem>` receives items whose second and third have errors
- **THEN** the rejection has the issues of both, with paths that start with `[1]` and `[2]`

### Requirement: A rejected body names its fields

The rejection of a JSON body or a form SHALL have an issue for each field that is missing, has another type or is out of range, with its path from the start of the body and what it has to be. It MUST NOT have the value that was sent.

#### Scenario: A nested field with another type

- **WHEN** `place.zip` has to be an integer and the body has a text there
- **THEN** the issue has the path `place.zip`, the rule `Type` and `must be an integer`

### Requirement: A route says where the files of its form are

The binding `form_file_on_disk` SHALL give files that are in temporary files while the request lasts, and `form_file_live` one file that the handler reads while it arrives. The metadata `http.body_limit` SHALL replace, for its route, the largest body of the server. A limit above 16 MiB MUST be refused when the program compiles if the whole body is in memory, and so MUST a second live file.

#### Scenario: A large file on disk

- **WHEN** a route has `http.body_limit` of 2 GiB and a file with `form_file_on_disk`, and the client sends 2 GiB
- **THEN** the handler has the path and the size of the file, and the memory of the server does not grow with it

#### Scenario: A guard refuses an upload

- **WHEN** a `"before"` step answers by itself
- **THEN** the body is not received

### Requirement: A parameter can be the files of a form

The binding `form_file` SHALL give the files of a `multipart/form-data` body with one name: exactly one, one or null, or a list, as the type of the parameter says. `form_body` SHALL read the parts of the same body that are not files. Several parameters MUST share one reading of the body.

#### Scenario: A file and the data of its form

- **WHEN** a route has a file, a list of files and a class with `form_body`, and the client sends all in one form
- **THEN** each parameter has its part

#### Scenario: Two files where one is expected

- **WHEN** the client sends two files with the name of a parameter that is not a list
- **THEN** the route answers 400, and the rejection names the field

### Requirement: An answer has the names of enums

A route that answers a class with a field of an enum without values SHALL write the name of its case, which is the text that a body has for it.

#### Scenario: The same object comes back

- **WHEN** a client sends `"color":"Green"` and the route returns the object
- **THEN** the answer has `"color":"Green"`
