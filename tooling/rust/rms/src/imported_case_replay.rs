//! Fresh coverage of canonical case identities for imported Rust reducers.
use super::*;

pub(super) fn configured(manifest: &LoadedManifest) -> bool {
    caller_driven_machine(manifest)
        && get_path(
            &manifest.value,
            &["architecture", "machine", "execution_binding", "imported"],
        )
        .is_some()
        && get_str(&manifest.value, &["architecture", "probe", "protocol"])
            == Some("rms/machine-probe/v0.2")
}

pub(super) fn verifies_serialization(manifest: &LoadedManifest, producer: &TraceProducer) -> bool {
    configured(manifest)
        && producer.profile == "smoke"
        && imported_caller::has_reply_projection(manifest)
}

pub(super) fn verify(
    manifest: &LoadedManifest,
    producer: &TraceProducer,
    generated_path: &Path,
    temp: &Path,
    timeout: u64,
) -> Result<()> {
    let import = get_path(
        &manifest.value,
        &["architecture", "machine", "execution_binding", "imported"],
    )
    .context("imported replay requires an imported binding")?;
    let import: imported_caller::Import = serde_yaml::from_value(import.clone())?;
    imported_caller::verify_provider(manifest, &import)?;
    if trace_producers_from_implementation(manifest)
        .iter()
        .filter(|entry| entry.profile == "smoke")
        .count()
        != 1
    {
        bail!("imported case replay requires one active smoke trace producer");
    }
    if !structure_role_paths(manifest, "trace_producer")
        .iter()
        .any(|role| binding_reference_parts(&producer.runner).is_some_and(|(path, _)| role == path))
    {
        bail!("imported trace producer must be in its declared source role");
    }
    let probe = load_probe_binding_manifest(manifest.clone())?;
    let base = manifest
        .path
        .parent()
        .context("missing implementation directory")?;
    let target = get_str(
        &manifest.value,
        &["architecture", "machine", "transition_record_function"],
    )
    .context("missing imported transition-record function")?;
    if probe.runner == producer.runner
        || !binding_symbol_reference_exists(base, manifest, &probe.runner)
        || !trace_producer_calls_transition_record(base, manifest, &probe.runner, target)
    {
        bail!("imported replay requires a separate exact probe runner that calls the verified transition record");
    }
    let generated = load_trace_bundle(generated_path)?;
    if get_str(&generated, &["spec"]) != Some("rms/trace-bundle/v0.1")
        || get_str(&generated, &["machine"]) != Some(probe.machine.as_str())
    {
        bail!("imported trace must name the exact machine and trace protocol");
    }
    let (_, records) = trace_record_values(&generated).context("imported trace has no records")?;
    let function = get_str(
        &manifest.value,
        &["architecture", "machine", "transition_function"],
    )
    .context("missing canonical transition function")?;
    let function = semantic_symbol_name(function);
    let roles = structure_role_paths(manifest, "transition")
        .into_iter()
        .filter(|role| {
            binding_symbol_reference_exists(base, manifest, &format!("{role}#{function}"))
        })
        .collect::<Vec<_>>();
    if roles.len() != 1 {
        bail!("imported replay transition does not resolve to one declared role file");
    }
    check_witnesses(manifest, records, &roles)?;
    let replay_started = Instant::now();
    for (batch, witnesses) in records.chunks(128).enumerate() {
        let cases = witnesses
            .iter()
            .enumerate()
            .map(|(index, record)| {
                json!({
                    "id": format!("witness-{batch}-{index}"),
                    "state": get_path(record, &["state_before"]),
                    "input": get_path(record, &["input"]),
                })
            })
            .collect::<Vec<_>>();
        let request = json!({"spec": probe.protocol, "operation": "evaluate", "cases": cases});
        if serde_json::to_vec(&request)?.len() > MAX_VERIFY_PROBE_BATCH_BYTES {
            bail!("imported case replay request exceeds its byte limit");
        }
        let label = format!("imported-case-replay-{batch}");
        let remaining = timeout.saturating_sub(replay_started.elapsed().as_secs());
        if remaining == 0 {
            bail!("fresh imported replay exceeded its {timeout}-second time budget");
        }
        let actual = execute_machine_probe_request(
            &probe,
            &serde_yaml::to_value(request)?,
            temp,
            &label,
            remaining,
        )?;
        if get_str(&actual, &["spec"]) != Some("rms/machine-probe-evaluation/v0.2")
            || get_str(&actual, &["machine"]) != Some(probe.machine.as_str())
        {
            bail!("fresh imported replay returned a mismatched protocol or machine");
        }
        compare_evaluation(witnesses, &actual, batch)?;
    }
    Ok(())
}

