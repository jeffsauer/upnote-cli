//! HTTP MCP (Model Context Protocol) server.
//!
//! JSON-RPC 2.0 over HTTP POST, following the streamable-HTTP transport but
//! always answering with a single `application/json` response (no SSE
//! stream): every MCP request is one POST answered with `200 OK`, every
//! notification with `202 Accepted`. No sessions are required.
//!
//! Each connection is served on its own thread and every tool call opens
//! its own SQLite connection, so requests stay concurrent and safe while
//! the UpNote app is running.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{json, Value};

use crate::db::{Db, ListMode};
use crate::images::{self, ImageCtx};
use crate::render::{RenderCfg, Theme};
use crate::{
    Env, add_attachment, create_note, create_notebook, rename_note, rename_notebook, run_list,
    run_note, run_notebook, run_notebooks, run_search, run_stats, run_tag, run_tags,
};

/// Protocol version this server reports during `initialize`.
const PROTOCOL_VERSION: &str = "2025-03-26";
const DEFAULT_LIMIT: usize = 50;

/// Start the server and block until interrupted.
pub fn run_server(port: u16, db_path: &Path) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", port)).with_context(|| {
        format!("cannot bind 127.0.0.1:{port} (is another server already using that port?)")
    })?;
    log(&format!(
        "MCP server listening on http://127.0.0.1:{port}/mcp (Ctrl-C to stop)"
    ));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let db_path = db_path.to_path_buf();
                thread::spawn(move || handle_connection(stream, &db_path));
            }
            Err(e) => log(&format!("accept error: {e}")),
        }
    }
    Ok(())
}

/// Status line to the terminal, so server activity is visible while it runs.
fn log(msg: &str) {
    println!("[upnote-cli mcp] {msg}");
}

struct Request {
    method: String,
    body: Vec<u8>,
}

fn handle_connection(mut stream: TcpStream, db_path: &Path) {
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .ok();
    stream
        .set_write_timeout(Some(Duration::from_secs(30)))
        .ok();
    let req = match read_request(&mut stream) {
        Some(r) => r,
        None => return, // connection closed or unreadable; nothing to answer
    };
    match req.method.as_str() {
        "POST" => handle_post(&mut stream, &req.body, db_path),
        "OPTIONS" => respond_empty(&mut stream, 204, "No Content"),
        "GET" => respond(
            &mut stream,
            405,
            "Method Not Allowed",
            &json!({"jsonrpc": "2.0", "error": {"code": -32000, "message": "this server answers JSON-RPC over POST with application/json; it does not offer an SSE stream"}})
                .to_string(),
        ),
        "DELETE" => respond_empty(&mut stream, 200, "OK"),
        _ => respond_empty(&mut stream, 405, "Method Not Allowed"),
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end;
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if buf.len() > 64 * 1024 {
            return None; // headers too large
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split(' ');
    let method = parts.next()?.to_string();
    let mut content_length: usize = 0;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue; // blank line between headers and body
        };
        if name.eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse().ok()?;
        }
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(content_length);
    Some(Request { method, body })
}

fn handle_post(stream: &mut TcpStream, body: &[u8], db_path: &Path) {
    let value: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            let resp = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}});
            respond(stream, 200, "OK", &resp.to_string());
            return;
        }
    };
    match handle_rpc(&value, db_path) {
        Some(resp) => respond(stream, 200, "OK", &resp.to_string()),
        None => respond_empty(stream, 202, "Accepted"),
    }
}

fn respond(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         content-type: application/json\r\n\
         content-length: {}\r\n\
         connection: close\r\n\
         access-control-allow-origin: *\r\n\
         access-control-allow-methods: GET, POST, DELETE, OPTIONS\r\n\
         access-control-allow-headers: content-type, mcp-session-id, mcp-protocol-version\r\n\
         access-control-expose-headers: mcp-session-id\r\n\
         \r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}

fn respond_empty(stream: &mut TcpStream, status: u16, reason: &str) {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-length: 0\r\nconnection: close\r\n\
         access-control-allow-origin: *\r\n\
         access-control-allow-methods: GET, POST, DELETE, OPTIONS\r\n\
         access-control-allow-headers: content-type, mcp-session-id, mcp-protocol-version\r\n\
         \r\n"
    );
    let _ = stream.write_all(head.as_bytes());
}

