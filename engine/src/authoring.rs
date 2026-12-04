use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use nix_settings_gui::templates::{self, Template};
use serde_json::{json, Value};

use crate::paths;

pub fn load_templates(root: &str) -> Vec<Template> {
    templates::load_templates(root)
}

pub fn render_template(template: &Template, values: &[(String, String)]) -> String {
    templates::render(&template.body, values)
}

pub fn render_body(body: &str, values: &[(String, String)]) -> String {
    templates::render(body, values)
}

pub fn templates_json(root: &str) -> Value {
    let templates = load_templates(root);
    Value::Array(
        templates
            .iter()
            .enumerate()
            .map(|(index, template)| {
                json!({
                    "index": index,
                    "label": template.label,
                    "kind": template.kind,
                    "filename": template.filename,
                    "output": template.output,
                    "placeholders": template.placeholders.iter().map(|placeholder| json!({
                        "name": placeholder.name,
                        "label": placeholder.label,
                        "default": placeholder.default,
                        "hint": placeholder.hint,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

/// Build a new module file. Raw files are plain functions for non-flake-parts
/// use; NixOS and home-manager files wrap their body in the flake-parts
/// `flake.modules.<kind>.<name>` container.
pub fn template_for(displayname: &str, kind: &str, module_name: &str, path: &Path) -> String {
    let header = format!("/* @menu\n   displayname = \"{displayname}\";\n   order = 1000;\n*/\n\n");
    let name = if module_name.trim().is_empty() {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "module".into())
    } else {
        module_name.trim().to_string()
    };
    let body = match kind {
        "raw" => "{ ... }:\n\n{\n}\n".to_string(),
        "home" => format!(
            "{{ self, inputs, ... }}:\n\n{{\n\nflake.modules.homeManager.{name} = {{ pkgs, ... }}: {{\n\n}};\n}}\n"
        ),
        _ => format!(
            "{{ self, inputs, ... }}:\n\n{{\n\nflake.modules.nixos.{name} = {{ pkgs, ... }}: {{\n\n}};\n}}\n"
        ),
    };
    format!("{header}{body}")
}

pub fn write_new(root: &str, path: &str, body: &str) -> Result<PathBuf, String> {
    let path =
        paths::confine_new(Path::new(root), Path::new(path)).map_err(|error| error.to_string())?;
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    std::fs::write(&path, body)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok(path)
}

pub fn read_source(root: &str, path: &str) -> Result<String, String> {
    let path =
        paths::confine(Path::new(root), Path::new(path)).map_err(|error| error.to_string())?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("nix") {
        return Err("the editor only opens .nix files".to_string());
    }
    std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))
}

pub fn write_source(root: &str, path: &str, text: &str) -> Result<(), String> {
    let path =
        paths::confine(Path::new(root), Path::new(path)).map_err(|error| error.to_string())?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("nix") {
        return Err("the editor only writes .nix files".to_string());
    }
    std::fs::write(&path, text).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

pub fn parse_check(text: &str) -> Result<(), String> {
    let parsed = rnix::Root::parse(text);
    match parsed.errors().first() {
        Some(error) => Err(format!("Nix parse error: {error}")),
        None => Ok(()),
    }
}

pub fn format_nix(text: &str) -> Result<String, String> {
    let mut child = Command::new("nixfmt")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot run nixfmt: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|error| format!("cannot send the file to nixfmt: {error}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("cannot read nixfmt output: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "nixfmt failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| format!("nixfmt returned invalid UTF-8: {error}"))
}

pub fn format_source(root: &str, path: &str, text: &str) -> Result<String, String> {
    format_source_with(root, path, text, format_nix)
}

pub fn format_source_with<F>(
    root: &str,
    path: &str,
    text: &str,
    formatter: F,
) -> Result<String, String>
where
    F: FnOnce(&str) -> Result<String, String>,
{
    parse_check(text)?;
    let path =
        paths::confine(Path::new(root), Path::new(path)).map_err(|error| error.to_string())?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("nix") {
        return Err("the editor only formats .nix files".to_string());
    }
    if !path.is_file() {
        return Err(format!("{} does not exist", path.display()));
    }
    let formatted = match formatter(text) {
        Ok(formatted) if parse_check(&formatted).is_ok() => formatted,
        _ => text.to_string(),
    };
    std::fs::write(&path, &formatted)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok(formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_new_files_outside_the_root() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-authoring-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let error = write_new(root.to_str().unwrap(), "../escape.nix", "{}").unwrap_err();
        assert!(error.contains("outside"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.2.1
    // INVENTORY: authoring.2.2
    // INVENTORY: authoring.2.3
    #[test]
    fn writes_kind_specific_templates() {
        let path = Path::new("/tmp/audio.nix");
        let raw = template_for("audio", "raw", "", path);
        assert!(raw.contains("{ ... }:"));
        assert!(!raw.contains("flake.modules"));

        let nixos = template_for("audio", "nixos", "audio", path);
        assert!(nixos.contains("flake.modules.nixos.audio"));

        let home = template_for("audio", "home", "shell", path);
        assert!(home.contains("flake.modules.homeManager.shell"));
    }

    // INVENTORY: authoring.4.1
    // INVENTORY: authoring.4.3
    // INVENTORY: authoring.5.1
    // INVENTORY: authoring.5.4
    #[test]
    fn reads_and_writes_sources_inside_the_root() {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-editor-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("module.nix");
        std::fs::write(&file, "{ ... }: { }\n").unwrap();
        let path = file.to_str().unwrap();
        assert!(read_source(root.to_str().unwrap(), path)
            .unwrap()
            .contains("{ ... }"));
        write_source(
            root.to_str().unwrap(),
            path,
            "{ ... }: { edited = true; }\n",
        )
        .unwrap();
        assert!(read_source(root.to_str().unwrap(), path)
            .unwrap()
            .contains("edited"));
        assert!(read_source(root.to_str().unwrap(), "/etc/passwd").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    fn temp_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-format-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    // INVENTORY: authoring.6.2
    #[test]
    fn format_aborts_the_write_when_the_parse_fails() {
        let root = temp_root("parse");
        let file = root.join("module.nix");
        std::fs::write(&file, "{ kept = true; }\n").unwrap();
        let path = file.to_str().unwrap();
        let error = format_source_with(root.to_str().unwrap(), path, "{ broken = ; }", |_| {
            Ok("{ formatted = true; }\n".to_string())
        })
        .unwrap_err();
        assert!(error.contains("parse"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "{ kept = true; }\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.6.3
    #[test]
    fn format_falls_back_to_unformatted_text_when_the_formatter_fails() {
        let root = temp_root("fallback");
        let file = root.join("module.nix");
        std::fs::write(&file, "{ kept = true; }\n").unwrap();
        let path = file.to_str().unwrap();
        let text = "{ a=1; }\n";
        let result = format_source_with(root.to_str().unwrap(), path, text, |_| {
            Err("nixfmt is not installed".to_string())
        })
        .unwrap();
        assert_eq!(result, text);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.6.1
    // INVENTORY: authoring.6.7
    #[test]
    fn format_writes_the_formatter_output() {
        let root = temp_root("write");
        let file = root.join("module.nix");
        std::fs::write(&file, "{ a=1; }\n").unwrap();
        let path = file.to_str().unwrap();
        let result = format_source_with(root.to_str().unwrap(), path, "{ a=1; }\n", |_| {
            Ok("{ a = 1; }\n".to_string())
        })
        .unwrap();
        assert_eq!(result, "{ a = 1; }\n");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ a = 1; }\n");
        let _ = std::fs::remove_dir_all(root);
    }

    fn write_template(root: &Path, name: &str, directives: &str, body: &str) {
        let dir = root.join("templates");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(name),
            format!("/* @template {directives} */\n{body}"),
        )
        .unwrap();
    }

    fn template_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-templates-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    // INVENTORY: authoring.1.1
    #[test]
    fn templates_json_lists_every_template() {
        let root = template_root("list");
        write_template(
            &root,
            "_one.nix",
            "label = \"One\"; kind = \"nixos\"; filename = \"one.nix\"; output = \"modules\";",
            "{ ... }: { }\n",
        );
        write_template(
            &root,
            "_two.nix",
            "label = \"Two\"; kind = \"raw\"; filename = \"two.nix\"; output = \"modules\";",
            "{ ... }: { }\n",
        );
        let value = templates_json(root.to_str().unwrap());
        let entries = value.as_array().unwrap();
        assert_eq!(entries.len(), 2);
        for entry in entries {
            for field in ["index", "label", "kind", "filename", "output"] {
                assert!(entry.get(field).is_some(), "missing {field}");
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.1.2
    #[test]
    fn templates_json_exposes_every_placeholder_field() {
        let root = template_root("placeholders");
        write_template(
            &root,
            "_user.nix",
            "label = \"User\"; placeholders.name.label = \"Name\"; placeholders.name.default = \"alice\"; placeholders.name.hint = \"the account\";",
            "{ ... }: { }\n",
        );
        let value = templates_json(root.to_str().unwrap());
        let placeholder = &value[0]["placeholders"][0];
        for field in ["name", "label", "default", "hint"] {
            assert!(placeholder.get(field).is_some(), "missing {field}");
        }
        assert_eq!(placeholder["name"], "name");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.1.3
    #[test]
    fn templates_json_is_empty_without_templates() {
        let root = template_root("empty");
        assert_eq!(templates_json(root.to_str().unwrap()), json!([]));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.1.4
    #[test]
    fn templates_json_indexes_in_array_order() {
        let root = template_root("index");
        for name in ["_a.nix", "_b.nix", "_c.nix"] {
            write_template(&root, name, "label = \"x\";", "{ ... }: { }\n");
        }
        let value = templates_json(root.to_str().unwrap());
        let indexes: Vec<u64> = value
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["index"].as_u64().unwrap())
            .collect();
        assert_eq!(indexes, [0, 1, 2]);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.2.4
    #[test]
    fn template_for_uses_the_file_stem() {
        let rendered = template_for("My module", "nixos", "", Path::new("/tmp/my-module.nix"));
        assert!(
            rendered.contains("flake.modules.nixos.my-module"),
            "{rendered}"
        );
    }

    // INVENTORY: authoring.2.5
    #[test]
    fn built_in_templates_start_with_a_menu_block() {
        for kind in ["raw", "nixos", "home"] {
            let rendered = template_for(
                "My module",
                kind,
                "my-module",
                Path::new("/tmp/my-module.nix"),
            );
            assert!(rendered.starts_with("/* @menu"), "{kind}: {rendered}");
            assert!(rendered.contains("displayname = \"My module\";"), "{kind}");
            assert!(rendered.contains("order = 1000;"), "{kind}");
        }
    }

    // INVENTORY: authoring.4.2
    #[test]
    fn read_source_rejects_non_nix_files() {
        let root = temp_root("read-extension");
        let file = root.join("notes.txt");
        std::fs::write(&file, "text\n").unwrap();
        let error = read_source(root.to_str().unwrap(), file.to_str().unwrap()).unwrap_err();
        assert_eq!(error, "the editor only opens .nix files");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.4.4
    #[test]
    fn read_source_reports_a_missing_file() {
        let root = temp_root("read-missing");
        let missing = root.join("modules/missing.nix");
        let error = read_source(root.to_str().unwrap(), missing.to_str().unwrap()).unwrap_err();
        assert!(error.starts_with("cannot resolve path"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.5.3
    #[test]
    fn write_source_rejects_non_nix_files() {
        let root = temp_root("write-extension");
        let file = root.join("notes.txt");
        std::fs::write(&file, "original\n").unwrap();
        let error =
            write_source(root.to_str().unwrap(), file.to_str().unwrap(), "changed\n").unwrap_err();
        assert_eq!(error, "the editor only writes .nix files");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "original\n");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.5.5
    #[test]
    fn write_source_reports_a_write_failure() {
        let root = temp_root("write-failure");
        let blocker = root.join("blocked");
        std::fs::write(&blocker, "not a directory\n").unwrap();
        let target = blocker.join("module.nix");
        let error = write_source(
            root.to_str().unwrap(),
            target.to_str().unwrap(),
            "{ a = 1; }\n",
        )
        .unwrap_err();
        assert!(error.starts_with("cannot resolve path"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.6.4
    #[test]
    fn format_ignores_invalid_formatter_output() {
        let root = temp_root("invalid-output");
        let file = root.join("module.nix");
        let original = "{ a=1; }\n";
        std::fs::write(&file, original).unwrap();
        let result = format_source_with(
            root.to_str().unwrap(),
            file.to_str().unwrap(),
            original,
            |_| Ok("{ this is not nix".to_string()),
        )
        .unwrap();
        assert_eq!(result, original);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.6.5
    #[test]
    fn format_source_rejects_non_nix_files() {
        let root = temp_root("format-extension");
        let file = root.join("notes.txt");
        std::fs::write(&file, "text\n").unwrap();
        let error =
            format_source(root.to_str().unwrap(), file.to_str().unwrap(), "{ }\n").unwrap_err();
        assert_eq!(error, "the editor only formats .nix files");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.6.6
    #[test]
    fn format_source_reports_a_missing_file() {
        let root = temp_root("format-missing");
        let missing = root.join("modules/missing.nix");
        let error =
            format_source(root.to_str().unwrap(), missing.to_str().unwrap(), "{ }\n").unwrap_err();
        assert!(error.starts_with("cannot resolve path"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.9.6
    #[cfg(unix)]
    #[test]
    fn confine_new_rejects_a_symlinked_parent() {
        use std::os::unix::fs::symlink;
        let root = temp_root("confine-new-link");
        let outside = temp_root("confine-new-outside");
        symlink(&outside, root.join("out")).unwrap();
        let result = paths::confine_new(&root, Path::new("out/passwd"));
        assert!(result.is_err());
        assert!(!outside.join("passwd").exists());
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    // INVENTORY: authoring.9.7
    #[test]
    fn confine_keeps_the_root_resolved() {
        let root = temp_root("confine-root");
        let resolved = paths::confine(&root, &root).unwrap();
        assert_eq!(resolved, root.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(root);
    }
}
