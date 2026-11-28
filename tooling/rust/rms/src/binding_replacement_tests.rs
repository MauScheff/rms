use super::*;

#[test]
fn binding_replacement_rejects_changed_or_missing_swift_history() {
    let root = tests::unique_test_dir("binding-replacement-swift-history");
    fs::create_dir_all(root.join("account/verification/changes")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let implementation = root.join("account/implementation.yaml");
    fs::write(
        &implementation,
        "spec: rms/implementation/v0.2\nmodule: account\nbinding: swift\n",
    )
    .unwrap();
    let record = root.join("account/verification/changes/original.yaml");
    let original = "spec: rms/semantic-change/v0.1\nmodule: account/implementation.yaml\n";
    fs::write(&record, original).unwrap();

    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=RMS Fixture",
            "-c",
            "user.email=rms-fixture@example.invalid",
            "commit",
            "-qm",
            "Swift proof baseline",
        ],
    ] {
        let output = Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let revision = git_head(&root).unwrap();
    require_clean_binding_replacement_history(&root, &implementation, &revision).unwrap();

    let swift = fs::read_to_string(&implementation).unwrap();
    fs::write(
        &implementation,
        swift.replace("binding: swift", "binding: rust"),
    )
    .unwrap();
    let active = load_manifest(&implementation).unwrap();
    let historical = load_historical_swift_binding(&root, &active, &revision).unwrap();
    assert_eq!(get_str(&historical.value, &["binding"]), Some("swift"));
    fs::write(&record, format!("{original}# altered after cutover\n")).unwrap();
    assert!(load_historical_swift_binding(&root, &active, &revision).is_err());
    fs::remove_file(&record).unwrap();
    assert!(load_historical_swift_binding(&root, &active, &revision).is_err());
    fs::write(&implementation, swift).unwrap();

    fs::write(&record, format!("{original}# changed\n")).unwrap();
    let changed =
        require_clean_binding_replacement_history(&root, &implementation, &revision).unwrap_err();
    fs::remove_file(&record).unwrap();
    let missing =
        require_clean_binding_replacement_history(&root, &implementation, &revision).unwrap_err();
    fs::remove_dir_all(&root).unwrap();

    for error in [changed, missing] {
        assert!(error.to_string().contains("proof history"));
    }
}

#[test]
fn binding_replacement_requires_an_executable_realization_for_the_same_obligation() {
    let manifest = |realization: &str, oracle: &str| {
        LoadedManifest {
        path: PathBuf::from("implementation.yaml"),
        value: serde_yaml::from_str(&format!(
            "architecture:\n  reliability:\n    properties:\n      - id: lifecycle\n        proves: current-session\n        oracle: [{oracle}]\n        realizations: {realization}\n"
        ))
        .unwrap(),
    }
    };
    let swift = manifest(
        "[{profile: smoke, strategy: deterministic-corpus, command: verify, runner: 'Tests/Test.swift#testLifecycle'}]",
        "stale sessions reject",
    );
    let rust_runner = "[{profile: smoke, strategy: deterministic-corpus, command: verify, runner: 'tests/lifecycle.rs#test_lifecycle'}]";
    let rust = manifest(rust_runner, "stale sessions reject");
    validate_binding_replacement_obligations(&swift, &rust).unwrap();

    let absent = manifest("[]", "stale sessions reject");
    let changed = manifest(rust_runner, "stale sessions accept");
    for candidate in [absent, changed] {
        let error = validate_binding_replacement_obligations(&swift, &candidate).unwrap_err();
        assert!(error.to_string().contains("lifecycle"));
    }
}

#[test]
fn binding_replacement_applies_and_checks_historical_seal() {
    let root = tests::unique_test_dir("binding-replacement-cutover");
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/rust");
    for entry in WalkDir::new(&source).into_iter().map(Result::unwrap) {
        let target = root.join(entry.path().strip_prefix(&source).unwrap());
        if entry.file_type().is_dir() {
            fs::create_dir_all(target).unwrap();
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }

    let path = root.join("implementation.yaml");
    let replacement = root.join("replacement.yaml");
    let module = load_manifest(&root.join("module.yaml")).unwrap();
    let mut swift = load_manifest(&path).unwrap();
    let mut rust = swift.value.clone();
    remove_yaml_path(&mut rust, &["x-rms"]);
    fs::write(&replacement, serde_yaml::to_string(&rust).unwrap()).unwrap();

    let changes = root.join("verification/changes");
    fs::remove_dir_all(&changes).unwrap();
    fs::create_dir_all(&changes).unwrap();
    let history = changes.join("swift.yaml");
    fs::write(
        &history,
        "spec: rms/semantic-change/v0.1\nmodule: implementation.yaml\n",
    )
    .unwrap();
    set_yaml_string_path(&mut swift.value, &["binding"], "swift");
    let digest = semantic_revision_digest(Some(&module), Some(&swift)).unwrap();
    set_yaml_string_path(
        &mut swift.value,
        &["x-rms", "semantic_revision", "digest"],
        &format!("sha256:{digest}"),
    );
    set_yaml_string_path(
        &mut swift.value,
        &["x-rms", "semantic_revision", "change_record"],
        "verification/changes/swift.yaml",
    );
    set_yaml_string_path(
        &mut swift.value,
        &["x-rms", "semantic_revision", "change_record_digest"],
        &format!("sha256:{}", sha256_file(&history).unwrap()),
    );
    fs::write(&path, serde_yaml::to_string(&swift.value).unwrap()).unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "Baseline",
        ],
    ] {
        assert!(Command::new("git")
            .current_dir(&root)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let baseline = git_head(&root).unwrap();
    let receipt = "f".repeat(64);
    let mut missing = rust.clone();
    let properties = missing["architecture"]["reliability"]["properties"]
        .as_sequence_mut()
        .unwrap();
    properties.clear();
    let missing_path = root.join("missing.yaml");
    fs::write(&missing_path, serde_yaml::to_string(&missing).unwrap()).unwrap();
    assert!(
        preview_binding_replacement(&root, &path, &missing_path, &baseline, &receipt, false)
            .is_err()
    );
    assert_eq!(load_manifest(&path).unwrap().value, swift.value);

    preview_binding_replacement(&root, &path, &replacement, &baseline, &receipt, false).unwrap();
    let active = load_manifest(&path).unwrap();
    assert_eq!(get_str(&active.value, &["binding"]), Some("rust"));
    validated_binding_replacement_history(&active).unwrap();
    fs::write(&history, "altered\n").unwrap();
    assert!(validated_binding_replacement_history(&active).is_err());
    fs::remove_file(&history).unwrap();
    assert!(validated_binding_replacement_history(&active).is_err());
    fs::remove_dir_all(root).unwrap();
}
