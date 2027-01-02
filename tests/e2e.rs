//! End-to-end tests. The lifecycle test runs a real mihomo process when one is
//! installed on PATH and is skipped otherwise; all other tests are hermetic.

mod common;

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::anyhow;
use clush::api::{ApiClient, ApiError, DelayOutcome};
use clush::config::ProxyMode;
use clush::core::CoreState;
use clush::engine::TestOptions;
use clush::geo::GeoTarget;
use clush::overrides::OverrideMode;
use clush::system_proxy::ShellKind;
use common::{
    MockResponse, MockServer, TestEnv, core_available, fake_geoip_dat, fake_mmdb,
    sample_subscription,
};

#[test]
fn controller_preserves_status_deadlines_and_encoded_components() {
    let server = MockServer::start(|req| match req.path_only() {
        "/version" => {
            std::thread::sleep(Duration::from_millis(200));
            MockResponse::text(r#"{"version":"late"}"#)
        }
        "/configs" => MockResponse::new(302, Vec::new()).header("Location", "/version"),
        "/proxies" => MockResponse::new(
            403,
            serde_json::json!({"message": format!("bad\n\u{1b}{}", "长".repeat(400))}).to_string(),
        ),
        "/proxies/slow/delay" => MockResponse::new(504, vec![0xff; 16_384]),
        _ => MockResponse::text(r#"{"delay":17}"#),
    });
    let client = ApiClient::new(&server.url(""), "test-secret");
    assert!(matches!(
        client.configs(),
        Err(ApiError::Http { status: 302, .. })
    ));
    assert_eq!(server.request_count("/version"), 0);
    let ApiError::Http { status, message } = client.proxies().unwrap_err() else {
        panic!("expected controller rejection");
    };
    assert_eq!(status, 403);
    assert_eq!(message.chars().count(), 300);
    assert!(!message.chars().any(char::is_control));
    let url = "https://example.org/?x=1&y=2";
    assert_eq!(client.delay("slow", url, 500), DelayOutcome::Timeout);
    assert_eq!(
        client.delay("A/B #中", url, 500),
        DelayOutcome::Ok { delay_ms: 17 }
    );
    let requests = server.requests();
    let last = requests.last().unwrap();
    assert_eq!(last.header("authorization"), Some("Bearer test-secret"));
    assert_eq!(
        last.target,
        "/proxies/A%2FB%20%23%E4%B8%AD/delay?timeout=500&url=https%3A%2F%2Fexample.org%2F%3Fx%3D1%26y%3D2"
    );
    let quick = client.with_timeout(Duration::from_millis(50));
    assert!(matches!(quick.version(), Err(ApiError::Timeout)));
}

#[test]
fn full_lifecycle_with_real_core() {
    if !core_available() {
        eprintln!("skipping: mihomo is not installed on PATH");
        return;
    }
    let updated = Arc::new(AtomicBool::new(false));
    let updated_handler = updated.clone();
    let server = MockServer::start(move |req| match req.path_only() {
        "/sub.yaml" => {
            MockResponse::text(sample_subscription(updated_handler.load(Ordering::SeqCst)))
        }
        "/sub2.yaml" => MockResponse::text(sample_subscription(false)),
        "/rejected.yaml" => MockResponse::text(
            sample_subscription(true).replace("MATCH,Proxy", "MATCH,MISSING_GROUP"),
        ),
        "/generate_204" => MockResponse::new(204, Vec::new()),
        "/geoip.dat" => MockResponse::ok(fake_geoip_dat(4096)),
        "/geosite.dat" => MockResponse::ok(fake_geoip_dat(4096)),
        "/country.mmdb" => MockResponse::ok(fake_mmdb(2048)),
        "/asn.mmdb" => MockResponse::ok(fake_mmdb(2048)),
        "/bad.dat" => MockResponse::text("<html>not a geo database</html>".repeat(80)),
        _ => MockResponse::new(404, b"not found".to_vec()),
    });

    let env = TestEnv::new();
    env.point_geo_to(&server);
    let paths = env.engine.paths.clone();

    // --- Add subscription (HTTP download + validation) ---------------------
    let primary = env
        .engine
        .add_subscription(Some("Primary"), &server.url("/sub.yaml"), false)
        .expect("add subscription");
    assert_eq!(primary.name, "Primary");
    assert!(paths.snapshot(&primary.id).is_file());
    {
        let meta = env.engine.subscriptions().unwrap();
        assert_eq!(meta.active.as_deref(), Some(primary.id.as_str()));
        assert_eq!(meta.subscriptions.len(), 1);
    }
    let download_req = server
        .requests()
        .into_iter()
        .find(|r| r.path_only() == "/sub.yaml")
        .expect("subscription request recorded");
    assert_eq!(download_req.method, "GET");
    assert_eq!(download_req.header("user-agent"), Some("clash.meta"));

    // --- Rule overrides before starting ------------------------------------
    let plan = env.engine.current_plan().unwrap().unwrap().1;
    assert_eq!(plan.total_rules, 2);
    assert_eq!(plan.groups, vec!["Proxy"]);
    env.engine.add_rule("DOMAIN,ads.test,REJECT").unwrap();
    let plan = env.engine.current_plan().unwrap().unwrap().1;
    assert_eq!(plan.total_rules, 3);
    assert_eq!(plan.override_rules, 1);
    assert_eq!(plan.override_mode_applied, "prepend");
    env.engine.set_overrides_mode(OverrideMode::Append).unwrap();
    let plan = env.engine.current_plan().unwrap().unwrap().1;
    assert_eq!(plan.override_mode_applied, "append");
    assert_eq!(plan.total_rules, 3);
    env.engine
        .set_overrides_mode(OverrideMode::Prepend)
        .unwrap();

    // --- Start core, idempotency and status --------------------------------
    let started = env.engine.start_core().expect("start core");
    assert!(!started.already_running);
    let first_pid = started.state.pid;
    assert!(first_pid > 1);
    // A copied state file must not give a different home control over this core.
    let other = TestEnv::new();
    clush::core::save_state(&other.engine.paths, &started.state).unwrap();
    let foreign_is_live = other.engine.live_core_state().is_some();
    clush::core::remove_state(&other.engine.paths);
    assert!(!foreign_is_live);
    for start_ticks in [0, started.state.start_ticks + 1] {
        let mut stale = started.state.clone();
        stale.start_ticks = start_ticks;
        assert!(!clush::core::state_matches_process(&stale));
    }
    assert!(paths.core_log().is_file());
    let again = env.engine.start_core().unwrap();
    assert!(again.already_running);
    assert_eq!(again.state.pid, first_pid);

    let st = env.engine.status(true).unwrap();
    assert!(st.running);
    assert_eq!(st.mode, ProxyMode::Rule);
    assert_eq!(
        st.active_subscription.as_ref().map(|s| s.id.as_str()),
        Some(primary.id.as_str())
    );
    assert_eq!(
        st.api_version.as_deref(),
        Some(started.version.version.as_str())
    );
    assert_eq!(st.active_tun, Some(false));
    let output = Command::new(env!("CARGO_BIN_EXE_clush"))
        .arg("--home")
        .arg(&env.home)
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["state"]["secret"], "");
    assert!(!json.to_string().contains(&started.state.secret));

    // Parallel validations must not unlink one another's input or change the runtime.
    let runtime = std::fs::read(paths.runtime_config()).unwrap();
    std::thread::scope(|scope| {
        let other = scope.spawn(|| env.engine.validate_current());
        env.engine.validate_current().unwrap();
        other.join().unwrap().unwrap();
    });
    assert_eq!(std::fs::read(paths.runtime_config()).unwrap(), runtime);
    assert!(
        std::fs::read_dir(paths.runtime_dir())
            .unwrap()
            .all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("validate-")
            })
    );

    // --- Groups / nodes / delay tests / selection --------------------------
    let groups = env.engine.groups().unwrap();
    let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, vec!["Proxy", "GLOBAL"]);
    let proxy = groups.iter().find(|g| g.name == "Proxy").unwrap();
    let node_names: Vec<&str> = proxy.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(node_names, vec!["local-ss", "DIRECT"]);
    assert_eq!(
        env.engine.default_test_group(&groups).as_deref(),
        Some("Proxy")
    );

    let opts = TestOptions {
        url: server.url("/generate_204"),
        timeout_ms: 1500,
        concurrency: 2,
    };
    let seen = std::cell::RefCell::new(Vec::new());
    let results = env
        .engine
        .test_targets(
            &["DIRECT".to_string(), "local-ss".to_string()],
            &opts,
            |_i, name, outcome| seen.borrow_mut().push((name.to_string(), outcome.clone())),
        )
        .unwrap();
    assert_eq!(results.len(), 2);
    assert!(
        matches!(results[0].1, DelayOutcome::Ok { .. }),
        "DIRECT: {:?}",
        results[0]
    );
    assert!(
        !matches!(results[1].1, DelayOutcome::Ok { .. }),
        "local-ss must fail"
    );
    assert_eq!(seen.borrow().len(), 2);
    assert_eq!(results[0].0, "DIRECT");
    assert_eq!(results[1].0, "local-ss");
    let invalid = TestOptions {
        timeout_ms: u64::MAX,
        ..opts.clone()
    };
    assert!(
        env.engine
            .test_targets(&["DIRECT".into()], &invalid, |_, _, _| {})
            .is_err()
    );
    assert!(server.request_count("/generate_204") >= 1);

    let msg = env
        .engine
        .select_node(Some("Proxy"), "DIRECT", None)
        .unwrap();
    assert!(msg.contains("DIRECT"));
    let groups = env.engine.groups().unwrap();
    assert_eq!(groups[0].now.as_deref(), Some("DIRECT"));
    // Numeric selection: index 1 is local-ss, then back to DIRECT by index 2.
    // Index 0 is rejected instead of silently selecting the first node.
    assert!(env.engine.select_node(Some("Proxy"), "", Some(0)).is_err());
    env.engine.select_node(Some("Proxy"), "", Some(1)).unwrap();
    assert_eq!(
        env.engine.groups().unwrap()[0].now.as_deref(),
        Some("local-ss")
    );
    env.engine.select_node(Some("Proxy"), "", Some(2)).unwrap();
    assert_eq!(
        env.engine.groups().unwrap()[0].now.as_deref(),
        Some("DIRECT")
    );
    // Without --group, a node unique to a non-GLOBAL group resolves there
    // (GLOBAL duplicates every node and is only a fallback).
    env.engine.select_node(None, "DIRECT", None).unwrap();
    assert_eq!(
        env.engine.groups().unwrap()[0].now.as_deref(),
        Some("DIRECT")
    );

    // --- Mode switching -----------------------------------------------------
    env.engine.set_mode(ProxyMode::Global).unwrap();
    let groups = env.engine.groups().unwrap();
    assert_eq!(groups[0].name, "GLOBAL");
    assert_eq!(env.engine.status(false).unwrap().mode, ProxyMode::Global);
    env.engine.set_mode(ProxyMode::Rule).unwrap();
    let groups = env.engine.groups().unwrap();
    assert_eq!(groups[0].name, "Proxy");
    assert_eq!(groups[0].now.as_deref(), Some("DIRECT"));

    // --- System proxy (env backend) -----------------------------------------
    let sp = env.engine.set_system_proxy(true).unwrap();
    assert!(sp.active && sp.desired);
    let env_text = std::fs::read_to_string(paths.proxy_env()).unwrap();
    assert!(env_text.contains(&format!("127.0.0.1:{}", env.mixed_port)));
    let script = env.engine.env_script(ShellKind::Bash).unwrap();
    assert!(script.contains("export http_proxy="));
    assert!(script.contains("export https_proxy="));
    let inactive = env.engine.env_script(ShellKind::Fish).unwrap();
    assert!(inactive.contains("set -gx http_proxy"));
    let off = env.engine.set_system_proxy(false).unwrap();
    assert!(!off.active && !off.desired);
    assert!(!paths.proxy_env().exists());
    let script = env.engine.env_script(ShellKind::Bash).unwrap();
    assert!(script.contains("unset http_proxy"));
    // Re-enable so geo restart can also verify proxy re-application.
    assert!(env.engine.set_system_proxy(true).unwrap().active);

    // --- Rule rollback on core rejection ------------------------------------
    let before_overrides = env.engine.overrides().unwrap();
    let err = env
        .engine
        .add_rule("DOMAIN,foo.invalid,NO_SUCH_GROUP_XYZ")
        .unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("rolled back"), "error was: {text}");
    let after_overrides = env.engine.overrides().unwrap();
    assert_eq!(before_overrides.rules, after_overrides.rules);
    assert!(paths.overrides().is_file());
    let live = env
        .engine
        .live_core_state()
        .expect("core still running after rollback");
    assert_eq!(live.pid, first_pid);
    assert_eq!(
        env.engine.groups().unwrap()[0].now.as_deref(),
        Some("DIRECT")
    );

    // A valid YAML snapshot can still be rejected by mihomo. Check all three
    // files byte-for-byte, including the name and URL submitted with the edit.
    let files = [
        paths.subscriptions_meta(),
        paths.snapshot(&primary.id),
        paths.runtime_config(),
    ];
    let before = files.each_ref().map(|path| std::fs::read(path).unwrap());
    let err = env
        .engine
        .edit_subscription(
            &primary.id,
            Some("Rejected"),
            Some(&server.url("/rejected.yaml")),
        )
        .unwrap_err();
    assert!(format!("{err:#}").contains("rolled back"));
    for (path, bytes) in files.iter().zip(before) {
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
    assert_eq!(env.engine.live_core_state().unwrap().pid, first_pid);
    assert_eq!(env.engine.groups().unwrap()[0].nodes.len(), 2);

    // --- GeoIP.dat update (download + validate + restart) -------------------
    let geo = env.engine.update_geo(GeoTarget::Geoip, None).unwrap();
    assert_eq!(geo.updated.len(), 1);
    assert_eq!(geo.updated[0].filename, "GeoIP.dat");
    assert_eq!(geo.updated[0].size, fake_geoip_dat(4096).len() as u64);
    assert!(geo.restarted_core);
    let geo_bytes = std::fs::read(paths.home.join("GeoIP.dat")).unwrap();
    assert_eq!(geo_bytes, fake_geoip_dat(4096));
    assert!(paths.geo_meta().is_file());
    let geo_status = env.engine.geo_status().unwrap();
    let g = geo_status
        .iter()
        .find(|g| g.filename == "GeoIP.dat")
        .unwrap();
    assert!(g.exists);
    assert!(g.updated_at > 0);
    let live2 = env
        .engine
        .live_core_state()
        .expect("core restarted after geo update");
    assert_ne!(live2.pid, first_pid);
    // System proxy is removed on stop and re-applied on start.
    assert!(paths.proxy_env().exists());
    // Node selection persists across the restart (mihomo store-selected).
    let groups = env.engine.groups().unwrap();
    assert_eq!(groups[0].name, "Proxy");
    assert_eq!(groups[0].now.as_deref(), Some("DIRECT"));

    // A bad geo download must not touch the good file or the running core.
    let err = env
        .engine
        .update_geo(GeoTarget::Geoip, Some(&server.url("/bad.dat")))
        .unwrap_err();
    let text = format!("{err:#}");
    assert!(
        text.contains("GeoIP.dat") || text.contains("HTML") || text.contains("validating"),
        "{text}"
    );
    assert_eq!(
        std::fs::read(paths.home.join("GeoIP.dat")).unwrap(),
        fake_geoip_dat(4096)
    );
    assert_eq!(env.engine.live_core_state().unwrap().pid, live2.pid);
    assert!(server.request_count("/bad.dat") >= 1);
    // Updating a multi-file target with --url is rejected.
    assert!(
        env.engine
            .update_geo(GeoTarget::All, Some(&server.url("/geoip.dat")))
            .is_err()
    );

    // --- Update the active subscription while running (hot reload) ----------
    updated.store(true, Ordering::SeqCst);
    let updated_sub = env.engine.update_subscription(&primary.id).unwrap();
    assert!(updated_sub.updated_at >= primary.updated_at);
    let details = env.engine.subscription_details(&primary.id).unwrap();
    assert_eq!(details.snapshot.proxies, 2);
    let plan = env.engine.current_plan().unwrap().unwrap().1;
    assert_eq!(plan.cached_base_rules, 3);
    assert_eq!(plan.total_rules, 4);
    let groups = env.engine.groups().unwrap();
    let proxy = groups.iter().find(|g| g.name == "Proxy").unwrap();
    assert!(proxy.nodes.iter().any(|n| n.name == "extra-node"));
    let live3 = env.engine.live_core_state().unwrap();
    assert_eq!(live3.pid, live2.pid, "hot reload must not restart the core");

    // --- Second subscription: add / rename / edit / activate -----------------
    let secondary = env
        .engine
        .add_subscription(Some("Secondary"), &server.url("/sub2.yaml"), false)
        .unwrap();
    assert_eq!(
        env.engine.subscriptions().unwrap().active.as_deref(),
        Some(primary.id.as_str())
    );
    assert!(
        env.engine
            .add_subscription(Some("Secondary"), &server.url("/sub2.yaml"), false)
            .is_err()
    );
    let renamed = env
        .engine
        .rename_subscription(&secondary.id, "Backup")
        .unwrap();
    assert_eq!(renamed.name, "Backup");
    assert!(
        env.engine
            .rename_subscription(&secondary.id, "Primary")
            .is_err()
    );
    let edited = env
        .engine
        .edit_subscription(
            &secondary.id,
            Some("Backup"),
            Some(&server.url("/sub.yaml")),
        )
        .unwrap();
    assert_eq!(edited.name, "Backup");
    let details = env.engine.subscription_details(&secondary.id).unwrap();
    assert_eq!(details.snapshot.proxies, 2);
    // Editing while active reloads the core too.
    let used = env.engine.use_subscription(&secondary.id).unwrap();
    assert_eq!(used.name, "Backup");
    let groups = env.engine.groups().unwrap();
    assert_eq!(groups[0].name, "Proxy");
    assert!(groups[0].nodes.iter().any(|n| n.name == "extra-node"));
    let active_plan = env.engine.current_plan().unwrap().unwrap().1;
    assert_eq!(active_plan.subscription, secondary.id);

    // --- Removal semantics ---------------------------------------------------
    // Removing the active subscription switches to the remaining one.
    let removed = env.engine.remove_subscription(&secondary.id).unwrap();
    assert_eq!(removed.removed.id, secondary.id);
    assert_eq!(
        removed.new_active.as_ref().map(|s| s.id.clone()),
        Some(primary.id.clone())
    );
    assert!(!removed.stopped_core);
    let meta = env.engine.subscriptions().unwrap();
    assert_eq!(meta.active.as_deref(), Some(primary.id.as_str()));
    assert_eq!(meta.subscriptions.len(), 1);
    let st = env.engine.status(false).unwrap();
    assert!(st.running);
    assert_eq!(
        st.active_subscription.as_ref().map(|s| s.id.as_str()),
        Some(primary.id.as_str())
    );
    // Removing the last subscription stops the core and cleans runtime/proxy files.
    let removed = env.engine.remove_subscription(&primary.id).unwrap();
    assert!(removed.new_active.is_none());
    assert!(removed.stopped_core);
    assert!(env.engine.live_core_state().is_none());
    assert!(!paths.core_state().exists());
    assert!(!paths.runtime_config().exists());
    assert!(!paths.proxy_env().exists());
    assert!(!paths.proxy_fish().exists());
    let meta = env.engine.subscriptions().unwrap();
    assert!(meta.subscriptions.is_empty());
    assert!(meta.active.is_none());
    let err = env.engine.start_core().unwrap_err();
    assert!(format!("{err:#}").contains("no active subscription"));
}

