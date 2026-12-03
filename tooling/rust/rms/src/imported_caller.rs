//! Exact source resolution for an imported, caller-driven Rust reducer.
use super::*;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Import {
    pub(super) dependency: String,
    pub(super) record_function: String,
    pub(super) facade_crate_alias: String,
    pub(super) types: ImportedTypes,
    pub(super) caller: CallerWitness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) reply_projection: Option<ReplyProjection>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReplyProjection {
    predicate: String,
    serializer: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CallerWitness {
    command: String,
    observed_event: String,
    effect: String,
    effect_result: String,
    property: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImportedTypes {
    pub(super) state: String,
    pub(super) input: String,
    pub(super) event: String,
    pub(super) effect: String,
    pub(super) transition: String,
    pub(super) transition_record: String,
}

pub(super) fn verify_provider(manifest: &LoadedManifest, import: &Import) -> Result<()> {
    let dependency = resolve_rust_path_dependency(manifest, &import.dependency)?;
    if !declared_rust_path_dependencies(manifest)?.contains(&dependency)
        || !get_string_array(
            &manifest.value,
            &["dependencies", "allowed_external_crates"],
        )
        .iter()
        .any(|name| {
            canonical_rust_crate_name(name) == canonical_rust_crate_name(&import.dependency)
        })
    {
        bail!("imported reducer requires a sealed Cargo path dependency and its allowlist entry");
    }
    let repository = fs::canonicalize(repository_root_for_target(&manifest.path)?)?;
    let cargo = repository.join(dependency.cargo_manifest);
    let package = cargo
        .parent()
        .context("missing imported package directory")?;
    let config = load_toml(&cargo)?;
    let library = config
        .get("lib")
        .and_then(|lib| lib.get("path"))
        .and_then(TomlValue::as_str)
        .unwrap_or("src/lib.rs");
    let source = fs::canonicalize(package.join(library))?;
    if !is_safe_relative_artifact_path(library) || !source.starts_with(package) {
        bail!("imported reducer library must be contained within its Cargo package");
    }
    let file = syn::parse_file(&fs::read_to_string(source)?)?;
    for name in [
        &import.types.input,
        &import.types.transition,
        &import.types.transition_record,
    ] {
        let mut candidates = file.items.iter().filter_map(|item| match item {
            Item::Struct(item) if item.ident == *name => Some(item),
            _ => None,
        });
        let public = candidates.next().is_some_and(|item| {
            matches!(item.vis, Visibility::Public(_))
                && item.attrs.iter().all(unconditional_item_attribute)
        });
        if !public || candidates.next().is_some() {
            bail!("imported reducer struct `{name}` does not resolve to one unconditional public declaration");
        }
    }

    let state = enum_variants(&file, &import.types.state)?;
    let events = enum_variants(&file, &import.types.event)?;
    let effects = enum_variants(&file, &import.types.effect)?;
    let mut inputs = BTreeSet::new();
    for (kind, represented) in [
        ("states", &state),
        ("commands", &events),
        ("observed_events", &events),
        ("effect_results", &events),
        ("effects", &effects),
    ] {
        for variant in get_string_array(&manifest.value, &["architecture", "machine", kind]) {
            if !represented.contains(&variant) {
                bail!(
                    "imported reducer `{kind}` variant `{variant}` is absent from its native enum"
                );
            }
            if matches!(kind, "commands" | "observed_events" | "effect_results")
                && !inputs.insert(variant.clone())
            {
                bail!(
                    "imported reducer input `{variant}` has more than one semantic classification"
                );
            }
        }
    }
    if inputs != events {
        bail!("the imported event enum must classify each native input exactly once");
    }
    let mut candidates = file.items.iter().filter_map(|item| match item {
        Item::Fn(item) if item.sig.ident == import.record_function => Some(item),
        _ => None,
    });
    let record = candidates
        .next()
        .context("imported reducer record function does not exist")?;
    if candidates.next().is_some()
        || !matches!(record.vis, Visibility::Public(_))
        || !record.attrs.iter().all(unconditional_item_attribute)
        || record.sig.asyncness.is_some()
        || record.sig.unsafety.is_some()
        || record.sig.abi.is_some()
        || !record.sig.generics.params.is_empty()
    {
        bail!("imported reducer record function must be a single unconditional public synchronous callable");
    }
    let types = record
        .sig
        .inputs
        .iter()
        .map(|input| match input {
            syn::FnArg::Typed(input) => exact_type(&input.ty),
            _ => None,
        })
        .collect::<Vec<_>>();
    if types
        != [
            Some(import.types.state.as_str()),
            Some(import.types.input.as_str()),
        ]
        .map(|ty| ty.map(str::to_string))
        || !matches!(&record.sig.output, syn::ReturnType::Type(_, ty) if exact_type(ty).as_deref() == Some(import.types.transition_record.as_str()))
    {
        bail!("imported reducer record function must accept its exact state and input and return its exact transition record");
    }
    verify_facade(manifest, import)?;
    verify_caller(manifest, &import.caller)?;
    if let Some(projection) = &import.reply_projection {
        verify_reply_projection(manifest, import, projection)?;
    }
    Ok(())
}

pub(super) fn has_reply_projection(manifest: &LoadedManifest) -> bool {
    get_path(
        &manifest.value,
        &["architecture", "machine", "execution_binding", "imported"],
    )
    .and_then(|value| serde_yaml::from_value::<Import>(value.clone()).ok())
    .is_some_and(|import| {
        import.reply_projection.as_ref().is_some_and(|projection| {
            verify_reply_projection(manifest, &import, projection).is_ok()
        })
    })
}

fn verify_reply_projection(
    manifest: &LoadedManifest,
    import: &Import,
    projection: &ReplyProjection,
) -> Result<()> {
    let machine = ["architecture", "machine"];
    let replies = get_string_array(&manifest.value, &[machine[0], machine[1], "replies"]);
    if replies.len() != 2
        || !replies.iter().any(|value| value == "Applied")
        || !replies.iter().any(|value| value == "Ignored")
        || !get_path(&manifest.value, &[machine[0], machine[1], "rejections"])
            .and_then(YamlValue::as_sequence)
            .is_some_and(Vec::is_empty)
        || get_path(
            &manifest.value,
            &[machine[0], machine[1], "types", "rejection"],
        )
        .is_some()
    {
        bail!("total imported reply projection requires exactly Applied and Ignored and no rejection variants or type");
    }
    let (path, predicate) = binding_reference_parts(&projection.predicate)
        .context("reply predicate must be an exact path#symbol")?;
    let (serializer_path, serializer) = binding_reference_parts(&projection.serializer)
        .context("reply serializer must be an exact path#symbol")?;
    if path != serializer_path
        || !structure_role_paths(manifest, "trace_producer")
            .iter()
            .any(|role| role == path)
    {
        bail!("reply predicate and serializer must share a declared transition trace source");
    }
    let base = manifest
        .path
        .parent()
        .context("missing implementation directory")?;
    let file = contained_source(base, path)?;
    let find = |name: &str| -> Result<&syn::ItemFn> {
        let mut matches = file.items.iter().filter_map(|item| match item {
            Item::Fn(function) if function.sig.ident == name => Some(function),
            _ => None,
        });
        let function = matches
            .next()
            .with_context(|| format!("missing reply callable `{name}`"))?;
        if matches.next().is_some() || !function.attrs.iter().all(unconditional_item_attribute) {
            bail!("reply callable `{name}` is ambiguous or conditional");
        }
        Ok(function)
    };
    let predicate_fn = find(predicate)?;
    let serializer_fn = find(serializer)?;
    for function in [predicate_fn, serializer_fn] {
        if !matches!(function.sig.inputs.first(), Some(syn::FnArg::Typed(parameter))
            if exact_type(&parameter.ty).as_deref() == Some(import.types.transition_record.as_str()))
        {
            bail!("reply proof functions must consume the exact imported transition record");
        }
    }
    if predicate_fn.sig.inputs.len() != 1
        || !matches!(&predicate_fn.sig.output, syn::ReturnType::Type(_, ty) if exact_type(ty).as_deref() == Some("bool"))
    {
        bail!("reply predicate must be total over the imported record and return bool");
    }
    let Some(syn::FnArg::Typed(parameter)) = serializer_fn.sig.inputs.first() else {
        bail!("reply serializer has no record parameter");
    };
    let syn::Pat::Ident(record) = parameter.pat.as_ref() else {
        bail!("reply serializer must name its record parameter");
    };
    struct ReplyMacro<'a> {
        expected: &'a str,
        found: usize,
    }
    impl<'ast> syn::visit::Visit<'ast> for ReplyMacro<'_> {
        fn visit_macro(&mut self, expression: &'ast syn::Macro) {
            if expression
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "json")
            {
                let compact: String = expression
                    .tokens
                    .to_string()
                    .chars()
                    .filter(|character| !character.is_whitespace())
                    .collect();
                if compact.contains(self.expected) {
                    self.found += 1;
                }
            }
        }
    }
    let expected = format!(
        r#""reply":variant(if{predicate}({}){{"Applied"}}else{{"Ignored"}})"#,
        record.ident
    );
    let mut projection = ReplyMacro {
        expected: &expected,
        found: 0,
    };
    projection.visit_block(&serializer_fn.block);
    if projection.found != 1 {
        bail!("reply serializer must emit Applied and Ignored from the declared predicate");
    }
    let reachable = |start: &str| {
        let mut pending = vec![start.to_string()];
        let mut seen = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if name == serializer {
                return true;
            }
            if seen.insert(name.clone()) {
                pending
                    .extend(rust_function_called_symbols(&file.items, &name).unwrap_or_default());
            }
        }
        false
    };
    if !trace_producers_from_implementation(manifest)
        .iter()
        .any(|producer| {
            producer.profile == "smoke"
                && binding_reference_parts(&producer.runner)
                    .is_some_and(|(runner_path, runner)| runner_path == path && reachable(runner))
        })
    {
        bail!("the active smoke trace must execute the declared reply serializer");
    }
    Ok(())
}

