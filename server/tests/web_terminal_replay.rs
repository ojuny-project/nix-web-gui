use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Process {
    child: Child,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Workspace {
    root: PathBuf,
    socket: PathBuf,
    theme: PathBuf,
    static_dir: PathBuf,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn workspace() -> Workspace {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let root =
        std::env::temp_dir().join(format!("nwg-web-terminal-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let theme = root.join("theme");
    std::fs::write(&theme, "tokyo-night-storm\n").unwrap();
    let socket = root.join("terminald.sock");
    Workspace {
        socket,
        theme,
        static_dir: root.clone(),
        root,
    }
}

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

fn start_daemon(socket: &Path) -> Process {
    let child = Command::new(env!("CARGO_BIN_EXE_terminald"))
        .env("NWG_TERMINALD_SOCKET", socket)
        .env("NWG_TERMINALD_IDLE_SECONDS", "120")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start terminald");
    Process { child }
}

fn start_server(workspace: &Workspace, port: u16) -> Process {
    let child = Command::new(env!("CARGO_BIN_EXE_nix-web-gui"))
        .args([
            "serve",
            "--listen",
            &format!("127.0.0.1:{port}"),
            "--static-dir",
            workspace.static_dir.to_str().unwrap(),
            "--theme-file",
            workspace.theme.to_str().unwrap(),
            "--dev-auth",
            "--dev-password",
            "secret",
            "--terminald-socket",
            workspace.socket.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start nix-web-gui");
    Process { child }
}

async fn http(port: u16, request: String) -> io::Result<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await?;
    Ok(String::from_utf8_lossy(&response).into_owned())
}

async fn wait_for_health(port: u16) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let request = format!(
            "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        if let Ok(Ok(response)) =
            tokio::time::timeout(Duration::from_secs(2), http(port, request)).await
        {
            if response.starts_with("HTTP/1.1 200") {
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the web server did not become healthy"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn login(port: u16, username: &str) -> String {
    let body = json!({"username": username, "password": "secret"}).to_string();
    let request = format!(
        "POST /api/login HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let response = http(port, request).await.expect("login request");
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "login failed: {response}"
    );
    let lower = response.to_lowercase();
    let marker = "set-cookie: nix_web_gui_session=";
    let start = lower
        .find(marker)
        .map(|index| index + marker.len())
        .expect("login cookie");
    let rest = &response[start..];
    let end = rest.find(';').expect("cookie value");
    format!("nix_web_gui_session={}", &rest[..end])
}

struct Socket {
    stream: TcpStream,
}

impl Socket {
    async fn connect(port: u16, cookie: &str) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request = format!(
            "GET /api/terminal HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nOrigin: http://127.0.0.1:{port}\r\nCookie: {cookie}\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).await.expect("websocket head");
            head.push(byte[0]);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let head = String::from_utf8_lossy(&head);
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        Self { stream }
    }

    async fn send_text(&mut self, text: &str) {
        self.send_frame(0x1, text.as_bytes()).await;
    }

    async fn send_close(&mut self) {
        self.send_frame(0x8, &[]).await;
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) {
        let mask = [0x37u8, 0xfa, 0x21, 0x3d];
        let length = payload.len();
        let mut frame = vec![0x80 | opcode];
        if length < 126 {
            frame.push(0x80 | length as u8);
        } else if length <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(length as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(length as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (index, byte) in payload.iter().enumerate() {
            frame.push(byte ^ mask[index % 4]);
        }
        self.stream.write_all(&frame).await.unwrap();
    }

    async fn next_frame(&mut self) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        self.stream
            .read_exact(&mut head)
            .await
            .expect("websocket frame");
        let opcode = head[0] & 0x0f;
        let masked = head[1] & 0x80 != 0;
        let mut length = u64::from(head[1] & 0x7f);
        if length == 126 {
            let mut bytes = [0u8; 2];
            self.stream.read_exact(&mut bytes).await.unwrap();
            length = u64::from(u16::from_be_bytes(bytes));
        } else if length == 127 {
            let mut bytes = [0u8; 8];
            self.stream.read_exact(&mut bytes).await.unwrap();
            length = u64::from_be_bytes(bytes);
        }
        let mut mask = [0u8; 4];
        if masked {
            self.stream.read_exact(&mut mask).await.unwrap();
        }
        let mut payload = vec![0u8; length as usize];
        self.stream.read_exact(&mut payload).await.unwrap();
        if masked {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        (opcode, payload)
    }

    async fn read_until(&mut self, needle: &str) -> (String, u64) {
        let mut output = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the terminal output did not contain {needle}: {}",
                String::from_utf8_lossy(&output)
            );
            let (opcode, payload) = self.next_frame().await;
            match opcode {
                0x2 => output.extend_from_slice(&payload),
                0x1 => {
                    let message: Value = serde_json::from_slice(&payload).unwrap();
                    assert_ne!(message["type"], "error", "{message}");
                    if message["type"] == "attached" {
                        continue;
                    }
                }
                0x8 => panic!(
                    "the socket closed before {needle}: {}",
                    String::from_utf8_lossy(&output)
                ),
                _ => continue,
            }
            let text = String::from_utf8_lossy(&output);
            if text.contains(needle) {
                return (text.into_owned(), output.len() as u64);
            }
        }
    }
}

fn account() -> String {
    std::env::var("USER").unwrap_or_else(|_| "root".to_string())
}

// INVENTORY: terminald.3.2
#[tokio::test]
async fn a_restarted_web_server_replays_the_rebuild_log() {
    let workspace = workspace();
    let _daemon = start_daemon(&workspace.socket);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !workspace.socket.exists() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "terminald did not create its socket"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let port = free_port().await;
    let first = start_server(&workspace, port);
    wait_for_health(port).await;
    let cookie = login(port, &account()).await;

    let mut socket = Socket::connect(port, &cookie).await;
    socket
        .send_text(
            &json!({
                "type": "shell",
                "session": "restart",
                "cols": 100,
                "rows": 30,
                "offset": 0,
                "initialCommand": "stty size; for i in $(seq 1 20); do echo LINE-$i; sleep 0.15; done",
            })
            .to_string(),
        )
        .await;
    let (first_output, offset) = socket.read_until("LINE-3").await;
    assert!(
        first_output.contains("30 100"),
        "the pty did not take the requested size: {first_output}"
    );
    assert!(first_output.contains("LINE-1"));
    drop(socket);
    drop(first);
    tokio::time::sleep(Duration::from_millis(600)).await;

    let second = start_server(&workspace, port);
    wait_for_health(port).await;
    let cookie = login(port, &account()).await;
    let mut socket = Socket::connect(port, &cookie).await;
    socket
        .send_text(
            &json!({
                "type": "shell",
                "session": "restart",
                "cols": 120,
                "rows": 36,
                "offset": offset,
            })
            .to_string(),
        )
        .await;
    let (second_output, _) = socket.read_until("LINE-20").await;
    assert!(
        second_output.contains("LINE-4"),
        "the log written during the restart was lost"
    );
    assert!(
        !second_output.contains("LINE-1\n"),
        "the replay repeated output the client already had"
    );
    socket
        .send_text(&json!({"type": "input", "data": "stty size\n"}).to_string())
        .await;
    let (resized, _) = socket.read_until("36 120").await;
    assert!(
        resized.contains("36 120"),
        "the reattached pty kept the old size"
    );
    socket.send_close().await;
    drop(second);
}
