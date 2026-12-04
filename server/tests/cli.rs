use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nix-web-gui"))
}

fn run_worker(input: &str) -> (String, String, bool) {
    let mut child = binary()
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.success(),
    )
}

// INVENTORY: cli.8.1
#[test]
fn worker_echoes_a_request() {
    let (stdout, _, success) = run_worker(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"echo\",\"params\":{\"hello\":\"world\"}}\n",
    );
    assert!(success);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "{stdout}");
    let value: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(value["id"], 1);
    assert_eq!(value["result"], serde_json::json!({"hello": "world"}));
}

// INVENTORY: cli.8.2
#[test]
fn worker_ignores_blank_lines() {
    let (stdout, _, success) = run_worker(
        "\n   \n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"echo\",\"params\":{\"x\":1}}\n",
    );
    assert!(success);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "{stdout}");
    assert!(!stdout.contains("-32700"), "{stdout}");
}

// INVENTORY: cli.8.3
#[test]
fn worker_reports_parse_errors() {
    let (stdout, _, success) = run_worker("not json\n");
    assert!(success);
    let value: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(value["id"], serde_json::Value::Null);
    assert_eq!(value["error"]["code"], -32700);
    assert!(value["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("parse"));
}

// INVENTORY: cli.8.4
#[test]
fn worker_exits_zero_after_a_request() {
    let (_, _, success) =
        run_worker("{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"echo\",\"params\":{}}\n");
    assert!(success);
}

// INVENTORY: cli.8.6
#[test]
fn worker_answers_every_line_in_order() {
    let (stdout, _, success) = run_worker(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"echo\",\"params\":{\"n\":1}}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"echo\",\"params\":{\"n\":2}}\n",
    );
    assert!(success);
    let ids: Vec<i64> = stdout
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["id"]
                .as_i64()
                .unwrap()
        })
        .collect();
    assert_eq!(ids, [1, 2]);
}

// INVENTORY: cli.8.5
#[test]
fn worker_opens_a_session() {
    let root = format!(
        "{}/../tests/fixtures/plain-flake",
        env!("CARGO_MANIFEST_DIR")
    );
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "session.open",
        "params": {"root": root},
    });
    let (stdout, _, success) = run_worker(&format!("{request}\n"));
    assert!(success);
    let value: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(value["id"], 7);
    assert!(value.get("error").is_none(), "{value}");
    assert!(value["result"]["menus"].as_u64().unwrap() >= 1);
}

// INVENTORY: cli.1.2
#[test]
fn missing_subcommand_is_a_usage_error() {
    let output = binary().output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Usage: nix-web-gui"), "{stderr}");
}

// INVENTORY: cli.1.3
#[test]
fn unknown_subcommand_is_a_usage_error() {
    let output = binary().arg("frobnicate").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unrecognized subcommand 'frobnicate'"),
        "{stderr}"
    );
}

// INVENTORY: cli.1.4
#[test]
fn a_busy_port_stops_the_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let output = binary()
        .args(["serve", "--listen", &address.to_string()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Address already in use"), "{stderr}");
}

fn spawn_server(args: &[&str], envs: &[(&str, &str)]) -> (std::process::Child, String) {
    let mut command = binary();
    command
        .args(args)
        .env("NIX_WEB_GUI_SKIP_METADATA", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = command.spawn().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    (child, line)
}

// INVENTORY: cli.1.1
#[test]
fn serve_reports_the_listening_address() {
    let (mut child, line) = spawn_server(&["serve", "--listen", "127.0.0.1:0"], &[]);
    assert!(line.contains("nix-web-gui listening on http://"), "{line}");
    let _ = child.kill();
    let _ = child.wait();
}

// INVENTORY: cli.2.4
#[test]
fn the_static_dir_environment_is_served() {
    let static_dir =
        std::env::temp_dir().join(format!("nix-web-gui-cli-static-{}", std::process::id()));
    std::fs::create_dir_all(&static_dir).unwrap();
    std::fs::write(static_dir.join("index.html"), "custom-static").unwrap();
    let (mut child, line) = spawn_server(
        &[
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--dev-auth",
            "--dev-password",
            "secret",
        ],
        &[("NIX_WEB_GUI_STATIC_DIR", static_dir.to_str().unwrap())],
    );
    let address = line.split("http://").nth(1).unwrap().trim().to_string();
    let mut stream = TcpStream::connect(&address).unwrap();
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.contains("custom-static"), "{response}");
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(static_dir);
}

// INVENTORY: cli.11.5
#[test]
fn the_no_open_switch_skips_xdg_open() {
    let bin_dir = std::env::temp_dir().join(format!("nix-web-gui-cli-bin-{}", std::process::id()));
    std::fs::create_dir_all(&bin_dir).unwrap();
    let log = bin_dir.join("xdg.log");
    let script = bin_dir.join("xdg-open");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho \"$@\" >> {}\n", log.display()),
    )
    .unwrap();
    let mut permissions = std::fs::metadata(&script).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(0o755);
    std::fs::set_permissions(&script, permissions).unwrap();
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let (mut child, line) = spawn_server(
        &["popout", "--port", "0"],
        &[("NIX_WEB_GUI_NO_OPEN", "1"), ("PATH", path.as_str())],
    );
    assert!(line.contains("nix-web-gui popout on http://"), "{line}");
    let _ = child.kill();
    let _ = child.wait();
    assert!(!log.exists(), "xdg-open was invoked");
    let _ = std::fs::remove_dir_all(bin_dir);
}