pub(super) fn owns_envelope_at_caller(manifest: &LoadedManifest) -> bool {
    if !caller_driven_machine(manifest) {
        return false;
    }
    let Some(value) = get_path(
        &manifest.value,
        &["architecture", "machine", "execution_binding", "imported"],
    ) else {
        return false;
    };
    serde_yaml::from_value::<Import>(value.clone())
        .is_ok_and(|import| verify_provider(manifest, &import).is_ok())
}

pub(super) fn extend_native_types(manifest: &LoadedManifest, summary: &mut RustTypingSummary) {
    let extension = || -> Result<BTreeMap<String, BTreeSet<String>>> {
        let Some(value) = get_path(
            &manifest.value,
            &["architecture", "machine", "execution_binding", "imported"],
        ) else {
            return Ok(BTreeMap::new());
        };
        let import: Import = serde_yaml::from_value(value.clone())?;
        verify_provider(manifest, &import)?;
        let base = manifest
            .path
            .parent()
            .context("missing implementation directory")?;
        let entry = get_str(&manifest.value, &["source", "public_entrypoint"])
            .context("missing public entrypoint")?;
        let entry = contained_source(base, entry)?;
        let reexports = direct_type_reexports(&entry, &import.facade_crate_alias);
        let mut additions = BTreeMap::new();
        for (fields, native, variant_fields) in [
            (&["state"][..], &import.types.state, &["states"][..]),
            (
                &["command", "event", "observed_event", "effect_result"][..],
                &import.types.event,
                &["commands", "observed_events", "effect_results"][..],
            ),
            (&["effect"][..], &import.types.effect, &["effects"][..]),
        ] {
            if !reexports.contains(native) {
                continue;
            }
            let variants = variant_fields
                .iter()
                .flat_map(|field| {
                    get_string_array(&manifest.value, &["architecture", "machine", field])
                })
                .collect::<BTreeSet<_>>();
            for field in fields {
                let Some(local) = get_str(
                    &manifest.value,
                    &["architecture", "machine", "types", field],
                ) else {
                    continue;
                };
                let unshadowed_reexport = local == native
                    && !summary.public_types.contains(local)
                    && !summary.private_types.contains(local);
                if unshadowed_reexport || exact_local_alias(manifest, summary, local, native) {
                    additions.insert(local.to_string(), variants.clone());
                }
            }
        }
        Ok(additions)
    };
    if let Ok(additions) = extension() {
        for (name, variants) in additions {
            summary.public_types.insert(name.clone());
            summary.enum_variants.entry(name).or_insert(variants);
        }
    }
}

