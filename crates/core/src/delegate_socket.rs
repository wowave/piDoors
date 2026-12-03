//! The Unix socket agents' `delegate` tool talks to (see
//! `assets/pidoors-delegate.ts`). One JSON object per connection.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot},
};
use tokio_stream::wrappers::UnixListenerStream;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegateRequest {
    #[serde(rename = "type")]
    pub kind: String,
    pub from: String,
    /// Target agent; ignored for `convene`.
    #[serde(default)]
    pub to: String,
    /// The task; for `convene` the topic (also accepted as `topic`).
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub topic: String,
}

impl DelegateRequest {
    /// Task text, whichever field carried it.
    pub fn text(&self) -> &str {
        if !self.task.is_empty() {
            &self.task
        } else {
            &self.topic
        }
    }
}

/// Answer sent back on the socket once the hand-off completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegateReply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    /// For `convene`: the teammates who were asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub members: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl DelegateReply {
    pub fn ok(reply: String) -> Self {
        Self {
            ok: true,
            reply: Some(reply),
            members: None,
            error: None,
        }
    }

    pub fn with_members(mut self, members: Vec<String>) -> Self {
        self.members = Some(members);
        self
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            reply: None,
            members: None,
            error: Some(msg.into()),
        }
    }
}

/// A request together with the channel to answer it on.
#[derive(Debug)]
pub struct Incoming {
    pub request: DelegateRequest,
    pub answer: oneshot::Sender<DelegateReply>,
}

/// Bind the socket. A stale socket file from a dead pidoors is removed.
pub async fn bind(path: &Path) -> std::io::Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match UnixListener::bind(path) {
        Ok(l) => Ok(l),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            // Is anything alive there? If not, take the path over.
            if UnixStream::connect(path).await.is_ok() {
                return Err(e);
            }
            std::fs::remove_file(path)?;
            UnixListener::bind(path)
        }
        Err(e) => Err(e),
    }
}

/// Accept connections until the listener drops; every request arrives on `tx`
/// with its own answer channel. Malformed requests are answered with an error
/// and never reach `tx`.
pub async fn serve(listener: UnixListener, tx: mpsc::UnboundedSender<Incoming>) {
    let mut streams = UnixListenerStream::new(listener);
    use tokio_stream::StreamExt;
    while let Some(Ok(stream)) = streams.next().await {
        let tx = tx.clone();
        tokio::spawn(async move {
            if let Err(msg) = handle(stream, &tx).await {
                tracing::debug!("delegate socket: {msg}");
            }
        });
    }
}

async fn handle(stream: UnixStream, tx: &mpsc::UnboundedSender<Incoming>) -> std::io::Result<()> {
    let (r, mut w) = stream.into_split();
    let mut line = String::new();
    let mut reader = BufReader::new(r);
    let n = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        reader.read_line(&mut line),
    )
    .await
    .map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::TimedOut, "delegate request timed out")
    })??;
    if n == 0 {
        return Ok(());
    }
    let reply = match serde_json::from_str::<DelegateRequest>(&line) {
        Err(e) => DelegateReply::err(format!("bad delegate request: {e}")),
        Ok(request) => {
            let (ans_tx, ans_rx) = oneshot::channel();
            if tx
                .send(Incoming {
                    request,
                    answer: ans_tx,
                })
                .is_err()
            {
                DelegateReply::err(String::from("pidoors is shutting down"))
            } else {
                // Wait for the target agent's run; no timeout: reviews can be long.
                match ans_rx.await {
                    Ok(r) => r,
                    Err(_) => DelegateReply::err(String::from("pidoors dropped the hand-off")),
                }
            }
        }
    };
    let mut out = serde_json::to_string(&reply).unwrap_or_else(|_| "{\"ok\":false}".into());
    out.push('\n');
    w.write_all(out.as_bytes()).await?;
    w.flush().await?;
    Ok(())
}

/// Socket path for one project. One pidoors per project (a second instance
/// for the same project takes the socket over if the first is dead, and is
/// refused the delegate tool otherwise); different projects never collide.
pub fn path_for(project_root: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    project_root.hash(&mut h);
    let name = project_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(24)
        .collect::<String>();
    crate::config::state_dir().join(format!("pidoors-{name}-{:016x}.sock", h.finish()))
}

/// Default socket path (current directory's project).
pub fn default_path() -> PathBuf {
    path_for(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}
