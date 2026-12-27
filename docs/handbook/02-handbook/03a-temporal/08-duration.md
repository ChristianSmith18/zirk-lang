# Duration

`Duration` is a signed, exact, oriented timeline quantity with nanosecond
precision and conceptual `Int128` range. Positive values move forward; negative
values move backward.

## Literals and construction

```zirk
import { stdout } from std.io;
import { Duration } from std.time;

fn main(): Void {
    inmut timeout: Duration = 90s;
    stdout.println(10ns);
    stdout.println(10us);
    stdout.println(500ms);
    stdout.println(5s);
    stdout.println(5m);
    stdout.println(2h);
    stdout.println(1d);
    stdout.println(2w);
    stdout.println(timeout);
}
main();
```

Supported suffixes are `ns`, `us`, `ms`, `s`, `m`, `h`, `d` and `w`. Days are
exactly 24 hours and weeks exactly 7 days. Months/years belong to `Period`
because their elapsed length depends on calendar context.

`Duration(...)` also takes any of the named components `weeks`, `days`,
`hours`, `minutes`, `seconds`, `milliseconds`, `microseconds`, and
`nanoseconds`, each at most once and each an integer. Signs may be mixed, and
`Duration()` is zero. A total outside the range throws
`ArithmeticOverflowError`.

`Duration.parse(text)` reads the compact form (`1h30m`, `-1h 30m`, `1.5s`, with
units in descending order) and the ISO 8601 time form (`PT1H30M`, `-P1DT2H`,
`P2W`). Both accept a leading sign, and only the last component may have a
fraction, which must be a whole number of nanoseconds. Calendar units (years
and months), repeated or unordered units, and totals outside the range return a
`ParseError`. The output of `to_string()` and `to_iso_string()` parses back to
the same value.

```zirk
import { stdout } from std.io;
import { Duration } from std.time;

fn main(): Void {
    stdout.println(Duration(hours: 1, minutes: -30));
    match Duration.parse("PT1H30M") {
        Ok(value) => { stdout.println(value); }
        Error(_) => { stdout.println("invalid duration"); }
    };
}
main();
```

## Signed differences

```zirk
import { stdout } from std.io;
import { Instant } from std.time;

fn main(): Void {
    inmut deadline = Instant.now() + 2s;
    inmut remaining = deadline - Instant.now();
    if remaining.is_negative() {
        stdout.println("expired {remaining.abs()} ago");
    } else {
        stdout.println("time remains");
    }
}
main();
```

Signed values preserve `a - b == -(b - a)`. APIs representing forward waits,
such as `task.sleep`, reject negative input even though Duration itself supports
it.

## Components and totals

Normalized `days`, `hours`, `minutes`, `seconds`, `milliseconds`,
`microseconds`, and `nanoseconds` are components. For 26h15m, `days == 1`,
`hours == 2`, `minutes == 15`.

`total_weeks()` through `total_nanoseconds()` report the complete quantity and
may return Float (`90m.total_hours() == 1.5`). `whole_hours()` and analogous
whole-unit methods truncate toward zero and return integers.

## Operators

Duration supports unary sign; Duration addition/subtraction; multiplication by
an integer or Float scalar in either appropriate order; division by scalar;
Duration/Duration ratio returning Float; equality/order; and compound
assignments. `Duration % Duration` is the remainder, with the sign of the left
operand; a zero divisor throws `DivisionByZeroError`.

```zirk
import { stdout } from std.io;

fn main(): Void {
    stdout.println(2h + 30m);
    stdout.println(3 * 2h);
    stdout.println(3h / 2);
    stdout.println(3h / 30m);
}
main();
```

Zero division, non-finite scalar, precision/range loss and overflow are
controlled errors.

## API

A signed, exact, oriented timeline quantity with nanosecond precision and
conceptual `Int128` range. Days are exactly 24h, weeks exactly 7d; months and
years belong to `Period`.

### Properties

| Member | Type | Description | Status |
| --- | --- | --- | --- |
| `days` | `Int64` | Normalized day component | implemented |
| `hours` | `Int32` | Hour component (0–23) | implemented |
| `minutes` | `Int32` | Minute component (0–59) | implemented |
| `seconds` | `Int32` | Second component (0–59) | implemented |
| `milliseconds` | `Int32` | Millisecond component (0–999) | implemented |
| `microseconds` | `Int32` | Microsecond component (0–999) | implemented |
| `nanoseconds` | `Int32` | Nanosecond component (0–999) | implemented |