fn direct_type_reexports(file: &syn::File, alias: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for item in &file.items {
        let Item::Use(item) = item else { continue };
        if !item.attrs.is_empty() || !matches!(item.vis, Visibility::Public(_)) {
            continue;
        }
        let syn::UseTree::Path(root) = &item.tree else {
            continue;
        };
        let tree = if root.ident == "crate" {
            root.tree.as_ref()
        } else {
            &item.tree
        };
        let syn::UseTree::Path(provider) = tree else {
            continue;
        };
        if provider.ident != alias {
            continue;
        }
        match provider.tree.as_ref() {
            syn::UseTree::Name(name) => {
                names.insert(name.ident.to_string());
            }
            syn::UseTree::Group(group) => {
                names.extend(group.items.iter().filter_map(|item| match item {
                    syn::UseTree::Name(name) => Some(name.ident.to_string()),
                    _ => None,
                }))
            }
            _ => {}
        }
    }
    names
}

fn exact_local_alias(
    manifest: &LoadedManifest,
    summary: &RustTypingSummary,
    local: &str,
    native: &str,
) -> bool {
    let Some(base) = manifest.path.parent() else {
        return false;
    };
    let roles = structure_role_paths(manifest, "representation");
    let candidates = summary
        .exact_sources
        .iter()
        .flat_map(|(path, file)| {
            file.items.iter().filter_map(move |item| match item {
                Item::Type(item) if item.ident == local => Some((path, item)),
                _ => None,
            })
        })
        .collect::<Vec<_>>();
    matches!(candidates.as_slice(), [(path, item)] if
        item.attrs.is_empty()
        && item.generics.params.is_empty()
        && roles.iter().any(|role| base.join(role) == **path)
        && matches!(item.ty.as_ref(), Type::Path(ty) if ty.qself.is_none()
            && ty.path.leading_colon.is_none()
            && ty.path.segments.len() == 2
            && ty.path.segments[0].ident == "super"
            && ty.path.segments[1].ident == native
            && ty.path.segments.iter().all(|segment| matches!(segment.arguments, syn::PathArguments::None))))
}

