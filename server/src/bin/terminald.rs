use std::collections::{HashMap, VecDeque};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde::Deserialize;
use serde_json::json;
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, Mutex, Notify};
use uzers::os::unix::UserExt;

const BUFFER_LIMIT: usize = 1 << 20;
const CHANNEL_LIMIT: usize = 256;

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum ClientMessage {
    Attach {
        session: String,
        account: String,
        cols: u16,
        rows: u16,
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        initial_command: Option<String>,
        #[serde(default)]
        offset: u64,
        #[serde(default)]
        drop_privileges: bool,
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
    Close {
        session: String,
    },
}

struct OutputBuffer {
    start: u64,
    data: VecDeque<u8>,
}

impl OutputBuffer {
    fn push(&mut self, chunk: &[u8]) -> u64 {
        let offset = self.start + self.data.len() as u64;
        self.data.extend(chunk.iter().copied());
        while self.data.len() > BUFFER_LIMIT {
            self.data.pop_front();
            self.start += 1;
        }
        offset
    }
}

struct Session {
    master: AsyncFd<std::fs::File>,
    child: Mutex<tokio::process::Child>,
    buffer: Mutex<OutputBuffer>,
    write_lock: Mutex<()>,
    last_active: AtomicI64,
    output: broadcast::Sender<(u64, Vec<u8>)>,
    closed: Notify,
    exited: AtomicBool,
}

impl Session {
    fn touch(&self) {
        self.last_active.store(now_secs() as i64, Ordering::Relaxed);
    }

    fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    fn mark_exited(&self) {
        if !self.exited.swap(true, Ordering::Relaxed) {
            self.closed.notify_waiters();
        }
    }

    async fn append(&self, chunk: &[u8]) {
        let mut buffer = self.buffer.lock().await;
        let offset = buffer.push(chunk);
        let _ = self.output.send((offset, chunk.to_vec()));
    }

    async fn snapshot(&self, offset: u64) -> (u64, Vec<u8>, broadcast::Receiver<(u64, Vec<u8>)>) {
        let buffer = self.buffer.lock().await;
        let end = buffer.start + buffer.data.len() as u64;
        let from = offset.clamp(buffer.start, end);
        let skip = (from - buffer.start) as usize;
        let replay: Vec<u8> = buffer.data.iter().skip(skip).copied().collect();
        let receiver = self.output.subscribe();
        (from, replay, receiver)
    }

    async fn write(&self, data: &[u8]) -> std::io::Result<()> {
        let _guard = self.write_lock.lock().await;
        let mut data = data;
        while !data.is_empty() {
            let mut ready = self.master.writable().await?;
            match ready.try_io(|inner| {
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
                    ))
                }
                Ok(Ok(count)) => data = &data[count..],
                Ok(Err(error)) => return Err(error),
                Err(_) => continue,
            }
        }
        Ok(())
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        resize_fd(self.master.as_raw_fd(), cols, rows)
    }
}

struct Daemon {
    socket: PathBuf,
    group: Option<String>,
    idle: Duration,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}

#[tokio::main]
async fn main() {
    let socket = std::env::var_os("NWG_TERMINALD_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/nix-web-gui-terminald.sock"));
    let group = std::env::var("NWG_TERMINALD_GROUP")
        .ok()
        .filter(|value| !value.is_empty());
    let idle = std::env::var("NWG_TERMINALD_IDLE_SECONDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(3600u64);
    let daemon = Arc::new(Daemon {
        socket,
        group,
        idle: Duration::from_secs(idle),
        sessions: Mutex::new(HashMap::new()),
    });
    daemon.serve().await;
}