### Methods

| Signature | Returns | Description | Status |
| --- | --- | --- | --- |
| `Duration.ZERO` | `Duration` | The zero duration | implemented |
| `Duration(hours:, minutes:, seconds:, …)` | `Duration` | Named-component construction | implemented |
| `Duration.parse(text)` | `Result<Duration, ParseError>` | Compact or ISO 8601 input | implemented |
| `d.abs()` | `Duration` | Magnitude | implemented |
| `d.sign()` | `Int32` | `-1`, `0`, `1` | implemented |
| `d.is_zero()` / `is_positive()` / `is_negative()` | `Boolean` | Sign tests | implemented |
| `d.min(other)` / `d.max(other)` / `d.clamp(lo, hi)` | `Duration` | Bounds; `clamp` throws `InvalidArgumentError` when `lo > hi` | implemented |
| `d.total_weeks()` … `d.total_nanoseconds()` | `Float` | Complete quantity; may be fractional | implemented |
| `d.whole_weeks()` … `d.whole_nanoseconds()` | integer | Truncated-toward-zero whole units | implemented |
| `d.round(unit)` / `floor(unit)` / `ceil(unit)` / `truncate(unit)` | `Duration` | Rounding to a multiple of `unit`, itself a `Duration` such as `1h` | implemented |
| `d.format(template)` | `String` | Typed-template presentation | implemented |
| `d.humanize()` / `d.humanize(max_units)` | `String` | Readable form with English unit abbreviations | implemented |
| `d.humanize(locale, max_units)` | `String` | Localized unit names and plural forms; an unsupported locale throws `LocaleError` | implemented |
| `d.humanize_locale(locale, max_units)` | `Result<String, LocaleError>` | The same text, with the locale failure as a value | implemented |
| `d.to_iso_string()` | `String` | ISO 8601 duration | implemented |
| `d.to_string()` | `String` | Human-readable default used by `stdout.println` | implemented |

Operators: unary sign; `Duration ± Duration`; `×`/`÷` by integer or Float
scalar in either appropriate order; `Duration / Duration → Float`;
`Duration % Duration`; equality/order; compound assignment. Zero division,
non-finite scalar, precision/range loss, and overflow are controlled errors.

> **Status note:** literals, the operator set, sign tests, `abs()`, `sign()`,
> component properties, `total_*`/`whole_*`, rounding and printing are delivered.
> All `Duration` construction, parsing, and formatting members are delivered.

### Examples

```zirk
import { stdout } from std.io;
import { Duration, Instant } from std.time;

fn main(): Void {
    inmut elapsed: Duration = 26h + 15m;
    stdout.println(elapsed.days);
    stdout.println(elapsed.hours);
    stdout.println(elapsed.minutes);
}
main();
```

## Printing

A `Duration` value prints through `to_string()`:

```zirk
import { stdout } from std.io;

fn main(): Void {
    inmut timeout = 90s;
    stdout.println(timeout); // 1.5m
    stdout.println("wait {timeout}");
}
main();
```

`format(template)` replaces `%w`, `%d`, `%h`, `%m`, `%s`, `%ms`, `%us`, and `%ns`
with the components of the magnitude and `%%` with a percent sign; a negative
value gets a leading `-`, and other text is kept. `humanize()` produces a readable string
with English unit abbreviations. With a locale, it uses that locale's unit
names, plural rules, and number formatting from the bundled CLDR 49 data, for
the locales that civil formatting supports:

```zirk
import { stdout } from std.io;

fn main(): Void {
    inmut wait = 1h + 2m;
    stdout.println(wait.humanize()); // 1h 2m
    stdout.println(wait.humanize("es", 0)); // 1 hora y 2 minutos
    match wait.humanize_locale("ru", 0) {
        Ok(text) => { stdout.println(text); } // 1 час 2 минуты
        Error(_) => { stdout.println("unsupported locale"); }
    };
}
main();
```

`max_units` keeps that many of the largest units; `0` keeps all of them.
`to_iso_string()` returns the ISO 8601 duration form.

---

**Previous:** [← ZonedDateTime](07-zoned-date-time.md) · **Next:** [ Period](09-period.md)
