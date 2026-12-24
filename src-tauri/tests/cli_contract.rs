//! Real-binary CLI contract tests: `--json` envelopes, exit codes (`0`/`1`/`2`),
//! `--profile` isolation, `doctor`/`status`/`logs`/`debug-bundle`, `dry_run`,
//! `confirm`-gated destructive guards, audit JSONL lines, and zero stdout noise.

use std::fs::{self, File};
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn temp_profile(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pinex-cli-contract-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn run_pinex(profile: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_pinex"))
        .args(["--json", "--profile", profile.to_str().expect("utf8 path")])
        .args(args)
        .output()
        .expect("spawn pinex binary")
}

#[test]
fn cli_json_envelopes_exit_codes_audit_logs_and_debug_bundle() {
    let profile = temp_profile("full");

    // 1. `doctor --json` -> exit 0, single clean JSON envelope, healthy == true.
    let doctor = run_pinex(&profile, &["doctor"]);
    assert_eq!(doctor.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&doctor.stderr));
    let doc_json: Value = serde_json::from_slice(&doctor.stdout)
        .expect("doctor stdout must be a single clean JSON object");
    assert_eq!(doc_json["ok"], true);
    assert_eq!(doc_json["data"]["healthy"], true);
    assert_eq!(doc_json["data"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(doc_json["data"]["checks"].as_array().is_some_and(|a| a.len() >= 5));

    // 2. `status --json` -> exit 0, redacted config, window/tray state, OCR readiness.
    let status = run_pinex(&profile, &["status"]);
    assert_eq!(status.status.code(), Some(0));
    let st_json: Value = serde_json::from_slice(&status.stdout)
        .expect("status stdout must be valid JSON");
    assert_eq!(st_json["ok"], true);
    assert_eq!(st_json["data"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(st_json["data"]["window_tray_state"]["resident_daemon_running"], false);
    assert!(st_json["data"]["ocr"]["native_engine"].is_string());
    assert!(st_json["data"]["config"]["output_format"].is_string());

    // 3. `config set --dry-run` previews without writing config.json.
    let dry = run_pinex(
        &profile,
        &["config", "set", "--jpeg-quality", "84", "--theme", "dark", "--dry-run"],
    );
    assert_eq!(dry.status.code(), Some(0));
    let dry_json: Value = serde_json::from_slice(&dry.stdout).expect("dry run JSON");
    assert_eq!(dry_json["ok"], true);
    assert_eq!(dry_json["data"]["dry_run"], true);
    assert!(!profile.join("config.json").exists(), "dry_run must not write config.json");

    // 4. Domain validation error -> exit 1 + structured error envelope with hint.
    let bad = run_pinex(&profile, &["config", "set", "--jpeg-quality", "0"]);
    assert_eq!(bad.status.code(), Some(1));
    let bad_json: Value = serde_json::from_slice(&bad.stdout).expect("error envelope JSON");
    assert_eq!(bad_json["ok"], false);
    assert_eq!(bad_json["error"]["code"], "INVALID_ARGUMENT");
    assert!(bad_json["error"]["hint"].as_str().is_some_and(|h| !h.is_empty()));

    // 5. Real config mutation -> exit 0, writes config.json, logs target="audit" JSONL entry.
    let set = run_pinex(
        &profile,
        &["config", "set", "--jpeg-quality", "84", "--theme", "dark"],
    );
    assert_eq!(set.status.code(), Some(0));
    let set_json: Value = serde_json::from_slice(&set.stdout).expect("config set JSON");
    assert_eq!(set_json["ok"], true);
    assert_eq!(set_json["data"]["config"]["output"]["jpeg_quality"], 84);
    assert!(profile.join("config.json").is_file());

    // 6. Destructive `history clear` refuses without `--confirm` (exit 1), succeeds with `--confirm`.
    let no_confirm = run_pinex(&profile, &["history", "clear"]);
    assert_eq!(no_confirm.status.code(), Some(1));
    let nc_json: Value = serde_json::from_slice(&no_confirm.stdout).expect("confirm error JSON");
    assert_eq!(nc_json["ok"], false);
    assert_eq!(nc_json["error"]["code"], "CONFIRMATION_REQUIRED");

    let confirmed = run_pinex(&profile, &["history", "clear", "--confirm"]);
    assert_eq!(confirmed.status.code(), Some(0));
    let cf_json: Value = serde_json::from_slice(&confirmed.stdout).expect("confirm ok JSON");
    assert_eq!(cf_json["ok"], true);
    assert_eq!(cf_json["data"]["cleared"], true);

    // 7. `logs --lines 50` returns parsed daily JSONL lines including `target: "audit"`.
    let logs = run_pinex(&profile, &["logs", "--lines", "50"]);
    assert_eq!(logs.status.code(), Some(0));
    let logs_json: Value = serde_json::from_slice(&logs.stdout).expect("logs JSON");
    assert_eq!(logs_json["ok"], true);
    let lines = logs_json["data"]["lines"].as_array().expect("lines array");
    let has_config_audit = lines.iter().any(|line| {
        line["target"] == "audit"
            && line["fields"]["action"] == "update_config"
            && line["fields"]["source"] == "cli"
    });
    assert!(has_config_audit, "missing CLI update_config audit line: {logs_json}");
    let has_history_audit = lines.iter().any(|line| {
        line["target"] == "audit"
            && line["fields"]["action"] == "clear_history"
            && line["fields"]["source"] == "cli"
    });
    assert!(has_history_audit, "missing CLI clear_history audit line: {logs_json}");

    // 8. `debug-bundle --out <zip>` produces a readable zip containing redacted artifacts.
    let bundle_path = profile.join("bundle.zip");
    let bundle = run_pinex(
        &profile,
        &["debug-bundle", "--out", bundle_path.to_str().expect("bundle path")],
    );
    assert_eq!(bundle.status.code(), Some(0));
    let bundle_json: Value = serde_json::from_slice(&bundle.stdout).expect("bundle JSON");
    assert_eq!(bundle_json["ok"], true);
    assert!(bundle_path.is_file());
    let mut archive = zip::ZipArchive::new(File::open(&bundle_path).expect("open zip"))
        .expect("parse bundle zip");
    let mut entry_names: Vec<String> = Vec::new();
    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).expect("zip entry");
        entry_names.push(entry.name().expect("entry name").into_owned());
    }
    for required in ["version.json", "doctor.json", "status.json", "config.redacted.json"] {
        assert!(
            entry_names.iter().any(|n| n == required),
            "missing {required} in debug bundle: {entry_names:?}"
        );
    }

    // 9. Usage error keeps clap exit code 2.
    let bad_usage = Command::new(env!("CARGO_BIN_EXE_pinex"))
        .args(["--profile", profile.to_str().expect("utf8 path"), "--nonexistent-flag"])
        .output()
        .expect("spawn invalid flag");
    assert_eq!(bad_usage.status.code(), Some(2));

    // 10. `mcp --print-config` prints copy-paste mcpServers JSON (when mcp feature enabled).
    #[cfg(feature = "mcp")]
    {
        let print_cfg = Command::new(env!("CARGO_BIN_EXE_pinex"))
            .args([
                "--profile",
                profile.to_str().expect("utf8 path"),
                "mcp",
                "--print-config",
            ])
            .output()
            .expect("spawn mcp --print-config");
        assert_eq!(print_cfg.status.code(), Some(0));
        let mcp_json: Value = serde_json::from_slice(&print_cfg.stdout)
            .expect("mcp --print-config must output pure JSON");
        assert!(mcp_json["mcpServers"]["pinex"]["command"].is_string());
        assert_eq!(mcp_json["mcpServers"]["pinex"]["args"], serde_json::json!(["mcp"]));
    }

    let _ = fs::remove_dir_all(&profile);
}
