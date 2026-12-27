//! Runtime functions that build a result over several allocations must keep the
//! unfinished result alive: here every allocation collects.

use std::ffi::c_void;

use crate::collector;
use crate::string::alloc_owned;

const WORD: usize = std::mem::size_of::<*mut c_void>();

/// Serializes against the collector's own tests and collects at every
/// allocation from here on.
fn collect_at_every_allocation() -> std::sync::MutexGuard<'static, ()> {
    let guard = collector::test_support::test_guard();
    collector::reset_state_for_tests();
    collector::set_threshold_for_tests(1);
    guard
}

/// Allocates a String that stays rooted, as generated code's slots do.
fn input(text: &str) -> *mut c_void {
    let handle = alloc_owned(text);
    unsafe { collector::zirk_rt_global_root_add(handle) };
    handle
}

unsafe fn text_of(handle: *mut c_void) -> String {
    assert!(collector::is_live_for_tests(handle), "a String was freed");
    unsafe { (*crate::string::payload_ptr(handle)).as_str() }.to_owned()
}

/// Reads a `List<String>` returned by the runtime, checking that nothing in it
/// was collected.
unsafe fn strings_of(list: *mut c_void) -> Vec<String> {
    assert!(collector::is_live_for_tests(list), "the list was freed");
    let length = unsafe { crate::list::zirk_rt_list_length(list) };
    (0..length)
        .map(|index| {
            let slot = unsafe { crate::list::zirk_rt_list_element(list, index as i64, WORD) };
            unsafe { text_of(*slot.cast::<*mut c_void>()) }
        })
        .collect()
}

#[test]
fn string_list_builders_keep_their_partial_results() {
    let _guard = collect_at_every_allocation();
    let text = input("one two\nthree four five");
    let separator = input(" ");
    unsafe {
        let split = crate::string::zirk_str_split(text, separator);
        assert_eq!(strings_of(split), ["one", "two\nthree", "four", "five"]);
        let words = crate::string::zirk_str_split_whitespace(text);
        assert_eq!(strings_of(words), ["one", "two", "three", "four", "five"]);
        let lines = crate::string::zirk_str_lines(text);
        assert_eq!(strings_of(lines), ["one two", "three four five"]);
        let chars = crate::string::zirk_str_chars(separator);
        assert_eq!(strings_of(chars), [" "]);
    }
}

#[test]
fn regular_expression_results_keep_their_parts() {
    let _guard = collect_at_every_allocation();
    let pattern = input("[a-z]+");
    let comma = input(",");
    let text = input("ab,cd,ef");
    unsafe {
        let separator = crate::regex::zirk_regex_from_pattern(comma);
        let split = crate::regex::zirk_regex_split(separator, text);
        assert_eq!(strings_of(split), ["ab", "cd", "ef"]);

        let words = crate::regex::zirk_regex_from_pattern(pattern);
        let matches = crate::regex::zirk_regex_find_all(words, text);
        assert!(collector::is_live_for_tests(matches));
        assert_eq!(crate::list::zirk_rt_list_length(matches), 3);
        for (index, expected) in ["ab", "cd", "ef"].into_iter().enumerate() {
            let slot = crate::list::zirk_rt_list_element(matches, index as i64, WORD);
            let found = *slot.cast::<*mut c_void>();
            assert!(collector::is_live_for_tests(found), "a match was freed");
            let fields = found
                .cast::<u8>()
                .add(collector::HEADER_BYTES)
                .cast::<*mut c_void>();
            assert_eq!(text_of(*fields), expected);
            assert_eq!(text_of(*fields.add(1)), "ab,cd,ef");
        }
    }
}

