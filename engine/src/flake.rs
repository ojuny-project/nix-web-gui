use std::collections::BTreeMap;
use std::path::Path;

use nix_settings_gui::flake_inputs::{self, FlakeInput};
use nix_settings_gui::flake_lock::{self, LockedInput};
use nix_settings_gui::flake_update::{self, InputState, InputStatus};
use nix_settings_gui::{edit, nixpkgs, ref_suggest};
use serde_json::{json, Value};

pub fn inputs(root: &str, declared: &[flake_inputs::DeclaredInput]) -> Result<Value, String> {
    let path = Path::new(root).join("flake.nix");
    let document = flake_inputs::load(&path.display().to_string())?;
    let list: Vec<Value> = document.inputs.iter().map(input_json).collect();
    let nixpkgs_input = document.input("nixpkgs").map(input_json);
    let locked =
        flake_lock::read_input_in(Path::new(root), "nixpkgs").map(|locked| locked_json(&locked));
    let missing = flake_inputs::missing_declared_inputs(declared, &document.inputs);
    Ok(json!({
        "inputs": list,
        "nixpkgs": nixpkgs_input,
        "locked": locked,
        "missing": missing.iter().map(|input| json!({
            "name": input.name,
            "url": input.url,
            "file": input.file,
            "line": input.line,
        })).collect::<Vec<_>>(),
    }))
}

fn input_json(input: &FlakeInput) -> Value {
    json!({
        "name": input.name,
        "url": input.url,
        "flake": input.flake,
        "submodules": input.submodules,
        "lfs": input.lfs,
        "follows": input.follows,
        "description": input.description,
    })
}