pub(super) fn is_caller_runner(manifest: &LoadedManifest, reference: &str) -> bool {
    if !binding_reference_parts(reference).is_some_and(|(path, _)| path.ends_with(".swift")) {
        return false;
    }
    let Some(value) = get_path(
        &manifest.value,
        &["architecture", "machine", "execution_binding", "imported"],
    ) else {
        return false;
    };
    let Ok(import) = serde_yaml::from_value::<Import>(value.clone()) else {
        return false;
    };
    property_targets_from_implementation(
        manifest,
        &["architecture", "reliability", "properties"],
        "property",
    )
    .iter()
    .filter(|property| property.id == import.caller.property)
    .flat_map(|property| &property.realizations)
    .any(|realization| {
        realization.runner == reference
            && realization.profile == "smoke"
            && realization_is_integration_test(realization)
            && verify_caller(manifest, &import.caller).is_ok()
    })
}

pub(super) fn caller_runner_calls_boundary(
    manifest: &LoadedManifest,
    property: &str,
    realization: &PropertyRealization,
) -> bool {
    let proof = || -> Result<bool> {
        let Some(value) = get_path(
            &manifest.value,
            &["architecture", "machine", "execution_binding", "imported"],
        ) else {
            return Ok(false);
        };
        let import: Import = serde_yaml::from_value(value.clone())?;
        if property != import.caller.property || !is_caller_runner(manifest, &realization.runner) {
            return Ok(false);
        }
        let (_, package) = integration_test_execution(manifest, realization)?;
        let system = fs::canonicalize(rms_root_for(&manifest.path))?;
        let (runner_file, runner) =
            binding_reference_parts(&realization.runner).context("missing caller runner")?;
        let graph = SwiftFunctionIndex::from_swift_sources_under(&package);
        let runner_file = system.join(runner_file);
        for target in [
            &import.caller.command,
            &import.caller.observed_event,
            &import.caller.effect,
            &import.caller.effect_result,
        ] {
            let (_, target) = binding_reference_parts(target).context("missing caller witness")?;
            if !graph.swift_call_graph_transitively_references_symbol(&runner_file, runner, target)
            {
                return Ok(false);
            }
        }
        Ok(true)
    };
    proof().unwrap_or(false)
}

fn verify_caller(manifest: &LoadedManifest, caller: &CallerWitness) -> Result<()> {
    let system = fs::canonicalize(rms_root_for(&manifest.path))?;
    let targets = property_targets_from_implementation(
        manifest,
        &["architecture", "reliability", "properties"],
        "property",
    );
    let mut proofs = targets
        .iter()
        .filter(|property| property.id == caller.property);
    let property = proofs
        .next()
        .context("caller envelope witness requires an existing executable property")?;
    if proofs.next().is_some() {
        bail!("caller envelope proof property must resolve uniquely");
    }
    let mut realized = false;
    for realization in property.realizations.iter().filter(|realization| {
        realization.profile == "smoke" && realization_is_integration_test(realization)
    }) {
        let (command, execution_root) = integration_test_execution(manifest, realization)?;
        let (runner, name) = binding_reference_parts(&realization.runner)
            .context("caller proof requires an exact runner")?;
        if !runner.ends_with(".swift")
            || !proof_command_is_test_backed(&command)
            || realization
                .test_selection
                .as_deref()
                .map(semantic_symbol_name)
                != Some(semantic_symbol_name(name))
        {
            bail!("caller proof must select its exact native Swift test");
        }
        verify_swift_callable(&system, &execution_root, &realization.runner)?;
        for reference in [
            &caller.command,
            &caller.observed_event,
            &caller.effect,
            &caller.effect_result,
        ] {
            verify_swift_callable(&system, &execution_root, reference)?;
        }
        realized = true;
    }
    if !realized {
        bail!(
            "caller envelope proof requires a smoke integration test in the owning Swift package"
        );
    }
    Ok(())
}

fn verify_swift_callable(root: &Path, owner: &Path, reference: &str) -> Result<()> {
    let (path, symbol) = binding_reference_parts(reference)
        .context("caller evidence must be an exact safe path#symbol")?;
    let file = fs::canonicalize(root.join(path))?;
    if !file.starts_with(root)
        || !file.starts_with(owner)
        || file.extension().and_then(|ext| ext.to_str()) != Some("swift")
        || !effect_analysis::swift_symbol_resolves_exactly(&fs::read_to_string(&file)?, symbol)
    {
        bail!("caller Swift witness `{reference}` is absent, ambiguous, or outside its package");
    }
    Ok(())
}

