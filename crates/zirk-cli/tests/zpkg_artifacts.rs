#[path = "common/orphans.rs"]
mod orphans;

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_WORKSPACE: AtomicU64 = AtomicU64::new(0);

fn compiler() -> PathBuf {
    orphans::end_programs_if_interrupted();
    PathBuf::from(env!("CARGO_BIN_EXE_zirk"))
}

fn workspace() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "zirk-zpkg-e2e-{}-{}",
        std::process::id(),
        NEXT_WORKSPACE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create artifact fixture root");
    root
}

fn install_project(root: &std::path::Path) {
    let installed = Command::new(compiler())
        .args(["install"])
        .current_dir(root)
        .output()
        .expect("install package dependencies and create lockfile");
    assert!(
        installed.status.success(),
        "package dependency installation failed:\n{}",
        String::from_utf8_lossy(&installed.stderr)
    );
}

/// Rewrites an artifact as one that predates the record of its dependencies.
fn forget_built_against(path: &std::path::Path) {
    let artifact = zirk_cli::zpkg::read(path).expect("read artifact");
    let entries = artifact
        .index
        .entries
        .iter()
        .map(|entry| {
            let mut bytes = artifact.entries[&entry.path].clone();
            if entry.path == "portable.ir.json" {
                let mut module: serde_json::Value =
                    serde_json::from_slice(&bytes).expect("portable IR");
                module
                    .as_object_mut()
                    .expect("portable IR object")
                    .remove("built_against");
                bytes = serde_json::to_vec(&module).expect("portable IR");
            }
            (entry.path.clone(), (entry.kind.clone(), bytes))
        })
        .collect();
    let bytes = zirk_cli::zpkg::encode(
        &artifact.index.package,
        artifact.index.version.clone(),
        entries,
    )
    .expect("encode artifact");
    std::fs::write(path, bytes).expect("write artifact");
}

