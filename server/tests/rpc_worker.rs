use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{json, Value};

fn worker() -> Child {
    Command::new(env!("CARGO_BIN_EXE_nix-web-gui"))
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn send(child: &mut Child, request: Value) {
    let stdin = child.stdin.as_mut().unwrap();
    writeln!(stdin, "{request}").unwrap();
    stdin.flush().unwrap();
}

fn fixture_root() -> String {
    format!(
        "{}/../tests/fixtures/plain-flake",
        env!("CARGO_MANIFEST_DIR")
    )
}

// INVENTORY: rpc.25.7
#[test]
fn a_worker_parse_error_returns_minus_32700_with_a_null_id() {
    let mut child = worker();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"{broken\n")
        .unwrap();
    drop(child.stdin.take());
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["id"], Value::Null);
    assert_eq!(response["error"]["code"], -32700);
    assert!(response["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("parse error:"));
    let _ = child.wait();
}

// INVENTORY: rpc.26.4
#[test]
fn a_worker_reads_progress_lines_before_the_response() {
    let mut child = worker();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    send(
        &mut child,
        json!({"jsonrpc": "2.0", "id": 1, "method": "session.open", "params": {"root": fixture_root()}}),
    );
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let opened: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(opened["id"], 1);

    send(
        &mut child,
        json!({"jsonrpc": "2.0", "id": 2, "method": "scan", "params": {}}),
    );
    let mut progress = 0;
    loop {
        line.clear();
        stdout.read_line(&mut line).unwrap();
        let value: Value = serde_json::from_str(&line).unwrap();
        if value["method"] == "progress" {
            progress += 1;
            continue;
        }
        assert_eq!(value["id"], 2);
        break;
    }
    assert!(progress >= 2, "saw {progress} progress lines");
    drop(child.stdin.take());
    let _ = child.wait();
}

// INVENTORY: rpc.26.5
#[test]
fn a_worker_flushes_each_progress_line_immediately() {
    let root =
        std::env::temp_dir().join(format!("nix-web-gui-worker-flush-{}", std::process::id()));
    std::fs::create_dir_all(root.join("modules")).unwrap();
    std::fs::write(
        root.join("modules/system.nix"),
        "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"text\"; applyCommand = \"echo progress-line; sleep 3\"; */\n  demo.value = \"x\";\n}\n",
    )
    .unwrap();

    let mut child = worker();
    let stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            if stdout.read_line(&mut line).unwrap() == 0 {
                break;
            }
            if sender.send(line).is_err() {
                break;
            }
        }
    });

    send(
        &mut child,
        json!({"jsonrpc": "2.0", "id": 1, "method": "session.open", "params": {"root": root.to_str().unwrap()}}),
    );
    loop {
        let line = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        let value: Value = serde_json::from_str(&line).unwrap();
        if value["id"] == 1 {
            break;
        }
    }
    send(
        &mut child,
        json!({"jsonrpc": "2.0", "id": 2, "method": "apply.run", "params": {"path": "demo.value", "value": "\"y\""}}),
    );
    let line = receiver.recv_timeout(Duration::from_secs(2)).unwrap();
    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["method"], "progress", "{value}");
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(root);
}