/// Dispatch one JSON-RPC message. Returns None for notifications (answered
/// with 202 Accepted).
fn handle_rpc(req: &Value, db_path: &Path) -> Option<Value> {
    let id = req.get("id").cloned().filter(|v| !v.is_null());
    let method = match req.get("method").and_then(Value::as_str) {
        Some(m) => m.to_string(),
        None => {
            if id.is_some() {
                return Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": "invalid request: missing method"}}));
            }
            return None;
        }
    };
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let result = match method.as_str() {
        "initialize" => {
            log("initialize");
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "upnote-cli", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Read and write the local UpNote database (the same data the UpNote desktop app shows). \
                    Read tools: search_notes, get_note, list_notebooks, list_notes, list_tags, tag_notes, list_all, stats. \
                    Write tools: create_notebook, create_note, add_attachment, rename_notebook, \
                    rename_note. Write-tool changes are picked up and \
                    synced by the UpNote app when it restarts."
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tool_definitions()}),
        "tools/call" => tool_result(&params, db_path),
        "resources/list" => json!({"resources": []}),
        "resources/templates/list" => json!({"resourceTemplates": []}),
        "prompts/list" => json!({"prompts": []}),
        _ => {
            if id.is_none() {
                return None; // unknown notifications are ignored
            }
            return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method \"{method}\"")}}));
        }
    };
    if id.is_none() {
        return None;
    }
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn tool_result(params: &Value, db_path: &Path) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    log(&format!("tools/call {name} {}", summarize_args(&args)));
    match execute_tool(name, &args, db_path) {
        Ok(text) => json!({"content": [{"type": "text", "text": text}], "isError": false}),
        Err(e) => json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true}),
    }
}

fn execute_tool(name: &str, args: &Value, db_path: &Path) -> Result<String> {
    let env = plain_env(db_path);
    match name {
        "search_notes" => {
            let query = req_str(args, "query")?;
            let db = open_ro(db_path)?;
            run_search(&db, &[query], &env, opt_limit(args), false)
        }
        "get_note" => {
            let note = req_str(args, "note")?;
            let db = open_ro(db_path)?;
            run_note(&db, &note, &env, false)
        }
        "list_notebooks" => {
            let db = open_ro(db_path)?;
            run_notebooks(&db, &env)
        }
        "list_notes" => {
            let notebook = req_str(args, "notebook")?;
            let recursive = opt_bool(args, "recursive")?;
            let db = open_ro(db_path)?;
            run_notebook(&db, &notebook, recursive, &env, opt_limit(args), false)
        }
        "list_tags" => {
            let db = open_ro(db_path)?;
            run_tags(&db, &env)
        }
        "tag_notes" => {
            let tag = req_str(args, "tag")?;
            let db = open_ro(db_path)?;
            run_tag(&db, &tag, &env, opt_limit(args))
        }
        "list_all" => {
            let mode = match opt_str(args, "mode")?.as_deref() {
                None | Some("all") => ListMode::All,
                Some("trash") => ListMode::Trash,
                Some("pinned") => ListMode::Pinned,
                Some("bookmarked") => ListMode::Bookmarked,
                Some("templates") => ListMode::Templates,
                Some(other) => bail!(
                    "invalid mode \"{other}\" (expected all, trash, pinned, bookmarked, templates)"
                ),
            };
            let db = open_ro(db_path)?;
            run_list(&db, mode, &env, opt_limit(args))
        }
        "stats" => {
            let db = open_ro(db_path)?;
            run_stats(&db, &env)
        }
        "create_notebook" => {
            let title = req_str(args, "title")?;
            let parent = opt_str(args, "parent")?;
            let mut db = open_rw(db_path)?;
            create_notebook(&mut db, &title, parent.as_deref())
        }
        "create_note" => {
            let title = req_str(args, "title")?;
            let notebook = req_str(args, "notebook")?;
            let content = args.get("content").and_then(Value::as_str).unwrap_or("");
            let mut db = open_rw(db_path)?;
            create_note(&mut db, &title, &notebook, content)
        }
        "add_attachment" => {
            let attachment = req_str(args, "attachment")?;
            let note = req_str(args, "note")?;
            let mut db = open_rw(db_path)?;
            add_attachment(&mut db, &attachment, &note, &env)
        }
        "rename_notebook" => {
            let notebook = req_str(args, "notebook")?;
            let new_title = req_str(args, "new_title")?;
            let mut db = open_rw(db_path)?;
            rename_notebook(&mut db, &notebook, &new_title)
        }
        "rename_note" => {
            let note = req_str(args, "note")?;
            let new_title = req_str(args, "new_title")?;
            let mut db = open_rw(db_path)?;
            rename_note(&mut db, &note, &new_title)
        }
        other => bail!("unknown tool \"{other}\""),
    }
}

fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "search_notes",
            "description": "Search notes by title, summary, text, or content. Returns the full note when one matches, otherwise a numbered list.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Search terms"},
                    "limit": {"type": "integer", "description": "Max notes to consider (default 50)"}
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "get_note",
            "description": "Show one note (rendered as markdown) by id or partial title.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note": {"type": "string", "description": "Note id or (partial) title"}
                },
                "required": ["note"]
            }
        }),
        json!({
            "name": "list_notebooks",
            "description": "Print the full notebook tree with per-notebook note counts.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "list_notes",
            "description": "List notes in a notebook by id or (partial) name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "notebook": {"type": "string", "description": "Notebook id or (partial) name"},
                    "recursive": {"type": "boolean", "description": "Include sub-notebooks (default false)"},
                    "limit": {"type": "integer", "description": "Max notes shown (default 50)"}
                },
                "required": ["notebook"]
            }
        }),
        json!({
            "name": "list_tags",
            "description": "List all tags with note counts.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "tag_notes",
            "description": "List notes in a tag by name (leading # optional).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tag": {"type": "string", "description": "Tag name"},
                    "limit": {"type": "integer", "description": "Max notes shown (default 50)"}
                },
                "required": ["tag"]
            }
        }),
        json!({
            "name": "list_all",
            "description": "List notes by category: all (default), trash, pinned, bookmarked, templates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": {"type": "string", "enum": ["all", "trash", "pinned", "bookmarked", "templates"]},
                    "limit": {"type": "integer", "description": "Max notes shown (default 50)"}
                }
            }
        }),
        json!({
            "name": "stats",
            "description": "Database statistics (counts, cached image count, DB size).",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "create_notebook",
            "description": "Create a notebook. Fails if a notebook with the same title already exists. Pass `parent` to nest it; omit for a root notebook.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string"},
                    "parent": {"type": "string", "description": "Parent notebook name or id"}
                },
                "required": ["title"]
            }
        }),
        json!({
            "name": "create_note",
            "description": "Create a note with a markdown body in a notebook (by name or id). Fails if the notebook does not exist.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {"type": "string"},
                    "notebook": {"type": "string", "description": "Notebook name or id"},
                    "content": {"type": "string", "description": "Markdown body of the note"}
                },
                "required": ["title", "notebook", "content"]
            }
        }),
        json!({
            "name": "add_attachment",
            "description": "Append an attachment to a note. `.md` files are appended as markdown text; other files are stored as attachments and linked.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "attachment": {"type": "string", "description": "Path to the file to attach"},
                    "note": {"type": "string", "description": "Note id or (partial) title"}
                },
                "required": ["attachment", "note"]
            }
        }),
        json!({
            "name": "rename_notebook",
            "description": "Rename a notebook (by name or id). Fails if the new title collides with another notebook.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "notebook": {"type": "string", "description": "Notebook name or id to rename"},
                    "new_title": {"type": "string"}
                },
                "required": ["notebook", "new_title"]
            }
        }),
        json!({
            "name": "rename_note",
            "description": "Rename a note (by id or partial title). Keeps the note's leading heading and first line in sync with the new title.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "note": {"type": "string", "description": "Note id or (partial) title to rename"},
                    "new_title": {"type": "string"}
                },
                "required": ["note", "new_title"]
            }
        }),
    ]
}

fn req_str(args: &Value, key: &str) -> Result<String> {
    match args.get(key).and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Ok(s.to_string()),
        _ => bail!("missing or empty required argument \"{key}\""),
    }
}

fn opt_str(args: &Value, key: &str) -> Result<Option<String>> {
    match args.get(key).and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => Ok(Some(s.to_string())),
        _ => Ok(None),
    }
}

fn opt_bool(args: &Value, key: &str) -> Result<bool> {
    Ok(args.get(key).and_then(Value::as_bool).unwrap_or(false))
}

fn opt_limit(args: &Value) -> usize {
    args.get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n.clamp(1, 1000)) as usize)
        .unwrap_or(DEFAULT_LIMIT)
}

/// Render environment for MCP output: plain text, no colors, no inline
/// images (clients get markdown, not terminal escape codes).
fn plain_env(db_path: &Path) -> Env {
    let config_dir = db_path
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let images_dir = config_dir.join("images");
    Env {
        db_path: db_path.to_path_buf(),
        images_dir: images_dir.clone(),
        cfg: RenderCfg {
            width: 100,
            theme: Theme::Ascii,
            color: false,
            images: ImageCtx {
                enabled: false,
                kitty: false,
                width_cells: 100,
                color: false,
                images_dir,
                backup_files_dir: images::backup_files_dir(&config_dir),
            },
        },
    }
}

fn open_ro(db_path: &Path) -> Result<Db> {
    Db::open(db_path)
        .with_context(|| format!("cannot open UpNote database at {}", db_path.display()))
}

fn open_rw(db_path: &Path) -> Result<Db> {
    Db::open_rw(db_path).with_context(|| {
        format!(
            "cannot open UpNote database for writing at {}",
            db_path.display()
        )
    })
}

/// Short human-readable preview of tool arguments for the status line.
fn summarize_args(args: &Value) -> String {
    match args {
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{k}={}", preview(v)))
                .collect();
            let s = parts.join(", ");
            if s.chars().count() > 120 {
                let head: String = s.chars().take(117).collect();
                format!("{head}...")
            } else {
                s
            }
        }
        _ => String::new(),
    }
}

fn preview(v: &Value) -> String {
    let s = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let flat = s.replace('\n', " ");
    if flat.chars().count() > 40 {
        let head: String = flat.chars().take(37).collect();
        format!("{head}...")
    } else {
        flat
    }
}