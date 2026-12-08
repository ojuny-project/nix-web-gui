use std::io::Write;
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use axum::extract::ws::{Message, WebSocket};
use base64::Engine as _;
use serde::Deserialize;
use tokio::fs::File;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::UnixStream;
use uzers::os::unix::UserExt;

#[derive(Debug, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ClientMessage {
    Shell {
        root: Option<String>,
        initial_command: Option<String>,
        #[serde(default)]
        session: String,
        #[serde(default)]
        cols: u16,
        #[serde(default)]
        rows: u16,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        reset: bool,
    },
    Input {
        data: String,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum DaemonMessage {
    Attached {
        offset: u64,
        #[serde(default)]
        exited: bool,
    },
    Output {
        data: String,
    },
    Exited {},
    Error {
        message: String,
    },
}

pub struct Terminal {
    master: File,
    child: Child,
}

impl Terminal {
    pub fn spawn(
        root: Option<&str>,
        initial_command: Option<&str>,
        username: &str,
        drop_privileges: bool,
        cols: u16,
        rows: u16,
    ) -> Result<Self, String> {
        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        let mut size = libc::winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty writes both descriptors and does not retain the
        // pointer to the initial window size.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &mut size,
            )
        };
        if opened != 0 {
            return Err(format!(
                "cannot allocate a terminal: {}",
                std::io::Error::last_os_error()
            ));
        }

        let (uid, gid, groups, home, shell_path) = match uzers::get_user_by_name(username) {
            Some(user) => {
                let gid = user.primary_group_id();
                let mut groups: Vec<u32> = user
                    .groups()
                    .unwrap_or_default()
                    .iter()
                    .map(|group| group.gid())
                    .collect();
                if !groups.contains(&gid) {
                    groups.push(gid);
                }
                (
                    user.uid(),
                    gid,
                    groups,
                    user.home_dir().to_path_buf(),
                    user.shell().to_path_buf(),
                )
            }
            None if !drop_privileges => {
                let current = uzers::get_user_by_uid(uzers::get_current_uid())
                    .ok_or_else(|| format!("unknown device account: {username}"))?;
                let gid = current.primary_group_id();
                let mut groups: Vec<u32> = current
                    .groups()
                    .unwrap_or_default()
                    .iter()
                    .map(|group| group.gid())
                    .collect();
                if !groups.contains(&gid) {
                    groups.push(gid);
                }
                let home = std::env::var_os("HOME")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| current.home_dir().to_path_buf());
                (
                    current.uid(),
                    gid,
                    groups,
                    home,
                    current.shell().to_path_buf(),
                )
            }
            None => return Err(format!("unknown device account: {username}")),
        };
        let workdir = root
            .filter(|path| std::path::Path::new(path).is_dir())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| home.clone());

        // SAFETY: the three descriptors are independent duplicates of the
        // slave side. They are owned by the child command after spawn.
        let stdin = unsafe { Stdio::from_raw_fd(slave) };
        let stdout = unsafe { Stdio::from_raw_fd(libc::dup(slave)) };
        let stderr = unsafe { Stdio::from_raw_fd(libc::dup(slave)) };
        let shell = if shell_path.as_os_str().is_empty() || !shell_path.is_file() {
            Path::new("sh")
        } else {
            shell_path.as_path()
        };
        let mut command_builder = Command::new(shell);
        command_builder
            .arg("-l")
            .current_dir(&workdir)
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("HOME", &home)
            .env("USER", username)
            .env("LOGNAME", username)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_STATE_HOME", home.join(".local/state"));
        if drop_privileges {
            unsafe {
                command_builder.pre_exec(move || {
                    // SAFETY: called once in the forked child before exec.
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::setgroups(groups.len(), groups.as_ptr()) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::setgid(gid) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::setuid(uid) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        } else {
            // SAFETY: called once in the forked child before exec.
            unsafe {
                command_builder.pre_exec(move || {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let child = command_builder
            .spawn()
            .map_err(|error| format!("cannot start the login shell: {error}"))?;
        // SAFETY: the master side is not used by the child and is owned here.
        let mut master_file = unsafe { std::fs::File::from_raw_fd(master) };
        if let Some(command) = initial_command {
            let command = command.trim();
            if !command.is_empty() {
                let mut payload = command.as_bytes().to_vec();
                payload.push(b'\n');
                master_file
                    .write_all(&payload)
                    .map_err(|error| format!("cannot send the initial command: {error}"))?;
            }
        }
        Ok(Self {
            master: File::from_std(master_file),
            child,
        })
    }

    pub fn resize_fd(fd: i32, cols: u16, rows: u16) -> Result<(), String> {
        let size = libc::winsize {
            ws_row: rows.max(1),
            ws_col: cols.max(1),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: the master descriptor is live and the pointer is valid for
        // the duration of the call.
        let result = unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &size) };
        if result == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error().to_string())
        }
    }

    pub async fn run(self, mut socket: WebSocket) {
        let Terminal { master, mut child } = self;
        let master_fd = master.as_raw_fd();
        let std_master = master.into_std().await;
        if let Err(error) = set_nonblocking(&std_master) {
            eprintln!("terminal: cannot set the master non-blocking: {error}");
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        // SAFETY: the master descriptor is owned by the file and outlives the
        // AsyncFd registration.
        let async_fd = match unsafe { tokio::io::unix::AsyncFd::register(std_master) } {
            Ok(fd) => fd,
            Err(error) => {
                eprintln!("terminal: cannot register the master: {error}");
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        };
        let mut buffer = [0u8; 8192];
        loop {
            tokio::select! {
                incoming = socket.recv() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            match serde_json::from_str::<ClientMessage>(text.as_str()) {
                                Ok(ClientMessage::Input { data }) => {
                                    if Self::write_master(&async_fd, data.as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(ClientMessage::Resize { cols, rows }) => {
                                    let _ = Self::resize_fd(master_fd, cols, rows);
                                }
                                Ok(ClientMessage::Shell { .. }) => {
                                    let _ = socket.send(Message::Text(
                                        serde_json::json!({
                                            "type": "error",
                                            "message": "the login shell is already running"
                                        })
                                        .to_string()
                                        .into(),
                                    )).await;
                                }
                                Err(error) => {
                                    let _ = socket.send(Message::Text(
                                        serde_json::json!({
                                            "type": "error",
                                            "message": format!("invalid terminal message: {error}")
                                        })
                                        .to_string()
                                        .into(),
                                    )).await;
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => break,
                        Some(Ok(_)) => {}
                        Some(Err(_)) => break,
                    }
                }
                ready = async_fd.readable() => {
                    let Ok(mut guard) = ready else {
                        break;
                    };
                    match guard.try_io(|inner| {
                        let fd = inner.get_ref().as_raw_fd();
                        let read = unsafe {
                            libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len())
                        };
                        if read < 0 {
                            Err(std::io::Error::last_os_error())
                        } else {
                            Ok(read as usize)
                        }
                    }) {
                        Ok(Ok(0)) => break,
                        Ok(Ok(count)) => {
                            if socket
                                .send(Message::Binary(buffer[..count].to_vec().into()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Ok(Err(_)) => break,
                        Err(_) => continue,
                    }
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    async fn write_master(
        async_fd: &tokio::io::unix::AsyncFd<std::fs::File>,
        mut data: &[u8],
    ) -> std::io::Result<()> {
        while !data.is_empty() {
            let mut guard = async_fd.writable().await?;
            match guard.try_io(|inner| {
                let fd = inner.get_ref().as_raw_fd();
                let written = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
                if written < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(written as usize)
                }
            }) {
                Ok(Ok(0)) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "terminal write returned zero",
                    ));
                }
                Ok(Ok(count)) => data = &data[count..],
                Ok(Err(error)) => return Err(error),
                Err(_) => continue,
            }
        }
        Ok(())
    }
}

fn set_nonblocking(file: &std::fs::File) -> std::io::Result<()> {
    let fd = file.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

struct ShellRequest {
    root: Option<String>,
    initial_command: Option<String>,
    session: String,
    cols: u16,
    rows: u16,
    offset: u64,
    reset: bool,
}

pub async fn handle_socket(
    mut socket: WebSocket,
    username: String,
    dev_auth: bool,
    terminald_socket: Option<PathBuf>,
) -> Result<(), String> {
    let first = tokio::time::timeout(std::time::Duration::from_secs(30), socket.recv())
        .await
        .map_err(|_| "the terminal shell request was not sent".to_string())?
        .ok_or_else(|| "the terminal closed before a shell request arrived".to_string())?
        .map_err(|error| format!("cannot read the terminal shell request: {error}"))?;
    let Message::Text(text) = first else {
        return Err("send the terminal shell request as JSON text".to_string());
    };
    let ClientMessage::Shell {
        root,
        initial_command,
        session,
        cols,
        rows,
        offset,
        reset,
    } = serde_json::from_str::<ClientMessage>(&text)
        .map_err(|error| format!("invalid terminal shell request: {error}"))?
    else {
        return Err("the first terminal message must be a shell request".to_string());
    };
    let request = ShellRequest {
        root,
        initial_command,
        session,
        cols,
        rows,
        offset,
        reset,
    };
    let cols = if request.cols == 0 { 80 } else { request.cols };
    let rows = if request.rows == 0 { 24 } else { request.rows };
    let Some(path) = terminald_socket else {
        let terminal = Terminal::spawn(
            request.root.as_deref(),
            request.initial_command.as_deref(),
            &username,
            !dev_auth,
            cols,
            rows,
        )?;
        terminal.run(socket).await;
        return Ok(());
    };
    proxy_socket(socket, &path, &username, dev_auth, request).await
}

async fn proxy_socket(
    mut socket: WebSocket,
    path: &Path,
    username: &str,
    dev_auth: bool,
    request: ShellRequest,
) -> Result<(), String> {
    let stream = UnixStream::connect(path)
        .await
        .map_err(|error| format!("cannot reach the terminal daemon: {error}"))?;
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let key = format!("{username}:{}", request.session);
    let cols = if request.cols == 0 { 80 } else { request.cols };
    let rows = if request.rows == 0 { 24 } else { request.rows };
    send_daemon(
        &mut write,
        serde_json::json!({
            "type": "attach",
            "session": key,
            "account": username,
            "cols": cols,
            "rows": rows,
            "root": request.root,
            "initialCommand": request.initial_command,
            "offset": request.offset,
            "dropPrivileges": !dev_auth,
            "reset": request.reset,
        }),
    )
    .await?;

    let mut line = String::new();
    loop {
        line.clear();
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<ClientMessage>(text.as_str()) {
                            Ok(ClientMessage::Input { data }) => {
                                send_daemon(
                                    &mut write,
                                    serde_json::json!({"type": "input", "data": data}),
                                )
                                .await?;
                            }
                            Ok(ClientMessage::Resize { cols, rows }) => {
                                send_daemon(
                                    &mut write,
                                    serde_json::json!({"type": "resize", "cols": cols, "rows": rows}),
                                )
                                .await?;
                            }
                            Ok(ClientMessage::Shell { .. }) => {
                                let _ = socket
                                    .send(Message::Text(
                                        serde_json::json!({
                                            "type": "error",
                                            "message": "the login shell is already running"
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await;
                            }
                            Err(error) => {
                                let _ = socket
                                    .send(Message::Text(
                                        serde_json::json!({
                                            "type": "error",
                                            "message": format!("invalid terminal message: {error}")
                                        })
                                        .to_string()
                                        .into(),
                                    ))
                                    .await;
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            read_line = reader.read_line(&mut line) => {
                let count = read_line.map_err(|error| error.to_string())?;
                if count == 0 {
                    break;
                }
                match serde_json::from_str::<DaemonMessage>(&line)
                    .map_err(|error| format!("invalid terminal daemon message: {error}"))?
                {
                    DaemonMessage::Output { data } => {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(data)
                            .map_err(|error| format!("invalid terminal output: {error}"))?;
                        if socket.send(Message::Binary(bytes.into())).await.is_err() {
                            break;
                        }
                    }
                    DaemonMessage::Attached { offset, exited } => {
                        let _ = socket
                            .send(Message::Text(
                                serde_json::json!({
                                    "type": "attached",
                                    "offset": offset,
                                    "exited": exited,
                                })
                                .to_string()
                                .into(),
                            ))
                            .await;
                    }
                    DaemonMessage::Exited {} => {
                        let _ = socket
                            .send(Message::Text(
                                serde_json::json!({"type": "exited"})
                                    .to_string()
                                    .into(),
                            ))
                            .await;
                    }
                    DaemonMessage::Error { message } => {
                        let _ = socket
                            .send(Message::Text(
                                serde_json::json!({"type": "error", "message": message})
                                    .to_string()
                                    .into(),
                            ))
                            .await;
                    }
                }
            }
        }
    }
    Ok(())
}

async fn send_daemon(write: &mut OwnedWriteHalf, value: serde_json::Value) -> Result<(), String> {
    let mut text = value.to_string();
    text.push('\n');
    write
        .write_all(text.as_bytes())
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::Router;
    use serde_json::json;
    use std::net::SocketAddr;
    use std::path::Path as FsPath;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;

    fn test_username() -> String {
        uzers::get_current_username()
            .and_then(|name| name.into_string().ok())
            .unwrap_or_else(|| "root".to_string())
    }

    fn spawn_test_terminal(initial_command: Option<&str>) -> Terminal {
        Terminal::spawn(Some("."), initial_command, &test_username(), false, 80, 24)
            .expect("terminal spawn")
    }

    async fn write_command(terminal: &mut Terminal, command: &str) {
        terminal
            .master
            .write_all(format!("{command}\n").as_bytes())
            .await
            .expect("terminal write");
        terminal.master.flush().await.expect("terminal flush");
    }

    async fn read_until(terminal: &mut Terminal, needle: &str) -> String {
        let mut collected = Vec::new();
        let mut buffer = [0u8; 4096];
        let completed = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let count = terminal
                    .master
                    .read(&mut buffer)
                    .await
                    .expect("terminal read");
                if count == 0 {
                    break;
                }
                collected.extend_from_slice(&buffer[..count]);
                if String::from_utf8_lossy(&collected).contains(needle) {
                    break;
                }
            }
        })
        .await;
        let output = String::from_utf8_lossy(&collected).into_owned();
        assert!(
            completed.is_ok() && output.contains(needle),
            "terminal output did not contain {needle}: {output}"
        );
        output
    }

    async fn wait_for_exit(terminal: &mut Terminal) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if terminal.child.try_wait().expect("terminal wait").is_some() {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the login shell did not exit"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    struct WsClient {
        stream: TcpStream,
    }

    impl WsClient {
        async fn connect(address: SocketAddr) -> Self {
            let mut stream = TcpStream::connect(address)
                .await
                .expect("connect websocket");
            let request = format!(
                "GET /api/terminal HTTP/1.1\r\nHost: {address}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nOrigin: http://{address}\r\n\r\n"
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
            self.stream
                .write_all(&frame)
                .await
                .expect("websocket write");
            let _ = self.stream.flush().await;
        }

        async fn next_frame(&mut self) -> Option<(u8, Vec<u8>)> {
            let mut head = [0u8; 2];
            if self.stream.read_exact(&mut head).await.is_err() {
                return None;
            }
            let opcode = head[0] & 0x0f;
            let masked = head[1] & 0x80 != 0;
            let mut length = u64::from(head[1] & 0x7f);
            if length == 126 {
                let mut bytes = [0u8; 2];
                self.stream.read_exact(&mut bytes).await.ok()?;
                length = u64::from(u16::from_be_bytes(bytes));
            } else if length == 127 {
                let mut bytes = [0u8; 8];
                self.stream.read_exact(&mut bytes).await.ok()?;
                length = u64::from_be_bytes(bytes);
            }
            let mut mask = [0u8; 4];
            if masked {
                self.stream.read_exact(&mut mask).await.ok()?;
            }
            let mut payload = vec![0u8; length as usize];
            self.stream.read_exact(&mut payload).await.ok()?;
            if masked {
                for (index, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[index % 4];
                }
            }
            if opcode == 0x9 {
                self.send_frame(0x0a, &payload).await;
            }
            Some((opcode, payload))
        }

        async fn next_binary_containing(&mut self, needle: &str) -> Vec<u8> {
            loop {
                let (opcode, payload) = self.next_frame().await.expect("websocket frame");
                if opcode == 0x2 && String::from_utf8_lossy(&payload).contains(needle) {
                    return payload;
                }
                assert_ne!(opcode, 0x8, "socket closed before {needle}");
            }
        }
    }

    async fn start_terminal_socket_server() -> (
        SocketAddr,
        mpsc::UnboundedReceiver<Result<(), String>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = mpsc::unbounded_channel();
        let app = Router::new().route(
            "/api/terminal",
            get(move |ws: axum::extract::ws::WebSocketUpgrade| {
                let sender = sender.clone();
                async move {
                    ws.on_upgrade(move |socket| async move {
                        let result = handle_socket(socket, test_username(), true, None).await;
                        let _ = sender.send(result);
                    })
                }
            }),
        );
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (address, receiver, task)
    }

    async fn start_terminal_pid_server() -> (
        SocketAddr,
        mpsc::UnboundedReceiver<u32>,
        mpsc::UnboundedReceiver<Result<(), String>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (pid_sender, pid_receiver) = mpsc::unbounded_channel();
        let (sender, receiver) = mpsc::unbounded_channel();
        let app = Router::new().route(
            "/api/terminal",
            get(move |ws: axum::extract::ws::WebSocketUpgrade| {
                let pid_sender = pid_sender.clone();
                let sender = sender.clone();
                async move {
                    ws.on_upgrade(move |socket| async move {
                        match Terminal::spawn(
                            None,
                            Some("sleep 300"),
                            &test_username(),
                            false,
                            80,
                            24,
                        ) {
                            Ok(terminal) => {
                                let _ = pid_sender.send(terminal.child.id());
                                terminal.run(socket).await;
                                let _ = sender.send(Ok(()));
                            }
                            Err(error) => {
                                let _ = sender.send(Err(error));
                            }
                        }
                    })
                }
            }),
        );
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (address, pid_receiver, receiver, task)
    }

    #[test]
    fn accepts_the_web_shell_message() {
        let message: ClientMessage = serde_json::from_str(
            r#"{"type":"shell","root":"/srv/flake","initialCommand":"printf hello"}"#,
        )
        .expect("shell message");
        match message {
            ClientMessage::Shell {
                root,
                initial_command,
                ..
            } => {
                assert_eq!(root.as_deref(), Some("/srv/flake"));
                assert_eq!(initial_command.as_deref(), Some("printf hello"));
            }
            _ => panic!("expected a shell message"),
        }
    }

    // INVENTORY: terminal.3.1
    #[tokio::test]
    async fn starts_the_account_login_shell() {
        let mut terminal = spawn_test_terminal(None);
        write_command(&mut terminal, "printf 'startup-%s\\n' ok").await;
        let output = read_until(&mut terminal, "startup-ok").await;
        assert!(output.contains("startup-ok"));
        assert!(terminal.child.try_wait().expect("terminal wait").is_none());
        let _ = terminal.child.kill();
        let _ = terminal.child.wait();
    }

    // INVENTORY: terminal.4.5
    #[tokio::test]
    async fn runs_a_second_command_on_the_same_pty() {
        let mut terminal = spawn_test_terminal(None);
        write_command(&mut terminal, "printf 'first-%s\\n' ok").await;
        read_until(&mut terminal, "first-ok").await;
        write_command(&mut terminal, "printf 'second-%s\\n' ok").await;
        read_until(&mut terminal, "second-ok").await;
        assert!(terminal.child.try_wait().expect("terminal wait").is_none());
        let _ = terminal.child.kill();
        let _ = terminal.child.wait();
    }

    // INVENTORY: terminal.4.1
    #[tokio::test]
    async fn delivers_the_initial_command_to_the_login_shell() {
        let mut terminal = spawn_test_terminal(Some("printf 'initial-%s\\n' ok"));
        let output = read_until(&mut terminal, "initial-ok").await;
        assert!(output.contains("initial-ok"));
        let _ = terminal.child.kill();
        let _ = terminal.child.wait();
    }

    // INVENTORY: terminal.3.2
    #[tokio::test]
    async fn resize_reaches_the_pty() {
        let mut terminal = spawn_test_terminal(None);
        Terminal::resize_fd(terminal.master.as_raw_fd(), 100, 40).unwrap();
        write_command(&mut terminal, "stty size").await;
        read_until(&mut terminal, "40 100").await;
        let _ = terminal.child.kill();
        let _ = terminal.child.wait();
    }

    #[tokio::test]
    async fn spawn_uses_the_requested_size() {
        let mut terminal =
            Terminal::spawn(Some("."), None, &test_username(), false, 120, 36).unwrap();
        write_command(&mut terminal, "stty size").await;
        read_until(&mut terminal, "36 120").await;
        let _ = terminal.child.kill();
        let _ = terminal.child.wait();
    }

    // INVENTORY: terminal.3.3
    #[tokio::test]
    async fn resize_clamps_zero_to_one() {
        let mut terminal = spawn_test_terminal(None);
        Terminal::resize_fd(terminal.master.as_raw_fd(), 0, 0).unwrap();
        write_command(&mut terminal, "stty size").await;
        read_until(&mut terminal, "1 1").await;
        let _ = terminal.child.kill();
        let _ = terminal.child.wait();
    }

    // INVENTORY: terminal.4.2
    #[tokio::test]
    async fn an_empty_initial_command_injects_nothing() {
        let mut terminal = spawn_test_terminal(Some(""));
        write_command(&mut terminal, "printf 'plain-%s\\n' ok").await;
        let output = read_until(&mut terminal, "plain-ok").await;
        assert!(output.contains("plain-ok"));
        let _ = terminal.child.kill();
        let _ = terminal.child.wait();
    }

    // INVENTORY: terminal.4.4
    #[tokio::test]
    async fn cleans_up_when_the_login_shell_exits() {
        let mut terminal = spawn_test_terminal(None);
        write_command(&mut terminal, "exit").await;
        wait_for_exit(&mut terminal).await;
        let mut buffer = [0u8; 1024];
        let closed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match terminal.master.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .await;
        assert!(
            closed.is_ok(),
            "the pty did not close after the login shell exited"
        );
    }

    // INVENTORY: terminal.1.4
    #[tokio::test(start_paused = true)]
    async fn a_missing_shell_request_times_out() {
        let (address, mut results, task) = start_terminal_socket_server().await;
        let _client = WsClient::connect(address).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        for _ in 0..5 {
            tokio::time::advance(std::time::Duration::from_secs(31)).await;
            tokio::task::yield_now().await;
        }
        let result = results.recv().await.expect("terminal result");
        assert_eq!(
            result.unwrap_err(),
            "the terminal shell request was not sent"
        );
        task.abort();
    }

    // INVENTORY: terminal.1.5
    #[tokio::test]
    async fn a_first_message_that_is_not_a_shell_request_is_rejected() {
        let (address, mut results, task) = start_terminal_socket_server().await;
        let mut client = WsClient::connect(address).await;
        client
            .send_text(&json!({"type": "input", "data": "x"}).to_string())
            .await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), results.recv())
            .await
            .expect("terminal result timed out")
            .expect("terminal result");
        assert_eq!(
            result.unwrap_err(),
            "the first terminal message must be a shell request"
        );
        task.abort();
    }

    // INVENTORY: terminal.3.4
    #[tokio::test]
    async fn pty_output_is_relayed_as_a_binary_message() {
        let (address, mut results, task) = start_terminal_socket_server().await;
        let mut client = WsClient::connect(address).await;
        client
            .send_text(&json!({"type": "shell"}).to_string())
            .await;
        client
            .send_text(&json!({"type": "input", "data": "printf 'BINARY-OK\\n'\n"}).to_string())
            .await;
        let output = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            client.next_binary_containing("BINARY-OK").await
        })
        .await
        .expect("binary output timed out");
        assert!(String::from_utf8_lossy(&output).contains("BINARY-OK"));
        client.send_close().await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), results.recv()).await;
        task.abort();
    }

    // INVENTORY: terminal.3.5
    // conflict: an unknown message type is answered with an error text frame
    // instead of being silently ignored, but the socket stays open.
    #[tokio::test]
    async fn an_unknown_message_type_keeps_the_socket_open() {
        let (address, mut results, task) = start_terminal_socket_server().await;
        let mut client = WsClient::connect(address).await;
        client
            .send_text(&json!({"type": "shell"}).to_string())
            .await;
        client
            .send_text(&json!({"type": "teleport", "data": "x"}).to_string())
            .await;
        client
            .send_text(&json!({"type": "input", "data": "printf 'AFTER-OK\\n'\n"}).to_string())
            .await;
        let mut saw_error = false;
        let output = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let (opcode, payload) = client.next_frame().await.expect("websocket frame");
                let text = String::from_utf8_lossy(&payload);
                if opcode == 0x1 && text.contains("invalid terminal message") {
                    saw_error = true;
                }
                if opcode == 0x2 && text.contains("AFTER-OK") {
                    return payload;
                }
                assert_ne!(opcode, 0x8, "socket closed after an unknown message");
            }
        })
        .await
        .expect("relay after an unknown message timed out");
        assert!(saw_error, "expected the invalid message error frame");
        assert!(String::from_utf8_lossy(&output).contains("AFTER-OK"));
        client.send_close().await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), results.recv()).await;
        task.abort();
    }

    // INVENTORY: terminal.3.6
    #[tokio::test]
    async fn a_second_shell_message_reports_the_running_shell() {
        let (address, mut results, task) = start_terminal_socket_server().await;
        let mut client = WsClient::connect(address).await;
        client
            .send_text(&json!({"type": "shell"}).to_string())
            .await;
        client
            .send_text(&json!({"type": "shell"}).to_string())
            .await;
        let mut saw_error = false;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let (opcode, payload) = client.next_frame().await.expect("websocket frame");
                if opcode == 0x1
                    && String::from_utf8_lossy(&payload)
                        .contains("the login shell is already running")
                {
                    saw_error = true;
                    break;
                }
            }
        })
        .await
        .expect("second shell error timed out");
        assert!(saw_error);
        client
            .send_text(&json!({"type": "input", "data": "printf 'ONE-SHELL\\n'\n"}).to_string())
            .await;
        let output = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            client.next_binary_containing("ONE-SHELL").await
        })
        .await
        .expect("original shell output timed out");
        assert!(String::from_utf8_lossy(&output).contains("ONE-SHELL"));
        client.send_close().await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), results.recv()).await;
        task.abort();
    }

    // INVENTORY: terminal.4.3
    #[tokio::test]
    async fn closing_the_socket_kills_the_child_process() {
        let (address, mut pids, mut results, task) = start_terminal_pid_server().await;
        let mut client = WsClient::connect(address).await;
        client
            .send_text(&json!({"type": "shell"}).to_string())
            .await;
        let pid = tokio::time::timeout(std::time::Duration::from_secs(5), pids.recv())
            .await
            .expect("shell pid timed out")
            .expect("shell pid");
        client.send_close().await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), results.recv())
            .await
            .expect("terminal result timed out")
            .expect("terminal result");
        assert!(result.is_ok(), "{result:?}");
        let mut gone = false;
        for _ in 0..100 {
            if !FsPath::new(&format!("/proc/{pid}")).exists() {
                gone = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(gone, "the shell process {pid} is still alive");
        task.abort();
    }

    // INVENTORY: terminald.4.1
    #[tokio::test]
    async fn proxies_sessions_to_the_terminal_daemon() {
        let path = std::env::temp_dir().join(format!("nwg-proxy-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let expected_session = format!("{}:page", test_username());
        let daemon = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut reader = BufReader::new(read);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let attach: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(attach["type"], "attach");
            assert_eq!(attach["session"], expected_session);
            assert_eq!(attach["offset"], 7);
            assert_eq!(attach["dropPrivileges"], false);
            assert_eq!(attach["cols"], 80);
            assert_eq!(attach["rows"], 24);
            write
                .write_all(
                    b"{\"type\":\"attached\",\"offset\":7,\"exited\":false}\n{\"type\":\"output\",\"data\":\"UkVQTEFZ\"}\n",
                )
                .await
                .unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let input: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(input["type"], "input");
            assert_eq!(input["data"], "x");
            write
                .write_all(b"{\"type\":\"output\",\"data\":\"TElWRQ==\"}\n")
                .await
                .unwrap();
        });

        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = tcp.local_addr().unwrap();
        let socket_path = path.clone();
        let app = Router::new().route(
            "/api/terminal",
            get(move |ws: axum::extract::ws::WebSocketUpgrade| {
                let socket_path = socket_path.clone();
                async move {
                    ws.on_upgrade(move |socket| async move {
                        let _ =
                            handle_socket(socket, test_username(), true, Some(socket_path)).await;
                    })
                }
            }),
        );
        let task = tokio::spawn(async move {
            axum::serve(tcp, app).await.unwrap();
        });

        let mut client = WsClient::connect(address).await;
        client
            .send_text(
                &json!({"type": "shell", "session": "page", "offset": 7, "cols": 80, "rows": 24})
                    .to_string(),
            )
            .await;
        let (opcode, payload) = client.next_frame().await.expect("attached frame");
        assert_eq!(opcode, 0x1);
        let attached: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(attached["type"], "attached");
        assert_eq!(attached["offset"], 7);
        let (opcode, payload) = client.next_frame().await.expect("replay frame");
        assert_eq!(opcode, 0x2);
        assert_eq!(String::from_utf8_lossy(&payload), "REPLAY");
        client
            .send_text(&json!({"type": "input", "data": "x"}).to_string())
            .await;
        let (opcode, payload) = client.next_frame().await.expect("live frame");
        assert_eq!(opcode, 0x2);
        assert_eq!(String::from_utf8_lossy(&payload), "LIVE");
        client.send_close().await;
        daemon.await.unwrap();
        task.abort();
        let _ = std::fs::remove_file(&path);
    }
}
