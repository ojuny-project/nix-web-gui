use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

/// Manifest path used when the caller does not name one.
pub const DEFAULT_MANIFEST_PATH: &str = "/etc/ojuny/server-modules/inputs.json";

/// CLI command used when the caller does not name one.
pub const DEFAULT_COMMAND: &str = "server-modules";

/// Base package that provides the CLI.
pub const BASE_PACKAGE: &str = "ojuny-server-modules";

pub const MISSING_CLI_CODE: i32 = -32020;
pub const CLI_FAILURE_CODE: i32 = -32021;
pub const MALFORMED_JSON_CODE: i32 = -32022;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    MissingCli,
    Exit,
    MalformedJson,
}

#[derive(Debug, Clone)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
    pub exit_code: Option<i32>,
    pub output: Option<String>,
}

impl Failure {
    fn missing_cli(command: &str) -> Self {
        Self {
            kind: FailureKind::MissingCli,
            message: format!(
                "{command} was not found on PATH; install the {BASE_PACKAGE} package to use this widget"
            ),
            exit_code: None,
            output: None,
        }
    }

    fn exit(message: String, exit_code: Option<i32>, output: String) -> Self {
        Self {
            kind: FailureKind::Exit,
            message,
            exit_code,
            output: Some(output),
        }
    }

    fn malformed(error: &serde_json::Error, output: &str) -> Self {
        let first = output.lines().next().unwrap_or_default();
        Self {
            kind: FailureKind::MalformedJson,
            message: format!(
                "server-modules returned malformed JSON: {error}; first line: {first}"
            ),
            exit_code: None,
            output: Some(output.to_string()),
        }
    }

    pub fn rpc(&self) -> (i32, String) {
        let code = match self.kind {
            FailureKind::MissingCli => MISSING_CLI_CODE,
            FailureKind::Exit => CLI_FAILURE_CODE,
            FailureKind::MalformedJson => MALFORMED_JSON_CODE,
        };
        (code, self.message.clone())
    }

    pub fn json(&self) -> Value {
        json!({
            "kind": match self.kind {
                FailureKind::MissingCli => "missingCli",
                FailureKind::Exit => "cliFailure",
                FailureKind::MalformedJson => "malformedJson",
            },
            "message": self.message,
            "exitCode": self.exit_code,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub command: String,
    pub manifest_path: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            command: DEFAULT_COMMAND.to_string(),
            manifest_path: DEFAULT_MANIFEST_PATH.to_string(),
        }
    }
}

impl Options {
    pub fn new(command: Option<&str>, manifest_path: Option<&str>) -> Self {
        Self {
            command: command
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(DEFAULT_COMMAND)
                .to_string(),
            manifest_path: manifest_path
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(DEFAULT_MANIFEST_PATH)
                .to_string(),
        }
    }
}

struct CliOutput {
    stdout: String,
    exit_code: Option<i32>,
}

fn invoke(
    root: &str,
    options: &Options,
    arguments: &[String],
    json_output: bool,
    yes: bool,
) -> Result<CliOutput, Failure> {
    let mut command = Command::new(&options.command);
    command
        .arg("--flake")
        .arg(root)
        .arg("--manifest")
        .arg(&options.manifest_path)
        .current_dir(root);
    if json_output {
        command.arg("--json");
    }
    if yes {
        command.arg("--yes");
    }
    for argument in arguments {
        command.arg(argument);
    }

    let output = command.output().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Failure::missing_cli(&options.command)
        } else {
            Failure::exit(
                format!("cannot run {}: {error}", options.command),
                None,
                String::new(),
            )
        }
    })?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        return Ok(CliOutput {
            stdout,
            exit_code: output.status.code(),
        });
    }

    let message = if stderr.trim().is_empty() {
        if stdout.trim().is_empty() {
            format!(
                "{} exited with status {}",
                options.command,
                output.status.code().unwrap_or(-1)
            )
        } else {
            stdout.trim().to_string()
        }
    } else {
        stderr.trim().to_string()
    };
    Err(Failure::exit(message, output.status.code(), stdout))
}

fn parse_json(output: &str) -> Result<Value, Failure> {
    serde_json::from_str(output).map_err(|error| Failure::malformed(&error, output))
}