#[test]
fn subscription_crud_and_download_errors_without_core() {
    let server = MockServer::start(|req| match req.path_only() {
        "/a.yaml" => MockResponse::text(sample_subscription(false)),
        "/b.yaml" => MockResponse::text(sample_subscription(true)),
        "/bad.yaml" => MockResponse::text("<html><body>login required</body></html>"),
        "/junk.yaml" => MockResponse::text("hello: world\n"),
        _ => MockResponse::new(404, b"missing".to_vec()),
    });
    let env = TestEnv::new();
    let paths = env.engine.paths.clone();

    // Invalid inputs and failed downloads leave no trace.
    assert!(
        env.engine
            .add_subscription(Some("X"), "ftp://example.com/x", false)
            .is_err()
    );
    assert!(
        env.engine
            .add_subscription(Some("X"), &server.url("/bad.yaml"), false)
            .is_err()
    );
    assert!(
        env.engine
            .add_subscription(Some("X"), &server.url("/junk.yaml"), false)
            .is_err()
    );
    let err = env
        .engine
        .add_subscription(Some("X"), &server.url("/missing.yaml"), false)
        .unwrap_err();
    assert!(format!("{err:#}").contains("404"));
    assert!(
        env.engine
            .add_subscription(Some("  "), &server.url("/a.yaml"), false)
            .is_err()
    );
    assert!(env.engine.subscriptions().unwrap().subscriptions.is_empty());
    assert!(
        std::fs::read_dir(paths.subscriptions_dir())
            .unwrap()
            .next()
            .is_none()
    );

    // Add A (first subscription becomes active automatically).
    let a = env
        .engine
        .add_subscription(Some("A"), &server.url("/a.yaml"), false)
        .unwrap();
    assert_eq!(
        env.engine.subscriptions().unwrap().active.as_deref(),
        Some(a.id.as_str())
    );
    assert!(
        env.engine
            .add_subscription(Some("a"), &server.url("/b.yaml"), false)
            .is_err()
    );

    // Add B without activating it.
    let b = env
        .engine
        .add_subscription(Some("B"), &server.url("/b.yaml"), false)
        .unwrap();
    let meta = env.engine.subscriptions().unwrap();
    assert_eq!(meta.active.as_deref(), Some(a.id.as_str()));
    assert_eq!(meta.subscriptions.len(), 2);
    // Duplicate names are rejected.
    assert!(
        env.engine
            .add_subscription(Some("B"), &server.url("/a.yaml"), false)
            .is_err()
    );

    // Update inactive A: snapshot is replaced, B remains active.
    let a_updated = env.engine.update_subscription("A").unwrap();
    assert_eq!(a_updated.id, a.id);
    let details = env.engine.subscription_details(&a.id).unwrap();
    assert_eq!(details.snapshot.proxies, 1);
    assert_eq!(
        env.engine.subscriptions().unwrap().active.as_deref(),
        Some(a.id.as_str())
    );

    // Activate B by name; duplicate rename fails.
    let used = env.engine.use_subscription("B").unwrap();
    assert_eq!(used.id, b.id);
    assert!(env.engine.rename_subscription(&b.id, "A").is_err());
    let renamed = env.engine.rename_subscription("B", "Bee").unwrap();
    assert_eq!(renamed.name, "Bee");
    // Update the active subscription by id.
    let b_updated = env.engine.update_subscription(&b.id).unwrap();
    assert_eq!(b_updated.name, "Bee");
    // Edit name + URL; changing URL re-downloads.
    let edited = env
        .engine
        .edit_subscription(&b.id, Some("B-two"), Some(&server.url("/a.yaml")))
        .unwrap();
    assert_eq!(edited.name, "B-two");
    let details = env.engine.subscription_details(&b.id).unwrap();
    assert_eq!(details.snapshot.proxies, 1);
    // An edit with a failing URL does not change anything.
    assert!(
        env.engine
            .edit_subscription(&b.id, Some("Changed"), Some(&server.url("/missing.yaml")))
            .is_err()
    );
    let unchanged = env.engine.subscription_details(&b.id).unwrap();
    assert_eq!(unchanged.subscription.name, "B-two");
    assert_eq!(unchanged.snapshot.proxies, 1);
    // Editing a nonexistent subscription fails.
    assert!(env.engine.edit_subscription("nope", None, None).is_err());

    // Derived name when omitted (host of the URL, made unique).
    let derived = env
        .engine
        .add_subscription(None, &server.url("/a.yaml"), false)
        .unwrap();
    assert_eq!(derived.name, "127.0.0.1");

    // Remove active -> next in list becomes active; no core is running.
    let out = env.engine.remove_subscription(&b.id).unwrap();
    assert_eq!(
        out.new_active.as_ref().map(|s| s.id.as_str()),
        Some(a.id.as_str())
    );
    assert!(!out.stopped_core);
    let out = env.engine.remove_subscription(&a.id).unwrap();
    assert!(out.new_active.is_some()); // derived subscription remains
    let out = env.engine.remove_subscription(&derived.id).unwrap();
    assert!(out.new_active.is_none());
    let meta = env.engine.subscriptions().unwrap();
    assert!(meta.subscriptions.is_empty());
    assert!(meta.active.is_none());
    assert!(
        std::fs::read_dir(paths.subscriptions_dir())
            .unwrap()
            .next()
            .is_none()
    );
}

