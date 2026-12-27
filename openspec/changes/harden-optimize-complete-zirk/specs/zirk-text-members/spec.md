## ADDED Requirements

### Requirement: ASCII text has constant-time indexed access

For a `String` known to contain only ASCII and no carriage return followed by line feed, `length` and `s[i]` SHALL take constant time. Results SHALL be identical to grapheme-based access for every string.

#### Scenario: Index loop over ASCII text
- **WHEN** a program visits every index of texts with 10,000 and 20,000 letters
- **THEN** the longer text takes about twice as long

#### Scenario: Carriage return and line feed
- **WHEN** a string contains `\r\n`
- **THEN** the pair counts as one character
