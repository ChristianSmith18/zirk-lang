# Angular-like typed component slice

This demo compiles one HTML template against a decorated Zirk component. The
supported subset is `{{ member }}` for public `String` attributes and
`on:event="method"` for public zero-argument `Void` methods. Generated render
and event functions are ordinary checked Zirk code; this demo does not provide
a browser DOM or event loop.

From `demo/61-angular-component`, build the component package, then consume
the generated renderer from its source-free package artifact. These commands
rebuild the package and lock metadata from the checked-in sources:

```sh
zirk install
zirk package create --output component.zpkg
cd ../app
zirk install
zirk run .
```

The app compares the generated render result with the expected HTML and throws
if any text escaping or event-attribute removal changes it. Successful output:

```text
<article><h1>Zirk</h1><button>Guardar</button></article>
```
