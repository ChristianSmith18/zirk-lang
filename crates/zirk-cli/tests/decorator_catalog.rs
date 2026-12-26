use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("CLI crate has a workspace root")
        .to_path_buf()
}

fn check(path: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_zirk"))
        .current_dir(root())
        .args(["check", path.to_str().expect("fixture path is UTF-8")])
        .output()
        .expect("zirk check runs")
}

#[test]
fn every_versioned_builder_and_validator_operation_has_positive_and_negative_fixture() {
    let repository = root();
    let catalog_path = repository.join("docs/decorators/catalog-v2.json");
    let catalog: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&catalog_path).expect("versioned decorator catalog exists"),
    )
    .expect("versioned decorator catalog is valid JSON");
    assert_eq!(catalog["schema_version"], 2);
    assert_eq!(catalog["api_version"], "zirk-decorator-builder-2");

    let operations = catalog["operations"]
        .as_array()
        .expect("catalog has an operation array");
    assert_eq!(
        operations.len(),
        11,
        "catalog changes require explicit review"
    );
    for operation in operations {
        let name = operation["name"].as_str().expect("operation name");
        let positive = operation["positive_fixture"]
            .as_str()
            .expect("positive fixture path");
        let negative = operation["negative_fixture"]
            .as_str()
            .expect("negative fixture path");
        let expected_code = operation["negative_code"]
            .as_str()
            .expect("stable negative diagnostic code");

        let positive_path = repository.join(positive);
        assert!(
            positive_path.is_file(),
            "{name}: missing positive fixture {positive}"
        );
        let positive_output = check(Path::new(positive));
        assert!(
            positive_output.status.success(),
            "{name}: positive fixture failed:\n{}",
            String::from_utf8_lossy(&positive_output.stderr)
        );

        let negative_path = repository.join(negative);
        assert!(
            negative_path.is_file(),
            "{name}: missing negative fixture {negative}"
        );
        let negative_output = check(Path::new(negative));
        let stderr = String::from_utf8_lossy(&negative_output.stderr);
        assert!(
            !negative_output.status.success(),
            "{name}: negative fixture unexpectedly passed"
        );
        assert!(
            stderr.contains(expected_code),
            "{name}: expected {expected_code} in diagnostic:\n{stderr}"
        );
    }
}