fn compare_evaluation(witnesses: &[YamlValue], evaluation: &YamlValue, batch: usize) -> Result<()> {
    let results = get_path(evaluation, &["results"])
        .and_then(YamlValue::as_sequence)
        .context("fresh imported replay did not write results")?;
    if results.len() != witnesses.len() {
        bail!("fresh imported replay returned the wrong number of witnesses");
    }
    for (index, (witness, result)) in witnesses.iter().zip(results).enumerate() {
        let id = format!("witness-{batch}-{index}");
        if get_str(result, &["id"]) != Some(id.as_str()) {
            bail!("fresh imported replay did not return case `{id}`");
        }
        for field in ["state_before", "state_after", "input", "output", "source"] {
            let actual = get_path(result, &["record", field]);
            if actual.is_none() || actual != get_path(witness, &[field]) {
                bail!("fresh imported replay differs from `{id}` in `{field}`");
            }
        }
    }
    Ok(())
}

fn check_witnesses(
    manifest: &LoadedManifest,
    records: &[YamlValue],
    roles: &[String],
) -> Result<()> {
    let transitions = existing_machine_transitions(manifest);
    if transitions.is_empty() || records.is_empty() || records.len() > MAX_VERIFY_PROBE_BATCH_CASES
    {
        bail!("imported replay requires a nonempty bounded set of canonical witnesses");
    }
    let function = get_str(
        &manifest.value,
        &["architecture", "machine", "transition_function"],
    )
    .context("missing canonical transition function")?;
    let mut names = BTreeMap::<&str, &MachineTransitionChange>::new();
    for transition in &transitions {
        let name = transition
            .case
            .as_deref()
            .filter(|name| !name.is_empty())
            .context("imported replay requires an exact case ID for each transition")?;
        if names.insert(name, transition).is_some() {
            bail!("duplicate canonical imported case `{name}`");
        }
    }
    let mut covered = BTreeSet::new();
    for witness in records {
        let case =
            get_str(witness, &["source", "branch"]).context("imported witness has no case ID")?;
        let transition = names
            .get(case)
            .with_context(|| format!("unknown imported witness case `{case}`"))?;
        let file =
            get_str(witness, &["source", "file"]).context("imported witness has no source file")?;
        if !roles.iter().any(|role| role == file)
            || get_str(witness, &["source", "function"]) != Some(semantic_symbol_name(function))
        {
            bail!("imported witness `{case}` names the wrong transition source");
        }
        check_outcome(witness, transition).with_context(|| {
            format!("imported witness `{case}` does not match its canonical outcome")
        })?;
        covered.insert(case);
    }
    let missing = names
        .keys()
        .copied()
        .filter(|name| !covered.contains(name))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        bail!(
            "imported replay is missing {} canonical case witness(es), including `{}`",
            missing.len(),
            missing[0]
        );
    }
    Ok(())
}

