//! Real-binary MCP contract test: spawns the compiled `pinex` binary in an isolated
//! `--profile` directory and speaks newline-delimited JSON-RPC over stdio, verifying
//! `initialize`, `serverInfo`, `instructions`, `tools/list`, annotations, `tools/call`,
//! `dry_run`, `confirm: true` destructive guards, audit JSONL logs, and zero stdout noise.
#![cfg(feature = "mcp")]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn temp_profile(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pinex-mcp-contract-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn mcp_stdio_initialize_lists_annotated_tools_and_executes_calls_cleanly() {
    let profile = temp_profile("stdio");
    let mut child = Command::new(env!("CARGO_BIN_EXE_pinex"))
        .args(["--profile", profile.to_str().expect("utf8 path"), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn pinex mcp");

    let mut stdin = child.stdin.take().expect("mcp stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("mcp stdout"));

    let mut send = |msg: Value| {
        writeln!(stdin, "{msg}").expect("write json-rpc frame");
        stdin.flush().expect("flush json-rpc frame");
    };
    let mut recv = || -> Value {
        let mut line = String::new();
        let n = stdout.read_line(&mut line).expect("read json-rpc line");
        assert!(n > 0, "MCP server closed stdout unexpectedly");
        serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("stdout must carry only JSON-RPC frames, got {line:?}: {e}"))
    };

    // 1. `initialize` handshake verifies serverInfo (`pinex` + crate version) & instructions.
    send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "pinex-contract-test", "version": "1.0" }
        }
    }));
    let init = recv();
    assert_eq!(init["result"]["serverInfo"]["name"], "pinex", "{init}");
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION"),
        "{init}"
    );
    assert!(
        init["result"]["instructions"]
            .as_str()
            .is_some_and(|s| s.contains("doctor") && s.contains("dry_run")),
        "missing server instructions: {init}"
    );
    send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));

    // 2. `tools/list` verifies every declared tool and its safety annotations.
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let list = recv();
    let tools = list["result"]["tools"]
        .as_array()
        .expect("tools array in tools/list");
    let names: Vec<&str> = tools
        .iter()
        .map(|t| t["name"].as_str().expect("tool name"))
        .collect();
    for expected in [
        "doctor",
        "status",
        "tail_logs",
        "create_debug_bundle",
        "get_config",
        "update_config",
        "list_history",
        "clear_history",
        "ocr_status",
        "recognize_image",
        "list_pins",
        "update_status",
    ] {
        assert!(
            names.contains(&expected),
            "missing expected MCP tool '{expected}': {names:?}"
        );
    }

    let doc_tool = tools.iter().find(|t| t["name"] == "doctor").unwrap();
    assert_eq!(doc_tool["annotations"]["readOnlyHint"], true);

    let update_cfg_tool = tools.iter().find(|t| t["name"] == "update_config").unwrap();
    assert_eq!(update_cfg_tool["annotations"]["readOnlyHint"], false);
    assert_eq!(update_cfg_tool["annotations"]["destructiveHint"], false);
    assert!(update_cfg_tool["inputSchema"]["properties"]["dry_run"].is_object());

    let clear_hist_tool = tools.iter().find(|t| t["name"] == "clear_history").unwrap();
    assert_eq!(clear_hist_tool["annotations"]["readOnlyHint"], false);
    assert_eq!(clear_hist_tool["annotations"]["destructiveHint"], true);
    assert!(clear_hist_tool["inputSchema"]["properties"]["confirm"].is_object());

    // 3. Read-only calls: `doctor`, `status`, `get_config`, `ocr_status`, `update_status`, `list_pins`.
    send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"doctor","arguments":{}}}));
    let doc_res = recv();
    assert_eq!(doc_res["result"]["structuredContent"]["ok"], true, "{doc_res}");
    assert_eq!(doc_res["result"]["structuredContent"]["data"]["healthy"], true);

    send(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"status","arguments":{}}}));
    let st_res = recv();
    assert_eq!(st_res["result"]["structuredContent"]["ok"], true, "{st_res}");
    assert_eq!(
        st_res["result"]["structuredContent"]["data"]["version"],
        env!("CARGO_PKG_VERSION")
    );

    send(json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"ocr_status","arguments":{}}}));
    assert_eq!(recv()["result"]["structuredContent"]["ok"], true);

    send(json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"update_status","arguments":{}}}));
    assert_eq!(recv()["result"]["structuredContent"]["ok"], true);

    send(json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_pins","arguments":{}}}));
    assert_eq!(recv()["result"]["structuredContent"]["ok"], true);

    send(json!({"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"get_config","arguments":{}}}));
    let get_cfg_res = recv();
    assert_eq!(get_cfg_res["result"]["structuredContent"]["ok"], true, "{get_cfg_res}");

    send(json!({"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"list_history","arguments":{"limit":10}}}));
    let list_hist_res = recv();
    assert_eq!(list_hist_res["result"]["structuredContent"]["ok"], true, "{list_hist_res}");

    let sample_png = profile.join("sample.png");
    let solid = pinex_core::image_buf::RgbaBuffer::new_solid(64, 64, [255, 255, 255, 255])
        .expect("solid image");
    fs::write(&sample_png, solid.encode_png().expect("encode png")).expect("write png");
    send(json!({
        "jsonrpc": "2.0",
        "id": 17,
        "method": "tools/call",
        "params": {
            "name": "recognize_image",
            "arguments": { "image": sample_png.to_str().expect("png path"), "detect_qr": true }
        }
    }));
    let ocr_res = recv();
    assert_eq!(ocr_res["result"]["structuredContent"]["ok"], true, "{ocr_res}");
    assert_eq!(ocr_res["result"]["structuredContent"]["data"]["width"], 64);

    // 4. `update_config` with `dry_run: true` must not write `config.json`.
    send(json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {
            "name": "update_config",
            "arguments": { "jpeg_quality": 87, "theme": "dark", "dry_run": true }
        }
    }));
    let dry = recv();
    assert_eq!(dry["result"]["structuredContent"]["ok"], true, "{dry}");
    assert_eq!(dry["result"]["structuredContent"]["data"]["dry_run"], true);
    assert!(!profile.join("config.json").exists());

    // 5. Real `update_config` persists and emits MCP audit log; invalid value returns structured error (`isError: true`).
    send(json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": {
            "name": "update_config",
            "arguments": { "jpeg_quality": 87, "theme": "dark" }
        }
    }));
    let updated = recv();
    assert_eq!(updated["result"]["structuredContent"]["ok"], true, "{updated}");
    assert!(profile.join("config.json").is_file());

    send(json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "update_config",
            "arguments": { "jpeg_quality": 0 }
        }
    }));
    let invalid = recv();
    assert_eq!(invalid["result"]["isError"], true, "{invalid}");
    assert_eq!(
        invalid["result"]["structuredContent"]["error"]["code"],
        "INVALID_ARGUMENT"
    );
    assert!(invalid["result"]["structuredContent"]["error"]["hint"].is_string());

    // 6. Destructive `clear_history` refuses without `confirm: true`, succeeds with `confirm: true`.
    send(json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": { "name": "clear_history", "arguments": {} }
    }));
    let refused = recv();
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert_eq!(
        refused["result"]["structuredContent"]["error"]["code"],
        "CONFIRMATION_REQUIRED"
    );

    send(json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "tools/call",
        "params": { "name": "clear_history", "arguments": { "confirm": true } }
    }));
    let cleared = recv();
    assert_eq!(cleared["result"]["structuredContent"]["ok"], true, "{cleared}");

    // 7. `create_debug_bundle` writes zip cleanly.
    let bundle_path = profile.join("mcp-bundle.zip");
    send(json!({
        "jsonrpc": "2.0",
        "id": 13,
        "method": "tools/call",
        "params": {
            "name": "create_debug_bundle",
            "arguments": { "out": bundle_path.to_str().expect("bundle path") }
        }
    }));
    let bundle_res = recv();
    assert_eq!(bundle_res["result"]["structuredContent"]["ok"], true, "{bundle_res}");
    assert!(bundle_path.is_file());

    // 8. `tail_logs` succeeds cleanly over stdio.
    send(json!({
        "jsonrpc": "2.0",
        "id": 14,
        "method": "tools/call",
        "params": { "name": "tail_logs", "arguments": { "lines": 20 } }
    }));
    let logs_res = recv();
    assert_eq!(logs_res["result"]["structuredContent"]["ok"], true, "{logs_res}");
    assert!(logs_res["result"]["structuredContent"]["data"]["lines"].is_array());

    // Close stdin so MCP server exits cleanly and flushes WorkerGuard logs.
    drop(stdin);
    let exit_status = child.wait().expect("wait mcp exit");
    assert!(exit_status.success(), "mcp server exited with {exit_status}");

    // Verify audit JSONL entry with `source: "mcp"` was flushed to `<profile>/logs/`.
    let log_dir = profile.join("logs");
    let mut found_mcp_audit = false;
    if let Ok(entries) = fs::read_dir(&log_dir) {
        for entry in entries.flatten() {
            if let Ok(text) = fs::read_to_string(entry.path()) {
                for line in text.lines() {
                    if let Ok(val) = serde_json::from_str::<Value>(line)
                        && val["target"] == "audit"
                        && val["fields"]["source"] == "mcp"
                        && val["fields"]["action"] == "update_config"
                    {
                        found_mcp_audit = true;
                    }
                }
            }
        }
    }
    assert!(found_mcp_audit, "expected flushed MCP audit JSONL entry in {}", log_dir.display());

    let _ = fs::remove_dir_all(&profile);
}
