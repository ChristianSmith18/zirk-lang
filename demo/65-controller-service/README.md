# Service with a controller class

The routes are methods of `ItemsController`. The generated route table takes
the controller from the provider graph for each request, and its `ItemStore`
from the application. Every value a handler receives is checked first:

- `GET /items` reads two query fields, a header and a cookie. Each has a
  default value or is nullable, so the client can leave it out.
- `GET /items/{id}` reads a number from the path.
- `POST /items` reads a JSON body into the class `NewItem`, through the codec
  the compiler generates for it.

The decorators come from the package in `framework/`. The compiler knows
nothing about them: they only describe routes, parameters, and providers.
`@Controller` reads the `@Get` and `@Post` of its methods and adds its prefix
to their paths.

Run the service, which answers three requests on `127.0.0.1:18765`. The first
run asks for consent to that address:

```sh
zirk install
zirk run .
```

In another terminal:

```sh
curl -i -X POST http://127.0.0.1:18765/items -H 'Content-Type: application/json' -d '{"name":"lamp"}'
curl -i 'http://127.0.0.1:18765/items?limit=5&search=lamp' -b 'theme=dark'
curl -i http://127.0.0.1:18765/items/0
```

They return `201 1 lamp 1`, `200 1 5 lamp - dark`, and `400`, because `id` must
be at least 1. `zirk openapi .` prints the document of the same three routes.
