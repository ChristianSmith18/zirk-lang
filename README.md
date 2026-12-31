<div align="center">

<img src="docs/assets/zirk-clean.svg" alt="Zirk" width="140">

# Zirk

**Simple code. No fine print.**

[Website](https://zirk-lang.org) · [Get started](#get-started) · [Handbook](docs/handbook/README.md) · [Playground](https://zirk-lang.org/playground/) · [Demos](https://github.com/ChristianSmith18/zirk-lang/blob/develop/demo/README.md)

</div>

> [!WARNING]
> **Zirk is in active development and has no stable version yet.** Updates can break code you already wrote. Please don't use it in production.
>
> This page describes the version we are preparing. Some commands and examples, such as `zirk new` and `zirk test`, are not in the public code yet.

Zirk is a general-purpose language that compiles to native programs. Expected errors are in the signature, copies of objects are explicit, and access to files and the network needs your permission.

You may have seen each idea before. Zirk puts them in one language, and says where each one stops:

| What you get | The fine print |
|---|---|
| **It asks first.** The first time a program opens a file or a connection, Zirk asks you about that exact one. | Permissions are not a full sandbox. |
| **Errors in plain sight.** A function that is expected to fail says so in its signature. | Some runtime failures, such as integer overflow, are not declared. |
| **Copies you can see.** Assigning an object shares it. `clone()` makes another one. | Numbers and other values still copy on their own. |
| **Tasks that finish together.** A `concurrent` block ends when all of its tasks do. No `async`, no `await`. | You still design long-running services yourself. |
| **Every core, one word.** `.parallel.map` splits the work and keeps the results in order. | It does not prevent every data race. |
| **Native programs, automatic memory.** People who run your program don't install Zirk. | You don't choose the exact moment memory is freed. |

## A web server that returns JSON

This is the whole program. It uses only the standard library.

```zirk
import { HTTPMethod, HTTPRequest, HTTPResponse, HTTPRouteParameters, HTTPRouter, HTTPServer } from std.http;
import { JSON, JsonConversionError } from std.json;
import { stderr } from std.io;
import { println } from std.io::stdout;

class User {
    id: Int32;
    name: String;

    construct(id: Int32, name: String) {
        this.id = id;
        this.name = name;
    }
}

fn users(request: HTTPRequest, params: HTTPRouteParameters): HTTPResponse {
    inmut people: List<User> = [User(1, "Ada"), User(2, "Grace")];
    try {
        return HTTPResponse.from_json_text(200, JSON.stringify(people));
    } catch JsonConversionError(_) {
        return HTTPResponse.from_json_text(500, "null");
    }
}

inmut router = HTTPRouter();
_ = router.route(HTTPMethod.Get, "/users", users);

match HTTPServer.bind("tcp://127.0.0.1:8080") {
    Ok(listener) => {
        println("http://127.0.0.1:8080/users");
        match router.serve_forever(listener) {
            Ok(_) => println("stopped");
            Error(problem) => stderr.println(problem);
        }
    }
    Error(problem) => stderr.println(problem);
}
```

Zirk projects say what kind of access they need in a `.zkinit` file:

```text
project {
    name: "hello-api";
    version: "0.1.0";
    type: application;
    entry: "main.zrk";
}

requires {
    network.listen;
}
```

That is not a yes. When you run the program, Zirk still asks before it opens the address. After you approve it:

```console
$ curl http://127.0.0.1:8080/users
[{"id":1,"name":"Ada"},{"id":2,"name":"Grace"}]
```

*What it isn't:* a web framework. You get a router and a server, not a project structure.

## Get started

There is no stable release to install yet. Today you build Zirk from source, which needs Rust and LLVM 20.1. On a Mac with Apple silicon and Homebrew:

```sh
brew install llvm@20 lld@20
export LLVM_SYS_201_PREFIX=/opt/homebrew/opt/llvm@20

git clone --branch develop https://github.com/ChristianSmith18/zirk-lang
cd zirk-lang
cargo build --release -p zirk-cli -p zirk-runtime
export PATH="$PWD/target/release:$PATH"
```

For Linux and Windows, follow the [toolchain guide](docs/TOOLCHAIN.md). Then run a demo:

```sh
zirk run demo/01-tipos-y-conversiones.zrk
```

| System | Today |
|---|---|
| macOS on Apple silicon | Build from source. Older [development packages](https://github.com/ChristianSmith18/zirk-lang/tree/develop/releases) exist, but they don't include everything shown here |
| Linux x64 and ARM64 | Build from source |
| Windows x64 | Build from source. Some checks are still missing |

If you only want to look around, the [playground](https://zirk-lang.org/playground/) runs in your browser. It can't use files or the network.

## More examples

Save any of these as `main.zrk` and run `zirk run main.zrk`.

### An error you can't miss

`Result` says the function gives back a number or a reason.

```zirk
import { println } from std.io::stdout;

fn port(text: String): Result<Int32, String> {
    inmut value = Int32.parse(text) ?? 0;
    if value < 1 {
        return Error("{text} is not a port");
    }
    return Ok(value);
}

match port("abc") {
    Ok(value) => println(value);
    Error(problem) => println(problem);
}
```

This prints `abc is not a port`.

### Share it or copy it

```zirk
import { println } from std.io::stdout;

class User {
    name: String;
    construct(name: String) { this.name = name; }
}

inmut ada = User("Ada");
inmut same = ada;
inmut copy = ada.clone();

ada.name = "Grace";

println(same.name);
println(copy.name);
```

This prints `Grace`, then `Ada`. `inmut` keeps the name pointing at the same object. It does not freeze what is inside.

### A permission you can refuse

Add `requires { filesystem.read; }` to the project's `.zkinit`, as in the server above.

```zirk
import { println } from std.io::stdout;
import { File } from std.fs::fs;
import { Path } from std.path::path;

match File.read_text(Path.of("notes.txt"), 65536) {
    Ok(text) => println(text);
    Error(problem) => println("could not read notes.txt");
}
```

If you answer no, the program goes on and prints `could not read notes.txt`. Without a terminal to ask in, the answer is no.

### A terminal tool

It counts the lines it receives.

```zirk
import { println } from std.io::stdout;
import { read_line } from std.io::stdin;

mut lines = 0;
mut line = read_line();
while line != null {
    lines += 1;
    line = read_line();
}
println("{lines} lines");
```

### Two tasks at once

The block ends when both tasks are done, so `a` and `b` are ready on the next line.

```zirk
import { println } from std.io::stdout;

fn load(n: Int32): Int32 {
    Timer.sleep(5ms);
    return n * 10;
}

concurrent {
    inmut a = load(1);
    inmut b = load(2);
}
println(a + b);
```

This prints `30`.

### Every core

```zirk
import { println } from std.io::stdout;

fn weight(n: Int32): Int32 {
    return n * n;
}

inmut sizes: List<Int32> = [1, 2, 3, 4, 5];
inmut squares = sizes.parallel.map((n: Int32): Int32 => weight(n));
println(squares);
```

This prints `[1, 4, 9, 16, 25]`. Take out `parallel` and the result is the same.

## What comes with it

| Area | Included |
|---|---|
| Web and networking | [`std.http`](docs/handbook/04-standard-library/12-std-http.md), [`std.net`](docs/handbook/04-standard-library/11-std-net.md), [`std.json`](docs/handbook/04-standard-library/13-std-json.md) |
| Files and system | [`std.fs`](docs/handbook/04-standard-library/03-std-fs.md), [`std.path`](docs/handbook/04-standard-library/04-std-path.md), [`std.environment`](docs/handbook/04-standard-library/18-std-environment.md), [`std.system`](docs/handbook/04-standard-library/17-std-system.md) |
| Terminal | [`std.io`](docs/handbook/04-standard-library/02-std-io.md), `std.terminal` |
| Data and time | [`std.collections`](docs/handbook/04-standard-library/06-std-collections.md), [`std.time`](docs/handbook/04-standard-library/07-std-time.md) |
| Concurrency | [`std.sync`](docs/handbook/04-standard-library/10-std-sync.md), plus `concurrent`, `parallel`, channels and threads in the language |
| Testing | [`std.testing`](docs/handbook/04-standard-library/15-std-testing.md), with `zirk test` and `zirk bench` |

The `zirk` command also checks, formats and lints code, writes API pages, and manages local dependencies. There is a language server and a [VS Code extension](editors/vscode/README.md).

*Not there yet:* there is no public package registry.

## Speed

Speed is a goal, with the safety checks left on. We will publish results with the stable version, with the machine, the date, the method and the tests Zirk loses.

## Where it is going

- **Being built:** what frameworks need from decorators, `std.process` to run other programs, and faster sorting and object trees.
- **Ideas:** an AI library, GPU support, a public package registry, and a Zirk compiler written in Zirk.

None of this is ready to use. The [feature status](https://github.com/ChristianSmith18/zirk-lang/blob/develop/docs/init/ZIRK_FEATURE_STATUS.md) has the detail.

## Repository

| Directory | Contents |
|---|---|
| [`docs/handbook/`](docs/handbook/README.md) | The handbook: learn Zirk or look something up |
| [`docs/`](docs/) | Language, runtime and library specifications |
| [`demo/`](https://github.com/ChristianSmith18/zirk-lang/blob/develop/demo/README.md) and [`examples/`](https://github.com/ChristianSmith18/zirk-lang/tree/develop/examples) | Programs to read and run |
| [`stdlib/`](https://github.com/ChristianSmith18/zirk-lang/tree/develop/stdlib) | Standard library sources |
| [`crates/`](crates/) | Compiler, runtime, formatter and language server, written in Rust |
| [`editors/`](editors/) | VS Code extension |

## Contributing

Bug reports and questions are welcome in [issues](https://github.com/ChristianSmith18/zirk-lang/issues). Before you send code, read [CONTRIBUTING.md](CONTRIBUTING.md). Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).

## License

Zirk is open source under the [Apache License 2.0 with the LLVM exception](LICENSE). The exception means the parts of Zirk that end up inside your compiled program don't oblige you to ship the Zirk license with it. Third-party components keep their own licenses.