#[test]
fn initialized_member_descriptor_rechecks_type_and_preserves_instance_default() {
    let positive = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .current_dir(root())
        .args(["run", "demo/fixtures/61-member-initializer.zrk"])
        .output()
        .expect("zirk run executes");
    assert!(
        positive.status.success(),
        "{}",
        String::from_utf8_lossy(&positive.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&positive.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["41", "2"]
    );

    let negative = check(Path::new(
        "demo/fixtures/61-member-initializer-type-invalid.zrk",
    ));
    assert!(!negative.status.success());
    let stderr = String::from_utf8_lossy(&negative.stderr);
    assert!(stderr.contains("E0403"), "{stderr}");
    assert!(stderr.contains("String to Int32"), "{stderr}");
}

#[test]
fn generated_method_preserves_generic_signature_and_rejects_private_identity() {
    let positive = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .current_dir(root())
        .args(["run", "demo/fixtures/61-visible-method.zrk"])
        .output()
        .expect("zirk run executes");
    assert!(
        positive.status.success(),
        "{}",
        String::from_utf8_lossy(&positive.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&positive.stdout).trim(), "17");

    let negative = check(Path::new("demo/fixtures/61-method-private.zrk"));
    assert!(!negative.status.success());
    let stderr = String::from_utf8_lossy(&negative.stderr);
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(stderr.contains("non-public method identity"), "{stderr}");
}

#[test]
fn contract_descriptor_rechecks_conformance_and_registry_values_keep_source_order() {
    let registry = check(Path::new("demo/fixtures/61-registry-positive.zrk"));
    assert!(
        registry.status.success(),
        "{}",
        String::from_utf8_lossy(&registry.stderr)
    );

    let incompatible = check(Path::new("demo/fixtures/61-contract-incompatible.zrk"));
    assert!(!incompatible.status.success());
    let stderr = String::from_utf8_lossy(&incompatible.stderr);
    assert!(stderr.contains("E0429"), "{stderr}");
    assert!(stderr.contains("HasId"), "{stderr}");

    let invalid_name = check(Path::new("demo/fixtures/61-descriptor-invalid-name.zrk"));
    assert!(!invalid_name.status.success());
    let stderr = String::from_utf8_lossy(&invalid_name.stderr);
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(stderr.contains("identifier"), "{stderr}");
}

#[test]
fn string_length_builders_enforce_inclusive_constructor_bounds() {
    let valid = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .current_dir(root())
        .args(["run", "demo/fixtures/61-string-length-valid.zrk"])
        .output()
        .expect("zirk run executes");
    assert!(
        valid.status.success(),
        "{}",
        String::from_utf8_lossy(&valid.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&valid.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["ab", "wxyz", "é"]
    );

    let invalid = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .current_dir(root())
        .args(["run", "demo/fixtures/61-string-length-invalid.zrk"])
        .output()
        .expect("zirk run executes");
    assert!(
        invalid.status.success(),
        "{}",
        String::from_utf8_lossy(&invalid.stderr)
    );
    let stdout = String::from_utf8_lossy(&invalid.stdout);
    assert!(stdout.contains("at least 2 graphemes"), "{stdout}");
}

#[test]
fn string_length_builders_guard_method_and_external_field_assignments() {
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .current_dir(root())
        .args(["run", "demo/fixtures/61-string-length-assignment.zrk"])
        .output()
        .expect("zirk run executes");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        [
            "@StringLength requires `value` to have at least 2 graphemes",
            "good",
            "@StringLength requires `value` to have at least 2 graphemes",
            "good",
            "updated",
            "new",
            "@StringLength requires `value` to have at least 2 graphemes",
            "new",
            "@StringLength requires `value` to have at most 4 graphemes",
            "new",
        ]
    );
}

#[test]
fn string_length_assignment_rejects_uninstrumentable_lvalues() {
    let output = check(Path::new(
        "demo/fixtures/61-string-length-unsupported-writes.zrk",
    ));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(stderr.contains("simultaneous write to `value`"), "{stderr}");

    let complex = check(Path::new(
        "demo/fixtures/61-string-length-complex-receiver.zrk",
    ));
    assert!(!complex.status.success());
    let stderr = String::from_utf8_lossy(&complex.stderr);
    assert!(stderr.contains("E0497"), "{stderr}");
    assert!(
        stderr.contains("cannot preserve evaluation order while validating `value`"),
        "{stderr}"
    );
}

#[test]
fn numeric_parameter_validators_cover_integer_float_decimal_and_callable_kinds() {
    let output = Command::new(env!("CARGO_BIN_EXE_zirk"))
        .current_dir(root())
        .args(["run", "demo/fixtures/54-parametro-numerico-matriz.zrk"])
        .output()
        .expect("zirk run executes numeric validator matrix");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        [
            "@IntRange requires `value` to be at least 2",
            "@IntRange requires `value` to be at most 5",
            "@IntRange requires `value` to be at least 2",
            "@IntRange requires `value` to be at most 5",
            "@IntRange requires `value` to be at most 200",
            "@IntRange requires `value` to be at least 2",
            "@IntRange requires `value` to be at most 5",
            "@IntRange requires `value` to be at least 2",
            "@IntRange requires `value` to be at most 5",
            "@IntRange requires `value` to be at most 3",
            "@Float32Range requires `value` to be at least 1.5",
            "@IntRange requires `value` to be at least 1",
            "@Float128Range requires `value` to be at most 3.5",
            "@DecimalRange requires `value` to be at most 3.75",
            "@IntRange requires `value` to be at most 5",
            "@IntRange requires `value` to be at least 2",
            "@IntRange requires `value` to be at most 5",
        ]
    );

    for fixture in [
        "demo/fixtures/54-parametro-rango-entero-fuera-de-tipo.zrk",
        "demo/fixtures/54-parametro-rango-unsigned-negativo.zrk",
        "demo/fixtures/54-parametro-rango-familia-incompatible.zrk",
    ] {
        let rejected = check(Path::new(fixture));
        assert!(!rejected.status.success(), "{fixture} must fail closed");
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains("E0497"), "{fixture}: {stderr}");
        assert!(
            stderr.contains("same numeric family"),
            "{fixture}: {stderr}"
        );
    }
}
