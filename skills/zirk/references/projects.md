# Projects and permissions

## Layout

A project is a directory with `.zkinit`. The default entry of an application is
`src/main.zrk`.

<!-- zirk:fragment -->
```text
shop/
  .zkinit
  src/main.zrk
  src/domain/price.zrk
```

<!-- zirk:fragment -->
```text
project {
    name: "shop";
    version: "0.1.0";
    type: application;
    entry: "src/main.zrk";
}

requires {
    environment.read;
}
```

`zirk check shop`, `zirk run shop`, and `zirk api shop` take the directory.
`zirk init -y` writes a default manifest. Inside a project, files import each
other by relative path:

<!-- zirk:file domain/price.zrk -->
```zirk
share fn total(cents: Int32, quantity: Int32): Int32 {
    return cents * quantity;
}
```

<!-- zirk:run -->
```zirk
import { total } from "./domain/price";
import { println } from std.io::stdout;

println(total(250, 4));
```

<!-- zirk:output -->
```text
1000
```

## Tests

`zirk new shop` creates a project with a test. Unit tests are functions marked
`@test` in a `.spec.zrk` file next to the code. Run `zirk test` inside the
project; it lists each test and exits with an error if one fails.

<!-- zirk:fragment -->
```zirk
import { assert } from std.testing;
import { total } from "./price";

@test
fn multiplies_the_price(): Void {
    assert.equal(total(250, 4), 1000);
}
```

Other assertions: `not_equal`, `is_true`, `is_false`, `is_null`, `contains`,
`length`, `is_ok`, `is_error`, and
`assert.throws<Overdrawn>((): Void => { ... })`.

## Permissions

`requires` lists kinds of operation: `filesystem.read`, `filesystem.write`,
`filesystem.metadata`, `environment.read`, `network.connect`. A declaration is
not consent. Consent belongs to the user, is given at run time for one exact
resource (a file path, a variable name, a network origin), and is stored outside
the project. `zirk permissions inspect shop` shows what is declared and saved.

Without a terminal nothing is asked: the operation is denied, a line beginning
`zirk warning: attempted but denied` goes to standard error, and the call
returns an `Error`. Do not work around a denial. Tell the user which resource
the program needs.

This program runs the same whether or not the variable exists, because nothing
has consented to reading it:

<!-- zirk:run -->
```zirk
import { println } from std.io::stdout;
import { Env } from std.environment;
import { File } from std.fs::fs;
import { Path } from std.path::path;

println(Env.get("APP_MODE") ?? "development");

match File.read_text(Path.of("settings.txt"), 1024) {
    Ok(text) => println(text);
    Error(problem) => println("could not read settings");
}
```

<!-- zirk:output -->
```text
development
could not read settings
```

`Env.get<Int32>("WORKERS")` parses the value. `File.read_text` takes a maximum
size in bytes. Use `zirk api std.fs File` and `zirk api std.environment` for the
rest.