fn verify_facade(manifest: &LoadedManifest, import: &Import) -> Result<()> {
    let base = manifest
        .path
        .parent()
        .context("missing implementation directory")?;
    let entry = get_str(&manifest.value, &["source", "public_entrypoint"])
        .filter(|path| is_safe_relative_artifact_path(path))
        .context("imported reducer needs a module-relative public entrypoint")?;
    let entry = contained_source(base, entry)?;
    let crate_root = canonical_rust_crate_name(&import.dependency);
    let alias = &import.facade_crate_alias;
    let aliases = entry.items.iter().filter(|item| {
        matches!(item, Item::Use(item) if item.attrs.is_empty() && matches!(item.vis, Visibility::Public(_))
            && matches!(&item.tree, syn::UseTree::Rename(name) if name.ident == crate_root && name.rename == *alias))
    }).count();
    if aliases != 1 {
        bail!("imported reducer facade must directly re-export the exact Cargo crate as `{alias}`");
    }
    let local_record = get_str(
        &manifest.value,
        &["architecture", "machine", "transition_record_function"],
    )
    .context("imported reducer needs a local transition record realization")?;
    let owned = structure_role_paths(manifest, "transition");
    let mut matching = 0;
    for path in owned {
        let file = contained_source(base, &path)?;
        let delegates = file.items.iter().filter(|item| {
            matches!(item, Item::Use(item) if item.attrs.is_empty()
               && matches!(&item.tree, syn::UseTree::Path(path)
                   if path.ident == "super" && matches!(path.tree.as_ref(), syn::UseTree::Name(name) if name.ident == *alias)))
        }).count();
        for item in &file.items {
            let Item::Fn(function) = item else { continue };
            if function.sig.ident != semantic_symbol_name(local_record) {
                continue;
            }
            let [syn::Stmt::Expr(syn::Expr::Call(call), None)] = function.block.stmts.as_slice()
            else {
                bail!("local imported reducer record must directly return the provider record");
            };
            let syn::Expr::Path(callee) = call.func.as_ref() else {
                bail!("local imported reducer record requires a qualified provider call");
            };
            let path = callee
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>();
            if delegates != 1 || callee.qself.is_some() || callee.path.leading_colon.is_some()
                || path != [alias.as_str(), import.record_function.as_str()]
                || call.args.len() != 2
                || function.sig.inputs.len() != 2
                || !call.args.iter().zip(function.sig.inputs.iter()).all(|(argument, parameter)| {
                    matches!((argument, parameter), (syn::Expr::Path(argument), syn::FnArg::Typed(parameter))
                        if matches!(parameter.pat.as_ref(), syn::Pat::Ident(name)
                            if name.ident != *alias && argument.qself.is_none()
                                && argument.path.get_ident() == Some(&name.ident)))
                })
            {
                bail!("local imported reducer record must forward its exact arguments to the declared provider");
            }
            matching += 1;
        }
    }
    if matching != 1 {
        bail!("local imported reducer record is missing or ambiguous");
    }
    Ok(())
}

fn contained_source(base: &Path, reference: &str) -> Result<syn::File> {
    let base = fs::canonicalize(base)?;
    let path = fs::canonicalize(base.join(reference))?;
    if !is_safe_relative_artifact_path(reference) || !path.starts_with(base) {
        bail!("imported reducer facade reference escapes its module");
    }
    Ok(syn::parse_file(&fs::read_to_string(path)?)?)
}

fn exact_type(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(path) if path.qself.is_none() => path.path.get_ident().map(ToString::to_string),
        _ => None,
    }
}

fn unconditional_item_attribute(attribute: &syn::Attribute) -> bool {
    ["doc", "derive", "repr", "must_use"]
        .iter()
        .any(|name| attribute.path().is_ident(name))
}

// Accept a literal public enum or a single declarative rule that emits the
// given variant list directly. Other macros need a supported native binding.
fn enum_variants(file: &syn::File, name: &str) -> Result<BTreeSet<String>> {
    let mut found = Vec::new();
    for item in &file.items {
        match item {
            Item::Enum(item) if item.ident == name => {
                if !matches!(item.vis, Visibility::Public(_))
                    || !item.attrs.iter().all(unconditional_item_attribute)
                    || item
                        .variants
                        .iter()
                        .any(|variant| !variant.attrs.iter().all(unconditional_item_attribute))
                {
                    bail!(
                        "imported reducer enum `{name}` is not an unconditional public declaration"
                    );
                }
                found.push(
                    item.variants
                        .iter()
                        .map(|variant| variant.ident.to_string())
                        .collect(),
                );
            }
            Item::Macro(call) if call.ident.is_none() && call.attrs.is_empty() => {
                let Some(macro_name) = call.mac.path.get_ident() else {
                    continue;
                };
                if !is_direct_wire_enum_macro(file, macro_name) {
                    continue;
                }
                // The accepted macro grammar is `Name { Variant = literal, ... }`.
                // Parse the invocation as the equivalent enum to reject nonliteral variants.
                let expanded = format!("pub enum {}", call.mac.tokens);
                let Ok(item) = syn::parse_str::<syn::ItemEnum>(&expanded) else {
                    continue;
                };
                if item.ident == name && item.variants.iter().all(|variant| {
                    matches!(&variant.discriminant, Some((_, syn::Expr::Lit(value))) if matches!(value.lit, syn::Lit::Int(_)))
                        && variant.attrs.is_empty()
                        && matches!(variant.fields, syn::Fields::Unit)
                }) {
                    found.push(item.variants.iter().map(|variant| variant.ident.to_string()).collect());
                }
            }
            _ => {}
        }
    }
    match found.as_mut_slice() {
        [variants] => Ok(std::mem::take(variants)),
        _ => bail!("imported reducer enum `{name}` does not resolve to one closed declaration"),
    }
}

