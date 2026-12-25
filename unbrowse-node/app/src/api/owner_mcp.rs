//! Owner-authenticated MCP over Streamable HTTP (`POST /owner/mcp`).
//!
//! Strictly behind the owner's token (`is_owner`) on local loopback only: never reachable by an agent key, a remote
//! gateway key, or a cross-origin browser request. Exposes three O(1) tools (`owner_commands`, `owner_pending`,
//! `owner_run`) mirroring `OWNER_COMMANDS` with a hard fail-closed secret-reveal denylist and proxy-URL credential
//! redaction.

use axum::response::IntoResponse;

use super::window::{is_owner, Door};
use super::*;

/// Secret-reveal and wallet-exfiltration commands permanently blocked from `/owner/mcp` even with the owner's token.
/// These remain accessible only through the local owner window or local CLI directly.
pub(crate) const BLOCKED_COMMANDS: &[&str] = &[
    "vault_reveal",
    "wallet_export",
    "wallet_phrase",
    "wallet_restore",
    "wallet_import",
    "wallet_send",
];

fn is_blocked(cmd: &str) -> bool {
    BLOCKED_COMMANDS.contains(&cmd.trim())
}

fn instructions() -> &'static str {
    "Owner control MCP for this local Unbrowse node. Use owner_pending to inspect waiting browser hand-offs, card checkout holds, and headless confirmations; use owner_commands to discover available owner commands and their schemas; use owner_run to execute non-blocked owner commands (secret-reveal and wallet-exfil commands are permanently blocked here, and commands requiring owner confirmation still enforce the node's dialog/approval guards)."
}

fn tools() -> Value {
    json!([
        {
            "name": "owner_commands",
            "description": "List every owner command available on this node with its description, input schema, and whether it is blocked on /owner/mcp. Pass optional `name` for one command's full detail or `filter` for substring search.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Exact command name to inspect in full (includes returns schema)." },
                    "filter": { "type": "string", "description": "Optional case-insensitive substring filter over command name and description." }
                }
            }
        },
        {
            "name": "owner_pending",
            "description": "Atomically list every action waiting on the owner: browser hand-off asks (`hands`), active card checkout holds (`checkout_holds`), and headless confirmations (`confirmations`).",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "owner_run",
            "description": "Execute any non-blocked command from OWNER_COMMANDS through the node's owner command dispatcher, preserving all owner dialog, confirmation, and audit invariants. Proxy URL credentials are redacted in returned JSON.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Owner command name from owner_commands." },
                    "args": { "type": "object", "description": "JSON arguments object for the command (defaults to {})." }
                },
                "required": ["command"]
            }
        }
    ])
}

/// Redacts embedded credentials (`user:pass@` or `user@`) inside the authority component of HTTP(S)/SOCKS URLs
/// without altering `@` characters that appear in paths, queries, or fragments.
pub(crate) fn redact_proxy_urls_in_str(input: &str) -> String {
    const SCHEMES: &[&str] = &["https://", "http://", "socks5h://", "socks5://", "socks4a://", "socks4://"];
    let starts_scheme = |s: &str| {
        SCHEMES
            .iter()
            .copied()
            .find(|scheme| s.len() >= scheme.len() && s.is_char_boundary(scheme.len()) && s[..scheme.len()].eq_ignore_ascii_case(scheme))
    };
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < input.len() {
        let rest = &input[cursor..];
        if let Some(scheme) = starts_scheme(rest) {
            let after_scheme = cursor + scheme.len();
            let tail = &input[after_scheme..];
            // RFC 3986 authority ends only at '/', '?', '#', whitespace, or the start of another scheme:// URL.
            // Never split on ')', '\'', '"', or ']' since passwords or IPv6 literals legitimately contain them.
            let mut auth_end_rel = tail.len();
            for (idx, ch) in tail.char_indices() {
                if matches!(ch, '/' | '?' | '#') || ch.is_whitespace() || (idx > 0 && starts_scheme(&tail[idx..]).is_some()) {
                    auth_end_rel = idx;
                    break;
                }
            }
            let authority = &tail[..auth_end_rel];
            out.push_str(&input[cursor..after_scheme]);
            if let Some((_, host_part)) = authority.rsplit_once('@') {
                out.push_str("<redacted>@");
                out.push_str(host_part);
            } else {
                out.push_str(authority);
            }
            cursor = after_scheme + auth_end_rel;
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            cursor += ch.len_utf8();
        }
    }
    out
}

/// Recursively scrubs proxy URL credentials across any JSON value returned by `/owner/mcp`.
pub(crate) fn redact_value(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(redact_proxy_urls_in_str(&s)),
        Value::Array(items) => Value::Array(items.into_iter().map(redact_value).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, val)| (k, redact_value(val))).collect()),
        other => other,
    }
}