impl Daemon {
    async fn serve(self: Arc<Self>) {
        let _ = std::fs::remove_file(&self.socket);
        let listener = match UnixListener::bind(&self.socket) {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("terminald: cannot bind {}: {error}", self.socket.display());
                std::process::exit(1);
            }
        };
        let _ = std::fs::set_permissions(&self.socket, std::fs::Permissions::from_mode(0o660));
        if let Some(group) = &self.group {
            if let Some(group) = uzers::get_group_by_name(group) {
                let path = std::ffi::CString::new(self.socket.as_os_str().as_encoded_bytes())
                    .unwrap_or_default();
                let result = unsafe { libc::chown(path.as_ptr(), 0, group.gid()) };
                if result != 0 {
                    eprintln!(
                        "terminald: cannot set the socket group: {}",
                        std::io::Error::last_os_error()
                    );
                }
            }
        }
        let cleaner = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                cleaner.cleanup().await;
            }
        });
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let daemon = self.clone();
                    tokio::spawn(async move {
                        if let Err(error) = daemon.handle(stream).await {
                            eprintln!("terminald: connection failed: {error}");
                        }
                    });
                }
                Err(error) => eprintln!("terminald: accept failed: {error}"),
            }
        }
    }

    async fn cleanup(&self) {
        let cutoff = now_secs() as i64 - self.idle.as_secs() as i64;
        let expired: Vec<String> = {
            let sessions = self.sessions.lock().await;
            sessions
                .iter()
                .filter(|(_, session)| {
                    session.last_active.load(Ordering::Relaxed) < cutoff
                        && session.output.receiver_count() == 0
                })
                .map(|(key, _)| key.clone())
                .collect()
        };
        for key in expired {
            self.close_session(&key).await;
        }
    }

    async fn close_session(&self, key: &str) {
        let session = self.sessions.lock().await.remove(key);
        if let Some(session) = session {
            let mut child = session.child.lock().await;
            let _ = child.start_kill();
            session.mark_exited();
        }
    }

    async fn session_for(
        &self,
        key: &str,
        root: Option<&str>,
        account: &str,
        cols: u16,
        rows: u16,
        initial_command: Option<&str>,
        drop_privileges: bool,
        reset: bool,
    ) -> Result<Arc<Session>, String> {
        let mut sessions = self.sessions.lock().await;
        if reset {
            if let Some(session) = sessions.remove(key) {
                let mut child = session.child.lock().await;
                let _ = child.start_kill();
                session.mark_exited();
            }
        }
        if let Some(session) = sessions.get(key).cloned() {
            session.touch();
            let _ = session.resize(cols, rows);
            drop(sessions);
            if let Some(command) = initial_command {
                let command = command.trim();
                if !command.is_empty() {
                    let _ = session.write(format!("{command}\n").as_bytes()).await;
                }
            }
            return Ok(session);
        }
        let session = spawn_session(root, account, cols, rows, initial_command, drop_privileges)?;
        sessions.insert(key.to_string(), session.clone());
        Ok(session)
    }

    async fn handle(&self, stream: UnixStream) -> Result<(), String> {
        let (read, mut write) = stream.into_split();
        let mut reader = BufReader::new(read);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .await
            .map_err(|error| error.to_string())?;
        let ClientMessage::Attach {
            session: key,
            account,
            cols,
            rows,
            root,
            initial_command,
            offset,
            drop_privileges,
            reset,
        } = serde_json::from_str::<ClientMessage>(&line).map_err(|error| error.to_string())?
        else {
            return Err("the first message must be an attach".into());
        };
        let session = self
            .session_for(
                &key,
                root.as_deref(),
                &account,
                cols,
                rows,
                initial_command.as_deref(),
                drop_privileges,
                reset,
            )
            .await?;
        let (from, replay, mut output) = session.snapshot(offset).await;
        send(
            &mut write,
            json!({
                "type": "attached",
                "session": key,
                "offset": from,
                "exited": session.is_exited(),
            }),
        )
        .await?;
        if !replay.is_empty() {
            send_chunk(&mut write, &replay).await?;
        }
        if session.is_exited() {
            send(&mut write, json!({"type": "exited", "session": key})).await?;
            return Ok(());
        }

        loop {
            if session.is_exited() {
                send(&mut write, json!({"type": "exited", "session": key})).await?;
                break;
            }
            line.clear();
            tokio::select! {
                read_line = reader.read_line(&mut line) => {
                    let count = read_line.map_err(|error| error.to_string())?;
                    if count == 0 {
                        break;
                    }
                    match serde_json::from_str::<ClientMessage>(&line) {
                        Ok(ClientMessage::Input { data }) => {
                            session.touch();
                            if session.write(data.as_bytes()).await.is_err() {
                                break;
                            }
                        }
                        Ok(ClientMessage::Resize { cols, rows }) => {
                            session.touch();
                            let _ = session.resize(cols, rows);
                        }
                        Ok(ClientMessage::Close { session: target }) => {
                            if target == key {
                                self.close_session(&key).await;
                            }
                            break;
                        }
                        Ok(ClientMessage::Attach { .. }) => {
                            let _ = send(&mut write, json!({"type": "error", "message": "already attached"})).await;
                        }
                        Err(error) => {
                            let _ = send(&mut write, json!({"type": "error", "message": error.to_string()})).await;
                        }
                    }
                }
                chunk = output.recv() => {
                    match chunk {
                        Ok((_, data)) => send_chunk(&mut write, &data).await?,
                        Err(broadcast::error::RecvError::Lagged(_)) => break,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = session.closed.notified() => {
                    send(&mut write, json!({"type": "exited", "session": key})).await?;
                    break;
                }
            }
        }
        Ok(())
    }
}

async fn send(write: &mut OwnedWriteHalf, value: serde_json::Value) -> Result<(), String> {
    let mut text = value.to_string();
    text.push('\n');
    write
        .write_all(text.as_bytes())
        .await
        .map_err(|error| error.to_string())
}

async fn send_chunk(write: &mut OwnedWriteHalf, data: &[u8]) -> Result<(), String> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    send(write, json!({"type": "output", "data": encoded})).await
}