fn is_direct_wire_enum_macro(file: &syn::File, name: &syn::Ident) -> bool {
    let mut definitions = file.items.iter().filter_map(|item| match item {
        Item::Macro(item)
            if item.mac.path.is_ident("macro_rules")
                && item.ident.as_ref() == Some(name)
                && item.attrs.is_empty() =>
        {
            Some(item)
        }
        _ => None,
    });
    let Some(definition) = definitions.next() else {
        return false;
    };
    if definitions.next().is_some() {
        return false;
    }
    let tokens = definition.mac.tokens.to_string();
    let compact: String = tokens.chars().filter(|ch| !ch.is_whitespace()).collect();
    let Some(body) =
        compact.strip_prefix("($name:ident{$($variant:ident=$tag:literal),+$(,)?})=>{")
    else {
        return false;
    };
    let Some(body) = body.strip_suffix('}') else {
        return false;
    };
    let body = body
        .strip_prefix("#[derive(Clone,Copy,Debug,PartialEq,Eq)]")
        .unwrap_or(body);
    let body = body.strip_prefix("#[repr(u8)]").unwrap_or(body);
    let Some(tail) = body.strip_prefix("pubenum$name{$($variant=$tag),+}") else {
        return false;
    };
    tail.is_empty() || tail == "implTryFrom<u8>for$name{typeError=();fntry_from(code:u8)->Result<Self,()>{matchcode{$($tag=>Ok(Self::$variant),)+_=>Err(())}}}"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_caller_rejects_wrong_cargo_and_facade_bindings() {
        let root = super::super::tests::unique_test_dir("imported-caller-provider");
        let owner = root.join("modules/reducer");
        let provider = root.join("shared/reducer/src");
        fs::create_dir_all(owner.join("src")).unwrap();
        fs::create_dir_all(&provider).unwrap();
        fs::write(root.join("README.md"), "fixture").unwrap();
        super::super::tests::initialize_test_git_repository(&root);
        fs::write(owner.join("Cargo.toml"), "[package]\nname='consumer'\n[dependencies]\nengine-core={ package='provider', path='../../shared/reducer' }\n").unwrap();
        fs::write(
            provider.parent().unwrap().join("Cargo.toml"),
            "[package]\nname='provider'\n",
        )
        .unwrap();
        fs::write(
            provider.join("lib.rs"),
            r#"
pub enum Phase { Ready }
pub enum Event { Open, Closed }
pub enum Effect { Notify }
pub struct Input;
pub struct Output;
pub struct Record;
pub fn record(_: Phase, _: Input) -> Record { Record }
"#,
        )
        .unwrap();
        fs::write(
            owner.join("src/lib.rs"),
            "pub use engine_core as engine;\nmod transition;\n",
        )
        .unwrap();
        let facade = owner.join("src/transition.rs");
        let source = "use super::engine;\npub fn transition_record(state: Phase, input: Input) -> Record { engine::record(state, input) }";
        fs::write(&facade, source).unwrap();
        let path = owner.join("implementation.yaml");
        fs::write(
            &path,
            r#"
spec: rms/implementation/v0.2
module: reducer
binding: rust
source: {public_entrypoint: src/lib.rs}
dependencies:
  allowed_external_crates: [engine-core]
  path_dependencies:
  - {crate: engine-core, package: provider, cargo_manifest: shared/reducer/Cargo.toml}
architecture:
  machine:
    states: [Ready]
    commands: [Open]
    effect_results: [Closed]
    effects: [Notify]
    transition_record_function: transition_record
  roles: {transition: [src/transition.rs]}
"#,
        )
        .unwrap();
        let manifest = load_manifest(&path).unwrap();
        let import: Import = serde_yaml::from_str(r#"
dependency: engine-core
facade_crate_alias: engine
record_function: record
types: {state: Phase, input: Input, event: Event, effect: Effect, transition: Output, transition_record: Record}
caller: {command: toy.swift#command, observed_event: toy.swift#event, effect: toy.swift#apply, effect_result: toy.swift#event, property: fixture}
"#).unwrap();
        verify_facade(&manifest, &import).unwrap();
        let missing_proof = verify_provider(&manifest, &import).unwrap_err();
        assert!(
            missing_proof
                .to_string()
                .contains("existing executable property"),
            "{missing_proof}"
        );
        let caller = root.join("caller");
        fs::create_dir_all(&caller).unwrap();
        fs::write(root.join("system.yaml"), "fixture: imported caller").unwrap();
        fs::write(
            caller.join("Witness.swift"),
            "func command() {}\nfunc event() {}\nfunc apply() {}\nfunc runner() {}\n",
        )
        .unwrap();
        let mut with_caller = manifest.clone();
        with_caller.value["commands"]["caller"] = YamlValue::String(
            "swift test --package-path . --target fixture --filter runner".into(),
        );
        with_caller.value["architecture"]["reliability"]["properties"] = serde_yaml::from_str(
            r#"
- id: fixture
  name: fixture
  proves: caller-envelope
  kind: semantic
  realizations:
  - profile: smoke
    strategy: integration-test
    command: caller
    runner: caller/Witness.swift#runner
    owner_module: reducer
    package: fixture
    working_directory: caller
    test_selection: runner
"#,
        )
        .unwrap();
        let mut with_witness = import.clone();
        with_witness.caller.command = "caller/Witness.swift#command".into();
        with_witness.caller.observed_event = "caller/Witness.swift#event".into();
        with_witness.caller.effect = "caller/Witness.swift#apply".into();
        with_witness.caller.effect_result = "caller/Witness.swift#event".into();
        verify_provider(&with_caller, &with_witness).unwrap();
        with_caller.value["architecture"]["machine"]["execution_binding"] = serde_yaml::to_value(
            serde_json::json!({"kind": "caller-driven", "imported": &with_witness}),
        )
        .unwrap();
        assert!(is_caller_runner(
            &with_caller,
            "caller/Witness.swift#runner"
        ));
        assert!(!is_caller_runner(
            &with_caller,
            "caller/Witness.swift#event"
        ));
        assert_eq!(
            proof_source_binding(&with_caller, "caller/Witness.swift#runner"),
            Some("swift")
        );
        assert_eq!(
            proof_source_binding(&with_caller, "caller/Witness.swift#event"),
            Some("rust")
        );
        with_witness.caller.effect_result = "caller/Witness.swift#missing".into();
        assert!(verify_provider(&with_caller, &with_witness)
            .unwrap_err()
            .to_string()
            .contains("absent, ambiguous, or outside"));
        let trace = owner.join("src/reply.rs");
        fs::write(
            &trace,
            r#"
fn applied(_: Record) -> bool { true }
fn record_json(record: Record) -> Value {
    json!({"output": {"reply": variant(if applied(record) {"Applied"} else {"Ignored"})}})
}
fn trace_runner() { record_json(record_ready()); }
"#,
        )
        .unwrap();
        let mut projected = with_caller.clone();
        projected.value["architecture"]["machine"]["replies"] =
            serde_yaml::from_str("[Applied, Ignored]").unwrap();
        projected.value["architecture"]["machine"]["rejections"] =
            serde_yaml::from_str("[]").unwrap();
        projected.value["architecture"]["roles"]["trace_producer"] =
            serde_yaml::from_str("[src/reply.rs]").unwrap();
        projected.value["architecture"]["trace"]["producers"] = serde_yaml::from_str(
            r#"
- id: fixture
  profile: smoke
  bundle: verification/traces/fixture.yaml
  command: trace
  runner: src/reply.rs#trace_runner
"#,
        )
        .unwrap();
        let projection = ReplyProjection {
            predicate: "src/reply.rs#applied".into(),
            serializer: "src/reply.rs#record_json".into(),
        };
        verify_reply_projection(&projected, &import, &projection).unwrap();
        projected.value["architecture"]["machine"]["rejections"] =
            serde_yaml::from_str("[Invented]").unwrap();
        assert!(verify_reply_projection(&projected, &import, &projection).is_err());
        projected.value["architecture"]["machine"]["rejections"] =
            serde_yaml::from_str("[]").unwrap();
        projected.value["architecture"]["machine"]["types"]["rejection"] =
            YamlValue::String("Invented".into());
        assert!(verify_reply_projection(&projected, &import, &projection).is_err());
        let mut wrong = import.clone();
        wrong.dependency = "other-engine".into();
        assert!(verify_provider(&manifest, &wrong)
            .unwrap_err()
            .to_string()
            .contains("Cargo dependency is absent"));
        wrong = import.clone();
        wrong.record_function = "wrong".into();
        assert!(verify_provider(&manifest, &wrong)
            .unwrap_err()
            .to_string()
            .contains("record function does not exist"));
        fs::write(
            &facade,
            source.replace("record(state, input)", "record(input, state)"),
        )
        .unwrap();
        assert!(verify_facade(&manifest, &import)
            .unwrap_err()
            .to_string()
            .contains("forward its exact arguments"));
    }

    #[test]
    fn imported_caller_enum_requires_an_exact_public_declaration() {
        let direct = syn::parse_file("pub enum Event { Open, Closed }").unwrap();
        let native = r#"
macro_rules! wire_enum {
    ($name:ident { $($variant:ident = $tag:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum $name { $($variant = $tag),+ }
        impl TryFrom<u8> for $name {
            type Error = ();
            fn try_from(code:u8) -> Result<Self,()> {
                match code { $($tag => Ok(Self::$variant),)+ _ => Err(()) }
            }
        }
    }
}
wire_enum!(Event { Open = 1, Closed = 2 });
"#;
        let expected = BTreeSet::from(["Open".to_string(), "Closed".to_string()]);
        let imported = syn::parse_file(native).unwrap();
        assert_eq!(enum_variants(&direct, "Event").unwrap(), expected);
        assert_eq!(enum_variants(&imported, "Event").unwrap(), expected);
        assert!(enum_variants(&imported, "Missing").is_err());
        for invalid in [
            native.replace("pub enum", "enum"),
            native.replace("Closed = 2", "Closed = MAGIC"),
            native.replace("wire_enum!(Event", "#[cfg(test)] wire_enum!(Event"),
            format!("{native}\npub enum Event {{ Duplicate }}"),
        ] {
            assert!(enum_variants(&syn::parse_file(&invalid).unwrap(), "Event").is_err());
        }
    }
}

pub(super) const REPAIR_TASK: &str = "Align imported caller-driven Rust binding";

pub(super) fn repair_baseline(implementation: &LoadedManifest) -> Result<()> {
    if !caller_driven_machine(implementation)
        || declared_rust_path_dependencies(implementation)?.is_empty()
    {
        bail!("imported caller repair requires a caller-driven binding and a declared Cargo path dependency");
    }
    let mut checks = Vec::new();
    append_semantic_revision_audit_check(implementation, true, &mut checks);
    if checks.iter().any(|check| check.result != "pass") {
        bail!("imported caller repair requires an intact prior revision");
    }
    let mut diagnostics = Vec::new();
    validate_rust_path_dependency_policies(implementation, &mut diagnostics);
    if !diagnostics.is_empty() {
        bail!("imported caller repair has an invalid Cargo path dependency");
    }
    Ok(())
}

pub(super) fn realization_diagnostic(diagnostic: &Diagnostic, owner: &OwnerResolution) -> bool {
    owner.selected_module().is_some_and(|selected| {
        Path::new(&diagnostic.path)
            == Path::new(&selected.path).with_file_name("implementation.yaml")
            && matches!(
                diagnostic.check.as_str(),
                "structure.declared-symbol-missing"
                    | "structure.declared-message-envelope-not-represented"
                    | "structure.declared-state-not-represented"
                    | "structure.declared-command-not-represented"
                    | "structure.declared-effect-result-not-represented"
                    | "structure.declared-variant-not-represented"
            )
    })
}

pub(super) fn validate_repair_change(
    context: &SpecTargetContext,
    change: &SemanticChange,
) -> Result<()> {
    let prior = context
        .implementation
        .as_ref()
        .context("implementation required")?;
    repair_baseline(prior)?;
    let machine = change
        .machine
        .as_ref()
        .context("imported machine binding required")?;
    let import = machine
        .execution_binding
        .as_ref()
        .and_then(persistent_async::ExecutionBinding::imported_caller)
        .context("imported caller execution binding required")?;
    let mut remainder = change.clone();
    remainder.module = None;
    remainder.intent = None;
    let allowed_machine = SemanticMachineChange {
        execution_binding: machine.execution_binding.clone(),
        ..SemanticMachineChange::default()
    };
    if serde_json::to_value(machine)? != serde_json::to_value(allowed_machine)? {
        bail!("imported caller repair cannot change machine semantics");
    }
    remainder.machine = None;
    let properties = remainder
        .properties
        .take()
        .context("exact caller proof property required")?;
    let [property] = properties.add.as_slice() else {
        bail!("imported caller repair requires one added proof property");
    };
    if property.id != import.caller.property
        || !properties.replace.is_empty()
        || !properties.remove.is_empty()
    {
        bail!("imported caller repair can only add its exact caller proof property");
    }
    let commands = remainder
        .implementation_commands
        .take()
        .context("exact caller proof command required")?;
    if commands.add.len() != 1 || !commands.replace.is_empty() || !commands.remove.is_empty() {
        bail!("imported caller repair can only add one proof command");
    }
    let baseline: SemanticChange =
        serde_json::from_value(json!({"spec":"rms/semantic-change/v0.1"}))?;
    if serde_json::to_value(remainder)? != serde_json::to_value(baseline)? {
        bail!("imported caller repair cannot make unrelated changes");
    }
    let machine = semantic_machine_change_to_machine_change(change, Some(prior))
        .context("missing imported binding mutation")?;
    let candidate = spec_apply_candidate_context(context, change, Some(&machine))?;
    let implementation = candidate
        .implementation
        .as_ref()
        .context("candidate implementation required")?;
    verify_provider(implementation, import)
}
