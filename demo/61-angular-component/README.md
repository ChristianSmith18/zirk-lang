# Angular-like typed component slice

This demo compiles one HTML template against a decorated Zirk component. The
supported subset is `{{ member }}` for public `String` attributes and
`on:event="method"` for public zero-argument `Void` methods. Generated render
and event functions are ordinary checked Zirk code; this demo does not provide
a browser DOM or event loop.

A value is HTML escaped, so `{{ member }}` is accepted only where that is
enough:

- in element text, including `<textarea>` and `<title>`;
- in a quoted `class`, `id`, `title`, `alt`, `value`, `name`, `placeholder`,
  `label`, `for`, `lang`, `role`, `datetime`, `summary`, `data-*`, or `aria-*`
  attribute;
- in a quoted `href`, `src`, `action`, `formaction`, `xlink:href`, `poster`, or
  `cite` attribute, after a literal `https://host/` or `http://host/`. This
  never applies to `script`, `iframe`, `embed`, `object`, `frame`, `link`, or
  `base`, where the URL loads code or changes how other URLs resolve.

Everywhere else is a compile error: unquoted values, tag and attribute names,
`on*`, `style`, `srcdoc`, and other attributes, comments, and the bodies of
`<script>`, `<style>`, and other raw-text elements. Braces in the rest of the
template are ordinary text.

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

The app prints the generated render result, which shows the escaped text and
no event attribute:

```text
<article><h1>Zirk</h1><button >Guardar</button></article>
```
