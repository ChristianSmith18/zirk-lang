# `std.time`

`std.time` separates civil values, timeline instants, exact durations, calendar
periods and clock sources. Every value is immutable; transformations return new
values. The detailed arithmetic contract belongs to the temporal-type chapters.

> **Implementation status:** `Duration` literals, arithmetic, comparison,
> `Timer`, `Timer.sleep`, `Timer.after`, `Timer.every`, and the civil `Date`,
> `Time`, and `DateTime` types are delivered. `Instant` is partially delivered:
> RFC 3339 parsing, Unix seconds/milliseconds/nanoseconds factories, UTC
> rendering, exact Unix-unit properties, ordering, exact `Duration` arithmetic,
> and native `Instant.now()`
> work in native execution. The browser interpreter denies ambient clock
> access. `TimeZone` parsing, canonical identifiers, database version, local
> projection, and instant-specific offset/DST/abbreviation queries are available
> for pinned IANA names and fixed offsets. `ZonedDateTime` supports checked zoned
> parsing, conversion from `Instant`, instant-preserving zone changes, local
> projection, and instant comparison. `Date`, `Time`, and `DateTime` expose
> explicit-locale formatting with bundled ICU4X 2.4.0 / CLDR 49 data; `DateTime`
> can resolve local time into a zone with explicit overlap/gap policies and
> format that local time. Both local-time APIs return `LocaleError` for invalid
> policies, ambiguous times, or nonexistent times. `Period` exposes constructors,
> component access, ISO parsing, and formatting. `TimeShift` exposes clock and
> calendar forms, nullable form-specific fields, and ordered application to a
> `ZonedDateTime`; native/interpreter behavior has local parity evidence. The
> supported-host temporal matrix is still open. The examples below describe the
> target contract wherever the listed API is not marked as delivered.

## Getting the current time

Temporal types provide the civil and timeline APIs:

```zirk
inmut instant = Instant.now(); // Clock.system
inmut date = Date.today();
inmut time = Time.now_local();
inmut current = DateTime.now_local();
```

`Time` is only a time-of-day value, so it does not silently guess a zone.
Each of these constructors, and `Time.now_utc` and `DateTime.now_utc`, also
accepts a `Clock` argument.
`Instant.now()` is available in native execution. Browser interpretation
denies host-clock access. `Date.today()`, `Time.now_local()`, and
`DateTime.now_local()` use the native host clock and local zone.

## Clocks

A `Clock` is a source of wall-clock time: `now()` returns an `Instant`, and
`utc_offset(at)` returns how far its local civil time is ahead of UTC.
`Clock.system` reads the host. `ManualClock(start, zone)` starts at an instant
and changes only through `set` and `advance`; its local zone is UTC unless one
is given, so it never reads the host, and it works in the browser. A program can
also extend `Clock`.

```zirk
import { stdout } from std.io;
import { ManualClock } from std.time;

fn main(): Void {
    match Instant.parse("2026-12-31T23:30:00Z") {
        Ok(start) => {
            inmut clock = ManualClock(start);
            clock.advance(1h);
            stdout.println(Instant.now(clock)); // 2027-01-01T00:30:00+00:00
            stdout.println(Date.today(clock)); // 2027-01-01
        }
        Error(_) => { stdout.println("invalid instant"); }
    };
}
main();
```

`Clock.monotonic` produces `MonotonicInstant` readings for elapsed measurement,
timeouts and benchmarks; wall-clock corrections cannot make it run backward.
Readings can be compared and subtracted from each other, giving a `Duration`,
and cannot be mixed with `Instant`. `measure` runs a callback and returns a
`Measurement<T>` with its `value` and `elapsed` time; an exception from the
callback reaches the caller.

```zirk
import { stdout } from std.io;
import { Clock, Measurement } from std.time;

fn main(): Void {
    inmut measured: Measurement<Int32> = Clock.monotonic.measure((): Int32 => 41 + 1);
    stdout.println(measured.value);
    stdout.println(measured.elapsed >= 0s);
}
main();
```

## Instants, zones and parsing

The delivered `Instant` factories take signed Unix seconds, milliseconds, or
nanoseconds and return `Result<Instant, ArithmeticOverflowError>`. Equivalent
timestamps in different units identify the same instant; nanoseconds retain
their exact precision.

```zirk
import { stdout } from std.io;

fn main(): Void {
    match Instant.from_unix_seconds(0) {
        Ok(epoch) => stdout.println(epoch);
        Error(_) => stdout.println("timestamp out of range");
    };
    match Instant.from_unix_nanoseconds(1500000000) {
        Ok(value) => stdout.println(value);
        Error(_) => stdout.println("timestamp out of range");
    };
}
main();
```

