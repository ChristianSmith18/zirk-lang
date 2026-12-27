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