fn spawn_session(
    root: Option<&str>,
    account: &str,
    cols: u16,
    rows: u16,
    initial_command: Option<&str>,
    drop_privileges: bool,
) -> Result<Arc<Session>, String> {
    let (uid, gid, groups, home, shell_path) = resolve_account(account, drop_privileges)?;
    let workdir = root
        .filter(|path| Path::new(path).is_dir())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.clone());

    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let mut size = libc::winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: openpty writes both descriptors and does not retain the window size.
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

    // SAFETY: the descriptors are independent handles to the slave side and are
    // owned by the child command after spawn.
    let stdin = unsafe { std::process::Stdio::from_raw_fd(slave) };
    let stdout = unsafe { std::process::Stdio::from_raw_fd(libc::dup(slave)) };
    let stderr = unsafe { std::process::Stdio::from_raw_fd(libc::dup(slave)) };
    let shell = if shell_path.as_os_str().is_empty() || !shell_path.is_file() {
        Path::new("sh")
    } else {
        shell_path.as_path()
    };
    let mut command = tokio::process::Command::new(shell);
    command
        .arg("-l")
        .current_dir(&workdir)
        .stdin(stdin)
        .stdout(stdout)
        .stderr(stderr)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("HOME", &home)
        .env("USER", account)
        .env("LOGNAME", account)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_STATE_HOME", home.join(".local/state"));
    // SAFETY: called once in the forked child before exec.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if drop_privileges {
                if libc::setgroups(groups.len(), groups.as_ptr()) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::setgid(gid) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::setuid(uid) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|error| format!("cannot start the login shell: {error}"))?;
    // SAFETY: the master side is not used by the child and is owned here.
    let mut master_file = unsafe { std::fs::File::from_raw_fd(master) };
    if let Some(command) = initial_command {
        let command = command.trim();
        if !command.is_empty() {
            let mut payload = command.as_bytes().to_vec();
            payload.push(b'\n');
            use std::io::Write as _;
            master_file
                .write_all(&payload)
                .map_err(|error| format!("cannot send the initial command: {error}"))?;
        }
    }
    set_nonblocking(&master_file).map_err(|error| error.to_string())?;
    #[allow(deprecated)]
    let async_fd = AsyncFd::new(master_file).map_err(|error| error.to_string())?;
    let (output, _) = broadcast::channel(CHANNEL_LIMIT);
    let session = Arc::new(Session {
        master: async_fd,
        child: Mutex::new(child),
        buffer: Mutex::new(OutputBuffer {
            start: 0,
            data: VecDeque::new(),
        }),
        write_lock: Mutex::new(()),
        last_active: AtomicI64::new(now_secs() as i64),
        output,
        closed: Notify::new(),
        exited: AtomicBool::new(false),
    });

    let reader_session = session.clone();
    tokio::spawn(async move {
        let mut buffer = [0u8; 8192];
        loop {
            let mut ready = match reader_session.master.readable().await {
                Ok(ready) => ready,
                Err(_) => break,
            };
            match ready.try_io(|inner| {
                let fd = inner.get_ref().as_raw_fd();
                let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
                if read < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(read as usize)
                }
            }) {
                Ok(Ok(0)) => break,
                Ok(Ok(count)) => {
                    reader_session.append(&buffer[..count]).await;
                    reader_session.touch();
                }
                Ok(Err(_)) => break,
                Err(_) => continue,
            }
        }
        reader_session.mark_exited();
    });

    let monitor_session = session.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let status = {
                let mut child = monitor_session.child.lock().await;
                child.try_wait()
            };
            match status {
                Ok(Some(_)) => break,
                Ok(None) => {}
                Err(_) => break,
            }
        }
        monitor_session.mark_exited();
    });

    Ok(session)
}

