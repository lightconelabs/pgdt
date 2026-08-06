// Rust guideline compliant 2026-07-18

use serde_json::Value;

fn main() {
    let spec_path = "openapi.json";
    println!("cargo:rerun-if-changed={spec_path}");

    let file = std::fs::File::open(spec_path).expect("failed to open openapi.json");
    let mut spec: Value = serde_json::from_reader(file).expect("openapi.json is not valid JSON");
    rename_schema(&mut spec, "UserRole", "UserRoleAssignment");
    strip_shadowing_titles(&mut spec);
    inline_deep_refs(&mut spec);
    prune_media_types(&mut spec);
    drop_multipart_ops(&mut spec);
    scrub_bad_defaults(&mut spec);
    relax_header_params(&mut spec);
    mark_documented_nullables(&mut spec);
    drop_multi_status_responses(&mut spec);
    unify_error_responses(&mut spec);

    let spec = serde_json::from_value(spec).expect("patched spec is not a valid OpenAPI document");
    let mut settings = progenitor::GenerationSettings::default();
    settings
        .with_interface(progenitor::InterfaceStyle::Builder)
        .with_derive("schemars::JsonSchema");
    let mut generator = progenitor::Generator::new(&settings);
    let out_dir = std::env::var("OUT_DIR").unwrap();
    let out_dir = std::path::Path::new(&out_dir);

    let tokens = generator
        .generate_tokens(&spec)
        .expect("progenitor failed to generate client");
    write_pretty(tokens, &out_dir.join("codegen.rs"));

    // A full clap CLI covering every operation, exposed by pgdt as `pgdt api`.
    let cli_tokens = generator
        .cli(&spec, "crate")
        .expect("progenitor failed to generate CLI");
    let ast = syn::parse2(cli_tokens).expect("generated CLI failed to parse");
    let cli_code = fix_vec_value_parsers(&prettyplease::unparse(&ast));
    std::fs::write(out_dir.join("cli.rs"), cli_code).expect("failed to write generated CLI");
}

fn write_pretty(tokens: proc_macro2::TokenStream, path: &std::path::Path) {
    let ast = syn::parse2(tokens).expect("generated code failed to parse");
    std::fs::write(path, prettyplease::unparse(&ast)).expect("failed to write generated code");
}

/// Repairs `value_parser!` calls the CLI generator emits that do not compile.
///
/// `value_parser!(Vec<T>)` fails because clap has no `ValueParserFactory` for
/// `Vec`; it becomes a comma-separated closure parser still yielding one
/// `Vec<T>` value, matching the generated `get_one::<Vec<T>>`. Newtype wrappers
/// without `FromStr` become serde-based string parsers.
fn fix_vec_value_parsers(code: &str) -> String {
    let vec_re = regex::Regex::new(
        r"(?s)::clap::value_parser!\(\s*(?:::std::vec::)?Vec\s*<\s*(.*?)\s*>\s*\)",
    )
    .expect("static regex");
    let code = vec_re.replace_all(code, |caps: &regex::Captures<'_>| {
        let ty = caps[1].replace(char::is_whitespace, "");
        format!(
            "|s: &str| -> ::std::result::Result<Vec<{ty}>, ::std::string::String> {{ \
             s.split(',').map(|v| v.trim().parse::<{ty}>().map_err(|e| e.to_string())).collect() }}"
        )
    });

    // ponytail: single known FromStr-less type; extend the list if new ones appear
    let newtype_re = regex::Regex::new(
        r"(?s)::clap::value_parser!\(\s*(types::AutomationActionsActionClassificationEnum)\s*\)",
    )
    .expect("static regex");
    newtype_re
        .replace_all(&code, |caps: &regex::Captures<'_>| {
            let ty = &caps[1];
            format!(
                "|s: &str| serde_json::from_value::<{ty}>(\
                 serde_json::Value::String(s.to_string())).map_err(|e| e.to_string())"
            )
        })
        .into_owned()
}

/// Inlines `$ref`s that point inside a component (e.g. `#/components/schemas/Tag/allOf/0`).
///
/// Typify only resolves refs to whole components; the PagerDuty spec contains
/// hundreds of JSON-pointer refs into sub-elements. Repeated passes handle refs
/// exposed by earlier inlining.
fn inline_deep_refs(spec: &mut Value) {
    // ponytail: whole-tree clone per pass, O(passes * spec size); fine for a one-shot build script
    const MAX_PASSES: u32 = 10;
    for _ in 0..MAX_PASSES {
        let snapshot = spec.clone();
        if !inline_pass(spec, &snapshot) {
            return;
        }
    }
    panic!("deep $ref inlining did not converge after {MAX_PASSES} passes (cyclic ref?)");
}

