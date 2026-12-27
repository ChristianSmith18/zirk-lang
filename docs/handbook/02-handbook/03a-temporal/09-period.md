# Period

`Period` is a calendar displacement expressed in years, months, weeks and days.
It does not have an exact nanosecond length until applied to calendar/zone
context.

```zirk
import { stdout } from std.io;
import { Period } from std.time;

fn main(): Void {
    stdout.println(Period.years(1).to_iso_string());
    stdout.println(Period.months(2).to_iso_string());
    stdout.println(Period.days(10).to_iso_string());
    match Period.parse("P1Y2M3D") {
        Ok(value) => stdout.println(value.to_iso_string());
        Error(_) => stdout.println("invalid period");
    };
}
main();
```

The currently delivered immutable value surface supports construction,
component access, strict ISO parsing, canonical ISO formatting, addition to and
subtraction from `Date` and `DateTime`, composition, scaling, and the exact
length from a given start. Periods have no ordering.

`p + q`, `p - q`, `-p`, and `p * n` (or `n * p`) work component by component:
months never turn into years, and days never turn into weeks. A component that
leaves the `Int32` range throws `ArithmeticOverflowError`.

`p.to_duration(start, zone, overlap, gap)` measures the period from the local
time `start` in `zone`, so the answer includes month lengths and clock changes:

```zirk
import { stdout } from std.io;
import { Period, TimeZone } from std.time;

fn main(): Void {
    inmut start = DateTime(Date(2028, 2, 1), Time(0, 0));
    match Period.months(1).to_duration(start, TimeZone.UTC, "reject", "reject") {
        Ok(length) => { stdout.println(length.total_days()); } // 29
        Error(_) => { stdout.println("unresolved local time"); }
    };
}
main();
```

## API

A calendar displacement in years, months, weeks, and days — no exact length
until applied to a calendar/zone context.

### Properties

| Member | Type | Description | Status |
| --- | --- | --- | --- |
| `years` | `Int32` | Year component | implemented |
| `months` | `Int32` | Month component | implemented |
| `weeks` | `Int32` | Week component | implemented |
| `days` | `Int32` | Day component | implemented |

### Methods

| Signature | Returns | Description | Status |
| --- | --- | --- | --- |
| `Period(years:, months:, weeks:, days:)` | `Period` | Component construction | implemented |
| `Period.years(n)` / `.months(n)` / `.weeks(n)` / `.days(n)` | `Period` | Single-component constructors | implemented |
| `Period.parse(text)` | `Result<Period, ParseError>` | ISO 8601 period input | implemented |
| `p.to_iso_string()` | `String` | ISO rendering; `p.to_string()` and direct printing are not available | implemented |
| `p + q` / `p - q` / `-p` / `p * n` | `Period` | Component-wise composition and scaling | implemented |
| `p.to_duration(start, zone, overlap, gap)` | `Result<Duration, LocaleError>` | Exact length from a local start in a zone | implemented |

### Examples

```zirk
import { stdout } from std.io;
import { Period } from std.time;

fn main(): Void {
    inmut period = Period.days(10);
    stdout.println(period.to_iso_string());
    match Period.parse("P1Y2M3D") {
        Ok(parsed) => stdout.println(parsed.to_iso_string());
        Error(_) => stdout.println("invalid period");
    };
}
main();
```

---

**Previous:** [← Duration](08-duration.md) · **Next:** [ Temporal Composition Matrix](10-composition-matrix.md)
