//! The messages of a client and of the server, and their form on a stream: one JSON-RPC message per line. A client in this
//! process gets the messages as they are.

use std::io;

use serde::Serialize;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle};
use yuke_protocol::{
    ClientNotification, ClientRequest, JsonRpc, Notification, Request, RequestId, Response, ResponseError,
    ResponseOutcome, ServerNotification, ServerRequest, ServerResult, SessionId, SessionUpdate, SessionUpdateParams,
};

use super::error_with;
use crate::app::warn;

/// The most messages that wait in the queue to the client. A client that falls further behind loses its connection.
const OUTGOING_LIMIT: usize = 8192;

/// The size at which a write stops taking queued lines. A single longer line still goes out whole.
const BATCH_BYTES: usize = 64 * 1024;

/// A message of a client.
pub(super) enum ClientMessage {
    Request(RequestId, ClientRequest),
    Notification(ClientNotification),
    /// The answer to a request of the server.
    Response(Response),
}

/// A line that is no message of a client.
pub(super) enum Unread {
    /// The error answers the line, with its id when it has one.
    Request(Option<RequestId>, ResponseError),
    /// The line gets no answer. The text tells why it does not read.
    Other(String),
}

/// The message of `line`.
pub(super) fn read(line: &str) -> Result<ClientMessage, Unread> {
    let refuse = |id, code, message: &str| Unread::Request(id, error_with(code, message));
    let value: serde_json::Value = serde_json::from_str(line).map_err(|error| {
        let message = format!("the message is no JSON: {error}");
        refuse(None, ResponseError::PARSE_ERROR, &message)
    })?;
    if !value.is_object() {
        let message = "the message is no JSON object: the protocol has no batches";
        return Err(refuse(None, ResponseError::INVALID_REQUEST, message));
    }
    if value.get("id").is_none() {
        return serde_json::from_value::<Notification<ClientNotification>>(value)
            .map(|notification| ClientMessage::Notification(notification.message))
            .map_err(|error| Unread::Other(format!("a notification does not read: {error}")));
    }
    if value.get("method").is_none() && (value.get("result").is_some() || value.get("error").is_some()) {
        return serde_json::from_value::<Response>(value)
            .map(ClientMessage::Response)
            .map_err(|error| Unread::Other(format!("an answer does not read: {error}")));
    }
    let id = value
        .get("id")
        .cloned()
        .and_then(|id| serde_json::from_value::<RequestId>(id).ok());
    // Only the params are left to blame once the envelope reads.
    let code = match value.get("method").and_then(serde_json::Value::as_str) {
        Some(method) if !ClientRequest::METHODS.contains(&method) => ResponseError::METHOD_NOT_FOUND,
        Some(_) if id.is_some() && value.get("jsonrpc").and_then(serde_json::Value::as_str) == Some("2.0") => {
            ResponseError::INVALID_PARAMS
        }
        _ => ResponseError::INVALID_REQUEST,
    };
    serde_json::from_value::<Request<ClientRequest>>(value)
        .map(|request| ClientMessage::Request(request.id, request.call))
        .map_err(|error| refuse(id, code, &error.to_string()))
}

/// A message of the server.
pub(super) enum ServerMessage {
    Notification(ServerNotification),
    Request(RequestId, ServerRequest),
    Response(Option<RequestId>, Result<ServerResult, ResponseError>),
    /// The updates that show a session. They take one place in the queue, so a long history does not fill it.
    Snapshot(SessionId, Vec<SessionUpdate>),
}

/// Sends the messages to the client.
#[derive(Clone)]
pub(super) enum Writer {
    /// A bounded queue, and the task that writes it to the stream. The connection ends when the task ends: the output
    /// broke, or an abort stopped it.
    Stream {
        sender: mpsc::Sender<ServerMessage>,
        task: AbortHandle,
    },
    /// A client in this process. It has no limit, because its reader never waits for a slow device.
    Local(mpsc::UnboundedSender<ServerMessage>),
}