`DateTime.format_locale_in_zone(zone, locale, style, overlap, gap)` takes the
zone as text, a versioned IANA name or an explicit fixed offset, with a BCP 47 locale, and one of
`short`, `medium`, `long`, or `full`. The overlap policy is `reject`, `earlier`,
or `later`; the gap policy is `reject`, `forward`, or `backward`. Invalid,
ambiguous, and nonexistent local times return a `LocaleError` result instead
of silently choosing a value. Names and offset text use bundled ICU4X 2.4.0 /
CLDR 49 data, independent of the host locale. Pattern parsing is available for
`Date`, `Time`, and `DateTime`. `TimeZone.parse` accepts IANA identifiers, `UTC`/`Z`, and fixed
offsets in `±HH:MM[:SS]` form. It canonicalizes IANA aliases and exposes
`canonical_identifier`, `offset_seconds_at(instant)`, `is_dst_at(instant)`,
`abbreviation_at(instant)`, and `local_datetime_at(instant)`. Its
`database_version()` method reports the pinned IANA rules. `ZonedDateTime.parse`
checks an RFC 3339 offset against its bracketed zone. `ZonedDateTime.from_instant`
and `Instant.in_zone` project an instant; `with_zone` preserves it while
changing the view. Its properties expose the instant, zone, local `DateTime`,
offset, DST state, and abbreviation. `Period` exposes calendar component
construction, ISO parsing, and ISO output. `TimeShift` is one tagged type:
clock shifts from `Time ± Duration` retain the wrapped time and signed day
offset, while calendar shifts apply a `Period`, resolve DST with explicit
policies, and then apply exact elapsed time. The inactive form's fields are
null. A local `DateTime.in_zone` requires
`reject`, `earlier`, or `later` for overlap handling and `reject`, `forward`,
or `backward` for gap handling.

## Duration and calendar arithmetic

`Duration` is signed exact elapsed time; `Period` is calendar-relative years,
months, weeks and days. They do not convert implicitly. Differences may produce
negative durations, while timer sleep and interval construction require a
non-negative duration. Overflow, ambiguous local time and nonexistent DST time
are typed failures resolved through explicit policies.

`std.time` exports the canonical aliases `Instant`, `Duration`, `Period`,
`TimeShift`, `TimeZone`, and `ZonedDateTime`, and the classes `Clock`,
`ManualClock`, `MonotonicClock`, `MonotonicInstant`, and `Measurement`, and the
enums `Weekday`, `CalendarUnit`, `Overlap`, and `Gap`.
Existing unqualified built-in spellings remain supported.

## Timers

```zirk
import { stdout } from std.io;
import { Timer } from std.time;

fn report_timeout(): Void { stdout.println("timeout"); }
fn refresh_status(): Void { stdout.println("refresh"); }

fn main(): Void {
    concurrent {
        Timer.after(5s,(): Void => report_timeout());
        Timer.every(1s,(): Void => refresh_status());
        Timer.sleep(500ms);
    }
}
main();
```

`Timer.sleep` suspends the current branch and is a cancellation safe point.
`Timer.after` and `Timer.every` return scope-owned `Job<T>` handles; the nearest
`concurrent` scope cancels ambient timers when it closes. These three need no
import and behave the same in a file that imports `Timer`. Calendar/cron
scheduling is intentionally an official package rather than `std.time`.

### Timer and ticker resources

`Timer.once` and `Timer.ticker` return `Resource` values whose `next()` suspends
the task until a tick is due.

```zirk
import { stdout } from std.io;
import { TickerPolicy, TimerError, Timer } from std.time;

fn main(): Void {
    match Timer.ticker(1s, TickerPolicy.FixedRate) {
        Ok(ticker) => {
            match ticker.next() {
                Ok(tick) => { stdout.println("missed {tick.missed}"); }
                Error(error) => { stdout.println(error); }
            };
            _ = ticker.close();
        }
        Error(error) => { stdout.println(error); }
    };
}
main();
```

| Member | Result |
|---|---|
| `Timer.once(delay, clock = null)` | `Result<OneShotTimer, TimerError>`; a negative delay is `InvalidDelay` |
| `Timer.ticker(interval, policy, clock = null)` | `Result<Ticker, TimerError>`; an interval that is not positive is `InvalidInterval` |
| `next()` | `Result<Tick, TimerError>`; `Closed` after closing, and `Expired` on a one-shot timer that already ticked |
| `closer()` | `TimerCloser`, whose `close()` ends the waits from another task |
| `close()`, `is_closed()` | the `Resource` contract |

`TickerPolicy.FixedRate` keeps ticks on the creation instant plus a whole number
of intervals. `TickerPolicy.FixedDelay` counts the next interval from the moment
the previous tick was taken.

A `Tick` carries `scheduled`, the instant it was due, `observed`, the instant
`next()` took it, and `missed`, the whole intervals that passed without a tick of
their own. Ticks are never queued: a one-second fixed-rate ticker read again
after three and a half seconds delivers one tick, due at the third second, with
`missed` equal to 2.

A resource belongs to one task, so another task cannot call `close()` on it. It
takes a `closer()` instead:

```zirk
import { stdout } from std.io;
import { TickerPolicy, TimerCloser, Timer } from std.time;

fn stop_later(closer: TimerCloser): Void {
    Timer.sleep(100ms);
    closer.close();
}

fn main(): Void {
    match Timer.ticker(10s, TickerPolicy.FixedDelay) {
        Ok(ticker) => {
            inmut::strict closer = ticker.closer();
            concurrent {
                spawn stop_later(closer);
                match ticker.next() {
                    Ok(_) => { stdout.println("tick"); }
                    Error(error) => { stdout.println(error); } // Closed
                };
            }
        }
        Error(error) => { stdout.println(error); }
    };
}
main();
```

Cancelling the waiting task also ends the wait. Without a `clock`, the resources
measure with the host's monotonic clock, so correcting the wall clock does not
move them. The wait sleeps until the tick is due: a long timer does not wake
the task while it is idle, and closing it ends the wait. With a `ManualClock` they read only that clock: a tick is due when the
program has advanced it, and they require no ambient clock. Because advancing it
wakes nothing, a wait on a manual clock reads the clock again every millisecond. A `ManualClock`
belongs to one task as well, so advance it before calling `next()`.

---

**Previous:** [← std.collections](06-std-collections.md) · **Next:** [ std.thread](09-std-thread.md)
