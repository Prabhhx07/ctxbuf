use crate::format::format_tool_result_markdown;
use crate::markdown::truncate_utf8_bytes;
use crate::store::ContextModeStore;
use crate::tools::{call_tool, tool_definitions};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

/// Maximum UTF-8 byte length for any MCP tool reply before MCP clients spill it to a temp file.
pub const MAX_MCP_REPLY_BYTES: usize = 8800;

fn resolve_max_mcp_reply_bytes() -> usize {
    std::env::var("CTXBUF_MAX_MCP_BYTES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(MAX_MCP_REPLY_BYTES)
}

/// Cap a formatted Markdown MCP reply to `max_bytes` while keeping code fences balanced and the
/// leading heading intact. Passing `0` disables capping.
pub fn cap_mcp_reply(md: &str, max_bytes: usize) -> String {
    if max_bytes == 0 || md.len() <= max_bytes {
        return md.to_string();
    }
    let notice = format!(
        "\n\n> **Spill Guard:** Output capped to stay within {max_bytes} B (was {} B, avoiding typical ~10 KB client spill limits). Narrow query with `ctx_search` or pagination.",
        md.len()
    );
    let fence_close = "\n```";
    if max_bytes <= notice.len() + fence_close.len() + 16 {
        return truncate_utf8_bytes(md, max_bytes).to_string();
    }

    let body_budget = max_bytes - notice.len() - fence_close.len();
    let sliced = truncate_utf8_bytes(md, body_budget);
    // Avoid ending cleanly mid-word/mid-line when a newline is reasonably close to the boundary.
    let head = if let Some(last_nl) = sliced.rfind('\n')
        && last_nl >= (body_budget / 2)
    {
        &sliced[..last_nl]
    } else {
        sliced
    };

    let fence_lines = head
        .lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count();
    let mut out = String::with_capacity(max_bytes);
    out.push_str(head);
    if fence_lines % 2 == 1 {
        out.push_str(fence_close);
    }
    out.push_str(&notice);
    out
}

fn send_json_rpc(out: &mut impl Write, obj: &Value) {
    if let Ok(line) = serde_json::to_string(obj) {
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn send_response(out: &mut impl Write, id: &Value, result: Value) {
    send_json_rpc(
        out,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }),
    );
}

fn send_error(out: &mut impl Write, id: &Value, code: i64, message: &str, data: Option<Value>) {
    let mut err = json!({
        "code": code,
        "message": message,
    });
    if let Some(d) = data
        && let Value::Object(ref mut map) = err
    {
        map.insert("data".to_string(), d);
    }
    send_json_rpc(
        out,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": err,
        }),
    );
}

