//! Read MCP notifications while a slow tool is running. Keep tool execution
//! on the original dispatch thread, so a later call cannot overtake it.

use serde_json::Value;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Weak};
use std::thread;

struct Request {
    line: io::Result<String>,
    cancelled: Arc<AtomicBool>,
}

/// A cancellation can prevent a queued click. It cannot undo a command
/// already dispatched to the browser. Bound read-ahead for a busy session.
pub fn requests<I>(
    input: impl FnOnce() -> I + Send + 'static,
) -> impl Iterator<Item = io::Result<String>>
where
    I: Iterator<Item = io::Result<String>>,
{
    let (tx, rx) = sync_channel(64);
    thread::spawn(move || read(input(), tx));
    rx.into_iter().filter_map(Request::dispatch)
}

impl Request {
    fn dispatch(self) -> Option<io::Result<String>> {
        (!self.cancelled.load(Ordering::Acquire)).then_some(self.line)
    }
}

fn read(input: impl Iterator<Item = io::Result<String>>, tx: SyncSender<Request>) {
    // A weak flag expires when the dispatcher takes the request. Never
    // retain tool arguments or remember a cancellation for a future id.
    let mut pending: HashMap<Value, Weak<AtomicBool>> = HashMap::new();
    for line in input {
        let cancelled = Arc::new(AtomicBool::new(false));
        // Leave malformed requests and I/O errors for the MCP error handler.
        if let Some(msg) = line
            .as_ref()
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
        {
            match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
                (Some("notifications/cancelled"), None) => {
                    if let Some(flag) = msg
                        .pointer("/params/requestId")
                        .and_then(|id| pending.remove(id))
                        .and_then(|weak| weak.upgrade())
                    {
                        flag.store(true, Ordering::Release);
                    }
                    continue;
                }
                (Some("tools/call"), Some(id)) if id.is_number() || id.is_string() => {
                    pending.retain(|_, flag| flag.strong_count() != 0);
                    pending.insert(id.clone(), Arc::downgrade(&cancelled));
                }
                _ => {}
            }
        }
        if tx.send(Request { line, cancelled }).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_only_skips_a_queued_tool_with_the_same_typed_id() {
        let lines = [
            r#"{"method":"notifications/cancelled","params":{"requestId":2}}"#,
            r#"{"method":"initialize","id":0}"#,
            r#"{"method":"notifications/cancelled","params":{"requestId":0}}"#,
            r#"{"method":"tools/call","id":"1"}"#,
            r#"{"method":"tools/call","id":1}"#,
            r#"{"method":"tools/call","id":2}"#,
            r#"{"method":"notifications/cancelled","params":{"requestId":1}}"#,
            r#"{"method":"notifications/cancelled","params":{"requestId":1}}"#,
            r#"{"method":"notifications/cancelled","id":3,"params":{"requestId":"1"}}"#,
            "bad line",
            r#"{"method":"shutdown","id":4}"#,
        ];
        let (tx, rx) = sync_channel(lines.len());
        read(lines.iter().map(|line| Ok(line.to_string())), tx);
        let dispatched: Vec<_> = rx
            .into_iter()
            .filter_map(Request::dispatch)
            .map(Result::unwrap)
            .collect();
        assert_eq!(dispatched, [1, 3, 5, 8, 9, 10].map(|i| lines[i]));
    }
}
