## ADDED Requirements

### Requirement: Period applies directly to civil values

`Date + Period` and `Date - Period` SHALL return `Date`, and `DateTime + Period` and `DateTime - Period` SHALL return `DateTime`. Years and months SHALL apply first with clamping to the last valid day, and weeks and days after that. `DateTime` SHALL keep its clock time. An out-of-range result SHALL raise the same catchable error as existing civil arithmetic.

#### Scenario: Month end
- **WHEN** one month is added to 31 January 2028
- **THEN** the result is 29 February 2028

#### Scenario: Subtraction from a leap day
- **WHEN** one year is subtracted from 29 February 2028
- **THEN** the result is 28 February 2027

### Requirement: Clock sources are explicit values

`Clock.system` SHALL provide `Instant` values and `Clock.monotonic` SHALL provide `MonotonicInstant` values that never decrease within a process. `MonotonicInstant` SHALL support ordering and difference as `Duration`, and SHALL NOT convert to or combine with `Instant`. `Clock.monotonic.measure(callback)` SHALL return the callback's value and elapsed duration. `ManualClock` SHALL start at a given instant and change only through explicit calls. `Instant.now`, `Date.today`, `Time.now_local`, `Time.now_utc`, `DateTime.now_local`, and `DateTime.now_utc` SHALL accept an optional clock.

#### Scenario: Manual clock
- **WHEN** a program calls `Instant.now(clock)` twice with an unchanged `ManualClock`
- **THEN** both results are equal and the host clock was not read

#### Scenario: Mixed clocks
- **WHEN** a program subtracts a `MonotonicInstant` from an `Instant`
- **THEN** type checking rejects it

#### Scenario: Measured callback throws
- **WHEN** the callback passed to `measure` throws
- **THEN** the exception reaches the caller

### Requirement: Duration has named construction and parsing

`Duration` SHALL be constructible from named `weeks`, `days`, `hours`, `minutes`, `seconds`, `milliseconds`, `microseconds`, and `nanoseconds` components. `Duration.parse` SHALL accept the compact form and the ISO 8601 time form with an optional sign, and return `Result<Duration, ParseError>`. Calendar units SHALL be rejected, and overflow SHALL be a typed failure.

#### Scenario: Round trip
- **WHEN** a duration is rendered in compact or ISO form and parsed
- **THEN** the result equals the original

#### Scenario: Calendar unit
- **WHEN** `Duration.parse("P1M")` is called
- **THEN** it returns a parse error

### Requirement: Durations are localized from bundled data

`Duration.humanize` with an explicit locale SHALL use that locale's unit names, plural rules, and number formatting from the bundled data, for the locales supported by civil formatting. An unsupported or invalid locale SHALL return a typed `LocaleError` through the fallible localized form. Output without a locale SHALL be unchanged.

#### Scenario: Spanish plural
- **WHEN** one hour and two minutes are formatted for `es`
- **THEN** the text uses `1 hora` and `2 minutos`

#### Scenario: Unsupported locale
- **WHEN** a duration is formatted for a locale outside the bundled data
- **THEN** a typed locale error is returned

### Requirement: Duration and Period provide bounds and composition

`Duration` SHALL provide `min`, `max`, `clamp`, and remainder by another `Duration`, where a zero divisor is a catchable error. `Period` SHALL support addition, subtraction, negation, and integer scaling by component, with a catchable error on overflow, and SHALL return its exact `Duration` only for a given start date-time and zone. `Period` SHALL NOT be ordered.

#### Scenario: Remainder
- **WHEN** `7m % 2m` is evaluated
- **THEN** the result is `1m`

#### Scenario: Exact length needs context
- **WHEN** one month is measured from 1 February 2028 in UTC
- **THEN** the result is 29 days

### Requirement: Civil values parse by pattern

`Date`, `Time`, and `DateTime` SHALL parse text with the pattern symbols that `format` uses. Parsing SHALL require the whole input, every component the type needs, and consistent repeated fields, and SHALL return a typed `ParseError` otherwise.

#### Scenario: Day first
- **WHEN** `Date.parse("15/08/2026", "DD/MM/YYYY")` is called
- **THEN** it returns 15 August 2026

#### Scenario: Missing component
- **WHEN** a date is parsed with a pattern that has no year
- **THEN** it returns a parse error

### Requirement: Date offers named calendar operations

`Date` SHALL provide `today(zone)`, `month_name(locale)`, `add(period)`, `add_strict(period)`, `at(time)`, and `to_datetime(time)`. `add_strict` SHALL return a typed error where `add` would clamp the day.

#### Scenario: Strict month end
- **WHEN** one month is added strictly to 31 January 2028
- **THEN** it returns a typed error

### Requirement: Zones and zoned values cover current time and calendar changes

`TimeZone.UTC` and `Instant.utc()` SHALL always be available, and `TimeZone.system()` SHALL return a typed error when the host has no valid zone. `ZonedDateTime` SHALL provide current time in a zone with an optional clock, replacement of local components, and addition and subtraction of `Period` with explicit overlap and gap policies, and formatting by pattern and by locale. Weekdays, calendar units, and policies SHALL have typed values with the same results as the accepted strings.

#### Scenario: Host zone cannot be determined
- **WHEN** the host has no valid zone configuration
- **THEN** `TimeZone.system()` returns a typed error and does not assume UTC

#### Scenario: Calendar day across a clock change
- **WHEN** one day is added to a zoned value the day before a clock change
- **THEN** the local clock time is preserved

### Requirement: Timer resources suspend and report missed ticks

One-shot timers and tickers SHALL be resources whose wait suspends the task and observes cancellation. A ticker SHALL require an explicit fixed-rate or fixed-delay policy and a positive interval. Each tick SHALL carry its scheduled and observed instants and the number of missed intervals, and ticks SHALL NOT accumulate. Closing SHALL end a pending wait. `Timer.after` and `Timer.every` SHALL keep their behavior.

#### Scenario: Slow consumer
- **WHEN** a consumer of a one-second fixed-rate ticker resumes after 3.5 seconds
- **THEN** it receives one tick that reports the missed intervals

#### Scenario: Close while waiting
- **WHEN** a ticker is closed while a task waits for it
- **THEN** the wait ends with a typed closed result
