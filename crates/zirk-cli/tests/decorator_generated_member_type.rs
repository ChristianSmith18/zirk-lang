use zirk_diagnostics::DiagnosticSink;

#[test]
fn generated_member_type_is_available_to_the_final_frontend() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "zirk-decorator-generated-member-type-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).expect("create fixture directory");
    let entry = root.join("main.zrk");
    let source = r#"import { stdout } from std.io;
class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }
@AddId class User {}
fn dec AddId() { class(target) {
  match target.transform {
    Augment(builder) => { builder.add_member(MemberDescriptor("id", "Int32", "public", "immutable", false)); }
    _ => {}
  }
} }
fn main(): Void { inmut user: User = User(); inmut id: Int32 = user.id; stdout.println(id); }
main();
"#;
    std::fs::write(&entry, source).expect("write fixture");
    let mut sink = DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&entry, &mut sink).unwrap_or_else(|| {
        panic!(
            "decorated fixture did not pass the final frontend:\n{}",
            sink.render(zirk_diagnostics::RenderStyle::Human)
        );
    });
    let start = source.find("user.id").expect("field read") as u32;
    let field_type = frontend
        .checked
        .expr_types
        .iter()
        .find(|(span, _)| span.start == start && span.end == start + "user.id".len() as u32)
        .map(|(_, ty)| *ty);
    assert_eq!(field_type, Some(zirk_sema::Type::INT32));
    let generated_binding = frontend
        .checked
        .type_map
        .iter()
        .find(|entry| entry.name.as_deref() == Some("id"))
        .expect("inferred local binding has a type-map entry");
    assert_eq!(generated_binding.text, "Int32");
    std::fs::remove_dir_all(root).expect("remove fixture directory");
}

#[test]
fn invalid_generated_member_fails_frontend_with_complete_provenance() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "zirk-invalid-generated-member-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).expect("create fixture directory");
    let entry = root.join("main.zrk");
    let source = r#"class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }
fn dec Add() { class(target) { match target.transform {
  Augment(builder) => { builder.add_member(MemberDescriptor("broken", "MissingType", "public", "immutable", true)); }
  _ => {}
} } }
fn dec Schedule() { class(target) { match target.transform {
  Augment(builder) => { builder.apply_to_target("Add"); }
  _ => {}
} } }
@Schedule class Widget {}
"#;
    std::fs::write(&entry, source).expect("write fixture");

    let mut sink = DiagnosticSink::new();
    assert!(
        zirk_cli::frontend::run_frontend(&entry, &mut sink).is_none(),
        "invalid generated code must stop before a backend receives a frontend snapshot"
    );
    let diagnostic = sink
        .diagnostics()
        .iter()
        .find(|diagnostic| diagnostic.message.contains("MissingType"))
        .unwrap_or_else(|| panic!("{}", sink.render(zirk_diagnostics::RenderStyle::Human)));
    assert_eq!(diagnostic.location.as_ref().unwrap().line, 3);
    assert!(diagnostic.related.len() >= 2);
    assert!(diagnostic.related[0].message.contains("@Add"));
    assert!(diagnostic.related[1].message.contains("@Schedule"));
    assert_eq!(diagnostic.related[0].location.line, 7);
    assert_eq!(diagnostic.related[1].location.line, 10);

    std::fs::remove_dir_all(root).expect("remove fixture directory");
}