#[test]
fn component_template_provenance_is_verified_in_package_artifacts() {
    let root = workspace().join("component-template-provenance");
    let package = root.join("package");
    let generator = package.join("gen");
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::create_dir_all(package.join("templates")).unwrap();
    std::fs::create_dir_all(generator.join("src")).unwrap();
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.components\"; version: \"1.0.0\"; type: package; root: \"src/main.zrk\"; }\nsource \"src\";\ndependencies { acme.gen: { from: \"path:gen\"; version: \"=1.0.0\"; } }\ngenerators { components: { package: \"acme.gen\"; version: \"1.0.0\"; inputs: [\"templates/card.html\"]; output: \"generated/views\"; budget: { max_steps: 100; max_input_bytes: 2048; max_output_bytes: 4096; max_files: 4; }; } }\n",
    )
    .unwrap();
    std::fs::write(
        package.join("templates/card.html"),
        "<button on:click=\"save\">{{ title }}</button>",
    )
    .unwrap();
    std::fs::write(
        generator.join(".zkinit"),
        "project { name: \"acme.gen\"; version: \"1.0.0\"; type: package; }\n",
    )
    .unwrap();
    std::fs::write(
        generator.join("src/package.zrk"),
        "package acme.gen; share fn placeholder(): Void {}",
    )
    .unwrap();
    let generator_manifest = zirk_cli::project::read_manifest(&generator.join(".zkinit")).unwrap();
    let hash = zirk_cli::project::package_integrity_hash(&generator, &generator_manifest).unwrap();
    let locked = zirk_cli::project::LockedPackage {
        name: "acme.gen".into(),
        version: "1.0.0".into(),
        source: "local".into(),
        locator: "path:gen".into(),
        revision: None,
        registry_identity: None,
        signing_key_id: None,
        hash: format!("sha256:{hash}"),
        package_root: "src/package.zrk".into(),
    };
    std::fs::write(
        package.join("zirk.lock"),
        zirk_cli::project::format_lockfile(&zirk_cli::project::Lockfile {
            packages: [(locked.name.clone(), locked)].into(),
        }),
    )
    .unwrap();
    std::fs::write(
        package.join("src/main.zrk"),
        r#"package acme.components;
class ComponentBinding { construct(public template_name: String, public member: String, public kind: String) {} }
class ComponentDescriptor { construct(public component: String, public template_input: String, public bindings: List<ComponentBinding>) {} }
fn component_bindings(): List<ComponentBinding> { mut bindings: List<ComponentBinding> = List(); bindings.add(ComponentBinding("title", "title", "text")); bindings.add(ComponentBinding("click", "save", "event")); return bindings; }
fn dec Component() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("component", ComponentDescriptor(target.name, "templates/card.html", component_bindings())); } _ => {} } } }
@Component share class Card { public inmut title: String; save(): Void {} }
"#,
    )
    .unwrap();

    install_project(&package);

    let mut frontend_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&package, &mut frontend_diagnostics)
        .unwrap_or_else(|| {
            panic!(
                "{}",
                frontend_diagnostics.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
    let frontend_api =
        zirk_cli::zpkg::build_portable_api("acme.components", "1.0.0", &frontend).unwrap();
    assert!(frontend_api.declarations.iter().any(|declaration| {
        declaration.name == "_zirk_render_Card"
            && declaration.module_path == ["zirk_framework_components_generated"]
    }));

    let artifact_path = root.join("components.zpkg");
    let created = Command::new(compiler())
        .args(["package", "create"])
        .arg(&package)
        .arg("--output")
        .arg(&artifact_path)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "package creation failed:\n{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let verified = zirk_cli::zpkg::read(&artifact_path).unwrap();
    zirk_cli::zpkg::verify_payload(&verified).unwrap();
    let metadata: serde_json::Value =
        serde_json::from_slice(&verified.entries["framework-metadata.json"]).unwrap();
    assert_eq!(metadata["schema_version"], 2);
    let mappings = metadata["component_templates"].as_array().unwrap();
    assert_eq!(mappings.len(), 2);
    assert!(mappings.iter().all(|mapping| {
        mapping["template"]["file"] == "acme.components/templates/card.html"
            && mapping["generated_file"] == "src/zirk_framework_components_generated.zrk"
            && mapping["generated_line"]
                .as_u64()
                .is_some_and(|line| line > 0)
    }));
    assert_eq!(metadata["generators"][0]["id"], "components");
    assert_eq!(metadata["generators"][0]["package"], "acme.gen");
    assert_eq!(metadata["generators"][0]["version"], "1.0.0");
    assert_eq!(
        metadata["generators"][0]["inputs"][0],
        "templates/card.html"
    );
    let packaged_manifest = std::str::from_utf8(&verified.entries["manifest.zkinit"]).unwrap();
    assert!(!packaged_manifest.contains("acme.gen"));
    assert!(!packaged_manifest.contains("generators {"));
    let portable_ir: zirk_cli::zpkg::PortableIrEnvelope =
        serde_json::from_slice(&verified.entries["portable.ir.json"]).unwrap();
    let portable_function_names = portable_ir
        .module
        .functions
        .iter()
        .map(|function| function.name.as_str())
        .collect::<Vec<_>>();
    assert!(
        portable_function_names
            .iter()
            .any(|name| name.contains("$_zirk_render_Card")),
        "portable functions: {portable_function_names:?}"
    );
    assert!(
        portable_ir
            .module
            .functions
            .iter()
            .any(|function| { function.name.contains("$_zirk_event_Card_click") })
    );
    assert!(
        portable_ir
            .module
            .strings
            .iter()
            .any(|literal| literal == "<button ")
    );
    assert!(
        portable_ir
            .module
            .strings
            .iter()
            .any(|literal| literal == "</button>")
    );
    let public_api: serde_json::Value =
        serde_json::from_slice(&verified.entries["public.api.json"]).unwrap();
    assert!(
        public_api["declarations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|declaration| declaration["name"] == "_zirk_render_Card"),
        "portable declarations: {:?}",
        public_api["declarations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|declaration| declaration["name"].clone())
            .collect::<Vec<_>>()
    );
    std::fs::remove_dir_all(package.join("src")).unwrap();
    std::fs::remove_dir_all(package.join("templates")).unwrap();
    let app = root.join("consumer");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"demo.component-consumer\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.components: { from: \"path:../components.zpkg\"; version: \"=1.0.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        app.join("src/main.zrk"),
        "import { Card } from acme.components;\nimport { _zirk_render_Card } from acme.components::zirk_framework_components_generated;\nfn main(): Void { mut rendered: String = _zirk_render_Card(Card(title: \"Hello\")); }\n",
    )
    .unwrap();
    let installed = Command::new(compiler())
        .args(["install"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "artifact install failed:\n{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    let checked = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "source-free consumer check failed:\n{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let mut incompatible_types = verified.clone();
    let mut tampered_types: serde_json::Value =
        serde_json::from_slice(&incompatible_types.entries["framework-metadata.json"]).unwrap();
    tampered_types["records"][0]["descriptor"]["value"]["field_types"][0][1] =
        serde_json::Value::String("Boolean".into());
    incompatible_types.entries.insert(
        "framework-metadata.json".into(),
        serde_json::to_vec(&tampered_types).unwrap(),
    );
    assert!(
        zirk_cli::zpkg::verify_payload(&incompatible_types)
            .unwrap_err()
            .0
            .contains("incompatible declared field types")
    );
    let mut invalid = verified.clone();
    let mut tampered: serde_json::Value =
        serde_json::from_slice(&invalid.entries["framework-metadata.json"]).unwrap();
    tampered["component_templates"][0]["component_reference"] =
        serde_json::Value::String("sha256:invalid".into());
    invalid.entries.insert(
        "framework-metadata.json".into(),
        serde_json::to_vec(&tampered).unwrap(),
    );
    assert!(
        zirk_cli::zpkg::verify_payload(&invalid)
            .unwrap_err()
            .0
            .contains("component template provenance is invalid")
    );
}

#[test]
fn persistence_mapping_provenance_is_portable_and_source_free() {
    let root = workspace().join("persistence-mapping-provenance");
    let package = root.join("package");
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.persistence\"; version: \"1.0.0\"; type: package; root: \"src/main.zrk\"; }\nsource \"src\";\n",
    )
    .unwrap();
    std::fs::write(
        package.join("src/main.zrk"),
        r#"package acme.persistence;
class PersistenceFieldDescriptor { construct(public field: String, public column: String, public codec: String, public key: Boolean, public relation: String) {} }
class PersistenceConstraintDescriptor { construct(public name: String, public kind: String, public fields: Array<String>) {} }
class PersistenceDescriptor { construct(public entity: String, public table: String, public fields: List<PersistenceFieldDescriptor>, public constraints: List<PersistenceConstraintDescriptor>) {} }
fn no_constraints(): List<PersistenceConstraintDescriptor> { return List(); }
fn user_fields(): List<PersistenceFieldDescriptor> { mut fields: List<PersistenceFieldDescriptor> = List(); fields.add(PersistenceFieldDescriptor("id", "user_id", "int32", true, "")); fields.add(PersistenceFieldDescriptor("name", "display_name", "string", false, "")); return fields; }
fn dec Entity() { class(target) { match target.transform { Augment(builder) => { builder.emit_metadata("persistence", PersistenceDescriptor(target.name, "users", user_fields(), no_constraints())); } _ => {} } } }
@Entity share class User { public inmut id: Int32; public inmut name: String; }
"#,
    )
    .unwrap();
    let installed_package = Command::new(compiler())
        .args(["install"])
        .current_dir(&package)
        .output()
        .unwrap();
    assert!(
        installed_package.status.success(),
        "package install failed:\n{}",
        String::from_utf8_lossy(&installed_package.stderr)
    );
    let artifact_path = root.join("persistence.zpkg");
    let created = Command::new(compiler())
        .args(["package", "create"])
        .arg(&package)
        .arg("--output")
        .arg(&artifact_path)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "package creation failed:\n{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let verified = zirk_cli::zpkg::read(&artifact_path).unwrap();
    zirk_cli::zpkg::verify_payload(&verified).unwrap();
    let metadata: serde_json::Value =
        serde_json::from_slice(&verified.entries["framework-metadata.json"]).unwrap();
    let mappings = metadata["persistence_mappings"].as_array().unwrap();
    assert_eq!(mappings.len(), 2);
    assert!(mappings.iter().all(|mapping| {
        mapping["generated_file"] == "src/zirk_framework_persistence_generated.zrk"
            && mapping["source"]["file"] == "acme.persistence/src/main.zrk"
            && mapping["generated_line"]
                .as_u64()
                .is_some_and(|line| line > 0)
    }));
    let mut tampered = verified.clone();
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&tampered.entries["framework-metadata.json"]).unwrap();
    metadata["persistence_mappings"][0]["source"]["file"] = serde_json::json!("../escape.zrk");
    tampered.entries.insert(
        "framework-metadata.json".into(),
        serde_json::to_vec(&metadata).unwrap(),
    );
    assert!(
        zirk_cli::zpkg::verify_payload(&tampered)
            .unwrap_err()
            .0
            .contains("persistence mapping source")
    );
    let public_api: serde_json::Value =
        serde_json::from_slice(&verified.entries["public.api.json"]).unwrap();
    assert!(
        public_api["declarations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|declaration| {
                declaration["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("_zirk_to_row_"))
                    && declaration["module_path"]
                        == serde_json::json!(["zirk_framework_persistence_generated"])
            })
    );
    assert!(
        public_api["module_reexports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reexport| { reexport["name"] == "zirk_framework_persistence_generated" })
    );
    assert!(
        public_api["module_imports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|import| {
                import["source_file"] == "src/zirk_framework_persistence_generated.zrk"
                    && import["names"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|name| name["name"] == "User")
            }),
        "module imports: {}",
        public_api["module_imports"]
    );
    std::fs::remove_dir_all(package.join("src")).unwrap();

    let app = root.join("consumer");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"demo.persistence-consumer\"; version: \"1.0.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.persistence: { from: \"path:../persistence.zpkg\"; version: \"=1.0.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(app.join("src/main.zrk"), "fn main(): Void {}\n").unwrap();
    let installed = Command::new(compiler())
        .args(["install"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        installed.status.success(),
        "artifact install failed:\n{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    let api =
        serde_json::from_slice::<zirk_cli::zpkg::PortableApi>(&verified.entries["public.api.json"])
            .unwrap();
    let adapter = api
        .declarations
        .iter()
        .find(|declaration| declaration.name.starts_with("_zirk_to_row_"))
        .unwrap();
    let main = format!(
        "import {{ User }} from acme.persistence;\nimport {{ {} }} from acme.persistence::zirk_framework_persistence_generated;\nfn main(): Void {{ mut user = User(id: 1, name: \"Ana\"); mut row = {}(user); }}\n",
        adapter.name, adapter.name
    );
    std::fs::write(app.join("src/main.zrk"), main).unwrap();
    let checked = Command::new(compiler())
        .args(["check", "."])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "source-free consumer check failed:\n{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let ran = Command::new(compiler())
        .args(["run", "."])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "source-free persistence adapter failed at runtime:\n{}",
        String::from_utf8_lossy(&ran.stderr)
    );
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
        "package acme.models;\nshare mod api from \"./api\"; share mod types from \"./types\";\n\
         share class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }\n\
         fn no_dependencies(): Array<String> { return []; }\n\
         fn dec HealthProvider() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata(\"provider\", ProviderDescriptor(\"Health\", \"\", target.name, \"\", \"application\", no_dependencies())); } _ => {} } } }\n\
         @HealthProvider share fn health(): String { return \"ok\"; }",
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

    let mut package_diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let package_frontend = zirk_cli::frontend::run_frontend(&package, &mut package_diagnostics)
        .unwrap_or_else(|| {
            panic!(
                "package frontend check failed: {}",
                package_diagnostics.render(zirk_diagnostics::RenderStyle::Human)
            )
        });
    assert!(
        package_frontend
            .framework_metadata
            .iter()
            .any(|record| record.target_name == "health"),
        "package front end emitted {:?}; origins {:?}; applications {:?}; declarations {:?}; sources {:?}",
        package_frontend
            .framework_metadata
            .iter()
            .map(|record| (&record.target_name, record.target_reference.package()))
            .collect::<Vec<_>>(),
        package_frontend
            .decorator_origins
            .iter()
            .map(|origin| (&origin.target_name, &origin.decorator_name))
            .collect::<Vec<_>>(),
        package_frontend
            .checked
            .decorator_applications
            .iter()
            .map(|application| (&application.decorator_name, &application.target_name))
            .collect::<Vec<_>>(),
        package_frontend
            .checked
            .decorator_declarations
            .iter()
            .map(|declaration| &declaration.name)
            .collect::<Vec<_>>(),
        package_frontend
            .sources
            .files()
            .map(|(_, source)| source.name().to_owned())
            .collect::<Vec<_>>()
    );

    install_project(&package);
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
    install_project(&package_copy);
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
    install_project(&tags);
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
    install_project(&changed_tags);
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
    assert_eq!(
        artifact_frontend.framework_metadata_graph.len(),
        1,
        "locked package metadata should be aggregated; package records {:?}; identities {:?}",
        artifact_frontend.package_framework_metadata,
        artifact_frontend
            .sources
            .files()
            .filter_map(|(_, source)| source.identity())
            .map(|identity| (identity.package.clone(), identity.package_root.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        artifact_frontend.framework_metadata_graph[0].target.id,
        serde_json::from_slice::<zirk_cli::zpkg::PortableFrameworkMetadata>(
            &verified_payload.entries["framework-metadata.json"]
        )
        .unwrap()
        .records[0]
            .target
            .id,
        "the locked consumer graph preserves the package reference identity"
    );
    assert_eq!(
        artifact_frontend.framework_metadata_graph[0].target.package,
        "acme.models"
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
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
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
        String::from_utf8_lossy(&chain_run.stdout).replace("\r\n", "\n"),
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
    let mismatch_stderr = String::from_utf8_lossy(&mismatch_install.stderr);
    assert!(
        !mismatch_install.status.success()
            && mismatch_stderr.contains("`acme.wrapper` was built against `acme.tags`"),
        "other content than the wrapper was built against is refused:\n{mismatch_stderr}"
    );
    // A package without the record is still checked against what it links.
    forget_built_against(&root.join("wrapper.zpkg"));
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
fn locked_zpkg_provider_metadata_is_loaded_into_the_application_plan() {
    let root = std::env::temp_dir().join(format!("zirk-zpkg-provider-plan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let package = root.join("time-package");
    let app = root.join("consumer-app");
    std::fs::create_dir_all(package.join("src")).expect("create provider package source root");
    std::fs::create_dir_all(app.join("src")).expect("create consumer source root");
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.time\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .expect("write provider package manifest");
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.time; share mod api from \"./api\";",
    )
    .expect("write provider package root");
    std::fs::write(
        package.join("src/api.zrk"),
        r#"package acme.time;
share class ProviderDescriptor { construct(public token: String, public qualifier: String, public implementation: String, public factory: String, public scope: String, public dependencies: Array<String>) {} }
fn dec ClockProvider() { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor("Clock", "", target.name, "", "application", no_dependencies())); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
share class Clock { construct() {} }
@ClockProvider share fn clock(): Clock { return Clock(); }
"#,
    )
    .expect("write package provider");
    install_project(&package);
    let artifact = root.join("time.zpkg");
    let created = Command::new(compiler())
        .args(["package", "create"])
        .arg(&package)
        .arg("--output")
        .arg(&artifact)
        .output()
        .expect("create provider artifact");
    assert!(
        created.status.success(),
        "provider artifact creation failed:\n{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let package_bytes = std::fs::read(&artifact).expect("read provider artifact");
    let payload = zirk_cli::zpkg::decode(&package_bytes).expect("decode provider artifact");
    let portable_ir: zirk_cli::zpkg::PortableIrEnvelope =
        serde_json::from_slice(&payload.entries["portable.ir.json"])
            .expect("decode provider portable IR");
    let ir_errors = zirk_ir::verify(&portable_ir.module);
    assert!(
        ir_errors.is_ok(),
        "provider artifact contains invalid portable IR: {ir_errors:?}"
    );
    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"acme.consumer\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\ndependencies { acme.time: { from: \"path:../time.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .expect("write application manifest");
    std::fs::write(
        app.join("src/main.zrk"),
        r#"import { Clock, ProviderDescriptor } from acme.time::api;
fn dec ServiceProvider(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
share class UserService { construct(clock: Clock) {} }
@ServiceProvider("UserService", "request", ["Clock"]) share fn user_service(clock: Clock, timezone: String = "UTC"): UserService { return UserService(clock); }
fn main(): Void {}
"#,
    )
    .expect("write package consumer");
    let installed = Command::new(compiler())
        .arg("install")
        .current_dir(&app)
        .output()
        .expect("lock provider artifact");
    assert!(
        installed.status.success(),
        "provider artifact install failed:\n{}",
        String::from_utf8_lossy(&installed.stderr)
    );
    let mut diagnostics = zirk_diagnostics::DiagnosticSink::new();
    let frontend = zirk_cli::frontend::run_frontend(&app, &mut diagnostics).unwrap_or_else(|| {
        panic!(
            "locked package metadata did not load: {}",
            diagnostics.render(zirk_diagnostics::RenderStyle::Human)
        )
    });
    assert_eq!(frontend.provider_plan.construction_order.len(), 2);
    let provider = frontend
        .provider_plan
        .construction_order
        .iter()
        .find(|step| step.implementation.package() == "acme.time")
        .expect("locked package provider is in the plan");
    assert_eq!(provider.implementation.declaration(), "clock");
    assert_eq!(frontend.framework_metadata_graph.len(), 2);
    assert!(
        frontend
            .provider_plan
            .dependencies
            .iter()
            .any(|dependency| {
                dependency.provider.package() == "acme.time"
                    && dependency.provider.declaration() == "clock"
                    && dependency.consumer.declaration() == "user_service"
            })
    );

    std::fs::write(
        app.join("src/main.zrk"),
        r#"import { ProviderDescriptor } from acme.time::api;
fn dec ServiceProvider(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
class MissingClock { construct() {} }
share class UserService { construct(clock: MissingClock) {} }
@ServiceProvider("UserService", "request", ["MissingClock"]) share fn user_service(clock: MissingClock): UserService { return UserService(clock); }
fn main(): Void {}
"#,
    )
    .expect("write package consumer with a missing provider dependency");
    let mut diagnostics = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&app, &mut diagnostics).is_none());
    assert!(
        diagnostics.diagnostics().iter().any(|diagnostic| {
            diagnostic.message.contains("framework provider graph")
                && diagnostic.cause.as_deref().is_some_and(|cause| {
                    cause.contains("user_service")
                        && cause.contains("MissingClock")
                        && cause.contains("parameter 0")
                })
        }),
        "{}",
        diagnostics.render(zirk_diagnostics::RenderStyle::Human)
    );

    std::fs::write(
        app.join("src/main.zrk"),
        r#"import { ProviderDescriptor } from acme.time::api;
fn dec ServiceProvider(token: String, scope: String, dependencies: Array<String>) { function(target) { match target.transform { Augment(builder) => { builder.emit_metadata("provider", ProviderDescriptor(token, "", target.name, "", scope, dependencies)); } _ => {} } } }
fn no_dependencies(): Array<String> { return []; }
class MissingClock { construct() {} }
share class UserService { construct(clock: MissingClock) {} }
@ServiceProvider("UserService", "request", no_dependencies()) share fn user_service(clock: MissingClock): UserService { return UserService(clock); }
fn main(): Void {}
"#,
    )
    .expect("write package consumer with an omitted required dependency");
    let mut diagnostics = zirk_diagnostics::DiagnosticSink::new();
    assert!(zirk_cli::frontend::run_frontend(&app, &mut diagnostics).is_none());
    assert!(
        diagnostics.diagnostics().iter().any(|diagnostic| {
            diagnostic.message.contains("framework provider graph")
                && diagnostic.cause.as_deref().is_some_and(|cause| {
                    cause.contains("required parameter `clock`")
                        && cause.contains("without a typed provider dependency")
                })
        }),
        "{}",
        diagnostics.render(zirk_diagnostics::RenderStyle::Human)
    );
    let _ = std::fs::remove_dir_all(root);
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
            .replace('\\', "/")
            .contains(".zirk/packages")
    );
    assert!(
        !package.exists(),
        "the consumer diagnostic must not rely on package source checkout"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn generators_cross_a_compiled_package_and_clean_up_on_either_side() {
    let root = workspace();
    let package = root.join("package");
    let app = root.join("app");
    std::fs::create_dir_all(package.join("src")).expect("create package source root");
    std::fs::create_dir_all(app.join("src")).expect("create app source root");
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.numbers\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .expect("write package manifest");
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.numbers;\nshare mod api from \"./api\";",
    )
    .expect("write package module root");
    std::fs::write(
        package.join("src/api.zrk"),
        r#"package acme.numbers;
import { stdout } from std.io;
share fn gen naturals(name: String): Int32 {
    mut at = 0;
    try { while true { yield at; at = at + 1; } } finally { stdout.println("close {name}"); }
}
share fn doubled(): Iterator<Int32> { return naturals("doubled").map((x: Int32) => x * 2); }
share fn first_over(source: Iterator<Int32>, limit: Int32): Int32 {
    for value in source { if value > limit { return value; } }
    return -1;
}
"#,
    )
    .expect("write package API");
    install_project(&package);
    let created = Command::new(compiler())
        .args(["package", "create"])
        .arg(&package)
        .arg("--output")
        .arg(root.join("numbers.zpkg"))
        .output()
        .expect("create package artifact");
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    std::fs::write(
        app.join(".zkinit"),
        "project { name: \"acme.client\"; version: \"0.1.0\"; type: application; entry: \"src/main.zrk\"; }\n\
         dependencies { acme.numbers: { from: \"path:../numbers.zpkg\"; version: \"^1.0\"; } }\n",
    )
    .expect("write client manifest");
    // `own` adds a generator of the program to the ones of the package.
    for (own, call, expected) in [
        ("", "", ""),
        (
            "fn gen mine(): Int32 { try { yield 5; yield 9; yield 12; } finally { stdout.println(\"close mine\"); } }\n",
            "stdout.println(\"{first_over(mine(), 6)}\");\n",
            "close mine\n9\n",
        ),
    ] {
        std::fs::write(
            app.join("src/main.zrk"),
            format!(
                "import {{ stdout }} from std.io;\nimport {{ naturals, doubled, first_over }} from acme.numbers::api;\n{own}\
                 for value in naturals(\"app\") {{ if value == 2 {{ break; }} stdout.println(\"{{value}}\"); }}\n\
                 for value in doubled() {{ if value == 4 {{ break; }} }}\n\
                 stdout.println(\"{{first_over(naturals(\"package\"), 3)}}\");\n{call}"
            ),
        )
        .expect("write package client");
        install_project(&app);
        let ran = Command::new(compiler())
            .args(["run", "--no-input"])
            .current_dir(&app)
            .output()
            .expect("run the client");
        assert!(
            ran.status.success(),
            "{}",
            String::from_utf8_lossy(&ran.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&ran.stdout).replace("\r\n", "\n"),
            format!("0\n1\nclose app\nclose doubled\nclose package\n4\n{expected}")
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
