//! How the narrow integers of the C boundary are extended.
//!
//! An argument or result narrower than 32 bits has to be sign- or
//! zero-extended by whoever hands it over: Apple's arm64 convention requires
//! it, and Rust relies on it on x86-64 too. LLVM does it only where the
//! `signext` or `zeroext` attribute says so, and its types do not carry a sign.

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{AsValueRef, FunctionValue};
use llvm_sys::core::*;

/// How one value is extended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Extension {
    Sign,
    Zero,
}

impl Extension {
    fn attribute(self) -> &'static str {
        match self {
            Self::Sign => "signext",
            Self::Zero => "zeroext",
        }
    }
}

/// Every runtime function with a `bool`, `i8`, `u8`, `i16` or `u16` in its
/// Rust signature: one letter for the result, then one for each parameter,
/// `s` to sign-extend, `z` to zero-extend and `.` for anything wider. A test
/// compares it with the signatures themselves.
const RUNTIME: &[(&str, &str)] = &[
    ("zirk_char_is_alphabetic", "z."),
    ("zirk_char_is_alphanumeric", "z."),
    ("zirk_char_is_ascii", "z."),
    ("zirk_char_is_digit", "z."),
    ("zirk_char_is_letter", "z."),
    ("zirk_char_is_lowercase", "z."),
    ("zirk_char_is_numeric", "z."),
    ("zirk_char_is_uppercase", "z."),
    ("zirk_char_is_whitespace", "z."),
    ("zirk_float_is_finite", "z."),
    ("zirk_float_is_infinite", "z."),
    ("zirk_float_is_negative", "z."),
    ("zirk_float_is_zero", "z."),
    ("zirk_float_parse_ok", "z."),
    ("zirk_http_client_request", "......z."),
    ("zirk_http_request", ".....z."),
    ("zirk_http_stream_close", "z."),
    ("zirk_http_upload_close", "z."),
    ("zirk_http_websocket_close_with", "..z.."),
    ("zirk_http_websocket_connect", "....z."),
    ("zirk_http_websocket_connect_with_trust_roots", ".....zz."),
    ("zirk_int_checked_add_ok", "z...."),
    ("zirk_int_checked_div_ok", "z...."),
    ("zirk_int_checked_mul_ok", "z...."),
    ("zirk_int_checked_pow_ok", "z...."),
    ("zirk_int_checked_rem_ok", "z...."),
    ("zirk_int_checked_sub_ok", "z...."),
    ("zirk_int_is_even", "z."),
    ("zirk_int_is_odd", "z."),
    ("zirk_int_is_zero", "z."),
    ("zirk_int_parse_ok", "z..."),
    ("zirk_int_parse_radix_ok", "z...."),
    ("zirk_network_local_bind", "..z."),
    ("zirk_network_local_listener_is_closed", "z."),
    ("zirk_network_local_stream_is_closed", "z."),
    ("zirk_network_tcp_is_closed", "z."),
    ("zirk_network_tcp_listener_is_closed", "z."),
    ("zirk_network_tcp_origin_normalize", "..z."),
    ("zirk_network_tls_connect_with_alpn", "...z.."),
    ("zirk_network_tls_connect_with_client_identity", ".....z.."),
    ("zirk_network_tls_connect_with_roots", "...z."),
    ("zirk_network_tls_is_closed", "z."),
    ("zirk_network_tls_listen", "....z."),
    ("zirk_network_tls_listen_http", "....z."),
    ("zirk_network_tls_listen_with_client_auth", ".....z."),
    ("zirk_network_tls_listener_is_closed", "z."),
    ("zirk_network_tls_upgrade_tcp", "....z.."),
    ("zirk_network_udp_is_closed", "z."),
    ("zirk_regex_is_match", "z.."),
    ("zirk_regex_is_valid_pattern", "z."),
    ("zirk_rt_array_clone", "....z"),
    ("zirk_rt_array_from_list", "....z"),
    ("zirk_rt_array_new", "....z"),
    ("zirk_rt_array_slice", ".......z"),
    ("zirk_rt_branch_join", "z.."),
    ("zirk_rt_chan_is_closed", "z."),
    ("zirk_rt_date_end_of_ok", "z."),
    ("zirk_rt_date_format_locale_ok", "z..."),
    ("zirk_rt_date_is_leap", "z."),
    ("zirk_rt_date_is_valid", "z..."),
    ("zirk_rt_date_month_name_ok", "z.."),
    ("zirk_rt_date_parse_locale_ok", "z..."),
    ("zirk_rt_date_parse_ok", "z."),
    ("zirk_rt_date_parse_pattern_ok", "z.."),
    ("zirk_rt_date_start_of_ok", "z."),
    ("zirk_rt_datetime_end_of_ok", "z."),
    ("zirk_rt_datetime_format_locale_in_zone_ok", "z......"),
    ("zirk_rt_datetime_format_locale_ok", "z..."),
    ("zirk_rt_datetime_in_zone_ok", "z...."),
    ("zirk_rt_datetime_parse_locale_ok", "z..."),
    ("zirk_rt_datetime_parse_ok", "z."),
    ("zirk_rt_datetime_parse_pattern_ok", "z.."),
    ("zirk_rt_datetime_start_of_ok", "z."),
    ("zirk_rt_decimal_is_integer", "z."),
    ("zirk_rt_decimal_is_negative", "z."),
    ("zirk_rt_decimal_is_zero", "z."),
    ("zirk_rt_decimal_parse_ok", "z."),
    ("zirk_rt_decimal_to_i128_checked", "....z"),
    ("zirk_rt_duration_components_ok", "z........"),
    ("zirk_rt_duration_humanize_locale_ok", "z..."),
    ("zirk_rt_duration_parse_ok", "z."),
    ("zirk_rt_global_root_remove", "z."),
    ("zirk_rt_global_watch_close", "z."),
    ("zirk_rt_global_watch_publish", ".....z"),
    ("zirk_rt_has_pending_exception", "z"),
    ("zirk_rt_instant_from_unix_milliseconds_ok", "z."),
    ("zirk_rt_instant_from_unix_nanoseconds_ok", "z."),
    ("zirk_rt_instant_from_unix_seconds_ok", "z."),
    ("zirk_rt_instant_parse_ok", "z."),
    ("zirk_rt_is_cancelled", "z"),
    ("zirk_rt_is_instance", "z.."),
    ("zirk_rt_job_done", "z."),
    ("zirk_rt_list_add", ".....z"),
    ("zirk_rt_list_clone", "....z"),
    ("zirk_rt_list_insert", "......z"),
    ("zirk_rt_list_new", "...z"),
    ("zirk_rt_list_remove", ".....z"),
    ("zirk_rt_list_remove_value", "z....z"),
    ("zirk_rt_list_slice", ".......z"),
    ("zirk_rt_map_new_with_layout", "..........z."),
    ("zirk_rt_native_slice_validate", "z....."),
    ("zirk_rt_parallel_for", ".z...."),
    ("zirk_rt_period_add_date_ok", "z..z"),
    ("zirk_rt_period_add_date_strict_ok", "z.."),
    ("zirk_rt_period_add_date_value", "...z"),
    ("zirk_rt_period_add_datetime_ok", "z..z"),
    ("zirk_rt_period_add_datetime_value", "....z"),
    ("zirk_rt_period_combine_ok", "z..z"),
    ("zirk_rt_period_combine_value", "....z"),
    ("zirk_rt_period_parse_ok", "z."),
    ("zirk_rt_period_scale_ok", "z.."),
    ("zirk_rt_pool_submit", ".z.."),
    ("zirk_rt_process_options", "....zz"),
    ("zirk_rt_process_output_byte", "z..."),
    ("zirk_rt_process_output_is_text", "z.."),
    ("zirk_rt_process_send", "..z"),
    ("zirk_rt_render_path_contains", "z.."),
    ("zirk_rt_scan_select", "z...."),
    ("zirk_rt_scope_exit", "z."),
    ("zirk_rt_scope_exit_collect_all", "z."),
    ("zirk_rt_set_new_with_layout", "....z"),
    ("zirk_rt_set_new_with_union_roots", "....z.."),
    ("zirk_rt_slice_assign", "z.z.z...."),
    ("zirk_rt_stack_check", "z."),
    ("zirk_rt_system_shutdown_signal", ".z"),
    ("zirk_rt_time_end_of_ok", "z."),
    ("zirk_rt_time_format_locale_ok", "z..."),
    ("zirk_rt_time_is_valid", "z...."),
    ("zirk_rt_time_parse_locale_ok", "z..."),
    ("zirk_rt_time_parse_ok", "z."),
    ("zirk_rt_time_parse_pattern_ok", "z.."),
    ("zirk_rt_time_start_of_ok", "z."),
    ("zirk_rt_timeshift_apply_ok", "z.."),
    ("zirk_rt_timeshift_calendar_ok", "z......"),
    ("zirk_rt_timeshift_clock", "...z"),
    ("zirk_rt_timeshift_is_clock", "z."),
    ("zirk_rt_timezone_is_dst", "z.."),
    ("zirk_rt_timezone_parse_ok", "z."),
    ("zirk_rt_timezone_system_ok", "z"),
    ("zirk_rt_zoned_datetime_format_locale_ok", "z..."),
    ("zirk_rt_zoned_datetime_is_dst", "z."),
    ("zirk_rt_zoned_datetime_parse_ok", "z."),
    ("zirk_str_contains", "z.."),
    ("zirk_str_ends_with", "z.."),
    ("zirk_str_eq", "z.."),
    ("zirk_str_from_bool", ".z"),
    ("zirk_str_from_i16", ".s"),
    ("zirk_str_from_i8", ".s"),
    ("zirk_str_from_u16", ".z"),
    ("zirk_str_from_u8", ".z"),
    ("zirk_str_is_ascii", "z."),
    ("zirk_str_is_empty", "z."),
    ("zirk_rt_insertion_outside", "z.."),
    ("zirk_rt_slice_outside", "z...."),
    ("zirk_str_slice_outside", "z...."),
    ("zirk_str_starts_with", "z.."),
];