fn tool_text(v: Value, is_error: bool) -> Value {
    let text = serde_json::to_string(&redact_value(v)).unwrap_or_default();
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error
    })
}

/// `POST /owner/mcp`: owner-only MCP JSON-RPC 2.0 endpoint.
pub(super) async fn handle(State(door): State<Door>, headers: HeaderMap, Json(msg): Json<Value>) -> axum::response::Response {
    if crate::remote::arrived_via().is_some() {
        return refuse(StatusCode::FORBIDDEN, "owner MCP is local-only").into_response();
    }
    if headers.contains_key(axum::http::header::ORIGIN) {
        return refuse(StatusCode::FORBIDDEN, "cross-origin requests are not allowed on /owner/mcp").into_response();
    }
    if !is_owner(&door, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "the owner's token only").into_response();
    }

    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or_default();
    let Some(id) = id else {
        return (StatusCode::ACCEPTED, Json(Value::Null)).into_response();
    };

    let ok = |result: Value| (StatusCode::OK, Json(json!({ "jsonrpc": "2.0", "id": id.clone(), "result": result })));
    let err = |code: i64, message: String| {
        (StatusCode::OK, Json(json!({ "jsonrpc": "2.0", "id": id.clone(), "error": { "code": code, "message": redact_proxy_urls_in_str(&message) } })))
    };

    match method {
        "initialize" => {
            let sid = super::mcp::new_mcp_session();
            let reply = ok(json!({
                "protocolVersion": msg.pointer("/params/protocolVersion").cloned().unwrap_or_else(|| json!("2025-06-18")),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "unbrowse-owner", "version": door.node.info.version },
                "instructions": instructions()
            }));
            ([(axum::http::HeaderName::from_static("mcp-session-id"), sid)], reply).into_response()
        }
        "ping" => ok(json!({})).into_response(),
        "tools/list" => ok(json!({ "tools": tools() })).into_response(),
        "tools/call" => {
            let name = msg.pointer("/params/name").and_then(Value::as_str).unwrap_or_default();
            let args = msg.pointer("/params/arguments").cloned().unwrap_or_else(|| json!({}));
            match name {
                "owner_commands" => {
                    if let Some(exact) = args.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                        match crate::commands::OWNER_COMMANDS.iter().find(|c| c.name == exact) {
                            Some(c) => ok(tool_text(
                                json!({
                                    "name": c.name,
                                    "description": c.description,
                                    "input": (c.input)(),
                                    "returns": (c.returns)(),
                                    "mcp_blocked": is_blocked(c.name)
                                }),
                                false,
                            ))
                            .into_response(),
                            None => ok(tool_text(json!({ "error": format!("no command {exact}") }), true)).into_response(),
                        }
                    } else {
                        let filter = args.get("filter").and_then(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
                        let commands: Vec<Value> = crate::commands::OWNER_COMMANDS
                            .iter()
                            .filter(|c| {
                                filter.as_ref().is_none_or(|f| {
                                    c.name.to_ascii_lowercase().contains(f) || c.description.to_ascii_lowercase().contains(f)
                                })
                            })
                            .map(|c| {
                                json!({
                                    "name": c.name,
                                    "description": c.description,
                                    "input": (c.input)(),
                                    "mcp_blocked": is_blocked(c.name)
                                })
                            })
                            .collect();
                        ok(tool_text(
                            json!({
                                "commands": commands,
                                "blocked": BLOCKED_COMMANDS
                            }),
                            false,
                        ))
                        .into_response()
                    }
                }
                "owner_pending" => {
                    let pending = serde_json::to_value(crate::commands::pending_approvals()).unwrap_or_else(|_| json!({}));
                    ok(tool_text(pending, false)).into_response()
                }
                "owner_run" => {
                    let Some(cmd) = args.get("command").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                        return err(-32602, "owner_run needs command".into()).into_response();
                    };
                    if is_blocked(cmd) {
                        return ok(tool_text(
                            json!({
                                "error": format!("command '{cmd}' is blocked on /owner/mcp for secret/wallet safety; use the local owner window or CLI directly"),
                                "command": cmd,
                                "blocked": true
                            }),
                            true,
                        ))
                        .into_response();
                    }
                    let cmd_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
                    if !cmd_args.is_object() {
                        return err(-32602, "owner_run args must be a JSON object".into()).into_response();
                    }
                    match crate::owner(&door.node, cmd, cmd_args).await {
                        Ok(val) => ok(tool_text(val, false)).into_response(),
                        Err(crate::OwnerError::Unknown) => ok(tool_text(json!({ "error": format!("no command {cmd}") }), true)).into_response(),
                        Err(crate::OwnerError::Failed(m)) => ok(tool_text(json!({ "error": m }), true)).into_response(),
                    }
                }
                other => err(-32602, format!("no tool {other}")).into_response(),
            }
        }
        other => err(-32601, format!("method not found: {other}")).into_response(),
    }
}