fn invoke_json(root: &str, options: &Options, arguments: &[String]) -> Result<Value, Failure> {
    let output = invoke(root, options, arguments, true, false)?;
    parse_json(&output.stdout)
}

fn text_result(output: &str) -> Value {
    json!({ "output": output.trim_end() })
}

fn unavailable(root: &str, options: &Options, failure: &Failure) -> Value {
    json!({
        "schemaVersion": 1,
        "duplicatePolicy": "priority",
        "repositories": [],
        "modules": [],
        "available": false,
        "command": options.command,
        "manifestPath": options.manifest_path,
        "installedPages": installed_pages(root),
        "error": failure.json(),
    })
}

pub fn list(root: &str, options: &Options, repo: Option<&str>) -> Result<Value, Failure> {
    let mut arguments = vec!["list".to_string()];
    if let Some(repo) = repo.filter(|value| !value.is_empty()) {
        arguments.push("--repo".to_string());
        arguments.push(repo.to_string());
    }
    match invoke_json(root, options, &arguments) {
        Ok(mut value) => {
            value["available"] = json!(true);
            value["command"] = json!(options.command);
            value["manifestPath"] = json!(options.manifest_path);
            value["installedPages"] = json!(installed_pages(root));
            Ok(value)
        }
        Err(failure) if failure.kind == FailureKind::MissingCli => {
            Ok(unavailable(root, options, &failure))
        }
        Err(failure) => Err(failure),
    }
}

