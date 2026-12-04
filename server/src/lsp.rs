use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use serde::Deserialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use uzers::os::unix::UserExt;

const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
const START_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum StartMessage {
    Start { root: String },
}

pub struct Lsp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Lsp {
    pub fn spawn(root: &Path, username: &str, drop_privileges: bool) -> Result<Self, String> {
        let (uid, gid, groups, home) = match uzers::get_user_by_name(username) {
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
                (user.uid(), gid, groups, user.home_dir().to_path_buf())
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
                (current.uid(), gid, groups, home)
            }
            None => return Err(format!("unknown device account: {username}")),
        };

        let mut command = Command::new("nixd");
        command
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .env("HOME", &home)
            .env("USER", username)
            .env("LOGNAME", username)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .env("XDG_CACHE_HOME", home.join(".cache"));
        if drop_privileges {
            unsafe {
                command.pre_exec(move || {
                    // SAFETY: called once in the forked child before exec.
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
        }

        let mut child = command
            .spawn()
            .map_err(|error| format!("cannot start nixd: {error}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "nixd did not open its stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "nixd did not open its stdout".to_string())?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }
}

pub fn frame_message(body: &[u8]) -> Vec<u8> {
    let mut framed = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    framed.extend_from_slice(body);
    framed
}

pub async fn read_message<R>(reader: &mut R) -> Result<Option<Vec<u8>>, String>
where
    R: AsyncBufRead + Unpin,
{
    let mut length = None;
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .await
            .map_err(|error| format!("cannot read the LSP header: {error}"))?;
        if read == 0 {
            return Ok(None);
        }
        let header = line.trim_end_matches(|character| character == '\r' || character == '\n');
        if header.is_empty() {
            break;
        }
        if let Some(value) = header.strip_prefix("Content-Length:") {
            let value = value
                .trim()
                .parse::<usize>()
                .map_err(|_| "invalid LSP Content-Length".to_string())?;
            length = Some(value);
        }
    }
    let length = length.ok_or_else(|| "missing LSP Content-Length".to_string())?;
    if length > MAX_MESSAGE {
        return Err(format!("LSP message is too large: {length} bytes"));
    }
    let mut body = vec![0u8; length];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|error| format!("cannot read the LSP body: {error}"))?;
    Ok(Some(body))
}

fn error_message(message: &str) -> Message {
    Message::Text(
        serde_json::json!({ "type": "error", "message": message })
            .to_string()
            .into(),
    )
}

pub async fn handle_socket(
    mut socket: WebSocket,
    username: String,
    dev_auth: bool,
) -> Result<(), String> {
    let first = tokio::time::timeout(START_TIMEOUT, socket.recv())
        .await
        .map_err(|_| "the LSP root was not sent".to_string())?
        .ok_or_else(|| "the LSP socket closed before a root arrived".to_string())?
        .map_err(|error| format!("cannot read the LSP root: {error}"))?;
    let Message::Text(text) = first else {
        return Err("send the LSP root as JSON text".to_string());
    };
    let StartMessage::Start { root } = serde_json::from_str::<StartMessage>(&text)
        .map_err(|error| format!("invalid LSP start message: {error}"))?;
    if root.trim().is_empty() {
        return Err("the LSP root is required".to_string());
    }
    let root_path = std::path::PathBuf::from(&root);
    if !root_path.is_dir() {
        return Err(format!("the LSP root is not a directory: {root}"));
    }

    let mut lsp = Lsp::spawn(&root_path, &username, !dev_auth)?;
    let mut stdin = lsp.stdin;
    let mut stdout = lsp.stdout;
    let (sender, mut receiver) = mpsc::channel::<Result<Vec<u8>, String>>(32);
    let reader = tokio::spawn(async move {
        loop {
            match read_message(&mut stdout).await {
                Ok(Some(body)) => {
                    if sender.send(Ok(body)).await.is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = sender.send(Err(error)).await;
                    break;
                }
            }
        }
    });

    let mut idle = Box::pin(tokio::time::sleep(IDLE_LIMIT));
    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if text.len() > MAX_MESSAGE {
                            let _ = socket.send(error_message("the LSP message is too large")).await;
                            break;
                        }
                        let framed = frame_message(text.as_bytes());
                        if stdin.write_all(&framed).await.is_err() {
                            break;
                        }
                        idle.as_mut().reset(tokio::time::Instant::now() + IDLE_LIMIT);
                    }
                    Some(Ok(Message::Binary(data))) => {
                        if data.len() > MAX_MESSAGE {
                            let _ = socket.send(error_message("the LSP message is too large")).await;
                            break;
                        }
                        let framed = frame_message(&data);
                        if stdin.write_all(&framed).await.is_err() {
                            break;
                        }
                        idle.as_mut().reset(tokio::time::Instant::now() + IDLE_LIMIT);
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            outgoing = receiver.recv() => {
                match outgoing {
                    Some(Ok(body)) => {
                        let text = String::from_utf8_lossy(&body).into_owned();
                        if socket.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                        idle.as_mut().reset(tokio::time::Instant::now() + IDLE_LIMIT);
                    }
                    Some(Err(error)) => {
                        let _ = socket.send(error_message(&error)).await;
                        break;
                    }
                    None => break,
                }
            }
            _ = &mut idle => {
                let _ = socket.send(error_message("the LSP session was idle for too long")).await;
                break;
            }
        }
    }

    reader.abort();
    let _ = lsp.child.kill().await;
    let _ = lsp.child.wait().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_and_reads_content_length_messages() {
        let body = br#"{"jsonrpc":"2.0","id":1}"#;
        let framed = frame_message(body);
        let mut reader = BufReader::new(framed.as_slice());
        let read = read_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(read, body);
        assert!(read_message(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_messages() {
        let framed = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE + 1).into_bytes();
        let mut reader = BufReader::new(framed.as_slice());
        let error = read_message(&mut reader).await.unwrap_err();
        assert!(error.contains("too large"), "{error}");
    }

    #[tokio::test]
    async fn rejects_a_missing_content_length() {
        let mut reader = BufReader::new(b"\r\n".as_slice());
        let error = read_message(&mut reader).await.unwrap_err();
        assert!(error.contains("Content-Length"), "{error}");
    }
}
