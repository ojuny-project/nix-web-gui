use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;

struct Daemon {
    child: Child,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn socket_path() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("nwg-terminald-{}-{nanos}.sock", std::process::id()))
}

async fn connect(path: &PathBuf) -> (BufReader<OwnedReadHalf>, OwnedWriteHalf) {
    let stream = UnixStream::connect(path)
        .await
        .expect("connect the terminal daemon");
    let (read, write) = stream.into_split();
    (BufReader::new(read), write)
}

async fn send(write: &mut OwnedWriteHalf, value: Value) {
    let mut text = value.to_string();
    text.push('\n');
    write
        .write_all(text.as_bytes())
        .await
        .expect("daemon write");
}

async fn read_message(reader: &mut BufReader<OwnedReadHalf>) -> Value {
    let mut line = String::new();
    let count = reader.read_line(&mut line).await.expect("daemon read");
    assert!(count > 0, "the daemon closed the connection");
    serde_json::from_str(&line).expect("daemon message")
}

// INVENTORY: terminald.3.1
#[tokio::test]
async fn a_reconnect_replays_output_written_while_detached() {
    let path = socket_path();
    let account = std::env::var("USER").unwrap_or_else(|_| "root".to_string());
    let child = Command::new(env!("CARGO_BIN_EXE_terminald"))
        .env("NWG_TERMINALD_SOCKET", &path)
        .env("NWG_TERMINALD_IDLE_SECONDS", "60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start terminald");
    let _daemon = Daemon { child };

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "terminald did not create its socket"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let (mut reader, mut writer) = connect(&path).await;
    send(
        &mut writer,
        json!({
            "type": "attach",
            "session": "integration",
            "account": account,
            "cols": 80,
            "rows": 24,
            "offset": 0,
            "dropPrivileges": false,
        }),
    )
    .await;
    let attached = read_message(&mut reader).await;
    assert_eq!(attached["type"], "attached");
    let mut offset = attached["offset"].as_u64().unwrap_or(0);

    send(
        &mut writer,
        json!({
            "type": "input",
            "data": "for i in $(seq 1 20); do echo LINE-$i; sleep 0.15; done\n",
        }),
    )
    .await;
    let mut first = String::new();
    while !first.contains("LINE-3") {
        let message = read_message(&mut reader).await;
        let chunk = decode_output(&message);
        offset += chunk.len() as u64;
        first.push_str(&String::from_utf8_lossy(&chunk));
    }
    drop(reader);
    drop(writer);
    tokio::time::sleep(Duration::from_millis(500)).await;

    let (mut reader, mut writer) = connect(&path).await;
    send(
        &mut writer,
        json!({
            "type": "attach",
            "session": "integration",
            "account": account,
            "cols": 80,
            "rows": 24,
            "offset": offset,
            "dropPrivileges": false,
        }),
    )
    .await;
    let attached = read_message(&mut reader).await;
    assert_eq!(attached["type"], "attached");
    assert_eq!(attached["offset"], offset);

    let mut second = String::new();
    while !second.contains("LINE-20") {
        let message = read_message(&mut reader).await;
        let chunk = decode_output(&message);
        second.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(
        second.contains("LINE-4"),
        "the missed lines were not replayed"
    );
    assert!(
        !second.contains("LINE-1\n"),
        "the replay repeated output the client already had"
    );

    send(
        &mut writer,
        json!({"type": "close", "session": "integration"}),
    )
    .await;
    let _ = std::fs::remove_file(&path);
}

fn decode_output(message: &Value) -> Vec<u8> {
    if message["type"] == "output" {
        base64::engine::general_purpose::STANDARD
            .decode(message["data"].as_str().unwrap_or_default())
            .expect("base64 output")
    } else {
        Vec::new()
    }
}