fn inline_pass(node: &mut Value, snapshot: &Value) -> bool {
    match node {
        Value::Object(map) => {
            if let Some(Value::String(target)) = map.get("$ref") {
                if let Some(pointer) = deep_ref_pointer(target) {
                    let resolved = snapshot
                        .pointer(&pointer)
                        .unwrap_or_else(|| panic!("unresolvable $ref: {target}"))
                        .clone();
                    *node = resolved;
                    return true;
                }
            }
            inline_children(map.values_mut(), snapshot)
        }
        Value::Array(items) => inline_children(items.iter_mut(), snapshot),
        _ => false,
    }
}

/// Inlines into every child; deliberately no short-circuit so one pass visits all of them.
fn inline_children<'a>(children: impl Iterator<Item = &'a mut Value>, snapshot: &Value) -> bool {
    let mut changed = false;
    for child in children {
        changed |= inline_pass(child, snapshot);
    }
    changed
}

/// Reduces every `content` map to a single media type, preferring `application/json`.
///
/// Progenitor bails on operations offering multiple request/response media types.
fn prune_media_types(node: &mut Value) {
    match node {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                if key == "content" {
                    if let Value::Object(content) = value {
                        let is_media_map =
                            content.len() > 1 && content.keys().all(|k| k.contains('/'));
                        if is_media_map {
                            let keep = if content.contains_key("application/json") {
                                "application/json".to_owned()
                            } else {
                                content.keys().next().expect("non-empty map").clone()
                            };
                            content.retain(|k, _| *k == keep);
                        }
                    }
                }
                prune_media_types(value);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(prune_media_types),
        _ => {}
    }
}

/// Renames a component schema and rewrites all refs to it.
///
/// The `UserRole` component collides with the enum typify derives from the
/// `User.role` property, producing two conflicting Rust types.
fn rename_schema(spec: &mut Value, from: &str, to: &str) {
    if let Some(Value::Object(schemas)) = spec.pointer_mut("/components/schemas") {
        if let Some(schema) = schemas.remove(from) {
            schemas.insert(to.to_owned(), schema);
        }
    }
    let old_ref = format!("#/components/schemas/{from}");
    let new_ref = format!("#/components/schemas/{to}");
    rewrite_refs(spec, &old_ref, &new_ref);
}

fn rewrite_refs(node: &mut Value, from: &str, to: &str) {
    match node {
        Value::Object(map) => {
            if let Some(Value::String(target)) = map.get_mut("$ref") {
                if target == from {
                    *target = to.to_owned();
                }
            }
            map.values_mut().for_each(|v| rewrite_refs(v, from, to));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| rewrite_refs(v, from, to)),
        _ => {}
    }
}

/// Removes inline schema `title`s that equal a component schema name.
///
/// Typify names types after titles; a title shadowing a component (e.g. an
/// inline schema titled `Team`) yields two conflicting Rust types.
fn strip_shadowing_titles(spec: &mut Value) {
    let Some(Value::Object(schemas)) = spec.pointer("/components/schemas") else {
        return;
    };
    let names: std::collections::BTreeSet<String> = schemas.keys().cloned().collect();
    fn strip(node: &mut Value, names: &std::collections::BTreeSet<String>) {
        match node {
            Value::Object(map) => {
                if let Some(Value::String(title)) = map.get("title") {
                    if names.contains(title) {
                        map.remove("title");
                    }
                }
                map.values_mut().for_each(|v| strip(v, names));
            }
            Value::Array(items) => items.iter_mut().for_each(|v| strip(v, names)),
            _ => {}
        }
    }
    strip(spec, &names);
}

/// Strips error response bodies from operations whose 4xx/5xx schemas differ.
///
/// Progenitor requires one error type per operation. For the handful of
/// operations mixing error schemas, the error body becomes untyped; the status
/// code is still reported. Typed error bodies remain everywhere else.
fn unify_error_responses(spec: &mut Value) {
    let snapshot = spec.clone();
    let resolve = |v: &Value| -> Value {
        match v.get("$ref").and_then(Value::as_str) {
            Some(target) => snapshot.pointer(&target[1..]).cloned().unwrap_or_default(),
            None => v.clone(),
        }
    };
    let Some(Value::Object(paths)) = spec.get_mut("paths") else {
        return;
    };
    for item in paths.values_mut() {
        let Value::Object(item) = item else { continue };
        for op in item.values_mut() {
            let Some(Value::Object(responses)) = op.get_mut("responses") else {
                continue;
            };
            // "default" is included because progenitor groups error types over 4xx/5xx AND default.
            let is_error =
                |code: &str| code.starts_with('4') || code.starts_with('5') || code == "default";
            let schemas: std::collections::BTreeSet<String> = responses
                .iter()
                .filter(|(code, _)| is_error(code))
                .map(|(_, resp)| {
                    resolve(resp)
                        .pointer("/content/application~1json/schema")
                        .map(|s| s.to_string())
                        .unwrap_or_default()
                })
                .collect();
            if schemas.len() > 1 {
                for (code, resp) in responses.iter_mut() {
                    if is_error(code) {
                        let description = resolve(resp)
                            .get("description")
                            .cloned()
                            .unwrap_or_else(|| Value::String("error".to_owned()));
                        *resp = serde_json::json!({ "description": description });
                    }
                }
            }
        }
    }
}