fn check_outcome(record: &YamlValue, transition: &MachineTransitionChange) -> Result<()> {
    let input = transition_input_variant(&transition.on);
    for (path, expected) in [
        (&["state_before", "name"][..], transition.from.as_str()),
        (&["state_after", "name"][..], transition.to.as_str()),
        (&["input", "name"][..], input.as_str()),
    ] {
        if get_str(record, path) != Some(expected) {
            bail!("wrong `{}`", path.join("."));
        }
    }
    if get_path(record, &["output", "next_state"]) != get_path(record, &["state_after"]) {
        bail!("record output next state differs from recorded state after");
    }
    for (field, expected) in [
        ("events", &transition.events),
        ("commands", &transition.commands),
        ("effects", &transition.effects),
    ] {
        let actual = get_path(record, &["output", field])
            .and_then(YamlValue::as_sequence)
            .with_context(|| format!("missing `{field}` output"))?;
        if actual
            .iter()
            .map(|item| get_str(item, &["name"]))
            .ne(expected.iter().map(|name| Some(name.as_str())))
        {
            bail!("wrong ordered `{field}`");
        }
    }
    for (field, expected) in [
        ("reply", transition.reply.as_deref()),
        ("rejection", transition.rejection.as_deref()),
    ] {
        let actual = get_path(record, &["output", field])
            .with_context(|| format!("missing `{field}` output"))?;
        if match expected {
            Some(name) => get_str(actual, &["name"]) != Some(name),
            None => !actual.is_null(),
        } {
            bail!("wrong `{field}`");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_case_replay_requires_exact_and_complete_outcomes() {
        let manifest = LoadedManifest {
            path: PathBuf::from("implementation.yaml"),
            value: serde_yaml::from_str(
                r#"
architecture:
  roles: {transition: [src/transition.rs]}
  machine:
    transition_function: transition
    transitions:
    - {from: Ready, on: Begin, to: Active, case: start, effects: [Prepare, Capture], reply: Applied}
    - {from: Active, on: End, to: Ready, case: stop, reply: Applied}
"#,
            )
            .unwrap(),
        };
        let witnesses: Vec<YamlValue> = serde_yaml::from_str(
            r#"
- state_before: {name: Ready}
  state_after: {name: Active}
  input: {name: Begin}
  output: {next_state: {name: Active}, events: [], commands: [], effects: [{name: Prepare}, {name: Capture}], reply: {name: Applied}, rejection: null}
  source: {file: src/transition.rs, function: transition, branch: start}
- state_before: {name: Active}
  state_after: {name: Ready}
  input: {name: End}
  output: {next_state: {name: Ready}, events: [], commands: [], effects: [], reply: {name: Applied}, rejection: null}
  source: {file: src/transition.rs, function: transition, branch: stop}
"#,
        ).unwrap();
        let roles = ["src/transition.rs".into()];
        check_witnesses(&manifest, &witnesses, &roles).unwrap();
        assert!(format!(
            "{:#}",
            check_witnesses(&manifest, &witnesses[..1], &roles).unwrap_err()
        )
        .contains("missing 1"));
        let mut invalid = witnesses.clone();
        invalid[0]["source"]["file"] = YamlValue::String("other/src/transition.rs".into());
        assert!(format!(
            "{:#}",
            check_witnesses(&manifest, &invalid, &roles).unwrap_err()
        )
        .contains("wrong transition source"));
        let mut invalid = witnesses.clone();
        invalid[0]["output"]["effects"]
            .as_sequence_mut()
            .unwrap()
            .reverse();
        assert!(format!(
            "{:#}",
            check_witnesses(&manifest, &invalid, &roles).unwrap_err()
        )
        .contains("wrong ordered `effects`"));

        let mut evidence = serde_yaml::to_value(json!({
            "results": [
                {"id": "witness-0-0", "record": &witnesses[0]},
                {"id": "witness-0-1", "record": &witnesses[1]},
            ]
        }))
        .unwrap();
        compare_evaluation(&witnesses, &evidence, 0).unwrap();
        evidence["results"][0]["record"]["input"]["data"] =
            serde_yaml::from_str("{fabricated: true}").unwrap();
        assert!(compare_evaluation(&witnesses, &evidence, 0)
            .unwrap_err()
            .to_string()
            .contains("differs"));
        evidence["results"].as_sequence_mut().unwrap().pop();
        assert!(compare_evaluation(&witnesses, &evidence, 0)
            .unwrap_err()
            .to_string()
            .contains("wrong number"));
    }
}
