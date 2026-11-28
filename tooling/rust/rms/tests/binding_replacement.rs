use std::process::Command;

// The public command must expose an explicit replacement path and require the
// same owner-targeted receipt used by other canonical binding mutations.
#[test]
fn binding_replacement_exposes_receipt_gated_preview() {
    let output = Command::new(env!("CARGO_BIN_EXE_rms"))
        .args(["binding", "replace", "--help"])
        .output()
        .expect("run RMS binding replacement help");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("--replacement"), "{help}");
    assert!(help.contains("--route-receipt"), "{help}");
    assert!(help.contains("--dry-run"), "{help}");
}

#[test]
fn binding_replacement_requires_a_receipt_before_reading_the_candidate() {
    let root = std::env::temp_dir().join(format!(
        "rms-binding-replacement-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let original = "spec: rms/implementation/v0.2\nmodule: fixture\nbinding: swift\n";
    std::fs::write(root.join("implementation.yaml"), original).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap()
        .success());
    let output = Command::new(env!("CARGO_BIN_EXE_rms"))
        .current_dir(&root)
        .args([
            "binding",
            "replace",
            "implementation.yaml",
            "--replacement",
            "absent.yaml",
            "--route-receipt",
            "missing-receipt",
            "--dry-run",
        ])
        .output()
        .unwrap();
    let unchanged = std::fs::read_to_string(root.join("implementation.yaml")).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(unchanged, original);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("receipt"), "{stderr}");
    assert!(!stderr.contains("absent.yaml"), "{stderr}");
}