/// Marks `function`'s result (at `None`) or parameter as `extension`.
pub(crate) fn mark(
    context: &Context,
    function: FunctionValue<'_>,
    at: Option<u32>,
    extension: Extension,
) {
    let kind = Attribute::get_named_enum_kind_id(extension.attribute());
    let location = at.map_or(AttributeLoc::Return, AttributeLoc::Param);
    function.add_attribute(location, context.create_enum_attribute(kind, 0));
}

/// Marks every runtime function `module` declares, and repeats on each call of
/// a declared function what the declaration says.
pub(crate) fn extend_narrow_values(context: &Context, module: &Module<'_>) {
    for (name, code) in RUNTIME {
        let Some(function) = module.get_function(name) else {
            continue;
        };
        for (position, letter) in code.bytes().enumerate() {
            let extension = match letter {
                b's' => Extension::Sign,
                b'z' => Extension::Zero,
                _ => continue,
            };
            mark(
                context,
                function,
                (position > 0).then(|| position as u32 - 1),
                extension,
            );
        }
    }

    let kinds = [Extension::Sign, Extension::Zero]
        .map(|extension| Attribute::get_named_enum_kind_id(extension.attribute()));
    for function in module.get_functions() {
        for block in function.get_basic_block_iter() {
            for instruction in block.get_instructions() {
                // SAFETY: an instruction of this module, asked only what a
                // call or invoke answers.
                unsafe { repeat_on_call(instruction.as_value_ref(), &kinds) };
            }
        }
    }
}

