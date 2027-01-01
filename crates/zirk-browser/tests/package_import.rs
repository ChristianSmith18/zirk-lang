use base64::Engine as _;
use std::path::PathBuf;
use zirk_browser::contract::{
    PackageArtifactInput, PackageGraph, PackageLockBinding, PackageSignature, PackageTrustRoot,
    PackageTrustedKey, Request,
};
use zirk_package_core::SignatureEnvelope;

fn temp_root() -> PathBuf {
    std::env::temp_dir().join(format!("zirk-browser-zpkg-{}", std::process::id()))
}

fn signed_fixture_graph(
    mut graph: PackageGraph,
    private_key: &[u8; 32],
    artifact: Vec<u8>,
) -> PackageGraph {
    let input = &mut graph.packages[0];
    let digest = zirk_package_core::artifact_digest(&artifact);
    let mut envelope = SignatureEnvelope {
        schema_version: 1,
        registry_identity: input.signature.registry_identity.clone(),
        package: input.package.clone(),
        version: input.version.clone(),
        artifact_digest: digest.clone(),
        signing_key_id: input.signature.signing_key_id.clone(),
        signature: String::new(),
    };
    envelope.sign(private_key).unwrap();
    input.artifact_base64 = base64::engine::general_purpose::STANDARD.encode(artifact);
    input.signature.artifact_digest = digest.clone();
    input.signature.signature = envelope.signature;
    input.lock.artifact_digest = digest;
    graph
}

fn signed_package_input(
    package: &str,
    version: &str,
    registry_identity: &str,
    signing_key_id: &str,
    private_key: &[u8; 32],
    artifact: &[u8],
) -> PackageArtifactInput {
    let digest = zirk_package_core::artifact_digest(artifact);
    let mut envelope = SignatureEnvelope {
        schema_version: 1,
        registry_identity: registry_identity.into(),
        package: package.into(),
        version: version.into(),
        artifact_digest: digest.clone(),
        signing_key_id: signing_key_id.into(),
        signature: String::new(),
    };
    envelope.sign(private_key).unwrap();
    PackageArtifactInput {
        package: package.into(),
        version: version.into(),
        artifact_base64: base64::engine::general_purpose::STANDARD.encode(artifact),
        signature: PackageSignature {
            schema_version: envelope.schema_version,
            registry_identity: envelope.registry_identity.clone(),
            package: envelope.package.clone(),
            version: envelope.version.clone(),
            artifact_digest: digest.clone(),
            signing_key_id: envelope.signing_key_id.clone(),
            signature: envelope.signature,
        },
        lock: PackageLockBinding {
            registry_identity: registry_identity.into(),
            version: version.into(),
            artifact_digest: digest,
            signing_key_id: signing_key_id.into(),
        },
    }
}

fn replace_zpkg_entry(
    artifact: &zirk_package_core::VerifiedArtifact,
    path: &str,
    content: Vec<u8>,
) -> Vec<u8> {
    let entries = artifact
        .index
        .entries
        .iter()
        .map(|indexed| {
            let bytes = if indexed.path == path {
                content.clone()
            } else {
                artifact.entries[&indexed.path].clone()
            };
            (indexed.path.clone(), (indexed.kind.clone(), bytes))
        })
        .collect();
    zirk_cli::zpkg::encode("acme.browser", "1.0.0", entries).unwrap()
}