fn locked_json(locked: &LockedInput) -> Value {
    json!({
        "type": locked.input_type,
        "owner": locked.owner,
        "repo": locked.repo,
        "ref": locked.ref_,
        "rev": locked.rev,
        "lastModified": locked.last_modified,
        "narHash": locked.nar_hash,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn upsert(
    root: &str,
    name: &str,
    url: &str,
    flake: bool,
    submodules: bool,
    lfs: bool,
    follows: BTreeMap<String, String>,
    description: Option<String>,
) -> Result<(), String> {
    let path = Path::new(root).join("flake.nix");
    let document = flake_inputs::load(&path.display().to_string())?;
    let input = FlakeInput {
        name: name.to_string(),
        url: Some(url.to_string()),
        flake,
        submodules,
        lfs,
        follows,
        description,
    };
    let edits = document.edits_for_upsert(&input)?;
    edit::apply(&edits, root).map(|_| ())
}

pub fn delete(root: &str, name: &str) -> Result<(), String> {
    let path = Path::new(root).join("flake.nix");
    let document = flake_inputs::load(&path.display().to_string())?;
    let edits = document.edits_for_delete(name)?;
    edit::apply(&edits, root).map(|_| ())
}

/// Declare every input that is referenced by an `@inputs` marker but missing
/// from `flake.nix`. Returns the added names.
pub fn add_all(
    root: &str,
    declared: &[flake_inputs::DeclaredInput],
) -> Result<Vec<String>, String> {
    let path = Path::new(root).join("flake.nix");
    let document = flake_inputs::load(&path.display().to_string())?;
    let missing = flake_inputs::missing_declared_inputs(declared, &document.inputs);
    if missing.is_empty() {
        return Ok(Vec::new());
    }
    let inputs: Vec<FlakeInput> = missing
        .iter()
        .map(|declared| FlakeInput {
            url: Some(declared.url.clone()),
            ..FlakeInput::new(&declared.name)
        })
        .collect();
    let edits = document.edits_for_add_all(&inputs)?;
    edit::apply(&edits, root)?;
    Ok(missing.into_iter().map(|input| input.name).collect())
}

pub fn channels() -> Vec<String> {
    nixpkgs::channels()
}

pub struct Suggest<'a> {
    pub kind: &'a str,
    pub forge: &'a str,
    pub host: Option<&'a str>,
    pub query: &'a str,
    pub owner: &'a str,
    pub repo: &'a str,
    pub branch: &'a str,
}

pub fn suggest(request: Suggest<'_>) -> Result<Vec<String>, String> {
    match request.kind {
        "channels" => nixpkgs::scan_channels(),
        "registry" => ref_suggest::scan_registry(),
        "users" => ref_suggest::scan_users(request.forge, request.query),
        "repos" => ref_suggest::scan_repos(request.forge, request.host, request.owner),
        "tags" => ref_suggest::scan_refs(
            request.forge,
            request.host,
            request.owner,
            request.repo,
            true,
        ),
        "refs" => ref_suggest::scan_refs(
            request.forge,
            request.host,
            request.owner,
            request.repo,
            false,
        ),
        "commits" => ref_suggest::scan_commits(
            request.forge,
            request.host,
            request.owner,
            request.repo,
            request.branch,
        ),
        other => Err(format!("unknown scan kind: {other}")),
    }
}

pub fn check_updates(root: &str, names: &[String]) -> Result<Value, String> {
    check_updates_with(root, names, |_, _, _| {})
}

pub fn check_updates_with<F>(root: &str, names: &[String], mut progress: F) -> Result<Value, String>
where
    F: FnMut(&str, Option<&InputStatus>, Option<&str>),
{
    let path = Path::new(root).join("flake.nix");
    let document = flake_inputs::load(&path.display().to_string())?;
    let mut out = Vec::new();
    for name in names {
        let Some(input) = document.input(name) else {
            progress(name, None, Some("input is not declared"));
            out.push(json!({ "name": name, "error": "input is not declared" }));
            continue;
        };
        match flake_update::check(root, input) {
            Ok(status) => {
                progress(name, Some(&status), None);
                out.push(status_json(name, &status));
            }
            Err(error) => {
                progress(name, None, Some(&error));
                out.push(json!({ "name": name, "error": error }));
            }
        }
    }
    Ok(Value::Array(out))
}

fn status_json(name: &str, status: &InputStatus) -> Value {
    let (state, reason) = match &status.state {
        InputState::UpToDate => ("up-to-date", None),
        InputState::UpdateAvailable => ("update-available", None),
        InputState::NotLocked => ("not-locked", None),
        InputState::Skipped(reason) => ("skipped", Some(reason.clone())),
    };
    json!({
        "name": name,
        "state": state,
        "reason": reason,
        "currentRev": status.current_rev,
        "currentDate": status.current_date,
        "remoteRev": status.remote_rev,
        "remoteDate": status.remote_date,
    })
}

pub fn update(root: &str, names: &[String]) -> Result<usize, String> {
    if names.len() == 1 {
        flake_update::update(root, &names[0])?;
        Ok(1)
    } else {
        flake_update::update_all(root, names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-flake-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_flake(root: &Path, inputs: &str) -> String {
        let text = format!(
            "{{\n  description = \"test\";\n  inputs = {{\n{inputs}\n  }};\n  outputs = {{ self, ... }}: {{ }};\n}}\n"
        );
        std::fs::write(root.join("flake.nix"), &text).unwrap();
        text
    }

    fn declared(name: &str, url: &str) -> nix_settings_gui::flake_inputs::DeclaredInput {
        nix_settings_gui::flake_inputs::DeclaredInput {
            name: name.into(),
            url: url.into(),
            file: "modules/system.nix".into(),
            line: 4,
        }
    }

    fn upsert_default(root: &str, name: &str, url: &str) {
        upsert(
            root,
            name,
            url,
            true,
            false,
            false,
            std::collections::BTreeMap::new(),
            None,
        )
        .unwrap();
    }

    // INVENTORY: inputs.1.1
    #[test]
    fn inputs_lists_every_field() {
        let root = root("fields");
        write_flake(
            &root,
            "    foo = { url = \"github:example/foo\"; flake = true; description = \"foo\"; inputs.nixpkgs.follows = \"nixpkgs\"; };\n    nixpkgs.url = \"github:NixOS/nixpkgs\";",
        );
        let value = inputs(root.to_str().unwrap(), &[]).unwrap();
        let input = &value["inputs"][0];
        for field in [
            "name",
            "url",
            "flake",
            "submodules",
            "lfs",
            "follows",
            "description",
        ] {
            assert!(input.get(field).is_some(), "missing {field}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.1.2
    #[test]
    fn inputs_without_nixpkgs_report_null() {
        let root = root("no-nixpkgs");
        write_flake(&root, "    foo.url = \"github:example/foo\";");
        let value = inputs(root.to_str().unwrap(), &[]).unwrap();
        assert!(value["nixpkgs"].is_null());
        assert!(!value["inputs"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.1.3
    #[test]
    fn inputs_without_a_lock_report_null() {
        let root = root("no-lock");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        let value = inputs(root.to_str().unwrap(), &[]).unwrap();
        assert!(value["locked"].is_null());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.1.4
    #[test]
    fn inputs_read_the_nixpkgs_lock() {
        let root = root("lock");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        std::fs::write(
            root.join("flake.lock"),
            r#"{"nodes":{"nixpkgs":{"locked":{"lastModified":123,"narHash":"sha256-abc","owner":"NixOS","repo":"nixpkgs","rev":"deadbeef","type":"github"},"original":{}},"root":{"inputs":{"nixpkgs":"nixpkgs"}}},"root":"root","version":7}"#,
        )
        .unwrap();
        let value = inputs(root.to_str().unwrap(), &[]).unwrap();
        let locked = &value["locked"];
        for field in [
            "type",
            "owner",
            "repo",
            "ref",
            "rev",
            "lastModified",
            "narHash",
        ] {
            assert!(locked.get(field).is_some(), "missing {field}");
        }
        assert_eq!(locked["rev"], "deadbeef");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.1.5
    #[test]
    fn inputs_report_missing_declarations() {
        let root = root("missing");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        let value = inputs(
            root.to_str().unwrap(),
            &[declared("foo", "https://example/foo")],
        )
        .unwrap();
        assert_eq!(value["missing"][0]["name"], "foo");
        assert_eq!(value["missing"][0]["url"], "https://example/foo");
        assert_eq!(value["missing"][0]["file"], "modules/system.nix");
        assert_eq!(value["missing"][0]["line"], 4);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.1.6
    #[test]
    fn inputs_require_a_flake_file() {
        let root = root("no-flake");
        let error = inputs(root.to_str().unwrap(), &[]).unwrap_err();
        assert!(error.contains("flake.nix"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.2.1
    #[test]
    fn add_all_declares_every_missing_input() {
        let root = root("add-all");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        let added = add_all(
            root.to_str().unwrap(),
            &[
                declared("foo", "github:example/foo"),
                declared("bar", "github:example/bar"),
            ],
        )
        .unwrap();
        assert_eq!(added, ["bar", "foo"]);
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(text.contains("foo"));
        assert!(text.contains("bar"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.2.2
    #[test]
    fn add_all_is_a_noop_when_nothing_is_missing() {
        let root = root("add-all-noop");
        let original = write_flake(&root, "    foo.url = \"github:example/foo\";");
        let added = add_all(
            root.to_str().unwrap(),
            &[declared("foo", "github:example/foo")],
        )
        .unwrap();
        assert!(added.is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("flake.nix")).unwrap(),
            original
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.2.3
    #[test]
    fn add_all_is_visible_to_inputs() {
        let root = root("add-all-visible");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        add_all(
            root.to_str().unwrap(),
            &[declared("foo", "github:example/foo")],
        )
        .unwrap();
        let value = inputs(root.to_str().unwrap(), &[]).unwrap();
        assert!(value["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|input| input["name"] == "foo"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.2.4
    #[test]
    fn add_all_keeps_the_declared_url() {
        let root = root("add-all-url");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        add_all(
            root.to_str().unwrap(),
            &[declared("foo", "github:example/foo")],
        )
        .unwrap();
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(text.contains("github:example/foo"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.2.5
    #[test]
    fn add_all_reports_a_read_only_flake() {
        use std::os::unix::fs::PermissionsExt;
        let root = root("add-all-readonly");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        let mut permissions = std::fs::metadata(&root).unwrap().permissions();
        permissions.set_mode(0o555);
        std::fs::set_permissions(&root, permissions).unwrap();
        let result = add_all(
            root.to_str().unwrap(),
            &[declared("foo", "github:example/foo")],
        );
        let mut permissions = std::fs::metadata(&root).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&root, permissions).unwrap();
        assert!(result.is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.3.1
    #[test]
    fn upsert_adds_an_input() {
        let root = root("upsert-add");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        upsert_default(root.to_str().unwrap(), "alpha", "github:example/alpha");
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(text.contains("alpha"), "{text}");
        assert!(text.contains("github:example/alpha"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.3.2
    #[test]
    fn upsert_replaces_an_existing_url() {
        let root = root("upsert-replace");
        write_flake(&root, "    alpha.url = \"github:example/old\";");
        upsert_default(root.to_str().unwrap(), "alpha", "github:example/new");
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(text.contains("github:example/new"), "{text}");
        assert!(!text.contains("github:example/old"), "{text}");
        assert_eq!(text.matches("alpha").count(), 1, "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.3.3
    #[test]
    fn upsert_defaults_flake_true_and_optional_flags_false() {
        let root = root("upsert-defaults");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        upsert_default(root.to_str().unwrap(), "alpha", "github:example/alpha");
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(!text.contains("flake = false"), "{text}");
        assert!(!text.contains("submodules = true"), "{text}");
        assert!(!text.contains("lfs = true"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.3.4
    #[test]
    fn upsert_writes_follows() {
        let root = root("upsert-follows");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        let mut follows = std::collections::BTreeMap::new();
        follows.insert("nixpkgs".to_string(), "nixpkgs".to_string());
        upsert(
            root.to_str().unwrap(),
            "alpha",
            "github:example/alpha",
            true,
            false,
            false,
            follows,
            None,
        )
        .unwrap();
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(
            text.contains("inputs.nixpkgs.follows = \"nixpkgs\";"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.3.5
    #[test]
    fn upsert_writes_the_description() {
        let root = root("upsert-description");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        upsert(
            root.to_str().unwrap(),
            "alpha",
            "github:example/alpha",
            true,
            false,
            false,
            std::collections::BTreeMap::new(),
            Some("my input".to_string()),
        )
        .unwrap();
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(text.contains("my input"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.3.6
    #[test]
    fn upsert_is_visible_to_inputs() {
        let root = root("upsert-visible");
        write_flake(&root, "    nixpkgs.url = \"github:NixOS/nixpkgs\";");
        upsert_default(root.to_str().unwrap(), "alpha", "github:example/alpha");
        let value = inputs(root.to_str().unwrap(), &[]).unwrap();
        assert!(value["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|input| input["name"] == "alpha"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.4.1
    #[test]
    fn delete_removes_only_the_named_input() {
        let root = root("delete");
        write_flake(
            &root,
            "    alpha.url = \"github:example/alpha\";\n    beta.url = \"github:example/beta\";",
        );
        delete(root.to_str().unwrap(), "alpha").unwrap();
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(!text.contains("example/alpha"), "{text}");
        assert!(text.contains("example/beta"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.4.2
    #[test]
    fn delete_is_visible_to_inputs() {
        let root = root("delete-visible");
        write_flake(
            &root,
            "    alpha.url = \"github:example/alpha\";\n    beta.url = \"github:example/beta\";",
        );
        delete(root.to_str().unwrap(), "alpha").unwrap();
        let value = inputs(root.to_str().unwrap(), &[]).unwrap();
        assert!(!value["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|input| input["name"] == "alpha"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.4.3
    #[test]
    fn delete_rejects_an_unknown_input() {
        let root = root("delete-missing");
        let original = write_flake(&root, "    alpha.url = \"github:example/alpha\";");
        let error = delete(root.to_str().unwrap(), "missing").unwrap_err();
        assert!(error.contains("missing"), "{error}");
        assert_eq!(
            std::fs::read_to_string(root.join("flake.nix")).unwrap(),
            original
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: inputs.4.4
    #[test]
    fn delete_keeps_unrelated_blocks_intact() {
        let root = root("delete-keeps");
        write_flake(
            &root,
            "    alpha = { url = \"github:example/alpha\"; description = \"a\"; };\n    middle.url = \"github:example/middle\";\n    beta = { url = \"github:example/beta\"; inputs.nixpkgs.follows = \"nixpkgs\"; };",
        );
        delete(root.to_str().unwrap(), "middle").unwrap();
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(text.contains("github:example/alpha"), "{text}");
        assert!(text.contains("description = \"a\""), "{text}");
        assert!(text.contains("github:example/beta"), "{text}");
        assert!(
            text.contains("inputs.nixpkgs.follows = \"nixpkgs\";"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lists_inputs_from_the_fixture() {
        let root = format!(
            "{}/../tests/fixtures/plain-flake",
            env!("CARGO_MANIFEST_DIR")
        );
        let value = inputs(&root, &[]).unwrap();
        assert!(value["inputs"].is_array());
    }
}
