use std::path::PathBuf;
use std::process::Command;

fn compiler() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zirk"))
}

fn workspace() -> PathBuf {
    let root = std::env::temp_dir()
        .join(format!("zirk-zpkg-e2e-{}", std::process::id()))
        .join("decorated-package");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create artifact fixture root");
    root
}

#[test]
fn decorated_zpkg_is_created_verified_locked_imported_and_run_natively() {
    let root = workspace();
    let package = root.join("package");
    let app = root.join("app");
    std::fs::create_dir_all(package.join("src")).expect("create package source root");
    std::fs::create_dir_all(app.join("src")).expect("create app source root");

    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.models\"; version: \"1.2.3\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\nrequires { environment.read; }\n",
    )
    .expect("write package manifest");
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.models;\nshare mod api from \"./api\"; share mod types from \"./types\";",
    )
    .expect("write package module root");
    std::fs::write(
        package.join("src/api.zrk"),
        "import { stdout } from std.io; import { InvalidArgumentError } from \"./package\"; import { Env } from std.environment; import { EnvironmentError } from std.environment::environment;\n\
         share class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
         fn dec WithId() { class(target) { match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"id\", \"Int32\", \"public\", \"immutable\", false)); } _ => {} } } }\n\
         fn dec ScheduleWithId() { class(target) { match target.transform { Augment(builder) => { builder.apply_to_target(\"WithId\"); } _ => {} } } }\n\
         import { ValueOf } from \"./types\";\n\
         share fn echo<T from ValueOf<Int32> = User>(value: T): T { return value; }\n\
         share fn adder(base: Int32): Fn(Int32) => Int32 { return (value: Int32): Int32 => base + value; }\n\
         share fn greet(label: String = \"client\"): String { return label; }\n\
         share fn join(prefix: String, ...parts: String): String { return prefix; }\n\
         share fn failure(): Int32 throws InvalidArgumentError { throw InvalidArgumentError(\"expected\"); }\n\
         share fn read_mode(): Result<String, EnvironmentError> { return Env.get(\"ZPKG_TEST\"); }\n\
         share enum Status { Ready, Finished }\n\
         share type UserId = Int32;\n\
         share class MultiCtor { private construct(hidden: Int32) {} construct(label: String = \"default\") { stdout.println(label); } }\n\
         share class MutableCounter { public mut count: Int32 = 3; construct() {} }\n\
         share class Parent { construct() {} }\n\
         share class Child extends Parent { construct() { super(); } }\n\
         share class Box<T> { private construct(hidden: Int32) {} construct(value: T) {} }\n\
         /// User identity exposed through the generated public API.\n\
         @ScheduleWithId share class User implements ValueOf<Int32> { construct() { stdout.println(\"constructed\"); } value(): Int32 { return 7; } echo<T from ValueOf<Int32>>(value: T): T { return value; } }",
    )
    .expect("write decorated package API");
    std::fs::write(
        package.join("src/types.zrk"),
        "package acme.models;\nshare contract ValueOf<T> { value(): T; }",
    )
    .expect("write package contract module");

    let artifact = root.join("models.zpkg");
    let created = Command::new(compiler())
        .args(["package", "create"])
        .arg(&package)
        .arg("--output")
        .arg(&artifact)
        .output()
        .expect("create package artifact");
    assert!(
        created.status.success(),
        "package creation failed:\n{}",
        String::from_utf8_lossy(&created.stderr)
    );

    let package_payload = std::fs::read(&artifact).expect("read created package artifact");
    let package_copy = root.join("package-copy");
    std::fs::create_dir_all(package_copy.join("src")).expect("create reproducibility fixture");
    std::fs::copy(package.join(".zkinit"), package_copy.join(".zkinit"))
        .expect("copy package manifest");
    for source in ["package.zrk", "api.zrk", "types.zrk"] {
        std::fs::copy(
            package.join("src").join(source),
            package_copy.join("src").join(source),
        )
        .expect("copy package source fixture");
    }
    let reproduced_artifact = root.join("models-copy.zpkg");
    let reproduced = Command::new(compiler())
        .args(["package", "create"])
        .arg(&package_copy)
        .arg("--output")
        .arg(&reproduced_artifact)
        .output()
        .expect("recreate portable package from another root");
    assert!(
        reproduced.status.success(),
        "reproducible package creation failed:\n{}",
        String::from_utf8_lossy(&reproduced.stderr)
    );
    assert_eq!(
        std::fs::read(reproduced_artifact).expect("read reproduced package"),
        package_payload,
        "package bytes do not depend on checkout root"
    );
    let verified_payload = zirk_cli::zpkg::decode(&package_payload).expect("decode package");
    zirk_cli::zpkg::verify_payload(&verified_payload).expect("verify package schemas");
    assert!(verified_payload.index.entries.iter().all(|entry| {
        entry.kind != "source"
            && !entry.path.starts_with("sources/")
            && !entry.path.ends_with(".zrk")
    }));
    let portable_ir: zirk_cli::zpkg::PortableIrEnvelope =
        serde_json::from_slice(&verified_payload.entries["portable.ir.json"])
            .expect("decode package IR");
    assert!(
        !portable_ir
            .module
            .functions
            .iter()
            .any(|function| function.name == "$zirk.entry")
    );
    assert!(
        portable_ir
            .module
            .functions
            .iter()
            .any(|function| { function.name == "_zpkg_acme_models$User$value" })
    );
    assert!(portable_ir.exports.iter().any(|export| {
        export.api_symbol == "MultiCtor$construct$0"
            && export.ir_symbol == "_zpkg_acme_models$MultiCtor$construct$1"
            && export.abi_fingerprint.starts_with("sha256:")
    }));
    assert_eq!(portable_ir.generic_templates.len(), 3);
    assert!(
        portable_ir
            .generic_templates
            .iter()
            .any(|template| matches!(
                &template.declaration,
                zirk_cli::zpkg::PortableGenericDeclaration::Function(function)
                    if function.name.name == "echo" && function.type_params.len() == 1
            ))
    );
    assert!(portable_ir.generic_templates.iter().any(|template| {
        matches!(
            &template.declaration,
            zirk_cli::zpkg::PortableGenericDeclaration::Constructor(_)
        ) && template.owner.as_deref() == Some("Box")
            && template.constructor_index == Some(0)
    }));
    assert!(
        portable_ir
            .generic_templates
            .iter()
            .any(|template| matches!(
                &template.declaration,
                zirk_cli::zpkg::PortableGenericDeclaration::ClassMethod(method)
                    if method.name.name == "echo" && method.type_params.len() == 1
            ))
    );
    let public_api: serde_json::Value =
        serde_json::from_slice(&verified_payload.entries["public.api.json"])
            .expect("decode public API");
    assert!(
        public_api["module_imports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|import| {
                import["source_file"] == "src/api.zrk"
                    && import["source_kind"] == "package"
                    && import["source_path"] == "std.io"
                    && import["names"][0]["name"] == "stdout"
            })
    );
    assert!(
        public_api["module_imports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|import| {
                import["source_file"] == "src/api.zrk"
                    && import["source_kind"] == "local"
                    && import["source_path"] == "./types"
                    && import["names"][0]["name"] == "ValueOf"
            })
    );
    let declarations = public_api["declarations"].as_array().unwrap();
    let echo_api = declarations
        .iter()
        .find(|declaration| declaration["name"] == "echo")
        .expect("generic function is in portable API");
    assert_eq!(echo_api["type_parameters"][0]["default"], "User");
    assert_eq!(
        echo_api["type_parameters"][0]["constraints"][0],
        "ValueOf<Int32>"
    );
    let contract = declarations
        .iter()
        .find(|declaration| declaration["name"] == "ValueOf")
        .expect("generic contract is part of portable API");
    assert_eq!(contract["type_parameters"][0]["name"], "T");
    assert_eq!(contract["members"][0]["returns"], "T");
    let status = declarations
        .iter()
        .find(|declaration| declaration["name"] == "Status")
        .expect("enum is part of the portable API");
    assert!(
        status["variants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|variant| { variant["name"] == "Ready" })
    );
    let user_id = declarations
        .iter()
        .find(|declaration| declaration["name"] == "UserId")
        .expect("type alias is part of the portable API");
    assert_eq!(user_id["returns"], "Int32");
    let greet_api = declarations
        .iter()
        .find(|declaration| declaration["name"] == "greet")
        .expect("defaulted function is part of the portable API");
    assert_eq!(greet_api["parameters"][0]["default_value"], "\"client\"");
    let failure_api = declarations
        .iter()
        .find(|declaration| declaration["name"] == "failure")
        .expect("throwing function is part of the portable API");
    assert_eq!(failure_api["throws"][0], "InvalidArgumentError");
    let read_mode_api = declarations
        .iter()
        .find(|declaration| declaration["name"] == "read_mode")
        .expect("capability-bearing function is part of the portable API");
    assert!(
        read_mode_api["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|capability| capability == "environment.read"),
        "capability effects are preserved in typed API: {read_mode_api}"
    );
    let child_api = declarations
        .iter()
        .find(|declaration| declaration["name"] == "Child")
        .expect("inherited class is part of the portable API");
    assert_eq!(child_api["extends"], "Parent");
    let mutable_counter = declarations
        .iter()
        .find(|declaration| declaration["name"] == "MutableCounter")
        .expect("mutable fields are part of the portable API");
    assert!(
        mutable_counter["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| {
                member["name"] == "count"
                    && member["mutability"] == "mutable"
                    && member["default_value"] == "3"
            })
    );
    let multi_ctor_api = declarations
        .iter()
        .find(|declaration| declaration["name"] == "MultiCtor")
        .expect("constructor is part of the portable API");
    let multi_ctor = multi_ctor_api["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["kind"] == "constructor")
        .expect("public constructor is present");
    assert_eq!(multi_ctor["parameters"][0]["default_value"], "\"default\"");
    let provenance: zirk_cli::zpkg::PortableProvenance =
        serde_json::from_slice(&verified_payload.entries["provenance.json"]).unwrap();
    assert!(
        provenance
            .origins
            .iter()
            .any(|origin| { origin.parent.is_some() && origin.expansion_round >= 2 })
    );
    let user = declarations
        .iter()
        .find(|declaration| declaration["name"] == "User")
        .expect("decorated class is part of portable API");
    assert!(user["members"].as_array().unwrap().iter().any(|member| {
        member["name"] == "id"
            && member["kind"] == "field"
            && !member["generated_by"].as_array().unwrap().is_empty()
    }));
    let mut invalid_provenance = verified_payload.clone();
    let mut provenance: zirk_cli::zpkg::PortableProvenance =
        serde_json::from_slice(&invalid_provenance.entries["provenance.json"]).unwrap();
    let origin = provenance
        .origins
        .first_mut()
        .expect("decorator origin exists");
    origin.parent = Some(origin.id.clone());
    invalid_provenance.entries.insert(
        "provenance.json".into(),
        serde_json::to_vec(&provenance).unwrap(),
    );
    assert!(
        zirk_cli::zpkg::verify_payload(&invalid_provenance)
            .unwrap_err()
            .0
            .contains("missing parent")
    );

    let mut missing_origin_reference = verified_payload.clone();
    let mut api: serde_json::Value =
        serde_json::from_slice(&missing_origin_reference.entries["public.api.json"]).unwrap();
    let user = api["declarations"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|declaration| declaration["name"] == "User")
        .unwrap();
    let generated_member = user["members"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|member| member["name"] == "id")
        .unwrap();
    generated_member["generated_by"] = serde_json::json!([format!("sha256:{}", "f".repeat(64))]);
    missing_origin_reference
        .entries
        .insert("public.api.json".into(), serde_json::to_vec(&api).unwrap());
    assert!(
        zirk_cli::zpkg::verify_payload(&missing_origin_reference)
            .unwrap_err()
            .0
            .contains("missing provenance")
    );
    let mut invalid_import = verified_payload.clone();
    let mut api: serde_json::Value =
        serde_json::from_slice(&invalid_import.entries["public.api.json"]).unwrap();
    api["module_imports"][0]["source_path"] = serde_json::json!("../../escape");
    invalid_import
        .entries
        .insert("public.api.json".into(), serde_json::to_vec(&api).unwrap());
    assert!(
        zirk_cli::zpkg::verify_payload(&invalid_import)
            .unwrap_err()
            .0
            .contains("invalid source")
    );
    let mut invalid_api = verified_payload.clone();
    let mut api: serde_json::Value =
        serde_json::from_slice(&invalid_api.entries["public.api.json"]).unwrap();
    api["module_reexports"][0]["name"] = serde_json::json!("renamed");
    invalid_api
        .entries
        .insert("public.api.json".into(), serde_json::to_vec(&api).unwrap());
    assert!(
        zirk_cli::zpkg::verify_payload(&invalid_api)
            .unwrap_err()
            .0
            .contains("fingerprint")
    );
    let mut invalid_export = verified_payload.clone();
    let mut ir: serde_json::Value =
        serde_json::from_slice(&invalid_export.entries["portable.ir.json"]).unwrap();
    ir["exports"][0]["abi_fingerprint"] = serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    invalid_export
        .entries
        .insert("portable.ir.json".into(), serde_json::to_vec(&ir).unwrap());
    assert!(
        zirk_cli::zpkg::verify_payload(&invalid_export)
            .unwrap_err()
            .0
            .contains("mismatched ABI fingerprint")
    );
    let verified = Command::new(compiler())
        .args(["package", "verify"])
        .arg(&artifact)
        .output()
        .expect("verify package artifact");
    assert!(
        verified.status.success(),
        "package verification failed:\n{}",
        String::from_utf8_lossy(&verified.stderr)
    );

    let tags = root.join("tags");
    std::fs::create_dir_all(tags.join("src")).expect("create second package source root");
    std::fs::write(
        tags.join(".zkinit"),
        "project { name: \"acme.tags\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .expect("write second package manifest");
    std::fs::write(
        tags.join("src/package.zrk"),
        "package acme.tags; share mod api from \"./api\";",
    )
    .expect("write second package module root");
    std::fs::write(
        tags.join("src/api.zrk"),
        "package acme.tags; share fn label(value: String): String { return \"[\" + value + \"]\"; }",
    )
    .expect("write second package API");
    let tags_artifact = root.join("tags.zpkg");
    let tags_created = Command::new(compiler())
        .args(["package", "create"])
        .arg(&tags)
        .arg("--output")
        .arg(&tags_artifact)
        .output()
        .expect("create second package artifact");
    assert!(
        tags_created.status.success(),
        "second package creation failed:\n{}",
        String::from_utf8_lossy(&tags_created.stderr)
    );

    let wrapper = root.join("wrapper");
    std::fs::create_dir_all(wrapper.join("src")).expect("create wrapper package source root");
    std::fs::write(
        wrapper.join(".zkinit"),
        "project { name: \"acme.wrapper\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\ndependencies { acme.tags: { from: \"path:../tags.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .expect("write wrapper package manifest");
    std::fs::write(
        wrapper.join("src/package.zrk"),
        "package acme.wrapper; share mod api from \"./api\";",
    )
    .expect("write wrapper package module root");
    std::fs::write(
        wrapper.join("src/api.zrk"),
        "package acme.wrapper; import { label } from acme.tags::api; share fn wrap_label(value: String): String { return label(value); }",
    )
    .expect("write package-to-package call");
    let wrapper_install = Command::new(compiler())
        .arg("install")
        .current_dir(&wrapper)
        .output()
        .expect("install wrapper package artifact dependency");
    assert!(
        wrapper_install.status.success(),
        "wrapper dependency installation failed:\n{}",
        String::from_utf8_lossy(&wrapper_install.stderr)
    );
    let wrapper_artifact = root.join("wrapper.zpkg");
    let wrapper_created = Command::new(compiler())
        .args(["package", "create"])
        .arg(&wrapper)
        .arg("--output")
        .arg(&wrapper_artifact)
        .output()
        .expect("create package-to-package artifact");
    assert!(
        wrapper_created.status.success(),
        "wrapper package creation failed:\n{}",
        String::from_utf8_lossy(&wrapper_created.stderr)
    );
    let wrapper_payload = zirk_cli::zpkg::read(&wrapper_artifact).expect("read wrapper artifact");
    let wrapper_ir: zirk_cli::zpkg::PortableIrEnvelope =
        serde_json::from_slice(&wrapper_payload.entries["portable.ir.json"])
            .expect("decode wrapper portable IR");
    assert_eq!(wrapper_ir.dependencies.len(), 1);
    assert_eq!(wrapper_ir.dependencies[0].package, "acme.tags");
    let tags_payload = zirk_cli::zpkg::read(&tags_artifact).expect("read tags artifact");
    let tags_api: zirk_cli::zpkg::PortableApi =
        serde_json::from_slice(&tags_payload.entries["public.api.json"]).expect("decode tags API");
    assert_eq!(
        wrapper_ir.dependencies[0].api_fingerprint,
        tags_api.fingerprint
    );

    let changed_tags = root.join("tags-changed");
    std::fs::create_dir_all(changed_tags.join("src"))
        .expect("create changed tags package source root");
    std::fs::write(
        changed_tags.join(".zkinit"),
        "project { name: \"acme.tags\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .expect("write changed tags package manifest");
    std::fs::write(
        changed_tags.join("src/package.zrk"),
        "package acme.tags; share mod api from \"./api\";",
    )
    .expect("write changed tags module root");
    std::fs::write(
        changed_tags.join("src/api.zrk"),
        "package acme.tags; share fn label(value: Int32): String { return value.to_string(); }",
    )
    .expect("write incompatible tags API");
    let changed_tags_artifact = root.join("tags-changed.zpkg");
    let changed_tags_created = Command::new(compiler())
        .args(["package", "create"])
        .arg(&changed_tags)
        .arg("--output")
        .arg(&changed_tags_artifact)
        .output()
        .expect("create incompatible tags API artifact");
    assert!(
        changed_tags_created.status.success(),
        "incompatible tags package creation failed:\n{}",
        String::from_utf8_lossy(&changed_tags_created.stderr)
    );

    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"acme.client\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { acme.models: { from: \"path:../models.zpkg\"; version: \"^1.2\"; }; acme.tags: { from: \"path:../tags.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .expect("write client manifest");
    let client_source = r#"import { stdout } from std.io;
import { User, echo, MultiCtor, Box, adder, greet, join, failure, Status, UserId, MutableCounter, Parent, Child } from acme.models::api;
import { ValueOf } from acme.models::types;
import { label } from acme.tags::api;
fn main(): Void { inmut user: User = User(); inmut multi: MultiCtor = MultiCtor(); inmut box: Box<Int32> = Box<Int32>(7); inmut id: Int32 = user.id; inmut value: Int32 = user.value(); inmut contract_view: ValueOf<Int32> = user; inmut contract_value: Int32 = contract_view.value(); inmut generic_value: User = echo(user); inmut method_generic: User = user.echo(user); inmut add: Fn(Int32) => Int32 = adder(4); inmut tagged: String = label("ready"); inmut greeting: String = greet(); inmut joined: String = join("parts", "a", "b"); inmut status: Status = Status.Ready; inmut user_id: UserId = 7; inmut counter: MutableCounter = MutableCounter(); inmut count: Int32 = counter.count; inmut parent: Parent = Child(); _ = status; _ = user_id; _ = parent; try { _ = failure(); } catch InvalidArgumentError(_) { stdout.println("caught"); } stdout.println(id.to_string()); stdout.println(value.to_string()); stdout.println(contract_value.to_string()); stdout.println(generic_value.value().to_string()); stdout.println(method_generic.value().to_string()); stdout.println(add(3).to_string()); stdout.println(tagged); stdout.println(greeting); stdout.println(joined); stdout.println(count.to_string()); }
main();"#;
    std::fs::write(app.join("src/main.zrk"), client_source).expect("write package client");

    let source_app = root.join("source-app");
    std::fs::create_dir_all(source_app.join("src")).expect("create source client source root");
    std::fs::write(
        source_app.join(".zkinit"),
        "project { name: \"acme.source-client\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { acme.models: { from: \"path:../package\"; version: \"^1.2\"; }; acme.tags: { from: \"path:../tags\"; version: \"^1.0\"; } }\n",
    )
    .expect("write source client manifest");
    std::fs::write(source_app.join("src/main.zrk"), client_source)
        .expect("write source-backed client");
    let source_installed = Command::new(compiler())
        .arg("install")
        .current_dir(&source_app)
        .output()
        .expect("install source package dependencies");
    assert!(
        source_installed.status.success(),
        "source dependency installation failed:\n{}",
        String::from_utf8_lossy(&source_installed.stderr)
    );
    let installed = Command::new(compiler())
        .arg("install")
        .current_dir(&app)
        .output()
        .expect("install local artifact dependency");
    assert!(
        installed.status.success(),
        "artifact installation failed:\n{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    let lock = std::fs::read_to_string(app.join("zirk.lock")).expect("read generated lockfile");
    assert!(
        lock.contains("sha256:"),
        "lockfile records artifact integrity"
    );
    assert!(
        lock.contains("acme.models"),
        "lockfile keeps logical package identity"
    );
    assert!(
        lock.contains("acme.tags"),
        "lockfile contains both artifacts"
    );
    let verified_models = zirk_cli::zpkg::read(&artifact).expect("read installed model artifact");
    zirk_cli::zpkg::verify_payload(&verified_models).expect("verify installed model artifact");
    let model_cache = app
        .join(".zirk/packages/acme.models/1.2.3")
        .join(verified_models.integrity.trim_start_matches("sha256:"));
    for metadata in ["source-map.json", "provenance.json"] {
        assert_eq!(
            std::fs::read(model_cache.join(".zirk").join(metadata)).unwrap(),
            verified_models.entries[metadata],
            "artifact import retains `{metadata}` for consumer tooling"
        );
    }
    let cached_api: zirk_cli::zpkg::PortableApi =
        serde_json::from_slice(&std::fs::read(model_cache.join(".zirk/public.api.json")).unwrap())
            .expect("read materialized typed API");
    let generated_user = cached_api
        .declarations
        .iter()
        .find(|declaration| declaration.name == "User")
        .expect("generated API declaration survives artifact import");
    let generated_id = generated_user
        .members
        .iter()
        .find(|member| member.name == "id")
        .expect("generated member survives artifact import");
    assert!(!generated_id.generated_by.is_empty());
    let cached_origins: zirk_cli::zpkg::PortableProvenance =
        serde_json::from_slice(&std::fs::read(model_cache.join(".zirk/provenance.json")).unwrap())
            .expect("read materialized provenance");
    assert!(generated_id.generated_by.iter().all(|origin_id| {
        cached_origins
            .origins
            .iter()
            .any(|origin| &origin.id == origin_id)
    }));
    let provenance_path = model_cache.join(".zirk/provenance.json");
    let original_provenance = std::fs::read(&provenance_path).unwrap();
    std::fs::write(&provenance_path, b"{}").expect("tamper materialized provenance");
    assert!(
        zirk_cli::zpkg::verify_materialized_api_package(&verified_models, &model_cache)
            .unwrap_err()
            .0
            .contains("metadata `.zirk/provenance.json`"),
        "tampered imported provenance must be rejected"
    );
    std::fs::write(&provenance_path, original_provenance)
        .expect("restore verified materialized provenance");

    let mut source_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let source_frontend = zirk_cli::frontend::run_frontend(&source_app, &mut source_diagnostics)
        .unwrap_or_else(|| {
            panic!(
                "source-backed client type-checks: {}",
                source_diagnostics.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
    let mut artifact_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let artifact_frontend = zirk_cli::frontend::run_frontend(&app, &mut artifact_diagnostics)
        .unwrap_or_else(|| {
            panic!(
                "artifact-backed client type-checks: {}",
                artifact_diagnostics.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
    let entry_types = |frontend: &zirk_cli::frontend::FrontendResult| {
        let file = frontend
            .sources
            .files()
            .find_map(|(id, source)| {
                source
                    .name()
                    .replace('\\', "/")
                    .ends_with("/src/main.zrk")
                    .then_some(id)
            })
            .expect("client entry source is loaded");
        let mut types = frontend
            .checked
            .expr_types
            .iter()
            .filter(|(span, _)| span.file == file)
            .map(|(span, ty)| (span.start, span.end, frontend.checked.describe_type(*ty)))
            .collect::<Vec<_>>();
        types.sort();
        types
    };
    assert_eq!(
        entry_types(&source_frontend),
        entry_types(&artifact_frontend),
        "source-package and artifact API imports type-check the same client expressions"
    );
    let chain_app = root.join("chain-app");
    std::fs::create_dir_all(chain_app.join("src")).expect("create dependency-chain client");
    std::fs::write(
        chain_app.join(".zkinit"),
        "project { name: \"acme.chain-client\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { acme.tags: { from: \"path:../tags.zpkg\"; version: \"^1.0\"; }; acme.wrapper: { from: \"path:../wrapper.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .expect("write source-free dependency-chain client manifest");
    std::fs::write(
        chain_app.join("src/main.zrk"),
        "import { stdout } from std.io; import { wrap_label } from acme.wrapper::api; stdout.println(wrap_label(\"source-free\"));",
    )
    .expect("write source-free dependency-chain client");
    let chain_install = Command::new(compiler())
        .arg("install")
        .current_dir(&chain_app)
        .output()
        .expect("install dependency-chain client artifacts");
    assert!(
        chain_install.status.success(),
        "dependency-chain install failed:\n{}",
        String::from_utf8_lossy(&chain_install.stderr)
    );
    std::fs::remove_dir_all(&package).expect("remove original package checkout");
    std::fs::remove_dir_all(&tags).expect("remove second package checkout");
    std::fs::remove_dir_all(&wrapper).expect("remove wrapper package source checkout");
    std::fs::remove_dir_all(&changed_tags).expect("remove changed package source checkout");

    let run = Command::new(compiler())
        .args(["run", "."])
        .current_dir(&app)
        .output()
        .expect("run package client natively");
    assert!(
        run.status.success(),
        "artifact-backed client failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "constructed\ndefault\ncaught\n0\n7\n7\n7\n7\n7\n[ready]\nclient\nparts\n3\n"
    );

    let chain_run = Command::new(compiler())
        .args(["run", "."])
        .current_dir(&chain_app)
        .output()
        .expect("run source-free package dependency chain");
    assert!(
        chain_run.status.success(),
        "source-free package dependency chain failed:\n{}",
        String::from_utf8_lossy(&chain_run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&chain_run.stdout),
        "[source-free]\n"
    );

    std::fs::copy(&changed_tags_artifact, &tags_artifact)
        .expect("replace dependency artifact with a different API/ABI");
    let mismatch_app = root.join("mismatch-app");
    std::fs::create_dir_all(mismatch_app.join("src")).expect("create mismatch client");
    std::fs::write(
        mismatch_app.join(".zkinit"),
        "project { name: \"acme.mismatch-client\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { acme.tags: { from: \"path:../tags.zpkg\"; version: \"^1.0\"; }; acme.wrapper: { from: \"path:../wrapper.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .expect("write mismatched dependency client manifest");
    std::fs::write(
        mismatch_app.join("src/main.zrk"),
        "import { wrap_label } from acme.wrapper::api; _ = wrap_label(\"mismatch\");",
    )
    .expect("write mismatched dependency client");
    let mismatch_install = Command::new(compiler())
        .arg("install")
        .current_dir(&mismatch_app)
        .output()
        .expect("install mismatched dependency client");
    assert!(
        mismatch_install.status.success(),
        "mismatched client installation failed before compiler link validation:\n{}",
        String::from_utf8_lossy(&mismatch_install.stderr)
    );
    let mismatch_build = Command::new(compiler())
        .args(["build", "."])
        .current_dir(&mismatch_app)
        .output()
        .expect("reject mismatched dependency before object emission");
    let mismatch_stderr = String::from_utf8_lossy(&mismatch_build.stderr);
    assert!(
        !mismatch_build.status.success()
            && mismatch_stderr.contains("different API/ABI")
            && mismatch_stderr.contains("acme.wrapper")
            && mismatch_stderr.contains("acme.tags"),
        "mismatched dependency should fail before emission with an identity diagnostic:\n{mismatch_stderr}"
    );

    let mut tampered = std::fs::read(&artifact).expect("read generated artifact");
    *tampered.last_mut().expect("artifact has contents") ^= 1;
    std::fs::write(&artifact, tampered).expect("tamper artifact fixture");
    let stale = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&app)
        .output()
        .expect("check modified locked artifact");
    assert!(
        !stale.status.success(),
        "tampered artifact must fail the lock gate"
    );
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("SHA-256 integrity check"),
        "tampered artifact should fail before import:\n{}",
        String::from_utf8_lossy(&stale.stderr)
    );
    std::fs::remove_dir_all(root).expect("remove artifact test workspace");
}

#[test]
fn imported_zpkg_semantic_diagnostic_points_to_decorator_origin_without_source() {
    let root = workspace().with_file_name(format!("zirk-zpkg-origin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let package = root.join("package");
    let app = root.join("app");
    std::fs::create_dir_all(package.join("src")).expect("create producer source root");
    std::fs::create_dir_all(app.join("src")).expect("create consumer source root");
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.origins\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .expect("write producer manifest");
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.origins; share mod api from \"./api\";",
    )
    .expect("write producer root module");
    std::fs::write(
        package.join("src/api.zrk"),
        "class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
         fn dec WithGeneratedId() { class(target) { match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"id\", \"Int32\", \"public\", \"immutable\", false)); } _ => {} } } }\n\
         @WithGeneratedId share class User {}",
    )
    .expect("write decorated producer API");
    let original_artifact = root.join("origins.zpkg");
    zirk_cli::zpkg::create_from_project(&package, &original_artifact)
        .expect("create source-free producer artifact");

    let original = zirk_cli::zpkg::read(&original_artifact).expect("read producer artifact");
    let mut api: zirk_cli::zpkg::PortableApi =
        serde_json::from_slice(&original.entries["public.api.json"]).unwrap();
    let user = api
        .declarations
        .iter_mut()
        .find(|declaration| declaration.name == "User")
        .expect("find decorated declaration");
    let generated_id = user
        .members
        .iter_mut()
        .find(|member| member.name == "id")
        .expect("find generated field");
    assert!(!generated_id.generated_by.is_empty());
    generated_id.returns = Some("MissingGeneratedType".into());
    generated_id.signature = generated_id
        .signature
        .replace("Int32", "MissingGeneratedType");
    zirk_cli::zpkg::refresh_typed_api_fingerprint(&mut api).unwrap();

    let mut entries = std::collections::BTreeMap::new();
    for indexed in &original.index.entries {
        let bytes = if indexed.path == "public.api.json" {
            serde_json::to_vec(&api).unwrap()
        } else {
            original.entries[&indexed.path].clone()
        };
        entries.insert(indexed.path.clone(), (indexed.kind.clone(), bytes));
    }
    let invalid_api_artifact = root.join("invalid-generated-api.zpkg");
    let bytes = zirk_cli::zpkg::encode("acme.origins", "1.0.0", entries).unwrap();
    zirk_cli::zpkg::write_atomic(&invalid_api_artifact, &bytes).unwrap();

    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"acme.origin-consumer\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { acme.origins: { from: \"path:../invalid-generated-api.zpkg\"; version: \"^1.0\"; }; }\n",
    )
    .expect("write consumer manifest");
    std::fs::write(
        app.join("src/main.zrk"),
        "import { User } from acme.origins::api; fn main(): Void { inmut user: User = User(); } main();",
    )
    .expect("write source-free consumer");
    std::fs::remove_dir_all(&package).expect("remove producer source checkout");
    zirk_cli::packages::install_project(&app, true).expect("install artifact without sources");

    let mut diagnostics = zirk_diagnostics::DiagnosticSink::new();
    assert!(
        zirk_cli::frontend::run_frontend(&app, &mut diagnostics).is_none(),
        "the deliberately invalid generated API must fail semantic analysis"
    );
    let diagnostic = diagnostics
        .diagnostics()
        .iter()
        .find(|diagnostic| {
            diagnostic.related.iter().any(|related| {
                related.location.file == "zirk-package://acme.origins/1.0.0/src/api.zrk"
                    && related.message.contains("@WithGeneratedId")
            })
        })
        .unwrap_or_else(|| {
            panic!(
                "imported API error must carry the decorator origin:\n{}",
                diagnostics.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
    let origin = diagnostic
        .related
        .iter()
        .find(|related| related.message.contains("@WithGeneratedId"))
        .unwrap();
    assert_eq!(origin.location.line, 3);
    assert_eq!(origin.location.column, 1);
    assert!(
        diagnostic
            .location
            .as_ref()
            .unwrap()
            .file
            .contains(".zirk/packages")
    );
    assert!(
        !package.exists(),
        "the consumer diagnostic must not rely on package source checkout"
    );
    let _ = std::fs::remove_dir_all(root);
}
