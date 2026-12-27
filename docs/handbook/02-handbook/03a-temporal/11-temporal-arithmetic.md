# Temporal Arithmetic

Temporal arithmetic distinguishes exact elapsed movement from calendar
movement.

## Exact movement

Duration always means a fixed nanosecond quantity:

```zirk
import { stdout } from std.io;
import { Instant } from std.time;

fn main(): Void {
    inmut instant = Instant.now();
    inmut later = instant + 24h;
    stdout.println(later - instant);
}
main();
```

`Instant` supports exact duration arithmetic. Direct `ZonedDateTime ± Duration`
is not currently exposed; a calendar `TimeShift` can combine a `Period` and an
exact `Duration` with explicit DST policies.

## Calendar movement

`Date ± Period` and `DateTime ± Period` apply years and months first, clamping
the day to the last one of the target month, and then weeks and days:

```zirk
import { stdout } from std.io;
import { Date, Period } from std.time;

fn main(): Void {
    stdout.println(Date(2028, 1, 31) + Period.months(1)); // 2028-02-29
    stdout.println(Date(2028, 2, 29) - Period.years(1)); // 2027-02-28
}
main();
```

For zoned calendar movement, use:

```zirk
import { stdout } from std.io;
import { Period, TimeShift, ZonedDateTime } from std.time;

fn main(): Void {
    match ZonedDateTime.parse("2024-03-09T02:30:00-05:00[America/New_York]") {
        Ok(zoned) => match TimeShift.calendar(Period.days(1), 0ns, "later", "forward") {
            Ok(shift) => match shift.apply_to(zoned) {
                Ok(result) => stdout.println(result.local_datetime.to_iso_string());
                Error(_) => stdout.println("calendar shift failed");
            };
            Error(_) => stdout.println("invalid calendar shift");
        };
        Error(_) => stdout.println("invalid zoned date-time");
    };
}
main();
```

The shift applies the period, resolves a gap or overlap under the supplied
policy, then applies the exact duration. A mismatch or invalid/out-of-range
result is returned as `TimeShiftError`.

## Differences

`Instant - Instant` and `ZonedDateTime - ZonedDateTime` compare absolute points.
`Date - Date` counts exact civil days. `Time - Time` counts forward around the
clock, from 0 up to 24 hours. `DateTime - DateTime` uses local components.
Neither should be mistaken for a zoned elapsed measurement.

Arithmetic returns new immutable values. Overflow and unresolved DST outcomes
are controlled errors. `Date.add_strict(period)` returns an error where `+` would
clamp the day.

---

**Previous:** [← Temporal Composition Matrix](10-composition-matrix.md) · **Next:** [ Temporal Parsing and Formatting](12-parsing-and-formatting.md)
