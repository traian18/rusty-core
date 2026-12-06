//! A DAP client over any byte stream: requests matched to their responses
//! by sequence number, events handed to whoever listens. Requests the adapter
//! makes of the client (`runInTerminal`, `startDebugging`) are refused, so it
//! falls back to its own way.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Mutex};

use super::codec::{encode, read_message};

/// An event the adapter sent.
#[derive(Debug, Clone)]
pub struct Event {
    pub event: String,
    pub body: Value,
}

/// Sent on the event channel when the adapter's stream ends.
pub const CLOSED_EVENT: &str = "_closed";

#[derive(Debug, Clone, thiserror::Error)]
pub enum DapError {
    #[error("the debug adapter is gone")]
    Closed,
    #[error("the debug adapter did not answer {0} in time")]
    Timeout(String),
    #[error("{command} failed: {message}")]
    Failed { command: String, message: String },
    #[error("could not write to the debug adapter: {0}")]
    Io(String),
}

type Writer = Arc<Mutex<Box<dyn AsyncWrite + Send + Unpin>>>;
type Pending = Arc<StdMutex<HashMap<i64, oneshot::Sender<Value>>>>;

pub struct DapClient {
    writer: Writer,
    seq: Arc<AtomicI64>,
    pending: Pending,
    closed: Arc<AtomicBool>,
}

/// A request sent whose response is awaited later (`launch` answers only
/// after `configurationDone`).
pub struct PendingResponse {
    command: String,
    receiver: oneshot::Receiver<Value>,
}

impl DapClient {
    /// Starts reading `reader`; events arrive on the returned channel.
    pub fn new<R, W>(reader: R, writer: W) -> (Self, mpsc::UnboundedReceiver<Event>)
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let writer: Writer = Arc::new(Mutex::new(Box::new(writer)));
        let seq = Arc::new(AtomicI64::new(1));
        let pending: Pending = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));
        let (events, receiver) = mpsc::unbounded_channel();
        tokio::spawn(read_loop(
            BufReader::new(reader),
            writer.clone(),
            seq.clone(),
            pending.clone(),
            closed.clone(),
            events,
        ));
        let client = Self {
            writer,
            seq,
            pending,
            closed,
        };
        (client, receiver)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Sends `command` and waits up to `timeout` for its response body.
    pub async fn request(
        &self,
        command: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Value, DapError> {
        self.send(command, arguments).await?.wait(timeout).await
    }

    /// Sends `command` without waiting for the answer.
    pub async fn send(&self, command: &str, arguments: Value) -> Result<PendingResponse, DapError> {
        if self.is_closed() {
            return Err(DapError::Closed);
        }
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .expect("pending lock")
            .insert(seq, sender);
        let message =
            json!({"seq": seq, "type": "request", "command": command, "arguments": arguments});
        if let Err(error) = write(&self.writer, &message).await {
            self.pending.lock().expect("pending lock").remove(&seq);
            return Err(error);
        }
        Ok(PendingResponse {
            command: command.to_string(),
            receiver,
        })
    }
}

impl PendingResponse {
    pub async fn wait(self, timeout: Duration) -> Result<Value, DapError> {
        let response = match tokio::time::timeout(timeout, self.receiver).await {
            Err(_) => return Err(DapError::Timeout(self.command)),
            Ok(Err(_)) => return Err(DapError::Closed),
            Ok(Ok(response)) => response,
        };
        if response["success"].as_bool() == Some(true) {
            return Ok(response.get("body").cloned().unwrap_or(Value::Null));
        }
        let message = response["body"]["error"]["format"]
            .as_str()
            .or_else(|| response["message"].as_str())
            .unwrap_or("no reason given")
            .to_string();
        Err(DapError::Failed {
            command: self.command,
            message,
        })
    }
}

async fn write(writer: &Writer, message: &Value) -> Result<(), DapError> {
    let mut writer = writer.lock().await;
    writer
        .write_all(&encode(message))
        .await
        .map_err(|e| DapError::Io(e.to_string()))?;
    writer
        .flush()
        .await
        .map_err(|e| DapError::Io(e.to_string()))
}

async fn read_loop<R: AsyncRead + Unpin>(
    mut reader: BufReader<R>,
    writer: Writer,
    seq: Arc<AtomicI64>,
    pending: Pending,
    closed: Arc<AtomicBool>,
    events: mpsc::UnboundedSender<Event>,
) {
    loop {
        let message = match read_message(&mut reader).await {
            Ok(Some(message)) => message,
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%error, "debug adapter sent an unreadable message");
                break;
            }
        };
        match message["type"].as_str() {
            Some("response") => {
                let Some(request) = message["request_seq"].as_i64() else {
                    continue;
                };
                let sender = pending.lock().expect("pending lock").remove(&request);
                if let Some(sender) = sender {
                    let _ = sender.send(message);
                }
            }
            Some("event") => {
                let event = Event {
                    event: message["event"].as_str().unwrap_or_default().to_string(),
                    body: message.get("body").cloned().unwrap_or(Value::Null),
                };
                let _ = events.send(event);
            }
            Some("request") => {
                let reply = json!({
                    "seq": seq.fetch_add(1, Ordering::SeqCst),
                    "type": "response",
                    "request_seq": message["seq"],
                    "command": message["command"],
                    "success": false,
                    "message": "not supported by this client",
                });
                let _ = write(&writer, &reply).await;
            }
            _ => {}
        }
    }
    closed.store(true, Ordering::SeqCst);
    // Dropping the senders wakes every waiter with `Closed`.
    pending.lock().expect("pending lock").clear();
    let _ = events.send(Event {
        event: CLOSED_EVENT.to_string(),
        body: Value::Null,
    });
}