/// Makes `Accept`/`Content-Type` header parameters optional.
///
/// The spec wrongly requires them even on GETs; the real API does not. Left
/// required, every generated CLI operation would demand --accept/--content-type.
fn relax_header_params(node: &mut Value) {
    match node {
        Value::Object(map) => {
            let header = map.get("in").and_then(Value::as_str) == Some("header");
            let name = map.get("name").and_then(Value::as_str).unwrap_or_default();
            if header && ["accept", "content-type"].contains(&name.to_lowercase().as_str()) {
                map.insert("required".to_owned(), Value::Bool(false));
            }
            map.values_mut().for_each(relax_header_params);
        }
        Value::Array(items) => items.iter_mut().for_each(relax_header_params),
        _ => {}
    }
}

/// Marks scalar schemas nullable when their description says the value can be `null`.
///
/// The API returns explicit nulls for fields like `Service.auto_resolve_timeout`
/// whose descriptions document null but whose schemas omit `nullable: true`,
/// breaking deserialization of live responses.
fn mark_documented_nullables(node: &mut Value) {
    match node {
        Value::Object(map) => {
            let scalar = matches!(
                map.get("type").and_then(Value::as_str),
                Some("integer" | "number" | "string" | "boolean")
            );
            let mentions_null = map
                .get("description")
                .and_then(Value::as_str)
                .is_some_and(|d| d.contains("`null`"));
            if scalar && mentions_null {
                map.insert("nullable".to_owned(), Value::Bool(true));
            }
            map.values_mut().for_each(mark_documented_nullables);
        }
        Value::Array(items) => items.iter_mut().for_each(mark_documented_nullables),
        _ => {}
    }
}

/// Drops `207 Multi-Status` responses when the operation has another 2xx response.
///
/// Progenitor requires a single success type per operation; two enrichment
/// endpoints declare both. A dropped 207 surfaces as `UnexpectedResponse` at runtime.
// ponytail: if PagerDuty adds more mixed-2xx ops, generalize to keep-lowest-2xx
fn drop_multi_status_responses(spec: &mut Value) {
    let Some(Value::Object(paths)) = spec.get_mut("paths") else {
        return;
    };
    for item in paths.values_mut() {
        let Value::Object(item) = item else { continue };
        for op in item.values_mut() {
            let Some(Value::Object(responses)) = op.get_mut("responses") else {
                continue;
            };
            if responses.keys().any(|c| c.starts_with('2') && c != "207") {
                responses.remove("207");
            }
        }
    }
}

/// Drops `default` values whose JSON type contradicts the schema's declared `type`.
///
/// The spec contains at least one integer schema with a prose string as default,
/// which typify rejects.
fn scrub_bad_defaults(node: &mut Value) {
    match node {
        Value::Object(map) => {
            let mismatch = match (map.get("type").and_then(Value::as_str), map.get("default")) {
                (Some("integer" | "number"), Some(d)) => !d.is_number(),
                (Some("boolean"), Some(d)) => !d.is_boolean(),
                (Some("string"), Some(d)) => !d.is_string(),
                _ => false,
            };
            if mismatch {
                map.remove("default");
            }
            map.values_mut().for_each(scrub_bad_defaults);
        }
        Value::Array(items) => items.iter_mut().for_each(scrub_bad_defaults),
        _ => {}
    }
}

/// Removes operations whose request body is `multipart/form-data`, which progenitor cannot generate.
fn drop_multipart_ops(spec: &mut Value) {
    let snapshot = spec.clone();
    let Some(Value::Object(paths)) = spec.get_mut("paths") else {
        return;
    };
    for (path, item) in paths.iter_mut() {
        let Value::Object(item) = item else { continue };
        item.retain(|method, op| {
            let body = op.get("requestBody").map(|b| {
                // A requestBody may be a ref into `#/components/requestBodies`.
                match b.get("$ref").and_then(Value::as_str) {
                    Some(target) => snapshot.pointer(&target[1..]).unwrap_or(b),
                    None => b,
                }
            });
            let multipart = body
                .and_then(|b| b.get("content"))
                .and_then(|c| c.get("multipart/form-data"))
                .is_some();
            if multipart {
                println!("cargo:warning=skipping {method} {path}: multipart/form-data unsupported");
            }
            !multipart
        });
    }
}

/// Returns the JSON pointer for refs deeper than `#/components/<kind>/<name>`, else `None`.
///
/// Refs into `requestBodies` are always inlined: the spec misuses some of them
/// as response refs, which progenitor rejects.
fn deep_ref_pointer(target: &str) -> Option<String> {
    let pointer = target.strip_prefix('#')?;
    // `/components/<kind>/<name>` has three segments; anything longer points inside a component.
    let deep = pointer.starts_with("/components/") && pointer.split('/').skip(1).count() > 3;
    if deep || pointer.starts_with("/components/requestBodies/") {
        Some(pointer.to_owned())
    } else {
        None
    }
}
