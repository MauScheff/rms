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
    exercise_binding_cutover(false, false);
}

#[test]
#[cfg(target_os = "macos")]
fn mixed_binding_apply_runs_compiled_bridge_and_checks_history() {
    exercise_binding_cutover(true, false);
}

#[test]
#[cfg(target_os = "macos")]
fn mixed_binding_applies_a_declared_stateful_fixture() {
    exercise_binding_cutover(true, true);
}

fn exercise_binding_cutover(mixed: bool, stateful: bool) {
    let root = tests::unique_test_dir(match (mixed, stateful) {
        (_, true) => "binding-replacement-stateful",
        (true, false) => "binding-replacement-mixed",
        (false, false) => "binding-replacement-rust",
    });
    fs::create_dir_all(&root).unwrap();
    let project = fs::canonicalize(root).unwrap();
    let root = if stateful {
        project.join("modules/widget")
    } else {
        project.clone()
    };
    fs::create_dir_all(&root).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/rust");
    for entry in WalkDir::new(&source).into_iter().map(Result::unwrap) {
        let target = root.join(entry.path().strip_prefix(&source).unwrap());
        if entry.file_type().is_dir() {
            fs::create_dir_all(target).unwrap();
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }

    if stateful {
        for name in ["system.yaml", "context-map.yaml", "GLOSSARY.md"] {
            fs::rename(root.join(name), project.join(name)).unwrap();
        }
    }
    let path = root.join("implementation.yaml");
    let replacement = root.join("replacement.yaml");
    let mut module = load_manifest(&root.join("module.yaml")).unwrap();
    let mut swift = load_manifest(&path).unwrap();
    let mut rust = swift.value.clone();
    remove_yaml_path(&mut rust, &["x-rms"]);
    if mixed {
        write_typed_handoff_sources(&root);
        rust["architecture"]["roles"]["machine_driver"] =
            serde_yaml::from_str("[Host.swift]").unwrap();
        rust["architecture"]["swift_host"] = serde_yaml::from_str(
            r#"
types: {state: Int32, input: Int32, transition_record: HostRecord}
driver: Host.swift#drive
symbols: [Host.swift#drive, Host.swift#bridge]
bridge: {swift: Host.swift#bridge, rust: core.rs#reduce, property: native-bridge}
"#,
        )
        .unwrap();
        rust["commands"]["bridge-proof"] = YamlValue::String(
            "cargo test -p rms-rust-example --test mixed_bridge native_bridge -- --exact".into(),
        );
        rust["architecture"]["reliability"]["properties"]
            .as_sequence_mut()
            .unwrap()
            .push(
                serde_yaml::from_str(
                    r#"
id: native-bridge
proves: accepted-widget-has-name
input_space: valid and rejected input
operation: bridge
oracle: [the typed boundary preserves result and effect presence]
evidence: verification/laws/accepted_widget_has_name
realizations:
- profile: smoke
  strategy: integration-test
  command: bridge-proof
  runner: tests/mixed_bridge.rs#native_bridge
  owner_module: rust-example
  package: rms-rust-example
  working_directory: .
  test_selection: native_bridge
"#,
                )
                .unwrap(),
            );
        fs::write(
            root.join("tests/mixed_bridge.rs"),
            r#"
#[test]
fn native_bridge() {
    let run = |program: &str, args: &[&str]| {
        let result = std::process::Command::new(program).args(args).output().unwrap();
        assert!(result.status.success(), "{program}: {}", String::from_utf8_lossy(&result.stderr));
    };
    run("rustc", &["--crate-type", "staticlib", "core.rs", "-o", "libcore_fixture.a"]);
    run("swiftc", &["Host.swift", "libcore_fixture.a", "-o", "host"]);
    run("./host", &[]);
}
"#,
        )
        .unwrap();
    }
    if stateful {
        let proof = rust["architecture"]["reliability"]["properties"]
            .as_sequence_mut()
            .unwrap()
            .iter_mut()
            .find(|property| get_str(property, &["id"]) == Some("native-bridge"))
            .unwrap();
        proof["realizations"][0]["runner"] =
            YamlValue::String("modules/widget/tests/mixed_bridge.rs#native_bridge".into());
        proof["realizations"][0]["working_directory"] = YamlValue::String("modules/widget".into());
        let widget_path = root.join("src/widget.rs");
        let widget = fs::read_to_string(&widget_path).unwrap()
            .replace("        transition(command)", "        transition(initial_state(), command)")
            .replace("pub fn transition(command: DescribeWidgetCommand) -> RustExampleTransition {\n    transition_record(command).output",
                "pub fn transition(state: RustExampleState, command: DescribeWidgetCommand) -> RustExampleTransition {\n    transition_record(state, command).output")
            .replace("pub fn transition_record(command: DescribeWidgetCommand)",
                "pub fn transition_record(state_before: RustExampleState, command: DescribeWidgetCommand)")
            .replace("    let state_before = RustExampleState::Ready;\n", "")
            .replace("    Ready,\n", "    Ready,\n    Pending,\n")
            .replace("    Describe { widget: Widget },", "    Describe { widget: Widget },\n    Applied,")
            .replace("    let (event, reply, rejection, branch) = match &command {",
                "    let (event, reply, rejection, branch) = match &command {\n        DescribeWidgetCommand::Applied => (RustExampleEvent::WidgetDescribed, None, None, \"EffectApplied\"),")
            .replace("    let next_state = RustExampleState::Ready;",
                "    let next_state = if branch == \"DescribeWidget\" { RustExampleState::Pending } else { RustExampleState::Ready };")
            .replace("pub effects: Vec<()>,", "pub effects: Vec<WidgetEffect>,")
            .replacen("        effects: Vec::new(),", "        effects: if branch == \"DescribeWidget\" { vec![WidgetEffect::Apply] } else { Vec::new() },", 1)
            .replace("                effects: Vec::new(),", "                effects: vec![super::WidgetEffect::Apply],")
            .replace("next_state: super::RustExampleState::Ready,", "next_state: super::RustExampleState::Pending,");
        fs::write(
            &widget_path,
            format!(
                r#"{widget}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WidgetEffect {{ Apply }}
pub enum WidgetEffectResult {{ Applied }}
pub struct WidgetEffectEnvelope {{
    pub effect_id: String,
    pub requester: String,
    pub correlation_id: String,
    pub causation_id: String,
    pub idempotency_key: String,
    pub effect: WidgetEffect,
}}
pub struct WidgetEffectResultEnvelope {{
    pub effect_id: String,
    pub requester: String,
    pub correlation_id: String,
    pub causation_id: String,
    pub status: WidgetEffectResult,
}}


pub fn initial_state() -> RustExampleState {{ RustExampleState::Ready }}

#[no_mangle]
pub extern "C" fn reduce(_state: i32, input: i32) -> i64 {{
    let command = match Widget::new(input.to_string()) {{
        Some(widget) if input >= 0 => DescribeWidgetCommand::Describe {{ widget }},
        _ if _state == 1 => DescribeWidgetCommand::Applied,
        _ => DescribeWidgetCommand::RejectEmptyName {{ name: String::new() }},
    }};
    let state = if _state == 1 {{ RustExampleState::Pending }} else {{ initial_state() }};
    let record = transition_record(state, command);
    (i64::from(record.state_after == RustExampleState::Pending) << 1)
        | i64::from(!record.output.effects.is_empty())
        | (i64::from(record.source.branch == "EffectApplied") << 2)
}}
"#
            ),
        )
        .unwrap();
        let probe_path = root.join("tests/machine_probe.rs");
        let probe = fs::read_to_string(&probe_path).unwrap().replace(
            "transition_record(parse_input(input))",
            "transition_record(rms_rust_example::RustExampleState::Ready, parse_input(input))",
        );
        fs::write(probe_path, probe).unwrap();
        let cargo_path = root.join("Cargo.toml");
        let cargo = fs::read_to_string(&cargo_path)
            .unwrap()
            .replace("[lib]", "[lib]\ncrate-type = [\"rlib\", \"staticlib\"]");
        fs::write(cargo_path, cargo).unwrap();
        let host_path = root.join("Host.swift");
        let host = fs::read_to_string(&host_path)
            .unwrap()
            .replace(
                "next == 7 && effectRequest.effect == 7",
                "next == 1 && effectRequest.effect == 1",
            )
            .replace(
                "func executeEffect(_ effect: Int32) -> Int32 {\n    -effect\n}\n",
                "",
            )
            .replace(
                "    let effect: Int32?",
                "    let effect: Int32?\n    let applied: Bool",
            )
            .replace("Int32(record >> 1)", "Int32((record >> 1) & 1)")
            .replace("nil : next)", "nil : next, applied: record & 4 != 0)")
            .replace(
                "completed.next == 14",
                "completed.next == 0 && completed.applied",
            )
            .replace("resultOnly.next == 4", "resultOnly.next == 0");
        let host = format!(
            r#"import Foundation
{host}
func generateCases(_ count: Int32) -> [Int32] {{
    (1...count).map {{ $0 }}
}}
func proveHost() {{
    for input in generateCases(3) {{
        let output = drive(0, input)
        precondition(output.next == 0 && output.effect == nil)
    }}
}}
proveHost()

struct HostTrace {{
    let stateBefore: String
    let stateAfter: String
    let output: [String: Any]
    let source: [String: String]
}}

func produceHostTrace(_ path: String) throws {{
    let first = bridge(0, 4)
    guard let effect = first.effect else {{ fatalError("missing effect") }}
    let second = bridge(first.next, executeEffect(effect))
    precondition(second.applied)
    let record = HostTrace(
        stateBefore: first.next == 1 ? "Pending" : "Ready",
        stateAfter: second.next == 1 ? "Pending" : "Ready",
        output: ["next_state": second.next == 1 ? "Pending" : "Ready",
                 "events": ["WidgetDescribed"], "commands": [], "effects": [],
                 "reply": NSNull(), "rejection": NSNull()],
        source: ["file": "src/widget.rs", "function": "transition_record", "branch": "EffectApplied"]
    )
    let bundle: [String: Any] = [
        "spec": "rms/trace-bundle/v0.1", "machine": "RustExampleMachine",
        "records": [["state_before": record.stateBefore, "state_after": record.stateAfter,
                     "input": ["name": "Applied", "data": [:]], "output": record.output,
                     "source": record.source, "scenario_start": true]]
    ]
    try JSONSerialization.data(withJSONObject: bundle, options: [.sortedKeys])
        .write(to: URL(fileURLWithPath: path))
}}
if let trace = ProcessInfo.processInfo.environment["RMS_TRACE_OUTPUT"] {{
    try produceHostTrace(trace)
}}
"#
        );
        fs::write(
            root.join("Effects.swift"),
            "func executeEffect(_ effect: Int32) -> Int32 { -effect - 1 }\n",
        )
        .unwrap();
        fs::write(host_path, host).unwrap();
        for reference in [
            "Host.swift#generateCases",
            "Host.swift#proveHost",
            "Host.swift#produceHostTrace",
        ] {
            rust["architecture"]["swift_host"]["symbols"]
                .as_sequence_mut()
                .unwrap()
                .push(YamlValue::String(reference.into()));
        }
        rust["commands"]["host-trace"] = rust["commands"]["bridge-proof"].clone();
        rust["architecture"]["trace"]["producers"]
            .as_sequence_mut()
            .unwrap()
            .push(
                serde_yaml::from_str(
                    r#"
id: swift-host-trace
profile: smoke
bundle: verification/traces/host_trace.yaml
command: host-trace
runner: Host.swift#produceHostTrace
"#,
                )
                .unwrap(),
            );
        for role in ["trace_producer", "trace_evidence"] {
            let path = if role == "trace_producer" {
                "Host.swift"
            } else {
                "verification/traces/host_trace.yaml"
            };
            rust["architecture"]["roles"][role]
                .as_sequence_mut()
                .unwrap()
                .push(YamlValue::String(path.into()));
        }
        rust["commands"]["host-property"] = rust["commands"]["bridge-proof"].clone();
        rust["architecture"]["reliability"]["properties"]
            .as_sequence_mut()
            .unwrap()
            .push(
                serde_yaml::from_str(
                    r#"
id: swift-host-round-trip
proves: accepted-widget-has-name
input_space: bounded generated Swift fixture inputs
operation: {symbol: Host.swift#drive}
oracle: [the Swift driver completes each Rust effect round trip]
evidence: verification/laws/accepted_widget_has_name
realizations:
- profile: smoke
  strategy: generated-property
  command: host-property
  generator: Host.swift#generateCases
  runner: Host.swift#proveHost
"#,
                )
                .unwrap(),
            );
        let bridge_test_path = root.join("tests/mixed_bridge.rs");
        let bridge_test = fs::read_to_string(&bridge_test_path).unwrap()
            .replace(r#"run("rustc", &["--crate-type", "staticlib", "core.rs", "-o", "libcore_fixture.a"]);"#,
                r#"run("cargo", &["build", "--offline", "--lib", "--target-dir", "target/mixed-static"]);"#)
            .replace("libcore_fixture.a", "target/mixed-static/debug/librms_rust_example.a")
            .replace(r#"run("swiftc", &["Host.swift","#, r#"std::fs::copy("Host.swift", "target/main.swift").unwrap();
    run("swiftc", &["target/main.swift", "Effects.swift","#);
        fs::write(bridge_test_path, bridge_test).unwrap();
        let host_trace = Command::new("cargo")
            .current_dir(&root)
            .env(
                "RMS_TRACE_OUTPUT",
                root.join("verification/traces/host_trace.yaml"),
            )
            .args([
                "test",
                "--offline",
                "--test",
                "mixed_bridge",
                "native_bridge",
                "--",
                "--exact",
            ])
            .output()
            .unwrap();
        assert!(
            host_trace.status.success(),
            "{}",
            String::from_utf8_lossy(&host_trace.stdout)
        );
        rust["architecture"]["swift_host"]["bridge"]["rust"] =
            YamlValue::String("src/widget.rs#reduce".into());
        rust["architecture"]["probe"]["initial_state_function"] =
            YamlValue::String("src/widget.rs#initial_state".into());
        for manifest in [&mut swift.value, &mut rust] {
            manifest["architecture"]["messages"]["effect_envelope"] = serde_yaml::from_str(
                "[effect_id, requester, correlation_id, causation_id, idempotency_key]",
            )
            .unwrap();
            manifest["architecture"]["messages"]["effect_result_envelope"] = serde_yaml::from_str(
                "[effect_id, requester, correlation_id, causation_id, status]",
            )
            .unwrap();
            let machine = &mut manifest["architecture"]["machine"];
            machine["mode"] = YamlValue::String("stateful-transition-machine".into());
            machine["transition_signature"] = YamlValue::String("state-and-input".into());
            machine["types"]["effect_envelope"] = YamlValue::String("WidgetEffectEnvelope".into());
            machine["types"]["effect_result_envelope"] =
                YamlValue::String("WidgetEffectResultEnvelope".into());
            machine["types"]["input"] = YamlValue::String("DescribeWidgetCommand".into());
            machine["types"]["effect"] = YamlValue::String("WidgetEffect".into());
            machine["types"]["effect_result"] = YamlValue::String("WidgetEffectResult".into());
            machine["states"] = serde_yaml::from_str("[Ready, Pending]").unwrap();
            let transitions = machine["transitions"].as_sequence_mut().unwrap();
            transitions[0]["to"] = YamlValue::String("Pending".into());
            transitions[0]["effects"] = serde_yaml::from_str("[Apply]").unwrap();
            transitions.push(serde_yaml::from_str(
                "{from: Pending, on: Applied, to: Ready, case: EffectApplied, events: [WidgetDescribed]}",
            ).unwrap());
            machine["effects"] = serde_yaml::from_str("[Apply]").unwrap();
            machine["effect_results"] = serde_yaml::from_str("[Applied]").unwrap();
            machine["effect_protocols"] = serde_yaml::from_str(
                r#"
- effect: Apply
  results: [Applied]
  executor_role: effect_executor
  executor_symbol: Effects.swift#executeEffect
  atomicity: one-request-one-result
"#,
            )
            .unwrap();
            machine["driver_function"] = YamlValue::String("Host.swift#drive".into());
            remove_yaml_path(machine, &["stateless_justification"]);
        }
        let trace = "verification/traces/stateful_transition_trace.yaml";
        {
            let manifest = &mut rust;
            manifest["commands"]["trace-stateful"] = YamlValue::String(
                "cargo test --offline --test stateful_trace produce_stateful_trace -- --exact"
                    .into(),
            );
            manifest["architecture"]["trace"]["producers"]
                .as_sequence_mut()
                .unwrap()
                .push(
                    serde_yaml::from_str(
                        r#"
id: fixture-stateful-transitions
profile: smoke
bundle: verification/traces/stateful_transition_trace.yaml
command: trace-stateful
runner: tests/stateful_trace.rs#produce_stateful_trace
"#,
                    )
                    .unwrap(),
                );
            manifest["architecture"]["roles"]["trace_producer"]
                .as_sequence_mut()
                .unwrap()
                .push(YamlValue::String("tests/stateful_trace.rs".into()));
            manifest["architecture"]["roles"]["trace_evidence"]
                .as_sequence_mut()
                .unwrap()
                .push(YamlValue::String(trace.into()));
        }
        fs::write(root.join("tests/stateful_trace.rs"), r#"
use rms_rust_example::{transition_record, DescribeWidgetCommand, RustExampleState, Widget};
use serde_json::json;

#[test]
fn produce_stateful_trace() {
    let Ok(path) = std::env::var("RMS_TRACE_OUTPUT") else { return; };
    let accepted = transition_record(RustExampleState::Ready,
        DescribeWidgetCommand::Describe { widget: Widget::new("example").unwrap() });
    let applied = transition_record(accepted.state_after.clone(), DescribeWidgetCommand::Applied);
    let rejected = transition_record(RustExampleState::Ready,
        DescribeWidgetCommand::RejectEmptyName { name: String::new() });
    let mut records = Vec::new();
    for (record, name, start) in [(accepted, "Describe", true), (applied, "Applied", false), (rejected, "RejectEmptyName", true)] {
        records.push(json!({
            "state_before": record.state_before,
            "state_after": record.state_after,
            "input": {"name": name, "data": record.input},
            "output": record.output,
            "source": record.source,
            "scenario_start": start
        }));
    }
    let bundle = json!({"spec":"rms/trace-bundle/v0.1","machine":"RustExampleMachine","records":records});
    std::fs::write(path, serde_json::to_vec_pretty(&bundle).unwrap()).unwrap();
}
"#).unwrap();
        let trace_output = Command::new("cargo")
            .current_dir(&root)
            .env("RMS_TRACE_OUTPUT", root.join(trace))
            .args([
                "test",
                "--offline",
                "--test",
                "stateful_trace",
                "produce_stateful_trace",
                "--",
                "--exact",
            ])
            .output()
            .unwrap();
        assert!(
            trace_output.status.success(),
            "{}",
            String::from_utf8_lossy(&trace_output.stderr)
        );
        let invocation = Command::new("cargo")
            .current_dir(&root)
            .env(
                "RMS_TRACE_OUTPUT",
                root.join("verification/traces/transition_trace.yaml"),
            )
            .args([
                "test",
                "--offline",
                "--test",
                "trace_producer",
                "produce_transition_trace",
                "--",
                "--exact",
            ])
            .output()
            .unwrap();
        assert!(
            invocation.status.success(),
            "{}",
            String::from_utf8_lossy(&invocation.stderr)
        );
        rust["semantic_functions"].as_sequence_mut().unwrap().push(
            serde_yaml::from_str(
                r#"
id: execute-host-effect
symbol: Effects.swift#executeEffect
kind: effect-executor
purity: effectful
trust: boundary
authorities: []
"#,
            )
            .unwrap(),
        );
        rust["architecture"]["roles"]["effect_executor"] =
            serde_yaml::from_str("[Effects.swift]").unwrap();
        rust["architecture"]["swift_host"]["types"]["effect"] = YamlValue::String("Int32".into());
        rust["architecture"]["swift_host"]["types"]["effect_result"] =
            YamlValue::String("Int32".into());
        rust["architecture"]["swift_host"]["symbols"]
            .as_sequence_mut()
            .unwrap()
            .push(YamlValue::String("Effects.swift#executeEffect".into()));
    }
    if stateful {
        let effects = root.join("Effects.swift");
        let mut swift_effects = fs::read_to_string(&effects).unwrap();
        swift_effects.push_str(
            "\npublic struct FixtureEffectPort {}\n/*\npublic struct CommentedPort {}\n*/\n",
        );
        fs::write(effects, swift_effects).unwrap();
        rust["architecture"]["swift_host"]["symbols"]
            .as_sequence_mut()
            .unwrap()
            .push(YamlValue::String("Effects.swift#FixtureEffectPort".into()));
        module.value["requires"]["capabilities"] = serde_yaml::from_str(
            "[{name: fixture-host-effect, contract: contracts/fixture-host-effect.yaml}]",
        )
        .unwrap();
        let contract = include_str!(
            "../../../../examples/commerce/contracts/payment-provider.yaml"
        )
        .replacen("name: payment-provider", "name: fixture-host-effect", 1);
        fs::write(root.join("contracts/fixture-host-effect.yaml"), contract).unwrap();
        fs::write(
            root.join("verification/contracts/fixture-host-effect"),
            "The fixture-host-effect dependency is bound to FixtureEffectPort. The mixed bridge test executes the Swift effect and returns the result to the Rust reducer.\n",
        )
        .unwrap();
        let binding = serde_yaml::from_str(
            r#"
- id: host-port
  capability: fixture-host-effect
  contract: contracts/fixture-host-effect.yaml
  consumer: Effects.swift#FixtureEffectPort
  resolution: external
"#,
        )
        .unwrap();
        rust["architecture"]["dependency_behavior_bindings"] = binding;
    }
    let retired_trace = root.join("verification/traces/retired_swift_trace.yaml");
    if stateful {
        fs::copy(
            root.join("verification/traces/transition_trace.yaml"),
            &retired_trace,
        )
        .unwrap();
        swift.value["architecture"]["trace"]["producers"]
            .as_sequence_mut()
            .unwrap()
            .push(
                serde_yaml::from_str(
                    r#"
id: retired-swift-producer
profile: smoke
bundle: verification/traces/retired_swift_trace.yaml
command: trace
runner: Host.swift#produceHostTrace
"#,
                )
                .unwrap(),
            );
    }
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
    if stateful {
        module.value["x-rms"]["semantic_revision"] =
            swift.value["x-rms"]["semantic_revision"].clone();
        fs::write(&module.path, serde_yaml::to_string(&module.value).unwrap()).unwrap();
    }
    fs::write(&path, serde_yaml::to_string(&swift.value).unwrap()).unwrap();
    fs::write(
        root.join(".gitignore"),
        "target/\n.rms/\n/host\n/verification/traces/stateful_transition_trace.yaml\n",
    )
    .unwrap();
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
            .current_dir(&project)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let baseline = git_head(&project).unwrap();
    let receipt = "f".repeat(64);
    let mut missing = rust.clone();
    let properties = missing["architecture"]["reliability"]["properties"]
        .as_sequence_mut()
        .unwrap();
    properties.clear();
    let missing_path = root.join("missing.yaml");
    fs::write(&missing_path, serde_yaml::to_string(&missing).unwrap()).unwrap();
    assert!(preview_binding_replacement(
        &project,
        &path,
        &missing_path,
        &baseline,
        &receipt,
        false
    )
    .is_err());
    assert_eq!(load_manifest(&path).unwrap().value, swift.value);

    if mixed {
        let task = "Replace the fixture Swift binding with Rust and a Swift host";
        let run = project.join(".rms/runs/mixed-binding-cutover");
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("request.yaml"), format!("task: {task}\n")).unwrap();
        fs::write(
            run.join("intent-schema.json"),
            serde_json::to_vec(&intent_model_json_schema()).unwrap(),
        )
        .unwrap();
        let artifacts = issue_route_receipt(
            &project,
            &run,
            task,
            None,
            "ready",
            "semantic",
            Some(&module.path),
            Some(&path),
            vec!["binding-migrate".into()],
            vec![path.clone()],
            None,
            None,
        )
        .unwrap();
        let receipt = &artifacts.receipt_path;
        validate_route_receipt(&project, receipt, "binding-migrate", &path, None).unwrap();
        let binary = std::env::current_exe()
            .unwrap()
            .ancestors()
            .skip(1)
            .map(|directory| directory.join(format!("rms{}", std::env::consts::EXE_SUFFIX)))
            .find(|path| path.is_file())
            .expect("build the RMS CLI before running the cutover fixture");
        let replace = |candidate: &Path| {
            Command::new(&binary)
                .current_dir(&root)
                .args(["binding", "replace"])
                .arg(&path)
                .arg("--replacement")
                .arg(candidate)
                .arg("--route-receipt")
                .arg(receipt)
                .output()
                .unwrap()
        };
        assert!(!replace(&missing_path).status.success());
        assert_eq!(load_manifest(&path).unwrap().value, swift.value);
        let applied = replace(&replacement);
        assert!(
            applied.status.success(),
            "{}",
            String::from_utf8_lossy(&applied.stderr)
        );
        if stateful {
            fs::remove_file(&replacement).unwrap();
            fs::remove_file(&missing_path).unwrap();
            let add = Command::new("git")
                .current_dir(&root)
                .args([
                    "add",
                    "-f",
                    "verification/traces/stateful_transition_trace.yaml",
                ])
                .status()
                .unwrap();
            assert!(add.success());
            let committed = Command::new("git")
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "-qm",
                    "Apply mixed binding",
                    "--",
                    "implementation.yaml",
                    "verification/traces/stateful_transition_trace.yaml",
                ])
                .output()
                .unwrap();
            assert!(
                committed.status.success(),
                "{}",
                String::from_utf8_lossy(&committed.stderr)
            );
            let audit = Command::new(&binary)
                .current_dir(&project)
                .args([
                    "audit",
                    "--root",
                    ".",
                    "--strict",
                    "--include-examples",
                    "--json",
                    "--proof-timeout-seconds",
                    "30",
                ])
                .output()
                .unwrap();
            if !audit.status.success() {
                let report: JsonValue = serde_json::from_slice(&audit.stdout)
                    .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&audit.stderr)));
                let failures = report["checks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|check| check["result"] == "fail")
                    .collect::<Vec<_>>();
                panic!("committed strict audit failed: {failures:#?}");
            }
        }
        let mut checks = Vec::new();
        append_applied_semantic_change_audit_checks(&project, true, true, &mut checks);
        assert!(
            !checks.iter().any(|check| check.result == "fail"),
            "{checks:?}"
        );
    } else {
        preview_binding_replacement(&project, &path, &replacement, &baseline, &receipt, false)
            .unwrap();
    }
    let active = load_manifest(&path).unwrap();
    assert_eq!(get_str(&active.value, &["binding"]), Some("rust"));
    validated_binding_replacement_history(&active).unwrap();
    if stateful {
        let mut invalid = active.clone();
        for reference in [
            "Effects.swift#Absent",
            "Host.swift#FixtureEffectPort",
            "Effects.swift#CommentedPort",
        ] {
            invalid.value["architecture"]["swift_host"]["symbols"]
                .as_sequence_mut()
                .unwrap()
                .push(YamlValue::String(reference.to_string()));
            assert!(!dependency_consumer_symbol_exists(
                &root, &invalid, reference
            ));
        }
        invalid.value["architecture"]["swift_host"]["symbols"]
            .as_sequence_mut()
            .unwrap()
            .retain(|symbol| symbol.as_str() != Some("Effects.swift#FixtureEffectPort"));
        assert!(!dependency_consumer_symbol_exists(
            &root,
            &invalid,
            "Effects.swift#FixtureEffectPort"
        ));
        assert!(dependency_consumer_symbol_exists(
            &root,
            &active,
            "Effects.swift#FixtureEffectPort"
        ));
        assert!(retired_trace.is_file());
        assert!(!implementation_trace_bundle_paths(&active, &root).contains(&retired_trace));
        let original_trace = fs::read(&retired_trace).unwrap();
        fs::write(&retired_trace, "tampered").unwrap();
        assert!(implementation_trace_bundle_paths(&active, &root).contains(&retired_trace));
        assert!(validated_binding_replacement_history(&active).is_err());
        fs::remove_file(&retired_trace).unwrap();
        assert!(validated_binding_replacement_history(&active).is_err());
        fs::write(&retired_trace, original_trace).unwrap();
    }
    fs::write(&history, "altered\n").unwrap();
    assert!(validated_binding_replacement_history(&active).is_err());
    fs::remove_file(&history).unwrap();
    assert!(validated_binding_replacement_history(&active).is_err());
    fs::remove_dir_all(project).unwrap();
}

#[test]
fn mixed_binding_resolves_only_explicit_swift_host_symbols() {
    let root = tests::unique_test_dir("mixed-binding-symbols");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("core.rs"),
        "pub fn reduce() {}\npub fn wrong_host() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("Host.swift"),
        "func drive() {}\nfunc unbound() {}\n",
    )
    .unwrap();
    let implementation = LoadedManifest {
        path: root.join("implementation.yaml"),
        value: serde_yaml::from_str(
            r#"spec: rms/implementation/v0.2
module: fixture
binding: rust
architecture:
  swift_host:
    symbols:
    - Host.swift#drive
    - core.rs#wrong_host
"#,
        )
        .unwrap(),
    };

    let reducer = binding_symbol_reference_exists(&root, &implementation, "core.rs#reduce");
    let driver = binding_symbol_reference_exists(&root, &implementation, "Host.swift#drive");
    let wrong_host = binding_symbol_reference_exists(&root, &implementation, "core.rs#wrong_host");
    let unbound = binding_symbol_reference_exists(&root, &implementation, "Host.swift#unbound");
    fs::remove_dir_all(root).unwrap();
    assert!(
        reducer,
        "the Rust reducer must resolve in the primary binding"
    );
    assert!(
        driver,
        "the declared Swift driver must resolve in the host binding"
    );
    assert!(
        !wrong_host,
        "a host symbol declared in a Rust file must fail"
    );
    assert!(
        !unbound,
        "a Swift symbol outside the host declaration must fail"
    );
}

#[test]
fn mixed_binding_rejects_a_swift_driver_with_the_wrong_signature() {
    let root = tests::unique_test_dir("mixed-binding-driver-signature");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("Host.swift");
    let implementation = LoadedManifest {
        path: root.join("implementation.yaml"),
        value: serde_yaml::from_str(
            r#"spec: rms/implementation/v0.2
module: fixture
binding: rust
architecture:
  roles:
    machine_driver: [Host.swift]
  swift_host:
    types: {state: HostState, input: HostInput, transition_record: HostRecord}
    driver: Host.swift#drive
    symbols: [Host.swift#drive]
"#,
        )
        .unwrap(),
    };
    for (input, expected_failure) in [("WrongInput", true), ("HostInput", false)] {
        fs::write(&path, format!("func drive(_ state: HostState, _ input: {input}) -> HostRecord {{ fatalError() }}\n")).unwrap();
        let mut diagnostics = Vec::new();
        validate_swift_host_driver(&implementation, &mut diagnostics);
        assert_eq!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.check
                    == "structure.swift-host-driver-signature-mismatch"),
            expected_failure,
            "{diagnostics:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mixed_binding_checks_swift_effect_inputs_and_results() {
    let root = tests::unique_test_dir("mixed-binding-effect-signature");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("Host.swift");
    let implementation = LoadedManifest {
        path: root.join("implementation.yaml"),
        value: serde_yaml::from_str(
            r#"spec: rms/implementation/v0.2
module: fixture
binding: rust
architecture:
  roles:
    effect_executor: [Host.swift]
  machine:
    effect_protocols:
    - effect: Load
      results: [Loaded]
      atomicity: per-effect
      executor_symbol: Host.swift#load
  swift_host:
    types: {effect: HostEffect, effect_result: HostResult}
    symbols: [Host.swift#load]
"#,
        )
        .unwrap(),
    };
    for (input, result, expected_failure) in [
        ("WrongEffect", "HostResult", true),
        ("HostEffect", "WrongResult", true),
        ("HostEffect", "HostResult", false),
    ] {
        fs::write(
            &path,
            format!("func load(_ effect: {input}) -> {result} {{ fatalError() }}\n"),
        )
        .unwrap();
        let mut diagnostics = Vec::new();
        validate_swift_host_effects(&implementation, &mut diagnostics);
        assert_eq!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.check
                    == "structure.swift-host-executor-signature-mismatch"),
            expected_failure,
            "{diagnostics:?}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mixed_binding_rejects_a_host_without_bridge_proof() {
    let implementation = LoadedManifest {
        path: PathBuf::from("fixture/implementation.yaml"),
        value: serde_yaml::from_str(
            r#"spec: rms/implementation/v0.2
module: fixture
binding: rust
architecture:
  swift_host:
    driver: Host.swift#drive
    symbols: [Host.swift#drive]
"#,
        )
        .unwrap(),
    };
    let mut diagnostics = Vec::new();
    validate_swift_host_bridge(&implementation, &mut diagnostics);
    assert!(diagnostics
        .iter()
        .any(|diagnostic| { diagnostic.check == "structure.swift-host-bridge-proof-missing" }));
}

#[test]
#[cfg(target_os = "macos")]
fn mixed_binding_fixture_runs_a_typed_swift_rust_handoff() {
    let root = tests::unique_test_dir("mixed-binding-typed-handoff");
    fs::create_dir_all(&root).unwrap();
    write_typed_handoff_sources(&root);
    let run = |program: &str, args: &[&str]| {
        let output = Command::new(program)
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(
        "rustc",
        &[
            "--crate-type",
            "staticlib",
            "core.rs",
            "-o",
            "libcore_fixture.a",
        ],
    );
    run("swiftc", &["Host.swift", "libcore_fixture.a", "-o", "host"]);
    run("./host", &[]);
    fs::remove_dir_all(root).unwrap();
}

fn write_typed_handoff_sources(root: &Path) {
    fs::write(
        root.join("core.rs"),
        r#"
#[no_mangle]
pub extern "C" fn reduce(state: i32, input: i32) -> i64 {
    if input < 0 {
        return i64::from(state.saturating_add(input.saturating_neg())) << 1;
    }
    (i64::from(state.saturating_add(input)) << 1) | 1
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("Host.swift"),
        r#"
@_silgen_name("reduce")
func rustReduce(_ state: Int32, _ input: Int32) -> Int64

struct HostRecord {
    let next: Int32
    let effect: Int32?
}

func bridge(_ state: Int32, _ input: Int32) -> HostRecord {
    let record = rustReduce(state, input)
    let next = Int32(record >> 1)
    return HostRecord(next: next, effect: record & 1 == 0 ? nil : next)
}

func executeEffect(_ effect: Int32) -> Int32 {
    -effect
}

func drive(_ state: Int32, _ input: Int32) -> HostRecord {
    let record = bridge(state, input)
    guard let effect = record.effect else { return record }
    return bridge(record.next, executeEffect(effect))
}

let effectRequest = bridge(3, 4)
precondition(effectRequest.next == 7 && effectRequest.effect == 7)
let completed = drive(3, 4)
precondition(completed.next == 14 && completed.effect == nil)
let resultOnly = drive(3, -1)
precondition(resultOnly.next == 4 && resultOnly.effect == nil)
"#,
    )
    .unwrap();
}

#[test]
fn mixed_binding_resolves_nested_integration_runner_from_system_root() {
    let root = tests::unique_test_dir("nested-mixed-runner");
    let module = root.join("modules/account");
    fs::create_dir_all(module.join("tests")).unwrap();
    fs::write(root.join("system.yaml"), "spec: rms/system/v0.1\n").unwrap();
    fs::write(root.join("outside.rs"), "#[test]\nfn native_bridge() {}\n").unwrap();
    fs::write(module.join("core.rs"), "pub fn reduce() {}\n").unwrap();
    fs::write(
        module.join("Host.swift"),
        "func bridge() {}\nfunc drive() { bridge() }\n",
    )
    .unwrap();
    fs::write(
        module.join("tests/native.rs"),
        "#[test]\nfn native_bridge() {}\n",
    )
    .unwrap();
    let base = r#"spec: rms/implementation/v0.2
module: account
binding: rust
commands:
  proof: cargo test -p account native_bridge -- --exact
architecture:
  swift_host:
    driver: Host.swift#drive
    symbols: [Host.swift#drive, Host.swift#bridge]
    bridge: {swift: Host.swift#bridge, rust: core.rs#reduce, property: bridge-proof}
  reliability:
    properties:
    - id: bridge-proof
      proves: bridge
      realizations:
      - profile: smoke
        strategy: integration-test
        command: proof
        owner_module: account
        package: account
        working_directory: modules/account
        test_selection: native_bridge
        runner: RUNNER
"#;
    for (runner, valid) in [
        ("modules/account/tests/native.rs#native_bridge", true),
        ("modules/account/tests/native.rs#missing", false),
        ("tests/native.rs#native_bridge", false),
        ("outside.rs#native_bridge", false),
        ("modules/account/../../outside.rs#native_bridge", false),
    ] {
        let implementation = LoadedManifest {
            path: module.join("implementation.yaml"),
            value: serde_yaml::from_str(&base.replace("RUNNER", runner)).unwrap(),
        };
        let mut diagnostics = Vec::new();
        validate_swift_host_bridge(&implementation, &mut diagnostics);
        assert_eq!(diagnostics.is_empty(), valid, "{runner}: {diagnostics:?}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mixed_binding_dispatches_declared_swift_property_and_trace_proofs() {
    let root = tests::unique_test_dir("mixed-binding-proof-dispatch");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("system.yaml"), "spec: rms/system/v0.1\n").unwrap();
    fs::write(
        root.join("Host.swift"),
        r#"
func bridge() -> Record { fatalError() }
func cases() -> [Int] { [1] }
func prove() {
    let record = bridge()
    precondition(cases().count == record.stateAfter)
}
func trace() {
    let record = bridge()
    let fields = [record.stateBefore, record.stateAfter, record.output, record.source]
    try! JSONSerialization.data(withJSONObject: fields).write(to: output)
}
func unbound() { precondition(true) }
"#,
    )
    .unwrap();
    let implementation = LoadedManifest {
        path: root.join("implementation.yaml"),
        value: serde_yaml::from_str(
            r#"
binding: rust
architecture:
  swift_host:
    symbols: [Host.swift#bridge, Host.swift#cases, Host.swift#prove, Host.swift#trace]
    bridge: {swift: Host.swift#bridge, rust: core.rs#record, property: native-bridge}
  machine:
    transition_record_function: core.rs#record
"#,
        )
        .unwrap(),
    };

    assert!(property_artifact_exists(
        &root,
        &implementation,
        "Host.swift#cases"
    ));
    assert!(property_runner_calls_operation_with_swift_index(
        &root,
        &implementation,
        "Host.swift#prove",
        Some("Host.swift#cases"),
        Some(&serde_yaml::from_str("{symbol: Host.swift#bridge}").unwrap()),
        None,
    ));
    assert!(property_runner_has_oracle(
        &root,
        &implementation,
        "Host.swift#prove"
    ));
    assert!(!property_runner_has_oracle(
        &root,
        &implementation,
        "Host.swift#unbound"
    ));
    assert!(trace_producer_calls_transition_record(
        &root,
        &implementation,
        "Host.swift#trace",
        "core.rs#record"
    ));
    assert!(trace_producer_serializes_transition_records(
        &root,
        &implementation,
        "Host.swift#trace"
    ));
    fs::remove_dir_all(root).unwrap();
}
