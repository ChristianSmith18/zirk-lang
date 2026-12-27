//! Checking for the `std.time` members that the compiler provides on the
//! built-in temporal types.

use super::*;

impl Checker<'_> {
    /// The id of the `std.time` enum `name`, when the program imports the
    /// package.
    fn std_time_enum(&self, name: &str) -> Option<u32> {
        self.enums
            .iter()
            .position(|candidate| {
                candidate.name == name
                    && self
                        .sources
                        .file(candidate.span.file)
                        .identity()
                        .is_some_and(|identity| identity.package == "std.time")
            })
            .map(|id| id as u32)
    }

    /// An argument that takes either a string or the typed `std.time` value
    /// that names it.
    pub(super) fn check_name_argument(&mut self, value: &Expr, type_name: &str, label: &str) {
        let expected = self.std_time_enum(type_name);
        let actual = self.check_expr(value);
        if actual.is_unknown()
            || (!actual.nullable && matches!(actual.base, Base::Enum(id) if Some(id) == expected))
        {
            return;
        }
        self.expect_assignable(Type::STRING, actual, value.span(), label);
    }

    fn check_fixed_arguments(
        &mut self,
        expr: &CallExpr,
        member: &str,
        parameters: &[(Parameter, &str)],
    ) {
        let positional = expr
            .args
            .iter()
            .all(|arg| arg.name.is_none() && !arg.is_spread);
        if expr.args.len() != parameters.len() || !positional {
            self.error(
                codes::WRONG_ARGUMENT_COUNT,
                expr.span,
                format!(
                    "`{member}` takes {} positional argument(s)",
                    parameters.len()
                ),
                format!("received {}", expr.args.len()),
                None,
            );
            for arg in &expr.args {
                self.check_expr(&arg.value);
            }
            return;
        }
        for (arg, (parameter, label)) in expr.args.iter().zip(parameters) {
            match parameter {
                Parameter::Name(type_name) => {
                    self.check_name_argument(&arg.value, type_name, label)
                }
                Parameter::Value(expected) => {
                    self.expected_type = Some(*expected);
                    let actual = self.check_expr(&arg.value);
                    if !actual.is_unknown() {
                        self.expect_assignable(*expected, actual, arg.value.span(), label);
                    }
                }
            }
        }
    }

    /// A member call on a temporal value. `None` leaves the call to the other
    /// member checks.
    pub(super) fn check_temporal_member(
        &mut self,
        expr: &CallExpr,
        object: Type,
        member: &str,
    ) -> Option<Type> {
        use Parameter::{Name, Value};
        const DATE: (Parameter, &str) = (Value(Type::DATE), "the date");
        const TIME: (Parameter, &str) = (Value(Type::TIME), "the time");
        const PERIOD: (Parameter, &str) = (Value(Type::PERIOD), "the period");
        const STRING: (Parameter, &str) = (Value(Type::STRING), "the argument");
        const DURATION: (Parameter, &str) = (Value(Type::DURATION), "the duration");
        const OVERLAP: (Parameter, &str) = (Name("Overlap"), "the overlap policy");
        const GAP: (Parameter, &str) = (Name("Gap"), "the gap policy");
        const DATETIME: (Parameter, &str) = (Value(Type::DATETIME), "the start");
        const ZONE: (Parameter, &str) = (Value(Type::TIME_ZONE), "the time zone");

        let native = self.native_exceptions?;
        // The parameters, the result, and the error when it is a `Result`.
        let (parameters, result, error): (&[(Parameter, &str)], Type, Option<u32>) =
            match (object.base, member) {
                (Base::Duration, "min" | "max") => (&[DURATION], Type::DURATION, None),
                (Base::Duration, "clamp") => (&[DURATION, DURATION], Type::DURATION, None),
                (Base::Period, "to_duration") => (
                    &[DATETIME, ZONE, OVERLAP, GAP],
                    Type::DURATION,
                    Some(native.locale_error),
                ),
                (Base::Date, "month_name") if expr.args.is_empty() => (&[], Type::STRING, None),
                (Base::Date, "month_name") => (&[STRING], Type::STRING, None),
                (Base::Date, "add") => (&[PERIOD], Type::DATE, None),
                (Base::Date, "add_strict") => (&[PERIOD], Type::DATE, Some(native.invalid_date)),
                (Base::Date, "at" | "to_datetime") => (&[TIME], Type::DATETIME, None),
                (Base::Instant, "utc") => (&[], Type::ZONED_DATE_TIME, None),
                (Base::ZonedDateTime, "with_date") => (
                    &[DATE, OVERLAP, GAP],
                    Type::ZONED_DATE_TIME,
                    Some(native.locale_error),
                ),
                (Base::ZonedDateTime, "with_time") => (
                    &[TIME, OVERLAP, GAP],
                    Type::ZONED_DATE_TIME,
                    Some(native.locale_error),
                ),
                (Base::ZonedDateTime, "add" | "subtract") => (
                    &[PERIOD, OVERLAP, GAP],
                    Type::ZONED_DATE_TIME,
                    Some(native.locale_error),
                ),
                (Base::ZonedDateTime, "format") => (&[STRING], Type::STRING, None),
                (Base::ZonedDateTime, "format_locale") => {
                    (&[STRING, STRING], Type::STRING, Some(native.locale_error))
                }
                _ => return None,
            };
        self.check_fixed_arguments(expr, member, parameters);
        Some(match error {
            Some(error) => self.native_result_with(result, error),
            None => result,
        })
    }

    /// `TimeZone.system()`, `ZonedDateTime.now(zone, clock?)`, and pattern
    /// parsing of civil values.
    pub(super) fn check_temporal_static(
        &mut self,
        expr: &CallExpr,
        type_name: &str,
        member: &str,
    ) -> Option<Type> {
        use Parameter::Value;
        let native = self.native_exceptions?;
        match (type_name, member) {
            ("TimeZone", "system") => {
                self.check_fixed_arguments(expr, "TimeZone.system", &[]);
                Some(self.native_result_with(Type::TIME_ZONE, native.locale_error))
            }
            ("ZonedDateTime", "now") => {
                if let [zone, clock] = expr.args.as_slice() {
                    let actual = self.check_expr(&zone.value);
                    if !actual.is_unknown() {
                        self.expect_assignable(
                            Type::TIME_ZONE,
                            actual,
                            zone.value.span(),
                            "the time zone",
                        );
                    }
                    self.check_clock_argument(&clock.value, expr.span);
                } else {
                    self.check_fixed_arguments(
                        expr,
                        "ZonedDateTime.now",
                        &[(Value(Type::TIME_ZONE), "the time zone")],
                    );
                }
                Some(Type::ZONED_DATE_TIME)
            }
            ("Date" | "Time" | "DateTime", "parse") if expr.args.len() == 2 => {
                self.check_fixed_arguments(
                    expr,
                    "parse",
                    &[
                        (Value(Type::STRING), "the text"),
                        (Value(Type::STRING), "the pattern"),
                    ],
                );
                let target = Type::from_name(type_name)?;
                Some(self.native_result_with(target, native.parse_error))
            }
            _ => None,
        }
    }

    /// `d.weekday` on a `Date` or `DateTime`.
    pub(super) fn check_weekday(&mut self, span: Span) -> Type {
        match self.std_time_enum("Weekday") {
            Some(id) => Type::of(Base::Enum(id)),
            None => {
                self.error(
                    codes::UNDECLARED_NAME,
                    span,
                    "`weekday` is a `Weekday`, which is not imported",
                    "the typed value belongs to `std.time`",
                    Some("add `import { Weekday } from std.time;`".to_string()),
                );
                Type::UNKNOWN
            }
        }
    }
}

enum Parameter {
    Value(Type),
    /// A string, or the named `std.time` enum.
    Name(&'static str),
}