impl Writer {
    /// Start the task that writes to `output`.
    pub(super) fn start(output: impl AsyncWrite + Unpin + 'static) -> (Writer, JoinHandle<()>) {
        let (sender, receiver) = mpsc::channel(OUTGOING_LIMIT);
        let task = tokio::task::spawn_local(async move {
            if let Err(error) = write_all(receiver, output).await {
                warn(&format!("the output broke: {error}"));
            }
        });
        let writer = Writer::Stream {
            sender,
            task: task.abort_handle(),
        };
        (writer, task)
    }

    pub(super) fn respond(&self, id: Option<RequestId>, result: Result<ServerResult, ResponseError>) {
        self.send(ServerMessage::Response(id, result));
    }

    /// Queue `message`. A full queue ends the connection, because the client fell behind and a write can block forever.
    pub(super) fn send(&self, message: ServerMessage) {
        match self {
            Writer::Stream { sender, task } => {
                if sender.try_send(message).is_err() {
                    task.abort();
                }
            }
            // The client has gone.
            Writer::Local(sender) => _ = sender.send(message),
        }
    }

    /// Wait until a stream ends. A client in this process ends with its last message, so its end loses none.
    pub(super) async fn closed(&self) {
        match self {
            Writer::Stream { sender, .. } => sender.closed().await,
            Writer::Local(_) => std::future::pending().await,
        }
    }
}

/// Write the messages of `receiver` to `output` until the last sender drops.
async fn write_all(mut receiver: mpsc::Receiver<ServerMessage>, mut output: impl AsyncWrite + Unpin) -> io::Result<()> {
    let mut batch = Vec::new();
    while let Some(mut message) = receiver.recv().await {
        // Each write and flush of stdout is a task on another thread, so one write takes the messages that queued
        // meanwhile. The size bound keeps the buffer small and the queue limit meaningful.
        loop {
            if let ServerMessage::Snapshot(session_id, updates) = message {
                for update in updates {
                    let params = SessionUpdateParams { session_id, update };
                    push_notification(&mut batch, ServerNotification::SessionUpdate(Box::new(params)));
                    if batch.len() >= BATCH_BYTES {
                        flush(&mut output, &mut batch).await?;
                    }
                }
            } else {
                push(&mut batch, message);
            }
            if batch.len() >= BATCH_BYTES {
                break;
            }
            let Ok(next) = receiver.try_recv() else { break };
            message = next;
        }
        flush(&mut output, &mut batch).await?;
    }
    Ok(())
}

/// Write `batch` to `output`, and empty it.
async fn flush(output: &mut (impl AsyncWrite + Unpin), batch: &mut Vec<u8>) -> io::Result<()> {
    output.write_all(batch).await?;
    batch.clear();
    output.flush().await
}

/// Add the line of `message` to `batch`.
fn push(batch: &mut Vec<u8>, message: ServerMessage) {
    let jsonrpc = JsonRpc::V2;
    match message {
        ServerMessage::Notification(message) => push_notification(batch, message),
        ServerMessage::Request(id, call) => push_line(batch, &Request { jsonrpc, id, call }),
        ServerMessage::Response(id, result) => {
            let json = result.and_then(|result| {
                serde_json::to_value(result)
                    .map_err(|error| error_with(ResponseError::INTERNAL_ERROR, &error.to_string()))
            });
            let outcome = match json {
                Ok(value) => ResponseOutcome::Result(value),
                Err(error) => ResponseOutcome::Error(error),
            };
            push_line(batch, &Response { jsonrpc, id, outcome });
        }
        ServerMessage::Snapshot(..) => unreachable!("`write_all` writes the updates of a snapshot"),
    }
}

fn push_notification(batch: &mut Vec<u8>, message: ServerNotification) {
    push_line(
        batch,
        &Notification {
            jsonrpc: JsonRpc::V2,
            message,
        },
    );
}

/// Add `message` to `batch` as one line of JSON.
fn push_line(batch: &mut Vec<u8>, message: &impl Serialize) {
    let start = batch.len();
    match serde_json::to_writer(&mut *batch, message) {
        Ok(()) => batch.push(b'\n'),
        Err(error) => {
            batch.truncate(start);
            warn(&format!("a message does not write as JSON: {error}"));
        }
    }
}