unsafe fn repeat_on_call(instruction: llvm_sys::prelude::LLVMValueRef, kinds: &[u32]) {
    unsafe {
        if LLVMIsACallInst(instruction).is_null() && LLVMIsAInvokeInst(instruction).is_null() {
            return;
        }
        let callee = LLVMIsAFunction(LLVMGetCalledValue(instruction));
        if callee.is_null() || LLVMCountBasicBlocks(callee) != 0 {
            return;
        }
        // The result is index 0 and the parameters follow it.
        for index in 0..=LLVMCountParams(callee) {
            for &kind in kinds {
                let attribute = LLVMGetEnumAttributeAtIndex(callee, index, kind);
                if !attribute.is_null() {
                    LLVMAddCallSiteAttribute(instruction, index, attribute);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkwell::types::{BasicMetadataTypeEnum, BasicTypeEnum};
    use std::collections::BTreeMap;

    fn narrow(ty: &str) -> Option<char> {
        match ty.trim() {
            "bool" | "u8" | "u16" => Some('z'),
            "i8" | "i16" => Some('s'),
            _ => None,
        }
    }

    /// Splits at the commas that are not inside brackets.
    fn list(text: &str) -> impl Iterator<Item = &str> {
        let mut depth = 0i32;
        text.split(move |c| {
            depth += match c {
                '(' | '[' | '<' => 1,
                ')' | ']' => -1,
                '>' => -1,
                _ => 0,
            };
            c == ',' && depth == 0
        })
        .filter(|part| !part.trim().is_empty())
    }

    /// The text between the parenthesis that opens `text` and the one that
    /// closes it, and what follows.
    fn parenthesized(text: &str) -> (&str, &str) {
        let mut depth = 0i32;
        for (at, c) in text.char_indices() {
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            if depth == 0 {
                return (&text[1..at], &text[at + 1..]);
            }
        }
        panic!("unbalanced signature: {text:.60}");
    }

    fn sources(directory: &std::path::Path, into: &mut Vec<String>) {
        for entry in std::fs::read_dir(directory).expect("runtime sources") {
            let path = entry.expect("runtime source").path();
            if path.is_dir() {
                sources(&path, into);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(path).expect("runtime source");
                let code = text
                    .lines()
                    .map(|line| line.split("//").next().unwrap_or(""));
                into.push(code.collect::<Vec<_>>().join("\n"));
            }
        }
    }

    #[test]
    fn the_table_matches_the_runtime_signatures() {
        let mut files = Vec::new();
        let runtime = concat!(env!("CARGO_MANIFEST_DIR"), "/../zirk-runtime/src");
        sources(std::path::Path::new(runtime), &mut files);

        let mut found = BTreeMap::new();
        for file in &files {
            // The names a macro declares functions with are its arguments.
            let mut from_macros: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for (at, _) in file.match_indices("macro_rules! ") {
                let macro_name = file[at + 13..].split_whitespace().next().unwrap();
                let body = &file[at..];
                let Some(first) = body.find("($") else {
                    continue;
                };
                let variable = body[first + 1..].split(':').next().unwrap();
                for (call, _) in file.match_indices(&format!("\n{macro_name}!(")) {
                    let argument = file[call..].split(['(', ',']).nth(1).unwrap().trim();
                    from_macros.entry(variable).or_default().push(argument);
                }
            }

            for (at, _) in file.match_indices("extern \"C") {
                let after = file[at..]
                    .split_once(' ')
                    .and_then(|(_, rest)| rest.split_once(' '))
                    .map_or("", |(_, rest)| rest);
                let Some(rest) = after.trim_start().strip_prefix("fn") else {
                    continue;
                };
                let open = rest.find('(').expect("a parameter list");
                let name = rest[..open].split('<').next().unwrap().trim();
                let (parameters, tail) = parenthesized(&rest[open..]);
                let result = tail
                    .trim_start()
                    .strip_prefix("->")
                    .map_or("", |t| t.split(['{', ';', ',', ')']).next().unwrap().trim());
                let mut code = narrow(result).unwrap_or('.').to_string();
                for parameter in list(parameters) {
                    let ty = parameter.rsplit_once(": ").map_or(parameter, |p| p.1);
                    code.push(narrow(ty).unwrap_or('.'));
                }
                if code.chars().all(|c| c == '.') {
                    continue;
                }
                assert!(
                    !name.is_empty(),
                    "a function pointer the runtime calls takes a narrow value, which the \
                     function generated for it has to be marked for: {parameters}"
                );
                if name.starts_with('$') {
                    let names = from_macros.get(name).expect("a macro nobody calls");
                    for name in names {
                        found.insert(name.to_string(), code.clone());
                    }
                } else {
                    found.insert(name.to_string(), code);
                }
            }
        }

        let table: BTreeMap<String, String> = RUNTIME
            .iter()
            .map(|(name, code)| (name.to_string(), code.to_string()))
            .collect();
        assert_eq!(found, table);
    }

    #[test]
    fn what_the_runtime_declarations_say_reaches_declarations_and_calls() {
        let context = Context::create();
        let module = context.create_module("narrow");
        let builder = context.create_builder();
        let pointer = context.ptr_type(Default::default());
        let callee = module.add_function(
            "zirk_str_from_i8",
            pointer.fn_type(&[context.i8_type().into()], false),
            None,
        );
        let caller = module.add_function("f", pointer.fn_type(&[], false), None);
        builder.position_at_end(context.append_basic_block(caller, "entry"));
        let argument = context.i8_type().const_int(251, false);
        let call = builder.build_call(callee, &[argument.into()], "s").unwrap();
        builder
            .build_return(Some(&call.try_as_basic_value().unwrap_basic()))
            .unwrap();

        extend_narrow_values(&context, &module);

        let ir = module.print_to_string().to_string();
        assert!(ir.contains("@zirk_str_from_i8(i8 signext)"), "{ir}");
        assert!(ir.contains("@zirk_str_from_i8(i8 signext -5)"), "{ir}");
    }

    #[test]
    fn the_marks_land_on_narrow_values_of_the_declarations() {
        let context = Context::create();
        let module = context.create_module("runtime");
        crate::runtime::declare(&context, &module, false);
        extend_narrow_values(&context, &module);

        let kinds = [Extension::Sign, Extension::Zero]
            .map(|e| Attribute::get_named_enum_kind_id(e.attribute()));
        let mut wrong = Vec::new();
        for function in module.get_functions() {
            let signature = function.get_type();
            let result = signature.get_return_type().and_then(|t| match t {
                BasicTypeEnum::IntType(t) => Some((AttributeLoc::Return, t)),
                _ => None,
            });
            let parameters = signature.get_param_types();
            let parameters = parameters.iter().enumerate().filter_map(|(at, t)| match t {
                BasicMetadataTypeEnum::IntType(t) => Some((AttributeLoc::Param(at as u32), *t)),
                _ => None,
            });
            for (location, ty) in result.into_iter().chain(parameters) {
                let marked = kinds
                    .iter()
                    .any(|&kind| function.get_enum_attribute(location, kind).is_some());
                let narrow = ty.get_bit_width() < 32;
                if marked != narrow {
                    wrong.push(format!("{:?} {location:?}", function.get_name()));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
