//! Black-box checks for the compiled `clush` binary.

use std::path::PathBuf;
use std::process::Command;

use clush::util::random_hex;
use serde_json::Value;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_clush")
}

fn temp_home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "clush-cli-{tag}-{}-{}",
        std::process::id(),
        random_hex(6)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn help_and_version() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        help.split_once("Usage:").unwrap().0.trim(),
        env!("CARGO_PKG_DESCRIPTION")
    );
    for needle in [
        "tui",
        "start",
        "stop",
        "status",
        "sub",
        "node",
        "rules",
        "geo",
        "test",
        "tun",
        "system-proxy",
        "env",
        "shell-hook",
        "logs",
        "doctor",
        "core",
    ] {
        assert!(help.contains(needle), "missing `{needle}` in help:\n{help}");
    }
    let flat = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for alias in [
        "subscription, subscriptions, subs",
        "nodes",
        "kernel",
        "rule, overrides",
        "geodata",
        "speedtest, delay",
        "sysproxy, sys-proxy",
    ] {
        assert!(
            flat.contains(alias),
            "alias `{alias}` not visible in help:\n{help}"
        );
    }
    assert!(help.contains("EXAMPLES:"), "examples missing from --help");
    let out = Command::new(bin()).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("clush"));
}

#[test]
fn status_json_on_fresh_home() {
    let home = temp_home("status");
    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "status", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["running"], Value::Bool(false));
    assert_eq!(value["mixed_port"], Value::from(7890));
    assert_eq!(value["mode"], Value::from("rule"));
    assert!(value["active_subscription"].is_null());
    assert!(home.join("config.toml").is_file());
    // A generated secret must exist so the local controller is never unauthenticated.
    let config = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(config.contains("secret = \""));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn status_json_does_not_publish_stale_credentials() {
    let home = temp_home("redact");
    let engine = clush::Engine::new(&home, None).unwrap();
    let state = clush::core::make_state(
        -1,
        false,
        "localhost:9090",
        "private-bearer",
        std::path::Path::new("/bin/mihomo"),
        &engine.paths.runtime_config(),
        "",
    );
    clush::core::save_state(&engine.paths, &state).unwrap();
    let out = Command::new(bin())
        .arg("--home")
        .arg(&home)
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["stale_state"]["pid"], -1);
    assert!(!value.to_string().contains("private-bearer"));
    assert_eq!(
        engine.stored_state().unwrap().unwrap().secret,
        "private-bearer"
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn shell_hook_and_env_scripts() {
    let home = temp_home("env");
    let out = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "shell-hook",
            "--shell",
            "bash",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let hook = String::from_utf8_lossy(&out.stdout);
    assert!(hook.contains("proxy.env"));
    assert!(hook.contains(home.to_str().unwrap()));

    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "env", "--shell", "fish"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let env = String::from_utf8_lossy(&out.stdout);
    assert!(env.contains("set -e http_proxy"));
    assert!(env.contains("set -e HTTPS_PROXY"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn doctor_json_reports_findings_and_exit_code() {
    let home = temp_home("doctor");
    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "doctor", "--json"])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    let checks = value["checks"].as_array().unwrap();
    let names: Vec<&str> = checks.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"config"));
    assert!(names.contains(&"core"));
    assert!(names.contains(&"ports"));
    assert!(names.contains(&"tun"));
    assert!(names.contains(&"system proxy"));
    // On a machine without mihomo, doctor must exit non-zero; with mihomo it is OK.
    if !value["ok"].as_bool().unwrap() {
        assert!(!out.status.success());
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn commands_fail_cleanly_without_state() {
    let home = temp_home("errors");
    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "stop"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("not running"));

    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "node", "list"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("core is not running"));

    let out = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "--core",
            "/definitely/not/a/core",
            "start",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("does not exist") || err.contains("no active subscription"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn tun_change_rejects_a_broken_plan_before_writing() {
    let home = temp_home("tun-rollback");
    let engine = clush::Engine::new(&home, None).unwrap();
    let source = home.join("nodes.txt");
    std::fs::write(&source, "socks5://localhost:1080#test").unwrap();
    let sub = engine
        .add_subscription(None, &format!("file://{}", source.display()), false)
        .unwrap();
    let runtime = std::fs::read(engine.paths.runtime_config()).unwrap();
    std::fs::write(engine.paths.snapshot(&sub.id), "proxies: [").unwrap();
    let out = Command::new(bin())
        .arg("--home")
        .arg(&home)
        .args(["tun", "on"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!engine.config().unwrap().tun.enable);
    assert_eq!(
        std::fs::read(engine.paths.runtime_config()).unwrap(),
        runtime
    );
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn update_all_rejects_broken_or_unsafe_metadata() {
    let home = temp_home("bad-metadata");
    for contents in [
        "invalid toml [",
        "[[subscriptions]]\nid = '../runtime/config'\nname = 'x'\nurl = 'file:///missing'",
    ] {
        std::fs::write(home.join("subscriptions.toml"), contents).unwrap();
        let out = Command::new(bin())
            .arg("--home")
            .arg(&home)
            .args(["sub", "update", "--all"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("subscriptions.toml"));
    }
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn sub_rejects_bad_url_without_side_effects() {
    let home = temp_home("badurl");
    let out = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "sub",
            "add",
            "not-a-url",
            "--name",
            "Bad",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "sub", "list", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value.as_array().unwrap().len(), 0);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn sub_add_derives_or_uses_explicit_name() {
    let home = temp_home("subadd");
    let fixture = home.join("my-provider.yaml");
    std::fs::write(
        &fixture,
        r#"proxies:
  - name: "n1"
    type: ss
    server: 127.0.0.1
    port: 1
    cipher: aes-128-gcm
    password: x
proxy-groups:
  - name: "Proxy"
    type: select
    proxies: ["n1", "DIRECT"]
rules:
  - MATCH,Proxy
"#,
    )
    .unwrap();
    let url = format!("file://{}", fixture.display());

    // URL-only form derives the display name from the file stem.
    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "sub", "add", &url])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("my-provider"), "{stdout}");

    // Explicit name + --use activates the new subscription.
    let out = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "sub",
            "add",
            &url,
            "--name",
            "Primary",
            "--use",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "sub", "list", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let list: Value = serde_json::from_slice(&out.stdout).unwrap();
    let items = list.as_array().unwrap();
    assert_eq!(items.len(), 2);
    let names: Vec<&str> = items.iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"my-provider"), "{names:?}");
    assert!(names.contains(&"Primary"), "{names:?}");
    let primary = items.iter().find(|i| i["name"] == "Primary").unwrap();
    assert_eq!(primary["active"], Value::Bool(true));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn node_use_help_and_index_requires_group() {
    let out = Command::new(bin())
        .args(["node", "use", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(help.contains("--group <GROUP>"), "{help}");
    assert!(help.contains("--index <N>"), "{help}");
    assert!(help.contains("node use [OPTIONS] <NODE>"), "{help}");
    assert!(
        help.contains("node use --group <GROUP> --index <N>"),
        "{help}"
    );
    assert!(!help.contains("[NODE] [NODE]"), "{help}");

    let out = Command::new(bin())
        .args(["node", "use", "--index", "2"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--group <GROUP>"), "{err}");

    let out = Command::new(bin())
        .args(["node", "use", "-g", "Proxy", "--index", "0"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("at least 1"));
}

#[test]
fn json_outputs_are_consistent_for_state_commands() {
    let home = temp_home("jsonflags");
    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "mode", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mode: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(mode["mode"], "rule");
    assert_eq!(mode["running"], false);

    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "tun", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tun: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(tun["desired"], false);
    assert_eq!(tun["running"], false);
    assert!(tun["active"].is_null());
    assert_eq!(tun["stack"], "mixed");

    // `tun on --json` without a running core only persists the preference.
    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "tun", "on", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tun: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(tun["desired"], true);
    assert_eq!(tun["restarted"], false);
    assert_eq!(tun["running"], false);

    let out = Command::new(bin())
        .args(["--home", home.to_str().unwrap(), "system-proxy", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let sp: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(sp["desired"], false);
    assert_eq!(sp["active"], false);
    assert_eq!(sp["backend"], "env");

    let out = Command::new(bin())
        .args([
            "--home",
            home.to_str().unwrap(),
            "--core",
            "/bin/sh",
            "core",
            "path",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path: Value = serde_json::from_slice(&out.stdout).unwrap();
    let expected = std::fs::canonicalize("/bin/sh").unwrap();
    assert_eq!(path["path"].as_str().unwrap(), expected.to_str().unwrap());
    let _ = std::fs::remove_dir_all(&home);
}

fn run_cli(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(bin())
        .arg("--home")
        .arg(home)
        .args(args)
        .output()
        .unwrap()
}

fn group_members<'a>(runtime: &'a serde_yaml::Value, name: &str) -> Vec<&'a str> {
    runtime["proxy-groups"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|g| g["name"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("group `{name}` missing"))["proxies"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect()
}

#[test]
fn node_masks_are_non_destructive_and_persist() {
    let home = temp_home("mask");
    let source = home.join("source.yaml");
    std::fs::write(
        &source,
        r#"
proxies:
  - name: n1
    type: ss
    server: 127.0.0.1
    port: 1
    cipher: aes-128-gcm
    password: x
  - name: n2
    type: ss
    server: 127.0.0.1
    port: 2
    cipher: aes-128-gcm
    password: x
proxy-groups:
  - name: Proxy
    type: select
    proxies: [n1, n2, DIRECT]
  - name: Auto
    type: url-test
    include-all-proxies: true
    url: http://www.gstatic.com/generate_204
    interval: 300
rules:
  - MATCH,Proxy
"#,
    )
    .unwrap();
    let url = format!("file://{}", source.display());
    let out = run_cli(&home, &["sub", "add", "--name", "Test", "--use", &url]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = run_cli(&home, &["node", "mask", "n2", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let outcome: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(outcome["masked"], 1);
    assert_eq!(outcome["changed"], true);
    assert_eq!(outcome["active"], true);

    let runtime: serde_yaml::Value =
        serde_yaml::from_str(&std::fs::read_to_string(home.join("runtime/config.yaml")).unwrap())
            .unwrap();
    let proxies: Vec<&str> = runtime["proxies"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert_eq!(proxies, vec!["n1", "n2"]);
    assert_eq!(group_members(&runtime, "Proxy"), vec!["n1", "DIRECT"]);
    let global = group_members(&runtime, "GLOBAL");
    assert!(global.contains(&"n1"));
    assert!(!global.contains(&"n2"));
    let auto = runtime["proxy-groups"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|g| g["name"].as_str() == Some("Auto"))
        .unwrap();
    assert!(auto["exclude-filter"].as_str().unwrap().contains("n2"));

    let out = run_cli(&home, &["node", "masked", "--json"]);
    assert!(out.status.success());
    let masked: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(masked["masked"], serde_json::json!(["n2"]));

    // Masks persist across subscription updates.
    let out = run_cli(&home, &["sub", "update", "Test"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let runtime: serde_yaml::Value =
        serde_yaml::from_str(&std::fs::read_to_string(home.join("runtime/config.yaml")).unwrap())
            .unwrap();
    assert_eq!(group_members(&runtime, "Proxy"), vec!["n1", "DIRECT"]);

    let out = run_cli(&home, &["node", "unmask", "n2", "--json"]);
    assert!(out.status.success());
    let outcome: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(outcome["masked"], 0);
    assert_eq!(outcome["changed"], true);
    let runtime: serde_yaml::Value =
        serde_yaml::from_str(&std::fs::read_to_string(home.join("runtime/config.yaml")).unwrap())
            .unwrap();
    assert_eq!(group_members(&runtime, "Proxy"), vec!["n1", "n2", "DIRECT"]);

    assert!(
        run_cli(&home, &["node", "mask", "n1", "n2"])
            .status
            .success()
    );
    let out = run_cli(&home, &["node", "unmask", "--all", "--json"]);
    assert!(out.status.success());
    let outcome: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(outcome["masked"], 0);

    // Deleting the subscription cleans up its mask list.
    assert!(run_cli(&home, &["node", "mask", "n1"]).status.success());
    assert!(run_cli(&home, &["sub", "remove", "Test"]).status.success());
    let paths = clush::config::Paths::new(&home);
    let ov = clush::node_overrides::NodeOverrides::load(&paths).unwrap();
    assert!(ov.masks.is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn auto_update_is_per_subscription_and_manual_update_all_preserves_settings() {
    let home = temp_home("auto");
    let source = home.join("nodes.txt");
    let url = format!("file://{}", source.display());
    std::fs::write(&source, "socks5://localhost:1080#before").unwrap();
    let invoke = |args: &[&str]| {
        Command::new(bin())
            .arg("--home")
            .arg(&home)
            .arg("sub")
            .args(args)
            .output()
            .unwrap()
    };
    let run = |args: &[&str]| {
        let output = invoke(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let read = |args: &[&str]| serde_json::from_slice::<Value>(&run(args)).unwrap();
    run(&["add", "--name", "A", &url]);
    run(&["add", "--name", "B", &url, "--at", "03:05"]);
    let before = read(&["list", "--json"]);
    assert_eq!(before[0]["auto_update"]["enabled"], false);
    assert_eq!(before[1]["auto_update"]["daily_at"], "03:05");
    let b = read(&["auto", "off", "B", "--json"]);
    assert_eq!(b["auto_update"]["enabled"], false);
    assert_eq!(b["core_running"], false);
    assert!(b.get("url").is_none());
    assert_eq!(
        read(&["auto", "on", "B", "--json"])["auto_update"],
        before[1]["auto_update"]
    );
    run(&["auto", "on", "--interval", "45"]);
    assert_eq!(
        read(&["auto", "--json"])["auto_update"]["interval_minutes"],
        45
    );
    run(&["auto", "off"]);
    for args in [
        &["auto", "on", "B", "--at", "24:01"][..],
        &["auto", "on", "--interval", "0"],
        &["auto", "on", "--interval", "1", "--at", "09:10"],
        &["auto", "on", "--all"],
        &["auto", "status", "--at", "09:10"],
        &["auto", "off", "--interval", "45"],
        &["auto", "on", "missing"],
    ] {
        assert!(!invoke(args).status.success(), "{args:?}");
    }
    run(&["rename", "B", "Second"]);
    let settings = read(&["list", "--json"]);
    assert_eq!(settings[0]["auto_update"]["enabled"], false);
    assert_eq!(settings[0]["auto_update"]["interval_minutes"], 45);
    assert_eq!(settings[1]["auto_update"], before[1]["auto_update"]);
    assert_eq!(settings[1]["updated_at"], before[1]["updated_at"]);
    std::fs::write(&source, "socks5://localhost:1080#after").unwrap();
    run(&["update", "--all"]);
    for (idx, name) in ["A", "Second"].iter().enumerate() {
        let sub = read(&["show", name, "--json"]);
        assert_eq!(sub["auto_update"], settings[idx]["auto_update"]);
        let snapshot = std::fs::read_to_string(sub["snapshot_path"].as_str().unwrap()).unwrap();
        assert!(snapshot.contains("after"));
    }
    std::fs::remove_dir_all(home).unwrap();
}