fn resolve_account(
    account: &str,
    drop_privileges: bool,
) -> Result<(u32, u32, Vec<u32>, PathBuf, PathBuf), String> {
    let user = match uzers::get_user_by_name(account) {
        Some(user) => user,
        None if !drop_privileges => uzers::get_user_by_uid(uzers::get_current_uid())
            .ok_or_else(|| format!("unknown device account: {account}"))?,
        None => return Err(format!("unknown device account: {account}")),
    };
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
    let home = if drop_privileges {
        user.home_dir().to_path_buf()
    } else {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| user.home_dir().to_path_buf())
    };
    Ok((user.uid(), gid, groups, home, user.shell().to_path_buf()))
}

fn resize_fd(fd: i32, cols: u16, rows: u16) -> Result<(), String> {
    let size = libc::winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the descriptor is live and the pointer is valid for the call.
    let result = unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &size) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> String {
        uzers::get_current_username()
            .and_then(|name| name.into_string().ok())
            .unwrap_or_else(|| "root".to_string())
    }

    async fn wait_for(session: &Session, offset: u64, needle: &str) -> Vec<u8> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let (_, bytes, _) = session.snapshot(offset).await;
            if String::from_utf8_lossy(&bytes).contains(needle) {
                return bytes;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the terminal output did not contain {needle}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    // INVENTORY: terminald.2.1
    #[tokio::test]
    async fn replays_output_after_the_attach_offset() {
        let session =
            spawn_session(None, &account(), 80, 24, Some("printf 'ALPHA\\n'"), false).unwrap();
        let first = wait_for(&session, 0, "ALPHA").await;
        let offset = first.len() as u64;
        session.write(b"printf 'BETA\\n'\n").await.unwrap();
        let second = wait_for(&session, offset, "BETA").await;
        assert!(!String::from_utf8_lossy(&second).contains("ALPHA"));
        let _ = session.write(b"exit\n").await;
    }

    // INVENTORY: terminald.2.2
    #[tokio::test]
    async fn input_reaches_the_shell() {
        let session = spawn_session(None, &account(), 80, 24, None, false).unwrap();
        session.write(b"printf 'INPUT-OK\\n'\n").await.unwrap();
        wait_for(&session, 0, "INPUT-OK").await;
        let _ = session.write(b"exit\n").await;
    }

    // INVENTORY: terminald.2.3
    #[tokio::test]
    async fn resize_reaches_the_pty() {
        let session = spawn_session(None, &account(), 80, 24, None, false).unwrap();
        session.resize(100, 40).unwrap();
        session.write(b"stty size\n").await.unwrap();
        wait_for(&session, 0, "40 100").await;
        let _ = session.write(b"exit\n").await;
    }

    #[tokio::test]
    async fn the_initial_size_reaches_the_pty() {
        let session = spawn_session(None, &account(), 120, 36, None, false).unwrap();
        session.write(b"stty size\n").await.unwrap();
        wait_for(&session, 0, "36 120").await;
        let _ = session.write(b"exit\n").await;
    }

    #[tokio::test]
    async fn newlines_carry_a_carriage_return() {
        let session = spawn_session(None, &account(), 80, 24, None, false).unwrap();
        session.write(b"printf 'one\\ntwo\\n'\n").await.unwrap();
        let output = wait_for(&session, 0, "one\r\ntwo").await;
        assert!(
            String::from_utf8_lossy(&output).contains("one\r\ntwo"),
            "the pty did not translate newlines"
        );
        let _ = session.write(b"exit\n").await;
    }

    // INVENTORY: terminald.2.4
    #[tokio::test]
    async fn sessions_do_not_share_output() {
        let first =
            spawn_session(None, &account(), 80, 24, Some("printf 'AAA\\n'"), false).unwrap();
        let second =
            spawn_session(None, &account(), 80, 24, Some("printf 'BBB\\n'"), false).unwrap();
        wait_for(&first, 0, "AAA").await;
        wait_for(&second, 0, "BBB").await;
        let first_output = first.snapshot(0).await.1;
        assert!(!String::from_utf8_lossy(&first_output).contains("BBB"));
        let _ = first.write(b"exit\n").await;
        let _ = second.write(b"exit\n").await;
    }

    // INVENTORY: terminald.2.5
    #[test]
    fn the_buffer_drops_the_oldest_bytes() {
        let mut buffer = OutputBuffer {
            start: 0,
            data: VecDeque::new(),
        };
        let chunk = vec![7u8; BUFFER_LIMIT];
        assert_eq!(buffer.push(&chunk), 0);
        let offset = buffer.push(b"tail");
        assert_eq!(offset, BUFFER_LIMIT as u64);
        assert_eq!(buffer.start, 4);
        assert_eq!(buffer.data.len(), BUFFER_LIMIT);
        assert_eq!(buffer.data.back(), Some(&b'l'));
    }

    // INVENTORY: terminald.2.6
    #[tokio::test]
    async fn idle_cleanup_kills_the_session() {
        let daemon = Daemon {
            socket: PathBuf::from("/tmp/nwg-terminald-test.sock"),
            group: None,
            idle: Duration::from_secs(1),
            sessions: Mutex::new(HashMap::new()),
        };
        let session = spawn_session(None, &account(), 80, 24, None, false).unwrap();
        session.last_active.store(0, Ordering::Relaxed);
        daemon
            .sessions
            .lock()
            .await
            .insert("idle".to_string(), session.clone());
        daemon.cleanup().await;
        assert!(session.is_exited());
        assert!(daemon.sessions.lock().await.is_empty());
    }

    // INVENTORY: terminald.2.8
    #[tokio::test]
    async fn an_exited_session_reports_its_output_and_ends() {
        let daemon = Arc::new(Daemon {
            socket: PathBuf::from("/tmp/nwg-terminald-exit.sock"),
            group: None,
            idle: Duration::from_secs(60),
            sessions: Mutex::new(HashMap::new()),
        });
        let (client, server) = UnixStream::pair().unwrap();
        let handler = {
            let daemon = daemon.clone();
            tokio::spawn(async move { daemon.handle(server).await })
        };
        let (read, mut write) = client.into_split();
        let mut reader = BufReader::new(read);
        send(
            &mut write,
            json!({
                "type": "attach",
                "session": "exit",
                "account": account(),
                "cols": 80,
                "rows": 24,
                "offset": 0,
                "dropPrivileges": false,
                "initialCommand": "printf 'BYE\\n'; exit",
            }),
        )
        .await
        .unwrap();
        let mut output = Vec::new();
        let mut saw_exit = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while !saw_exit {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the daemon did not report the exited session"
            );
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let message: serde_json::Value = serde_json::from_str(&line).unwrap();
            if message["type"] == "output" {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(message["data"].as_str().unwrap_or_default())
                    .unwrap();
                output.extend_from_slice(&bytes);
            }
            if message["type"] == "exited" {
                saw_exit = true;
            }
        }
        assert!(String::from_utf8_lossy(&output).contains("BYE"));
        handler.await.unwrap().unwrap();
        assert!(daemon.sessions.lock().await.contains_key("exit"));
    }

    // INVENTORY: terminald.2.9
    #[tokio::test]
    async fn attaching_to_an_existing_session_applies_the_new_size() {
        let daemon = Arc::new(Daemon {
            socket: PathBuf::from("/tmp/nwg-terminald-resize.sock"),
            group: None,
            idle: Duration::from_secs(60),
            sessions: Mutex::new(HashMap::new()),
        });
        let (client, server) = UnixStream::pair().unwrap();
        let first = {
            let daemon = daemon.clone();
            tokio::spawn(async move { daemon.handle(server).await })
        };
        let (read, mut write) = client.into_split();
        let mut reader = BufReader::new(read);
        send(
            &mut write,
            json!({
                "type": "attach",
                "session": "resized",
                "account": account(),
                "cols": 80,
                "rows": 24,
                "offset": 0,
                "dropPrivileges": false,
            }),
        )
        .await
        .unwrap();
        let attached = read_message(&mut reader).await;
        assert_eq!(attached["type"], "attached");
        send(
            &mut write,
            json!({"type": "input", "data": "printf 'READY\\n'\n"}),
        )
        .await
        .unwrap();
        read_output_containing(&mut reader, "READY").await;
        drop(reader);
        drop(write);
        first.await.unwrap().unwrap();

        let (client, server) = UnixStream::pair().unwrap();
        let second = {
            let daemon = daemon.clone();
            tokio::spawn(async move { daemon.handle(server).await })
        };
        let (read, mut write) = client.into_split();
        let mut reader = BufReader::new(read);
        send(
            &mut write,
            json!({
                "type": "attach",
                "session": "resized",
                "account": account(),
                "cols": 120,
                "rows": 36,
                "offset": 0,
                "dropPrivileges": false,
            }),
        )
        .await
        .unwrap();
        let attached = read_message(&mut reader).await;
        assert_eq!(attached["type"], "attached");
        send(&mut write, json!({"type": "input", "data": "stty size\n"}))
            .await
            .unwrap();
        read_output_containing(&mut reader, "36 120").await;
        send(&mut write, json!({"type": "close", "session": "resized"}))
            .await
            .unwrap();
        second.await.unwrap().unwrap();
    }

    // INVENTORY: terminald.2.10
    #[tokio::test]
    async fn attaching_to_an_existing_session_runs_its_initial_command() {
        let daemon = Arc::new(Daemon {
            socket: PathBuf::from("/tmp/nwg-terminald-initial.sock"),
            group: None,
            idle: Duration::from_secs(60),
            sessions: Mutex::new(HashMap::new()),
        });
        let (client, server) = UnixStream::pair().unwrap();
        let first = {
            let daemon = daemon.clone();
            tokio::spawn(async move { daemon.handle(server).await })
        };
        let (read, mut write) = client.into_split();
        let mut reader = BufReader::new(read);
        send(
            &mut write,
            json!({
                "type": "attach",
                "session": "initial",
                "account": account(),
                "cols": 80,
                "rows": 24,
                "offset": 0,
                "dropPrivileges": false,
            }),
        )
        .await
        .unwrap();
        let attached = read_message(&mut reader).await;
        assert_eq!(attached["type"], "attached");
        send(&mut write, json!({"type": "input", "data": "printf 'FIRST\\n'\n"}))
            .await
            .unwrap();
        read_output_containing(&mut reader, "FIRST").await;
        drop(reader);
        drop(write);
        first.await.unwrap().unwrap();

        let (client, server) = UnixStream::pair().unwrap();
        let second = {
            let daemon = daemon.clone();
            tokio::spawn(async move { daemon.handle(server).await })
        };
        let (read, mut write) = client.into_split();
        let mut reader = BufReader::new(read);
        send(
            &mut write,
            json!({
                "type": "attach",
                "session": "initial",
                "account": account(),
                "cols": 80,
                "rows": 24,
                "offset": 0,
                "dropPrivileges": false,
                "initialCommand": "printf 'SECOND\\n'",
            }),
        )
        .await
        .unwrap();
        let attached = read_message(&mut reader).await;
        assert_eq!(attached["type"], "attached");
        read_output_containing(&mut reader, "SECOND").await;
        send(&mut write, json!({"type": "close", "session": "initial"}))
            .await
            .unwrap();
        second.await.unwrap().unwrap();
    }

    async fn read_message(
        reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    ) -> serde_json::Value {
        let mut line = String::new();
        let count = reader.read_line(&mut line).await.unwrap();
        assert!(count > 0, "the daemon closed the connection");
        serde_json::from_str(&line).unwrap()
    }

    async fn read_output_containing(
        reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
        needle: &str,
    ) -> Vec<u8> {
        let mut output = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the terminal output did not contain {needle}"
            );
            let message = read_message(reader).await;
            if message["type"] == "output" {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(message["data"].as_str().unwrap_or_default())
                    .unwrap();
                output.extend_from_slice(&bytes);
                if String::from_utf8_lossy(&output).contains(needle) {
                    return output;
                }
            }
            if message["type"] == "exited" {
                panic!("the session exited before {needle}");
            }
        }
    }

    // INVENTORY: terminald.2.7
    #[test]
    fn an_unknown_account_is_rejected_when_dropping_privileges() {
        let error = resolve_account("no-such-nwg-account", true).unwrap_err();
        assert!(error.contains("unknown device account"), "{error}");
    }
}