pub fn show(root: &str, options: &Options, reference: &str) -> Result<Value, Failure> {
    let mut value = invoke_json(root, options, &["show".to_string(), reference.to_string()])?;
    let repo = value
        .get("repo")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    value["repository"] = repository_json(&options.manifest_path, &repo);

    let module = manifest_module(&options.manifest_path, &repo, &id);
    let members = module
        .as_ref()
        .and_then(|module| module.get("members"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !members.is_empty() {
        value["members"] = json!(members);
        value["memberSources"] = json!(member_sources(&options.manifest_path, &members));
    } else if let Some(page) = value.get("page").and_then(Value::as_str) {
        value["source"] = match read_page(&options.manifest_path, page) {
            Some(source) => json!(source),
            None => Value::Null,
        };
    }

    Ok(value)
}

pub fn render(
    root: &str,
    options: &Options,
    reference: &str,
    instance: Option<&str>,
) -> Result<Value, Failure> {
    let mut arguments = vec!["render".to_string(), reference.to_string()];
    push_instance(&mut arguments, instance);
    let mut value = invoke_json(root, options, &arguments)?;
    if let Some(pages) = value.get_mut("pages").and_then(Value::as_array_mut) {
        for page in pages.iter_mut() {
            let member = page
                .get("member")
                .and_then(Value::as_str)
                .unwrap_or(reference)
                .to_string();
            let content = page
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            page["controls"] = json!(crate::session::SettingsSession::describe_content_readonly(
                root, &member, &content
            ));
        }
    } else {
        let content = value
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        value["controls"] = json!(crate::session::SettingsSession::describe_content_readonly(
            root, reference, &content
        ));
    }
    Ok(value)
}

pub fn install(
    root: &str,
    options: &Options,
    reference: &str,
    instance: Option<&str>,
    reinstall: bool,
) -> Result<Value, Failure> {
    let mut arguments = vec!["install".to_string(), reference.to_string()];
    push_instance(&mut arguments, instance);
    if reinstall {
        arguments.push("--reinstall".to_string());
    }
    let output = invoke(root, options, &arguments, false, true)?;
    Ok(text_result(&output.stdout))
}

pub fn ensure(root: &str, options: &Options, reference: &str) -> Result<Value, Failure> {
    let output = invoke(
        root,
        options,
        &["ensure".to_string(), reference.to_string()],
        false,
        true,
    )?;
    Ok(text_result(&output.stdout))
}

pub fn reinstall(
    root: &str,
    options: &Options,
    reference: &str,
    instance: Option<&str>,
) -> Result<Value, Failure> {
    let mut arguments = vec!["reinstall".to_string(), reference.to_string()];
    push_instance(&mut arguments, instance);
    let output = invoke(root, options, &arguments, false, true)?;
    Ok(text_result(&output.stdout))
}

pub fn remove(
    root: &str,
    options: &Options,
    reference: &str,
    instance: Option<&str>,
    force: bool,
) -> Result<Value, Failure> {
    let mut arguments = vec!["remove".to_string(), reference.to_string()];
    push_instance(&mut arguments, instance);
    if force {
        arguments.push("--force".to_string());
    }
    let output = invoke(root, options, &arguments, false, true)?;
    Ok(text_result(&output.stdout))
}

pub fn check(root: &str, options: &Options) -> Result<Value, Failure> {
    let arguments = vec!["check".to_string()];
    let output = match invoke(root, options, &arguments, true, false) {
        Ok(output) => output,
        Err(failure) if failure.kind == FailureKind::MissingCli => {
            return Ok(json!({
                "reports": [],
                "errors": 0,
                "available": false,
                "command": options.command,
                "manifestPath": options.manifest_path,
                "error": failure.json(),
            }));
        }
        Err(failure) => {
            if failure.kind == FailureKind::Exit {
                if let Some(stdout) = failure.output.as_deref() {
                    if let Ok(mut value) = serde_json::from_str::<Value>(stdout) {
                        value["available"] = json!(true);
                        value["command"] = json!(options.command);
                        value["manifestPath"] = json!(options.manifest_path);
                        value["exitCode"] = json!(failure.exit_code);
                        return Ok(value);
                    }
                }
            }
            return Err(failure);
        }
    };
    let mut value = parse_json(&output.stdout)?;
    value["available"] = json!(true);
    value["command"] = json!(options.command);
    value["manifestPath"] = json!(options.manifest_path);
    value["exitCode"] = json!(output.exit_code);
    Ok(value)
}

fn push_instance(arguments: &mut Vec<String>, instance: Option<&str>) {
    if let Some(instance) = instance.map(str::trim).filter(|value| !value.is_empty()) {
        arguments.push("--instance".to_string());
        arguments.push(instance.to_string());
    }
}

fn manifest_json(manifest_path: &str) -> Option<Value> {
    let text = fs::read_to_string(manifest_path).ok()?;
    serde_json::from_str(&text).ok()
}

fn manifest_module(manifest_path: &str, repo: &str, id: &str) -> Option<Value> {
    manifest_json(manifest_path)?
        .get("modules")?
        .as_array()?
        .iter()
        .find(|module| {
            module.get("repo").and_then(Value::as_str) == Some(repo)
                && module.get("id").and_then(Value::as_str) == Some(id)
        })
        .cloned()
}

fn repository_json(manifest_path: &str, repo: &str) -> Value {
    manifest_json(manifest_path)
        .and_then(|manifest| {
            manifest
                .get("repositories")?
                .as_array()?
                .iter()
                .find(|entry| entry.get("name").and_then(Value::as_str) == Some(repo))
                .cloned()
        })
        .unwrap_or(Value::Null)
}

fn member_module(manifest_path: &str, member: &str) -> Option<Value> {
    let manifest = manifest_json(manifest_path)?;
    let modules = manifest.get("modules")?.as_array()?;
    if let Some((repo, id)) = member.split_once(':') {
        return modules
            .iter()
            .find(|module| {
                module.get("repo").and_then(Value::as_str) == Some(repo)
                    && module.get("id").and_then(Value::as_str) == Some(id)
            })
            .cloned();
    }
    let matches: Vec<&Value> = modules
        .iter()
        .filter(|module| module.get("id").and_then(Value::as_str) == Some(member))
        .collect();
    if matches.len() == 1 {
        matches.first().map(|module| (*module).clone())
    } else {
        None
    }
}

fn member_sources(manifest_path: &str, members: &[Value]) -> Vec<Value> {
    members
        .iter()
        .filter_map(Value::as_str)
        .map(|member| {
            let module = member_module(manifest_path, member);
            let page = module
                .as_ref()
                .and_then(|module| module.get("page"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let repo = module
                .as_ref()
                .and_then(|module| module.get("repo"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let id = module
                .as_ref()
                .and_then(|module| module.get("id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            json!({
                "member": member,
                "repo": repo,
                "id": id,
                "page": page,
                "source": page
                    .as_deref()
                    .and_then(|page| read_page(manifest_path, page)),
            })
        })
        .collect()
}

fn read_page(manifest_path: &str, page: &str) -> Option<String> {
    let path = Path::new(page);
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        Path::new(manifest_path)
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(path)
    };
    fs::read_to_string(resolved).ok()
}

/// One record per installed page under `modules/00-modules/`.
pub fn installed_pages(root: &str) -> Vec<Value> {
    let directory = Path::new(root).join("modules/00-modules");
    let Ok(entries) = fs::read_dir(&directory) else {
        return Vec::new();
    };
    let mut pages: Vec<Value> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().and_then(|value| value.to_str()) == Some("nix"))
        .filter_map(|entry| {
            let path = entry.path();
            let text = fs::read_to_string(&path).ok()?;
            if !has_provenance_header(&text) {
                return None;
            }
            Some(page_json(root, &path, &text))
        })
        .collect();
    pages.sort_by(|left, right| {
        left.get("file")
            .and_then(Value::as_str)
            .cmp(&right.get("file").and_then(Value::as_str))
    });
    pages
}

fn page_json(root: &str, path: &Path, text: &str) -> Value {
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let relative = path
        .strip_prefix(root)
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned());
    let header = provenance_header(text);
    let enable_state = enable_state(text);
    let backend_version = header
        .get("backendVersion")
        .and_then(|value| value.parse::<i64>().ok());
    json!({
        "name": name,
        "file": relative,
        "path": path.to_string_lossy(),
        "repo": header.get("repo"),
        "input": header.get("input"),
        "id": header.get("id"),
        "rev": header.get("rev"),
        "backendVersion": backend_version,
        "enableState": enable_state,
        "enabled": match enable_state {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        "requireForce": enable_state != "false",
        "module": match (header.get("repo"), header.get("id")) {
            (Some(repo), Some(id)) => Some(format!("{repo}:{id}")),
            _ => None,
        },
    })
}

fn has_provenance_header(text: &str) -> bool {
    text.lines()
        .any(|line| line.trim_start().starts_with("# @server-module"))
}

fn provenance_header(text: &str) -> BTreeMap<String, String> {
    let mut header = BTreeMap::new();
    let Some(line) = text
        .lines()
        .find(|line| line.trim_start().starts_with("# @server-module"))
    else {
        return header;
    };
    for token in line
        .trim()
        .trim_start_matches('#')
        .trim()
        .trim_start_matches("@server-module")
        .split_whitespace()
    {
        if let Some((key, value)) = token.split_once('=') {
            header.insert(key.to_string(), value.to_string());
        }
    }
    header
}

fn enable_state(text: &str) -> &'static str {
    let mut enabled = 0;
    let mut disabled = 0;
    for line in text.lines() {
        let compact: String = line
            .chars()
            .filter(|value| !value.is_whitespace())
            .collect();
        if compact.contains(".enable=true") {
            enabled += 1;
        } else if compact.contains(".enable=false") {
            disabled += 1;
        }
    }
    match (enabled, disabled) {
        (1, 0) => "true",
        (0, 1) => "false",
        (0, 0) => "none",
        _ => "multiple",
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/server-modules")
    }

    fn fixture_options() -> Options {
        Options {
            command: fixtures().join("bin/server-modules").display().to_string(),
            manifest_path: fixtures().join("inputs.json").display().to_string(),
        }
    }

    fn root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-server-modules-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("modules/00-modules")).unwrap();
        fs::write(root.join("flake.nix"), "{ outputs = { self }: { }; }\n").unwrap();
        fs::write(
            root.join("modules/00-modules/server-nextcloud.nix"),
            "# @server-module repo=ojuny-server-modules input=ojuny-server-modules id=nextcloud rev=abcdef12 backendVersion=1\n\n{ inputs, ... }: {\n  ojuny.nextcloud.enable = true;\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("modules/00-modules/server-miniflux.nix"),
            "# @server-module repo=ojuny-server-modules input=ojuny-server-modules id=miniflux rev=abcdef12 backendVersion=2\n\n{ inputs, ... }: {\n  ojuny.miniflux.enable = false;\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("modules/00-modules/server-family.nix"),
            "# @server-module repo=ojuny-server-modules input=ojuny-server-modules id=family rev=abcdef12 backendVersion=1\n\n{ inputs, ... }: {\n  ojuny.family.one.enable = false;\n  ojuny.family.two.enable = false;\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("modules/00-modules/00-page.nix"),
            "{ ... }: {\n  ojuny.page.note = \"not a server module\";\n}\n",
        )
        .unwrap();
        root
    }

    #[test]
    fn list_reads_the_fixture_catalogue_and_the_installed_pages() {
        let root = root("list");
        let value = list(root.to_str().unwrap(), &fixture_options(), None).unwrap();
        assert_eq!(value["available"], true);
        assert_eq!(value["duplicatePolicy"], "priority");
        assert_eq!(value["serverHost"], "home.example.test");
        assert!(value["modules"].as_array().unwrap().len() >= 6);
        let modules = value["modules"].as_array().unwrap();
        let nextcloud = modules
            .iter()
            .find(|module| module["id"] == "nextcloud")
            .unwrap();
        assert_eq!(nextcloud["services"][0]["name"], "Web UI");
        assert_eq!(nextcloud["services"][0]["hostName"], "cloud");
        assert_eq!(nextcloud["services"][0]["expose"], "proxy");
        assert_eq!(nextcloud["services"][0]["authentication"], "integrated");
        let media_stack = modules
            .iter()
            .find(|module| module["id"] == "media-stack")
            .unwrap();
        assert_eq!(media_stack["services"].as_array().unwrap().len(), 2);
        let media_movies = modules
            .iter()
            .find(|module| module["id"] == "media-movies")
            .unwrap();
        assert_eq!(media_movies["services"][0]["expose"], "direct");
        assert_eq!(media_movies["services"][1]["protocol"], "udp");
        assert!(value["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|repo| repo["name"] == "ojuny-server-modules"));
        let pages = value["installedPages"].as_array().unwrap();
        assert_eq!(pages.len(), 3);
        assert!(!pages.iter().any(|page| page["name"] == "00-page"));
        let nextcloud = pages.iter().find(|page| page["id"] == "nextcloud").unwrap();
        assert_eq!(nextcloud["enabled"], true);
        assert_eq!(nextcloud["requireForce"], true);
        let miniflux = pages.iter().find(|page| page["id"] == "miniflux").unwrap();
        assert_eq!(miniflux["enableState"], "false");
        let family = pages.iter().find(|page| page["id"] == "family").unwrap();
        assert_eq!(family["enableState"], "multiple");
        assert_eq!(family["requireForce"], true);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_missing_cli_is_a_warning_state_not_a_failure() {
        let root = root("missing");
        let options = Options {
            command: "nix-web-gui-definitely-missing-server-modules".to_string(),
            manifest_path: fixture_options().manifest_path,
        };
        let value = list(root.to_str().unwrap(), &options, None).unwrap();
        assert_eq!(value["available"], false);
        assert_eq!(value["error"]["kind"], "missingCli");
        assert!(value["error"]["message"]
            .as_str()
            .unwrap()
            .contains(BASE_PACKAGE));
        assert_eq!(value["installedPages"].as_array().unwrap().len(), 3);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn show_and_render_a_meta_module_keep_one_entry_per_member() {
        let root = root("meta");
        let options = fixture_options();
        let shown = show(
            root.to_str().unwrap(),
            &options,
            "ojuny-server-modules:media",
        )
        .unwrap();
        assert_eq!(shown["kind"], "meta");
        let sources = shown["memberSources"].as_array().unwrap();
        assert_eq!(sources.len(), 2);
        assert!(sources
            .iter()
            .all(|entry| entry["source"].as_str().unwrap().contains("@server-module")));
        let rendered = render(
            root.to_str().unwrap(),
            &options,
            "ojuny-server-modules:media",
            None,
        )
        .unwrap();
        let pages = rendered["pages"].as_array().unwrap();
        assert_eq!(pages.len(), 2);
        for page in pages {
            let controls = page["controls"]
                .as_array()
                .unwrap_or_else(|| panic!("missing meta member controls: {page}"));
            assert_eq!(controls.len(), 1, "{page}");
            assert_eq!(controls[0]["readonly"], true);
            assert_eq!(controls[0]["value"], "false");
            assert_eq!(controls[0]["widget"], "switch");
            assert_eq!(controls[0]["file"], page["member"]);
            assert!(controls[0]["path"]
                .as_str()
                .unwrap()
                .ends_with(".enable"));
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn render_previews_read_only_controls_for_services_and_reusable_instances() {
        let root = root("render-controls");
        let options = fixture_options();

        let nextcloud = render(
            root.to_str().unwrap(),
            &options,
            "ojuny-server-modules:nextcloud",
            None,
        )
        .unwrap();
        assert!(nextcloud["content"]
            .as_str()
            .unwrap()
            .contains("server-nextcloud"));
        let controls = nextcloud["controls"].as_array().unwrap();
        assert_eq!(controls.len(), 1, "{nextcloud}");
        assert_eq!(controls[0]["readonly"], true);
        assert_eq!(controls[0]["value"], "false");
        assert_eq!(controls[0]["widget"], "switch");
        assert_eq!(controls[0]["file"], "ojuny-server-modules:nextcloud");
        assert!(controls[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("ojuny.nextcloud.enable"));

        let nginx = render(
            root.to_str().unwrap(),
            &options,
            "ojuny-server-modules:nginx",
            Some("docs"),
        )
        .unwrap();
        let controls = nginx["controls"].as_array().unwrap();
        assert_eq!(controls.len(), 1, "{nginx}");
        assert_eq!(controls[0]["readonly"], true);
        assert_eq!(controls[0]["value"], "false");
        assert_eq!(controls[0]["widget"], "switch");
        assert_eq!(controls[0]["file"], "ojuny-server-modules:nginx");
        assert!(controls[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("ojuny.nginx.enable"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn show_a_reusable_module_returns_the_page_source() {
        let root = root("show");
        let shown = show(
            root.to_str().unwrap(),
            &fixture_options(),
            "ojuny-server-modules:nginx",
        )
        .unwrap();
        assert_eq!(shown["reusable"], true);
        assert!(shown["source"].as_str().unwrap().contains("@server-module"));
        assert_eq!(shown["services"][0]["hostName"], "{instance}");
        assert_eq!(shown["services"][0]["expose"], "proxy");
        let nextcloud = show(
            root.to_str().unwrap(),
            &fixture_options(),
            "ojuny-server-modules:nextcloud",
        )
        .unwrap();
        assert_eq!(nextcloud["services"][0]["hostName"], "cloud");
        assert_eq!(nextcloud["services"][0]["authentication"], "integrated");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn actions_use_an_argument_vector_and_keep_cli_errors_unchanged() {
        let root = root("actions");
        let options = fixture_options();
        let value = install(
            root.to_str().unwrap(),
            &options,
            "ojuny-server-modules:nginx",
            Some("docs"),
            false,
        )
        .unwrap();
        assert!(value["output"]
            .as_str()
            .unwrap()
            .contains("installed modules/00-modules/server-nginx_docs.nix"));
        let arguments = fs::read_to_string(root.join(".server-modules-args")).unwrap();
        let arguments: Vec<&str> = arguments.lines().collect();
        assert!(arguments.contains(&"--instance"));
        assert!(arguments.contains(&"docs"));
        assert!(arguments.contains(&"--yes"));
        assert!(!arguments.iter().any(|argument| argument.contains(' ')));

        let failure = install(
            root.to_str().unwrap(),
            &options,
            "ojuny-server-modules:failing",
            None,
            false,
        )
        .unwrap_err();
        assert_eq!(failure.kind, FailureKind::Exit);
        assert_eq!(failure.exit_code, Some(3));
        assert_eq!(failure.message, "module is broken");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn check_accepts_a_report_with_a_non_zero_exit() {
        let root = root("check");
        let value = check(root.to_str().unwrap(), &fixture_options()).unwrap();
        assert_eq!(value["available"], true);
        assert_eq!(value["exitCode"], 1);
        assert_eq!(value["reports"].as_array().unwrap().len(), 2);
        let _ = fs::remove_dir_all(root);
    }
}