#[test]
fn browser_check_imports_verified_source_free_decorator_api() {
    let root = temp_root();
    let package = root.join("package");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.browser\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .unwrap();
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.browser; share mod api from \"./api\";",
    )
    .unwrap();
    std::fs::write(
        package.join("src/api.zrk"),
        "package acme.browser;\n\
         class MemberDescriptor { construct(public name: String, public type_name: String, public visibility: String, public mutability: String, public is_static: Boolean) {} }\n\
         fn dec WithId() { class(target) { match target.transform { Augment(builder) => { builder.add_member(MemberDescriptor(\"id\", \"Int32\", \"public\", \"immutable\", false)); } _ => {} } } }\n\
         share fn ping(): Void {}\n\
         share fn echo<T>(value: T): T { return value; }\n\
         @WithId share class User { echo<T>(value: T): T { return value; } }",
    )
    .unwrap();

    let artifact_path = root.join("package.zpkg");
    zirk_cli::zpkg::create_from_project(&package, &artifact_path).expect("create package");
    let artifact_bytes = std::fs::read(&artifact_path).unwrap();
    let private_key = [9_u8; 32];
    let digest = zirk_package_core::artifact_digest(&artifact_bytes);
    let mut envelope = SignatureEnvelope {
        schema_version: 1,
        registry_identity: "https://packages.example.test/zirk".into(),
        package: "acme.browser".into(),
        version: "1.0.0".into(),
        artifact_digest: digest.clone(),
        signing_key_id: "browser-fixture".into(),
        signature: String::new(),
    };
    envelope.sign(&private_key).unwrap();
    let public_key = zirk_package_core::ed25519_public_key(&private_key).unwrap();
    let graph = PackageGraph {
        schema_version: 1,
        packages: vec![PackageArtifactInput {
            package: "acme.browser".into(),
            version: "1.0.0".into(),
            artifact_base64: base64::engine::general_purpose::STANDARD.encode(&artifact_bytes),
            signature: PackageSignature {
                schema_version: envelope.schema_version,
                registry_identity: envelope.registry_identity.clone(),
                package: envelope.package.clone(),
                version: envelope.version.clone(),
                artifact_digest: envelope.artifact_digest.clone(),
                signing_key_id: envelope.signing_key_id.clone(),
                signature: envelope.signature.clone(),
            },
            lock: PackageLockBinding {
                registry_identity: envelope.registry_identity.clone(),
                version: envelope.version.clone(),
                artifact_digest: digest,
                signing_key_id: envelope.signing_key_id.clone(),
            },
        }],
        trust_roots: vec![PackageTrustRoot {
            registry_identity: envelope.registry_identity,
            verified_at_unix: 1,
            keys: vec![PackageTrustedKey {
                key_id: "browser-fixture".into(),
                public_key_base64: base64::engine::general_purpose::STANDARD.encode(public_key),
                package_prefixes: vec!["acme.".into()],
                valid_from_unix: 0,
                expires_at_unix: None,
                revoked_at_unix: None,
            }],
        }],
    };
    let native_artifact = zirk_package_core::decode(&artifact_bytes).unwrap();
    zirk_cli::zpkg::verify_payload(&native_artifact).expect("native package payload verification");
    let package_input = &graph.packages[0];
    let signature = SignatureEnvelope {
        schema_version: package_input.signature.schema_version,
        registry_identity: package_input.signature.registry_identity.clone(),
        package: package_input.signature.package.clone(),
        version: package_input.signature.version.clone(),
        artifact_digest: package_input.signature.artifact_digest.clone(),
        signing_key_id: package_input.signature.signing_key_id.clone(),
        signature: package_input.signature.signature.clone(),
    };
    let shared_verified = zirk_package_core::verify_signed_package(
        zirk_package_core::SignedPackageInput {
            package: &package_input.package,
            version: &package_input.version,
            artifact: &artifact_bytes,
            signature: &signature,
            lock: &zirk_package_core::PackageLock {
                registry_identity: package_input.lock.registry_identity.clone(),
                version: package_input.lock.version.clone(),
                artifact_digest: package_input.lock.artifact_digest.clone(),
                signing_key_id: package_input.lock.signing_key_id.clone(),
            },
        },
        &zirk_package_core::PackageTrustRoot {
            registry_identity: graph.trust_roots[0].registry_identity.clone(),
            verified_at_unix: graph.trust_roots[0].verified_at_unix,
            keys: vec![zirk_package_core::TrustedPackageKey {
                key_id: graph.trust_roots[0].keys[0].key_id.clone(),
                public_key: public_key.to_vec(),
                package_prefixes: graph.trust_roots[0].keys[0].package_prefixes.clone(),
                valid_from_unix: graph.trust_roots[0].keys[0].valid_from_unix,
                expires_at_unix: graph.trust_roots[0].keys[0].expires_at_unix,
                revoked_at_unix: graph.trust_roots[0].keys[0].revoked_at_unix,
            }],
        },
    )
    .expect("shared package verification");
    let response = zirk_browser::check(Request {
        api_version: zirk_browser::API_VERSION,
        source: "import { User } from acme.browser::api;\nfn main(): Void { inmut user: User = User(id: 1); inmut id: Int32 = user.id; }".into(),
        virtual_name: "client.zrk".into(),
        limits: None,
        trace: None,
        package_graph: Some(graph.clone()),
    });
    assert!(response.failure.is_none(), "{:?}", response.failure);
    assert!(response.completion.is_some(), "{:?}", response.diagnostics);
    assert_eq!(response.package_provenance.len(), 1);
    assert_eq!(response.package_provenance[0].package, "acme.browser");
    assert_eq!(
        response.package_provenance[0].version,
        shared_verified.artifact.index.version
    );
    assert_eq!(
        response.package_provenance[0].api_fingerprint,
        shared_verified.api_fingerprint
    );
    assert_eq!(
        response.package_provenance[0].origins,
        shared_verified.provenance["origins"]
            .as_array()
            .unwrap()
            .clone()
    );
    assert!(!response.package_provenance[0].origins.is_empty());
    for tamper in ["signature", "identity", "lock"] {
        let mut tampered = graph.clone();
        match tamper {
            "signature" => tampered.packages[0].signature.signature = "bad".into(),
            "identity" => tampered.packages[0].package = "acme.other".into(),
            "lock" => tampered.packages[0].lock.version = "9.9.9".into(),
            _ => unreachable!(),
        }
        let rejected = zirk_browser::check(Request {
            api_version: zirk_browser::API_VERSION,
            source: "fn main(): Void {}".into(),
            virtual_name: "tampered.zrk".into(),
            limits: None,
            trace: None,
            package_graph: Some(tampered),
        });
        assert_eq!(rejected.failure.unwrap().code, "ZB108", "{tamper}");
        assert!(rejected.diagnostics.is_empty(), "{tamper}");
        assert!(rejected.package_provenance.is_empty(), "{tamper}");
    }

    let decoded = zirk_package_core::decode(&artifact_bytes).unwrap();
    let mut unsupported_api: serde_json::Value =
        serde_json::from_slice(&decoded.entries["public.api.json"]).unwrap();
    unsupported_api["schema_version"] = serde_json::json!(2);
    let modified = replace_zpkg_entry(
        &decoded,
        "public.api.json",
        serde_json::to_vec(&unsupported_api).unwrap(),
    );
    let invalid_graph = signed_fixture_graph(graph.clone(), &private_key, modified);
    let rejected = zirk_browser::check(Request {
        api_version: zirk_browser::API_VERSION,
        source: "fn main(): Void {}".into(),
        virtual_name: "unknown-api-schema.zrk".into(),
        limits: None,
        trace: None,
        package_graph: Some(invalid_graph),
    });
    assert_eq!(rejected.failure.unwrap().code, "ZB108");
    assert!(rejected.diagnostics.is_empty());
    assert!(rejected.package_provenance.is_empty());
    let mut portable_ir: serde_json::Value =
        serde_json::from_slice(&decoded.entries["portable.ir.json"]).unwrap();
    let api: serde_json::Value =
        serde_json::from_slice(&decoded.entries["public.api.json"]).unwrap();
    let dependency_api_fingerprint = api["fingerprint"].as_str().unwrap();
    for (dependency, expected_error) in [
        (
            "acme.missing",
            "browser package graph is missing a transitive artifact",
        ),
        (
            "acme.browser",
            "browser package graph contains a dependency cycle",
        ),
    ] {
        portable_ir["dependencies"] = serde_json::json!([{
            "package": dependency,
            "version": "1.0.0",
            "api_fingerprint": dependency_api_fingerprint,
            "exports": []
        }]);
        let modified = replace_zpkg_entry(
            &decoded,
            "portable.ir.json",
            serde_json::to_vec(&portable_ir).unwrap(),
        );
        let invalid_graph = signed_fixture_graph(graph.clone(), &private_key, modified);
        let rejected = zirk_browser::check(Request {
            api_version: zirk_browser::API_VERSION,
            source: "fn main(): Void {}".into(),
            virtual_name: "bad-dependency.zrk".into(),
            limits: None,
            trace: None,
            package_graph: Some(invalid_graph),
        });
        assert_eq!(rejected.failure.unwrap().message, expected_error);
        assert!(rejected.diagnostics.is_empty());
        assert!(rejected.package_provenance.is_empty());
    }

    let mut provenance: serde_json::Value =
        serde_json::from_slice(&decoded.entries["provenance.json"]).unwrap();
    provenance["origins"][0]["parent"] = serde_json::json!("sha256:");
    let modified = replace_zpkg_entry(
        &decoded,
        "provenance.json",
        serde_json::to_vec(&provenance).unwrap(),
    );
    let invalid_graph = signed_fixture_graph(graph.clone(), &private_key, modified);
    let rejected = zirk_browser::check(Request {
        api_version: zirk_browser::API_VERSION,
        source: "fn main(): Void {}".into(),
        virtual_name: "bad-provenance.zrk".into(),
        limits: None,
        trace: None,
        package_graph: Some(invalid_graph),
    });
    assert_eq!(rejected.failure.unwrap().code, "ZB108");
    assert!(rejected.diagnostics.is_empty());
    assert!(rejected.package_provenance.is_empty());

    let run_response = zirk_browser::run(Request {
        api_version: zirk_browser::API_VERSION,
        source: "import { stdout } from std.io; import { User, echo } from acme.browser::api; fn main(): Void { inmut user: User = User(id: 5); stdout.println(user.id); stdout.println(echo(42)); stdout.println(user.echo(43)); }".into(),
        virtual_name: "client-run.zrk".into(),
        limits: None,
        trace: None,
        package_graph: Some(graph.clone()),
    });
    assert!(run_response.failure.is_none(), "{:?}", run_response.failure);
    assert!(run_response.completion.is_some());
    assert_eq!(
        run_response
            .output
            .iter()
            .map(|event| event.text.as_str())
            .collect::<String>(),
        "5\n42\n43\n"
    );

    let math = root.join("math");
    std::fs::create_dir_all(math.join("src")).unwrap();
    std::fs::write(
        math.join(".zkinit"),
        "project { name: \"acme.math\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\n",
    )
    .unwrap();
    std::fs::write(
        math.join("src/package.zrk"),
        "package acme.math; share mod api from \"./api\";",
    )
    .unwrap();
    std::fs::write(
        math.join("src/api.zrk"),
        "package acme.math; share fn echo<T>(value: T): T { return value; }",
    )
    .unwrap();
    let math_artifact_path = root.join("math.zpkg");
    zirk_cli::zpkg::create_from_project(&math, &math_artifact_path)
        .expect("create generic dependency package");
    let math_artifact = std::fs::read(math_artifact_path).unwrap();

    let wrapper = root.join("wrapper");
    std::fs::create_dir_all(wrapper.join("src")).unwrap();
    std::fs::write(
        wrapper.join(".zkinit"),
        "project { name: \"acme.wrapper\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\nsource \"src\";\ndependencies { acme.math: { from: \"path:../math\"; version: \"^1.0\"; } }\n",
    )
    .unwrap();
    std::fs::write(
        wrapper.join("src/package.zrk"),
        "package acme.wrapper; share mod api from \"./api\";",
    )
    .unwrap();
    std::fs::write(
        wrapper.join("src/api.zrk"),
        "package acme.wrapper; import { echo } from acme.math::api; share fn forward<T>(value: T): T { return echo(value); }",
    )
    .unwrap();
    zirk_cli::packages::install_project(&wrapper, false)
        .expect("install wrapper source dependency");
    let wrapper_artifact_path = root.join("wrapper.zpkg");
    zirk_cli::zpkg::create_from_project(&wrapper, &wrapper_artifact_path)
        .expect("create transitively dependent package");
    let wrapper_artifact = std::fs::read(wrapper_artifact_path).unwrap();
    let transitive_graph = PackageGraph {
        schema_version: 1,
        packages: vec![
            signed_package_input(
                "acme.math",
                "1.0.0",
                "https://packages.example.test/zirk",
                "browser-fixture",
                &private_key,
                &math_artifact,
            ),
            signed_package_input(
                "acme.wrapper",
                "1.0.0",
                "https://packages.example.test/zirk",
                "browser-fixture",
                &private_key,
                &wrapper_artifact,
            ),
        ],
        trust_roots: graph.trust_roots.clone(),
    };
    let transitive = zirk_browser::run(Request {
        api_version: zirk_browser::API_VERSION,
        source: "import { stdout } from std.io; import { forward } from acme.wrapper::api; fn main(): Void { stdout.println(forward(44)); }".into(),
        virtual_name: "transitive-client.zrk".into(),
        limits: None,
        trace: None,
        package_graph: Some(transitive_graph),
    });
    assert!(transitive.failure.is_none(), "{:?}", transitive.failure);
    assert_eq!(transitive.package_provenance.len(), 2);
    assert_eq!(transitive.package_provenance[0].package, "acme.math");
    assert_eq!(transitive.package_provenance[1].package, "acme.wrapper");
    assert_eq!(
        transitive
            .output
            .iter()
            .map(|event| event.text.as_str())
            .collect::<String>(),
        "44\n"
    );

    let stub_call = zirk_browser::run(Request {
        api_version: zirk_browser::API_VERSION,
        source: "import { ping } from acme.browser::api; fn main(): Void { ping(); }".into(),
        virtual_name: "client-stub-call.zrk".into(),
        limits: None,
        trace: None,
        package_graph: Some(graph.clone()),
    });
    assert!(
        stub_call.failure.is_some(),
        "an unlinked API function must fail closed"
    );
    assert!(stub_call.output.is_empty());

    let mut api: zirk_cli::zpkg::PortableApi =
        serde_json::from_slice(&decoded.entries["public.api.json"]).unwrap();
    let generated_id = api
        .declarations
        .iter_mut()
        .find(|declaration| declaration.name == "User")
        .unwrap()
        .members
        .iter_mut()
        .find(|member| member.name == "id")
        .unwrap();
    generated_id.returns = Some("MissingGeneratedType".into());
    generated_id.signature = generated_id
        .signature
        .replace("Int32", "MissingGeneratedType");
    zirk_cli::zpkg::refresh_typed_api_fingerprint(&mut api).unwrap();
    let mut entries = std::collections::BTreeMap::new();
    for indexed in &decoded.index.entries {
        let bytes = if indexed.path == "public.api.json" {
            serde_json::to_vec(&api).unwrap()
        } else {
            decoded.entries[&indexed.path].clone()
        };
        entries.insert(indexed.path.clone(), (indexed.kind.clone(), bytes));
    }
    let invalid_bytes = zirk_cli::zpkg::encode("acme.browser", "1.0.0", entries).unwrap();
    let invalid_digest = zirk_package_core::artifact_digest(&invalid_bytes);
    let mut invalid_signature = SignatureEnvelope {
        schema_version: 1,
        registry_identity: "https://packages.example.test/zirk".into(),
        package: "acme.browser".into(),
        version: "1.0.0".into(),
        artifact_digest: invalid_digest.clone(),
        signing_key_id: "browser-fixture".into(),
        signature: String::new(),
    };
    invalid_signature.sign(&private_key).unwrap();
    let mut invalid_graph = graph;
    let invalid_input = &mut invalid_graph.packages[0];
    invalid_input.artifact_base64 =
        base64::engine::general_purpose::STANDARD.encode(&invalid_bytes);
    invalid_input.signature.artifact_digest = invalid_digest.clone();
    invalid_input.signature.signature = invalid_signature.signature;
    invalid_input.lock.artifact_digest = invalid_digest;
    let invalid_response = zirk_browser::check(Request {
        api_version: zirk_browser::API_VERSION,
        source:
            "import { User } from acme.browser::api; fn main(): Void { inmut user: User = User(id: 1); }"
                .into(),
        virtual_name: "invalid-client.zrk".into(),
        limits: None,
        trace: None,
        package_graph: Some(invalid_graph),
    });
    assert!(invalid_response.completion.is_none());
    assert!(
        invalid_response.diagnostics.iter().any(|diagnostic| {
            diagnostic.related.iter().any(|related| {
                related.message.contains("@WithId")
                    && related
                        .file
                        .starts_with("zirk-package://acme.browser/1.0.0/")
            })
        }),
        "{:?}",
        invalid_response.diagnostics
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn browser_uses_packaged_decorators_and_rejects_text_that_does_more() {
    let root = temp_root().with_extension("decorators");
    let package = root.join("package");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(package.join("src")).unwrap();
    std::fs::write(
        package.join(".zkinit"),
        "project { name: \"acme.browser\"; version: \"1.0.0\"; type: package; root: \"src/package.zrk\"; }\n",
    )
    .unwrap();
    std::fs::write(
        package.join("src/package.zrk"),
        "package acme.browser;\n\
         fn increase(value: Int32): Int32 { return value + 1; }\n\
         share fn dec Increased() { function(target) { match target.transform { Wrap(wrapper) => { match target.wrap { Around(next) => { return increase(next(...)); } _ => {} } } _ => {} } } }\n",
    )
    .unwrap();
    let path = root.join("package.zpkg");
    let artifact = zirk_cli::zpkg::create_from_project(&package, &path).expect("create package");

    let private_key = [9_u8; 32];
    let public_key = zirk_package_core::ed25519_public_key(&private_key).unwrap();
    let registry = "https://packages.example.test/zirk";
    let check = |bytes: &[u8]| {
        zirk_browser::check(Request {
            api_version: zirk_browser::API_VERSION,
            source: "import { Increased } from acme.browser;\n@Increased fn one(): Int32 { return 1; }\nfn main(): Void { inmut value: Int32 = one(); }".into(),
            virtual_name: "client.zrk".into(),
            limits: None,
            trace: None,
            package_graph: Some(PackageGraph {
                schema_version: 1,
                packages: vec![signed_package_input(
                    "acme.browser",
                    "1.0.0",
                    registry,
                    "browser-fixture",
                    &private_key,
                    bytes,
                )],
                trust_roots: vec![PackageTrustRoot {
                    registry_identity: registry.into(),
                    verified_at_unix: 1,
                    keys: vec![PackageTrustedKey {
                        key_id: "browser-fixture".into(),
                        public_key_base64: base64::engine::general_purpose::STANDARD
                            .encode(public_key),
                        package_prefixes: vec!["acme.".into()],
                        valid_from_unix: 0,
                        expires_at_unix: None,
                        revoked_at_unix: None,
                    }],
                }],
            }),
        })
    };
    let accepted = check(&std::fs::read(&path).unwrap());
    assert!(accepted.failure.is_none(), "{:?}", accepted.failure);
    assert!(accepted.completion.is_some(), "{:?}", accepted.diagnostics);

    let mut section: serde_json::Value =
        serde_json::from_slice(&artifact.entries["decorators.json"]).unwrap();
    let text = section["modules"][0]["declarations"].as_str().unwrap();
    let text = format!("{text}extern \"C\" fn _exit(status: Int32): Void;\n");
    section["modules"][0]["declarations"] = text.into();
    let altered = replace_zpkg_entry(
        &artifact,
        "decorators.json",
        serde_json::to_vec(&section).unwrap(),
    );
    let rejected = check(&altered);
    assert!(rejected.completion.is_none());
    assert!(
        format!("{:?}", rejected.diagnostics).contains("not a decorator or a private declaration"),
        "{:?} {:?}",
        rejected.failure,
        rejected.diagnostics
    );
    let _ = std::fs::remove_dir_all(&root);
}