#[test]
fn slow_edit_does_not_overwrite_concurrent_rename() {
    let env = TestEnv::new();
    let source = env.home.join("example.yaml");
    std::fs::write(&source, sample_subscription(false)).unwrap();
    let sub = env
        .engine
        .add_subscription(Some("Old"), &format!("file://{}", source.display()), false)
        .unwrap();
    let engine = env.engine.clone();
    // The second writer commits after the first read and before download completes.
    let server = MockServer::start(move |_| {
        engine.rename_subscription("Old", "Concurrent").unwrap();
        MockResponse::text(sample_subscription(true))
    });
    let result = env
        .engine
        .edit_subscription(&sub.id, Some("Delayed"), Some(&server.url("/new")));
    assert!(result.unwrap_err().to_string().contains("concurrently"));
    let current = env.engine.subscription_details(&sub.id).unwrap();
    assert_eq!(current.subscription.name, "Concurrent");
    assert_eq!(current.subscription.url, sub.url);
    assert_eq!(current.snapshot.proxies, 1);
}

#[test]
fn foreground_cleanup_preserves_replacement_core_and_proxy() {
    if !core_available() {
        eprintln!("skipping: mihomo is not installed on PATH");
        return;
    }
    let env = TestEnv::new();
    let source = env.home.join("example.yaml");
    std::fs::write(&source, sample_subscription(false)).unwrap();
    env.engine
        .add_subscription(None, &format!("file://{}", source.display()), true)
        .unwrap();
    env.engine.set_system_proxy(true).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_clush"))
        .arg("--home")
        .arg(&env.home)
        .args(["start", "--foreground"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while env.engine.live_core_state().is_none() {
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let output = child.wait_with_output().unwrap();
            panic!(
                "foreground startup failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Restart holds the home lock until the replacement has applied its proxy.
    let replacement = env.engine.restart_core().unwrap().start;
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("old foreground supervisor did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        env.engine.live_core_state().unwrap().pid,
        replacement.state.pid
    );
    assert!(env.engine.system_proxy_status().unwrap().active);
}

#[test]
fn stale_or_corrupt_state_never_touches_unrelated_pids() {
    let env = TestEnv::new();
    let paths = env.engine.paths.clone();
    let self_pid = std::process::id() as i32;

    // A state file pointing at our own test process must be treated as stale.
    let fake = CoreState {
        pid: self_pid,
        pgid: 0,
        api_addr: "127.0.0.1:1".into(),
        secret: "s".into(),
        core_path: "/nonexistent/mihomo".into(),
        config_path: "/nonexistent/runtime/config.yaml".into(),
        start_ticks: 0,
        started_at: 0,
        detached: false,
        version: String::new(),
    };
    clush::core::save_state(&paths, &fake).unwrap();
    assert!(env.engine.live_core_state().is_none());
    let st = env.engine.status(false).unwrap();
    assert!(!st.running);
    assert!(st.stale_state.is_some());
    let stop = env.engine.stop_core().unwrap();
    assert!(!stop.was_running);
    assert!(stop.stale_cleaned);
    assert!(!paths.core_state().exists());
    // We are obviously still alive after stop_core tried to clean up "our" PID.
    assert!(clush::core::process_alive(self_pid));

    // A corrupt state file is cleaned instead of crashing lifecycle commands.
    std::fs::write(paths.core_state(), "this is not toml {{{").unwrap();
    assert!(env.engine.live_core_state().is_none());
    let stop = env.engine.stop_core().unwrap();
    assert!(!stop.was_running);
    assert!(!paths.core_state().exists());
}

#[test]
fn home_lock_serializes_cli_processes() {
    let env = TestEnv::new();
    let guard = env.engine.lock().unwrap();
    let bin = env!("CARGO_BIN_EXE_clush");
    let mut child = Command::new(bin)
        .args([
            "--home",
            env.home.to_str().unwrap(),
            "rules",
            "add",
            "DOMAIN,locked.example,DIRECT",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn clush");

    // While we hold the flock, the child cannot commit the rule.
    std::thread::sleep(Duration::from_millis(350));
    assert!(
        child.try_wait().unwrap().is_none(),
        "child should be waiting on the home lock"
    );
    assert!(env.engine.overrides().unwrap().rules.is_empty());

    drop(guard);
    let deadline = Instant::now() + Duration::from_secs(8);
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                panic!("child did not finish after the lock was released");
            }
            None => std::thread::sleep(Duration::from_millis(40)),
        }
    };
    assert!(status.success(), "child failed: {:?}", status);
    let ov = env.engine.overrides().unwrap();
    assert_eq!(ov.rules, vec!["DOMAIN,locked.example,DIRECT"]);
    // Sanity: anyhow is available to tests through the crate.
    let _ = anyhow!("checked");
}

#[test]
fn converted_uri_subscriptions_work_with_real_core() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;

    if !core_available() {
        eprintln!("skipping: mihomo is not installed on PATH");
        return;
    }

    let vmess_json = r#"{"v":"2","ps":"VMess WS","add":"vmess.example.com","port":"443","id":"11111111-1111-1111-1111-111111111111","aid":"0","scy":"auto","net":"ws","type":"none","host":"cdn.example.com","path":"/ws","tls":"tls","sni":"sni.example.com","fp":"chrome"}"#;
    let vmess_line = format!("vmess://{}", B64.encode(vmess_json));
    let ssr_raw = "1.2.3.4:8388:origin:aes-128-cfb:plain:cGFzcw==/?obfsparam=&protoparam=&remarks=U1NSIE5vZGU";
    let ssr_line = format!("ssr://{}", B64.encode(ssr_raw).trim_end_matches('='));
    let list_lines = [
        "ss://YWVzLTEyOC1nY206cGFzcw@1.2.3.4:8388#SS%20Node".to_string(),
        "ss://YWVzLTEyOC1nY206cGFzc0AxLjIuMy40OjgzODg=#SS%20Legacy".to_string(),
        "ss://YWVzLTEyOC1nY206cGFzcw@1.2.3.4:443/?plugin=obfs-local%3Bobfs%3Dtls%3Bobfs-host%3Dbing.com#SS%20Obfs".to_string(),
        ssr_line,
        vmess_line,
        "vless://11111111-1111-1111-1111-111111111111@vless.example.com:443?encryption=none&security=reality&sni=www.example.com&fp=chrome&pbk=QyOj9R0MejgRVZ0SODu1JQ4d9tYnIJgq4V0GcnLmAmk&sid=1234&type=tcp&flow=xtls-rprx-vision#VLESS%20Reality".to_string(),
        "trojan://secret@trojan.example.com:443?sni=trojan.example.com&type=ws&host=cdn.example.com&path=/tr#Trojan%20WS".to_string(),
        "hysteria2://hy2pass@hy2.example.com:443?sni=hy2.example.com&insecure=1&obfs=salamander&obfs-password=obfspass&up=30&down=200#HY2".to_string(),
        "hysteria://hy1.example.com:443?auth=hy1pass&peer=hy1.example.com&insecure=1&upmbps=20&downmbps=100&protocol=udp&obfs=xplus&obfsParam=obfspass#HY1".to_string(),
        "tuic://11111111-1111-1111-1111-111111111111:tuicpass@tuic.example.com:443?congestion_control=bbr&udp_relay_mode=native&alpn=h3&sni=tuic.example.com&allow_insecure=1#TUIC".to_string(),
        "socks5://user:pass@socks.example.com:1080#SOCKS".to_string(),
        "https://user:pass@http.example.com:8443?sni=http.example.com#HTTP".to_string(),
        "anytls://anypass@any.example.com:443?sni=any.example.com&insecure=1&fp=chrome#AnyTLS".to_string(),
        "this line is ignored".to_string(),
    ];
    let encoded_list = B64.encode(list_lines.join("\n"));
    let plain_list = "ss://YWVzLTEyOC1nY206cGFzcw@5.6.7.8:8388#Plain%20One\nsocks5://u:p@5.6.7.8:1080#Plain%20Socks\n";

    let server = MockServer::start(move |req| match req.path_only() {
        "/list.b64" => MockResponse::text(encoded_list.clone()),
        "/list.txt" => MockResponse::text(plain_list),
        "/generate_204" => MockResponse::new(204, Vec::new()),
        _ => MockResponse::new(404, b"not found".to_vec()),
    });
    let env = TestEnv::new();

    // Base64 URI-list subscription fetched over HTTP and converted to Clash YAML.
    let sub = env
        .engine
        .add_subscription(Some("Converted"), &server.url("/list.b64"), false)
        .unwrap();
    let details = env.engine.subscription_details(&sub.id).unwrap();
    assert_eq!(details.snapshot.proxies, 13);
    assert_eq!(details.snapshot.groups, 1);
    assert_eq!(details.snapshot.group_names, vec!["Proxy"]);
    assert_eq!(details.snapshot.rules, 1);
    let snapshot = std::fs::read_to_string(env.engine.paths.snapshot(&sub.id)).unwrap();
    assert!(snapshot.contains("Converted by clush"), "{snapshot}");

    // The real mihomo parser accepts every generated node and starts normally.
    let started = env.engine.start_core().unwrap();
    assert!(!started.already_running);
    let groups = env.engine.groups().unwrap();
    let proxy = groups.iter().find(|g| g.name == "Proxy").unwrap();
    let names: Vec<&str> = proxy.nodes.iter().map(|n| n.name.as_str()).collect();
    for expected in [
        "SS Node",
        "SS Legacy",
        "SS Obfs",
        "SSR Node",
        "VMess WS",
        "VLESS Reality",
        "Trojan WS",
        "HY2",
        "HY1",
        "TUIC",
        "SOCKS",
        "HTTP",
        "AnyTLS",
        "DIRECT",
    ] {
        assert!(names.contains(&expected), "missing {expected} in {names:?}");
    }
    assert_eq!(proxy.nodes.iter().filter(|n| n.selected).count(), 1);

    // Node switching works on converted nodes.
    let pid_before = env.engine.live_core_state().unwrap().pid;
    env.engine
        .select_node(Some("Proxy"), "VLESS Reality", None)
        .unwrap();
    let groups = env.engine.groups().unwrap();
    assert_eq!(groups[0].now.as_deref(), Some("VLESS Reality"));

    // Switching to a plain-URI subscription (derived name) hot-reloads the core.
    let plain = env
        .engine
        .add_subscription(None, &server.url("/list.txt"), true)
        .unwrap();
    assert_eq!(plain.name, "127.0.0.1");
    assert_eq!(
        env.engine.subscriptions().unwrap().active.as_deref(),
        Some(plain.id.as_str())
    );
    let details = env.engine.subscription_details(&plain.id).unwrap();
    assert_eq!(details.snapshot.proxies, 2);
    let groups = env.engine.groups().unwrap();
    let proxy = groups.iter().find(|g| g.name == "Proxy").unwrap();
    let names: Vec<&str> = proxy.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, vec!["Plain One", "Plain Socks", "DIRECT"]);
    assert_eq!(env.engine.live_core_state().unwrap().pid, pid_before);

    // The converted runtime is a working mihomo configuration.
    let opts = TestOptions {
        url: server.url("/generate_204"),
        timeout_ms: 1500,
        concurrency: 1,
    };
    let results = env
        .engine
        .test_targets(&["DIRECT".to_string()], &opts, |_, _, _| {})
        .unwrap();
    assert!(
        matches!(results[0].1, DelayOutcome::Ok { .. }),
        "DIRECT delay test failed: {:?}",
        results[0]
    );
    env.engine.stop_core().unwrap();
}

#[test]
fn auto_update_refreshes_only_due_subscriptions_and_reloads_the_active_one() {
    use std::os::unix::fs::MetadataExt;
    if !core_available() {
        eprintln!("skipping: mihomo is not installed on PATH");
        return;
    }
    let env = TestEnv::new();
    let engine = &env.engine;
    let changed = Arc::new(AtomicBool::new(false));
    let update = changed.clone();
    let editor = engine.clone();
    let server = MockServer::start(move |request| {
        if !update.load(Ordering::SeqCst) {
            return MockResponse::text(sample_subscription(false));
        }
        match request.path_only() {
            "/broken" => MockResponse::new(503, "provider-token"),
            "/unchanged" => MockResponse::text(sample_subscription(false)),
            "/cancel" => {
                // The downloader must leave the lock available to other writers.
                editor
                    .edit_subscription_with_auto_update(
                        editor.subscriptions().unwrap().resolve("cancel").unwrap(),
                        None,
                        None,
                        Some(Default::default()),
                    )
                    .unwrap();
                MockResponse::text(sample_subscription(true))
            }
            _ => MockResponse::text(sample_subscription(true)),
        }
    });
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_clush"))
            .arg("--home")
            .arg(&env.home)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    for name in [
        "active",
        "broken",
        "cancel",
        "disabled",
        "recent",
        "unchanged",
        "daily",
    ] {
        engine
            .add_subscription(Some(name), &server.url(&format!("/{name}")), false)
            .unwrap();
        if name == "daily" {
            run(&["sub", "auto", "on", name, "--at", "00:00"]);
        } else if name != "disabled" {
            run(&["sub", "auto", "on", name, "--interval", "1"]);
        }
    }
    let mut meta = engine.subscriptions().unwrap();
    for sub in &mut meta.subscriptions {
        if sub.name != "recent" {
            sub.updated_at = 1;
        }
    }
    meta.save(&engine.paths).unwrap();
    let unchanged = engine
        .paths
        .snapshot(&meta.resolve("unchanged").unwrap().id);
    let original = std::fs::File::open(&unchanged).unwrap();
    changed.store(true, Ordering::SeqCst);
    run(&["start"]);
    let pid = engine.live_core_state().unwrap().pid;
    run(&["start"]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while engine
        .subscription_details("daily")
        .unwrap()
        .snapshot
        .proxies
        != 2
    {
        assert!(
            Instant::now() < deadline,
            "{}",
            clush::core::log_tail_text(&engine.paths, 12)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(engine.live_core_state().unwrap().pid, pid);
    assert!(
        engine
            .group("Proxy")
            .unwrap()
            .nodes
            .iter()
            .any(|n| n.name == "extra-node")
    );
    for name in ["disabled", "recent", "cancel", "broken"] {
        assert_eq!(
            engine.subscription_details(name).unwrap().snapshot.proxies,
            1
        );
    }
    assert!(
        !engine
            .subscription_details("cancel")
            .unwrap()
            .subscription
            .auto_update
            .enabled
    );
    assert_eq!(
        engine
            .subscription_details("broken")
            .unwrap()
            .subscription
            .updated_at,
        1
    );
    assert_eq!(server.request_count("/broken"), 2);
    assert_eq!(server.request_count("/active"), 2);
    assert_eq!(server.request_count("/daily"), 2);
    assert_eq!(server.request_count("/disabled"), 1);
    assert_eq!(server.request_count("/recent"), 1);
    assert_eq!(server.request_count("/unchanged"), 2);
    assert_eq!(
        unchanged.metadata().unwrap().ino(),
        original.metadata().unwrap().ino()
    );
    assert!(
        engine
            .subscriptions()
            .unwrap()
            .resolve("unchanged")
            .unwrap()
            .updated_at
            > 1
    );
    assert!(!clush::core::log_tail_text(&engine.paths, 30).contains("provider-token"));
    // The next pass must see a new schedule even for an inactive subscription.
    run(&["sub", "auto", "on", "disabled", "--interval", "1"]);
    let deadline = Instant::now() + Duration::from_secs(8);
    while engine
        .subscription_details("disabled")
        .unwrap()
        .snapshot
        .proxies
        != 2
    {
        assert!(Instant::now() < deadline, "schedule change was missed");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        server.request_count("/broken"),
        2,
        "retry must respect backoff"
    );
    run(&["stop"]);
}