fn resolve_effective_session_id(fallback: &str) -> String {
    for var in ["CTXBUF_SESSION_ID", "CONVERSATION_ID"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    if fallback.trim().is_empty() {
        "default".to_string()
    } else {
        fallback.trim().to_string()
    }
}

pub fn run_mcp_stdio(store: &mut ContextModeStore) {
    let mut current_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut current_session_id = std::env::var("CTXBUF_SESSION_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("CONVERSATION_ID")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "default".to_string());

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim().trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }

        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                send_error(
                    &mut out,
                    &Value::Null,
                    -32700,
                    "Parse error",
                    Some(json!(err.to_string())),
                );
                continue;
            }
        };

        let Some(msg_obj) = msg.as_object() else {
            send_error(
                &mut out,
                &Value::Null,
                -32600,
                "Invalid Request: expected JSON-RPC object",
                None,
            );
            continue;
        };

        let Some(id) = msg_obj.get("id").filter(|v| !v.is_null()) else {
            // Notifications carry no id and require no JSON-RPC response
            continue;
        };

        let Some(method) = msg_obj
            .get("method")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            send_error(
                &mut out,
                id,
                -32600,
                "Invalid Request: method must be a non-empty string",
                None,
            );
            continue;
        };

        let params = msg_obj.get("params");

        match method {
            "initialize" => {
                if let Some(p) = params {
                    if !p.is_object() {
                        send_error(
                            &mut out,
                            id,
                            -32602,
                            "Invalid params: expected plain object",
                            None,
                        );
                        continue;
                    }
                    if let Some(rp) = p.get("rootPath") {
                        let Some(s) = rp.as_str().filter(|s| !s.trim().is_empty()) else {
                            send_error(
                                &mut out,
                                id,
                                -32602,
                                "Invalid params: rootPath must be a non-empty string",
                                None,
                            );
                            continue;
                        };
                        current_cwd = PathBuf::from(s);
                    }
                    if let Some(sid) = p.get("sessionId") {
                        let Some(s) = sid.as_str().filter(|s| !s.trim().is_empty()) else {
                            send_error(
                                &mut out,
                                id,
                                -32602,
                                "Invalid params: sessionId must be a non-empty string",
                                None,
                            );
                            continue;
                        };
                        current_session_id = s.trim().to_string();
                    }
                }

                let client_ver = params
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-11-25");
                let negotiated_ver = match client_ver {
                    "2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05" => client_ver,
                    _ => "2025-11-25",
                };

                send_response(
                    &mut out,
                    id,
                    json!({
                        "protocolVersion": negotiated_ver,
                        "capabilities": {
                            "tools": {}
                        },
                        "serverInfo": {
                            "name": "ctxbuf",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "instructions": "Local indexed context buffer for coding agents. Use ctx_execute or ctx_batch for noisy commands so full logs stay in SQLite FTS5/zstd storage while replies stay bounded. Follow up with ctx_search to query indexed outputs, logs, files, or URLs; use ctx_resume for worktree checkpoints."
                    }),
                );
            }

            "ping" => {
                send_response(&mut out, id, json!({}));
            }

            "tools/list" => {
                send_response(
                    &mut out,
                    id,
                    json!({
                        "tools": tool_definitions()
                    }),
                );
            }

            "tools/call" => {
                let Some(p_obj) = params.and_then(|v| v.as_object()) else {
                    send_error(
                        &mut out,
                        id,
                        -32602,
                        "Invalid params: expected object",
                        None,
                    );
                    continue;
                };

                let Some(tool_name) = p_obj
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                else {
                    send_error(
                        &mut out,
                        id,
                        -32602,
                        "Invalid params: name must be a non-empty string",
                        None,
                    );
                    continue;
                };

                if !matches!(
                    tool_name,
                    "ctx_execute"
                        | "ctx_batch"
                        | "ctx_search"
                        | "ctx_resume"
                        | "ctx_stats"
                        | "ctx_doctor"
                        | "ctx_purge"
                        | "ctx_fetch_and_index"
                ) {
                    send_error(
                        &mut out,
                        id,
                        -32601,
                        &format!("Unknown tool: {tool_name}"),
                        None,
                    );
                    continue;
                }

                let tool_args = match p_obj.get("arguments") {
                    None => Value::Object(Default::default()),
                    Some(v) if v.is_object() => v.clone(),
                    Some(_) => {
                        send_error(
                            &mut out,
                            id,
                            -32602,
                            "Invalid params: arguments must be a plain object",
                            None,
                        );
                        continue;
                    }
                };

                let call_session_id = [
                    tool_args.get("sessionId"),
                    p_obj.get("_meta").and_then(|m| m.get("conversationId")),
                    p_obj.get("_meta").and_then(|m| m.get("sessionId")),
                    p_obj.get("sessionId"),
                ]
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .find(|s| !s.is_empty())
                .map(ToOwned::to_owned);

                if let Some(csid) = call_session_id {
                    current_session_id = csid;
                }

                let effective_sid = resolve_effective_session_id(&current_session_id);
                let max_reply_bytes = resolve_max_mcp_reply_bytes();
                match call_tool(store, tool_name, &tool_args, &current_cwd, &effective_sid) {
                    Ok(result) => match format_tool_result_markdown(tool_name, &result) {
                        Ok(md) => {
                            let bounded = cap_mcp_reply(&md, max_reply_bytes);
                            let mut resp_obj = json!({
                                "content": [
                                    {
                                        "type": "text",
                                        "text": bounded
                                    }
                                ],
                                "isError": false
                            });
                            if matches!(
                                tool_name,
                                "ctx_search"
                                    | "ctx_stats"
                                    | "ctx_doctor"
                                    | "ctx_resume"
                                    | "ctx_purge"
                            ) && serde_json::to_string(&result)
                                .map(|s| s.len() <= 4096)
                                .unwrap_or(false)
                                && let Some(map) = resp_obj.as_object_mut()
                            {
                                map.insert("structuredContent".to_string(), result);
                            }
                            send_response(&mut out, id, resp_obj);
                        }
                        Err(err) => {
                            send_response(
                                &mut out,
                                id,
                                json!({
                                    "content": [{ "type": "text", "text": format!("Error: {err}") }],
                                    "isError": true
                                }),
                            );
                        }
                    },
                    Err(tool_err) => {
                        send_response(
                            &mut out,
                            id,
                            json!({
                                "content": [
                                    {
                                        "type": "text",
                                        "text": format!("Tool error ({tool_name}): {tool_err}")
                                    }
                                ],
                                "isError": true
                            }),
                        );
                    }
                }
            }

            _ => {
                send_error(
                    &mut out,
                    id,
                    -32601,
                    &format!("Method not found: {method}"),
                    None,
                );
            }
        }
    }

    store.close();
}