#[test]
fn parsed_and_queried_json_keeps_every_nested_value() {
    let _guard = collect_at_every_allocation();
    let document = r#"{"a":[{"b":"c","d":["e","f"]},"g"],"h":{"i":"j"}}"#;
    let text = input(document);
    unsafe {
        let mut parsed = std::ptr::null_mut();
        assert_eq!(
            crate::object::zirk_rt_json_parse_dynamic(text, 0, &mut parsed),
            0
        );
        collector::zirk_rt_global_root_add(parsed);

        let mut selected = std::ptr::null_mut();
        let pointer = input("/a/0");
        assert_eq!(
            crate::object::zirk_rt_json_pointer_dynamic(parsed, pointer, 0, &mut selected),
            0
        );
        collector::zirk_rt_global_root_add(selected);

        for (value, expected) in [(parsed, document), (selected, r#"{"b":"c","d":["e","f"]}"#)] {
            let mut printed = std::ptr::null_mut();
            assert_eq!(
                crate::object::zirk_rt_json_stringify_dynamic(value, &mut printed),
                0
            );
            assert_eq!(text_of(printed), expected);
        }
    }
}

#[test]
fn text_collection_snapshots_keep_every_key() {
    let _guard = collect_at_every_allocation();
    let words = ["uno", "dos", "tres"];
    unsafe {
        let set = crate::set::zirk_rt_set_new_with_layout(std::ptr::null(), 0, WORD, true);
        collector::zirk_rt_global_root_add(set);
        let map = crate::map::zirk_rt_map_new_with_layout(
            std::ptr::null(),
            0,
            WORD,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            true,
            WORD,
        );
        collector::zirk_rt_global_root_add(map);
        for word in words {
            let handle = input(word);
            let bytes = (&handle as *const *mut c_void).cast::<u8>();
            crate::set::zirk_rt_set_add_typed(set, bytes, WORD);
            let value = 0i64;
            let value = (&value as *const i64).cast::<u8>();
            crate::map::zirk_rt_map_set_typed(map, bytes, WORD, value, WORD);
        }

        type Snapshot = unsafe fn(*mut c_void, *mut c_void) -> *mut c_void;
        let snapshots: [Snapshot; 3] = [
            |set, _| crate::set::zirk_rt_set_values(set, WORD, WORD, [0usize].as_ptr(), 1),
            |_, map| crate::map::zirk_rt_map_keys(map, WORD, WORD, [0usize].as_ptr(), 1),
            |_, map| crate::map::map_keys_in_insertion_order(map, 0),
        ];
        for take in snapshots {
            let snapshot = take(set, map);
            assert!(
                collector::is_live_for_tests(snapshot),
                "a snapshot was freed"
            );
            let found: Vec<_> = (0..words.len())
                .map(|index| {
                    let slot = crate::array::zirk_rt_array_element(snapshot, index as i64, WORD);
                    text_of(*slot.cast::<*mut c_void>())
                })
                .collect();
            assert_eq!(found, words);
        }
    }
}

/// A generated HTTP handler that checks the request values it was given.
unsafe extern "C-unwind" fn check_request(
    request: *const crate::http_api::HttpServerRequest,
    _response: *mut crate::http_api::HttpServerResponse,
    context: *mut c_void,
) -> i32 {
    let request = unsafe { &*request };
    let all_live = [
        request.method,
        request.target,
        request.headers,
        request.body,
    ]
    .into_iter()
    .all(collector::is_live_for_tests);
    unsafe { *context.cast::<bool>() = all_live };
    1
}

#[test]
fn an_http_handler_receives_live_request_values() {
    let _guard = collect_at_every_allocation();
    let url = zirk_runtime_core::http_values::Url::parse("https://example.test/a?b=c").unwrap();
    let request = zirk_runtime_core::http_values::HttpRequestValues::new(
        zirk_runtime_core::http_values::HttpMethod::Get,
        url,
    );
    let mut all_live = false;
    crate::http_api::invoke_http_server_callback(
        request,
        check_request,
        (&mut all_live as *mut bool).cast(),
    );
    assert!(all_live, "a request value was freed before the handler ran");
}
