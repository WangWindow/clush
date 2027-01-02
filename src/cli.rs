//! Command-line interface (clap) and command handlers.

use std::io::Write;
use std::net::TcpListener;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;
use unicode_width::UnicodeWidthStr;

use crate::api::DelayOutcome;
use crate::auto_update::{AutoUpdate, LocalTime, Schedule};
use crate::config::{APP_VERSION, Paths, ProxyMode, default_home, split_host_port};
use crate::core::{self, read_new_log_bytes};
use crate::engine::{Engine, TestOptions};
use crate::geo::GeoTarget;
use crate::overrides::OverrideMode;
use crate::system_proxy::{self, ShellKind};
use crate::util::{format_time, format_time_short, human_size};

#[derive(Parser, Debug)]
#[command(
    name = "clush",
    version,
    about,
    after_help = "EXAMPLES:\n  \
clush                                      Open the TUI\n  \
clush sub add --name Main <URL> --use      Add, validate and activate a subscription\n  \
clush sub auto on --at 03:00               Refresh the active subscription daily\n  \
clush geo update geoip                     Update GeoIP.dat (or: geo update all)\n  \
clush start                                Start mihomo in the background\n  \
clush node use -g Proxy DIRECT             Select a node (or: -g Proxy --index 2)\n  \
clush test -g Proxy --url <URL>            Latency test with a custom URL\n  \
clush system-proxy on                      Publish proxy env vars / GNOME settings\n  \
clush tun on                               Enable TUN (restarts a running core)\n  \
clush status --json                        Machine-readable status\n  \
clush stop                                 Stop mihomo and clean up effective proxy settings"
)]
pub struct Cli {
    /// Data directory (default: $CLUSH_HOME or ~/.config/clush)
    #[arg(
        long,
        global = true,
        env = "CLUSH_HOME",
        value_name = "DIR",
        help_heading = "Global options"
    )]
    pub home: Option<PathBuf>,

    /// Path to the mihomo core binary (overrides config and PATH lookup)
    #[arg(
        long,
        global = true,
        env = "CLUSH_CORE",
        value_name = "PATH",
        help_heading = "Global options"
    )]
    pub core: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    #[command(hide = true)]
    AutoUpdateWorker,
    /// Open the interactive terminal UI (same as running without a command)
    Tui,
    /// Start the proxy core in the background (idempotent)
    Start(RunArgs),
    /// Stop the proxy core and remove effective system proxy settings
    Stop,
    /// Restart the proxy core
    Restart(RunArgs),
    /// Show core, subscription, TUN and system proxy status
    Status {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Manage subscription links
    #[command(
        subcommand,
        visible_alias = "subscription",
        visible_alias = "subscriptions",
        visible_alias = "subs"
    )]
    Sub(SubCommand),
    /// Inspect proxy groups and switch nodes
    #[command(subcommand, visible_alias = "nodes")]
    Node(NodeCommand),
    /// Show or change the routing mode (rule | global | direct)
    Mode {
        /// New mode (omit to show the current mode)
        #[arg(value_enum)]
        value: Option<ProxyMode>,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect the mihomo core binary and validate the generated configuration
    #[command(subcommand, visible_alias = "kernel")]
    Core(CoreCommand),
    /// Manage rule overrides (prepend | append | replace)
    #[command(subcommand, visible_alias = "rule", visible_alias = "overrides")]
    Rules(RulesCommand),
    /// Download and inspect geo databases (GeoIP.dat, GeoSite.dat, Country.mmdb, ASN.mmdb)
    #[command(subcommand, visible_alias = "geodata")]
    Geo(GeoCommand),
    /// Measure node delays through the running core (simple or custom URL)
    #[command(visible_alias = "speedtest", visible_alias = "delay")]
    Test(TestArgs),
    /// Enable, disable or show TUN mode
    Tun {
        /// Action (defaults to status)
        #[arg(value_enum)]
        action: Option<ToggleAction>,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Enable, disable or show the system proxy
    #[command(visible_alias = "sysproxy", visible_alias = "sys-proxy")]
    SystemProxy {
        /// Action (defaults to status)
        #[arg(value_enum)]
        action: Option<ToggleAction>,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Print shell code for the current proxy environment: eval "$(clush env)"
    Env {
        /// Target shell syntax
        #[arg(long, value_enum, default_value_t = ShellKind::Bash)]
        shell: ShellKind,
    },
    /// Print a shell startup hook that sources the managed proxy environment file
    ShellHook {
        /// Target shell syntax
        #[arg(long, value_enum, default_value_t = ShellKind::Bash)]
        shell: ShellKind,
    },
    /// Show (or follow) the core log
    Logs {
        /// Number of trailing lines to print
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
        /// Keep following the log
        #[arg(short, long)]
        follow: bool,
    },
    /// Check core, configuration, ports, TUN privileges, system proxy backend and geo files
    Doctor {
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}
#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    /// Run attached to the terminal (for systemd Type=simple or debugging)
    #[arg(long)]
    pub foreground: bool,
    /// Enable TUN mode before starting/restarting
    #[arg(long, conflicts_with = "no_tun")]
    pub tun: bool,
    /// Disable TUN mode before starting/restarting
    #[arg(long)]
    pub no_tun: bool,
}

#[derive(Subcommand, Debug)]
pub enum CoreCommand {
    /// Print the resolved mihomo binary path
    Path {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Print the mihomo binary path and its `-v` banner
    Version {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Validate the generated configuration with `mihomo -t`
    Validate {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Debug)]
pub struct ScheduleArgs {
    /// Automatically update every N minutes since the last success (minimum 1)
    #[arg(long, value_name = "MINUTES", conflicts_with = "at")]
    interval: Option<NonZeroU32>,
    /// Automatically update daily at this local time (24-hour format)
    #[arg(long, value_name = "HH:MM")]
    at: Option<LocalTime>,
}

impl ScheduleArgs {
    fn schedule(&self) -> Option<Schedule> {
        self.interval
            .map(Schedule::IntervalMinutes)
            .or_else(|| self.at.map(Schedule::DailyAt))
    }
}

#[derive(Subcommand, Debug)]
pub enum SubCommand {
    /// List subscriptions
    List {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Add a subscription (downloads and validates it immediately)
    #[command(visible_alias = "import")]
    Add {
        /// Display name (default: derived from the URL host or file name, made unique)
        #[arg(short, long, value_name = "NAME")]
        name: Option<String>,
        /// Subscription URL (http://, https:// or file:///absolute/path.yaml)
        #[arg(value_name = "URL")]
        url: String,
        /// Make it the active subscription immediately
        #[arg(long = "use", visible_alias = "use-now")]
        use_now: bool,
        #[command(flatten)]
        schedule: ScheduleArgs,
    },
    /// Remove a subscription
    Remove {
        /// Subscription id, unique id prefix or name
        #[arg(value_name = "TARGET")]
        target: String,
    },
    /// Rename a subscription
    Rename {
        /// Subscription id, unique id prefix or name
        #[arg(value_name = "TARGET")]
        target: String,
        /// New display name
        #[arg(value_name = "NEW_NAME")]
        new_name: String,
    },
    /// Activate a subscription and reload the core if it is running
    Use {
        /// Subscription id, unique id prefix or name
        #[arg(value_name = "TARGET")]
        target: String,
    },
    /// Update one or more subscriptions (defaults to the active one)
    Update {
        /// Subscriptions to update (id, unique id prefix or name)
        #[arg(value_name = "TARGET")]
        targets: Vec<String>,
        /// Update every subscription
        #[arg(long)]
        all: bool,
    },
    /// Schedule updates while the core runs (default: off, every 360 minutes)
    #[command(visible_alias = "auto-update")]
    Auto {
        /// Show status, enable or disable without losing the saved schedule
        #[arg(value_enum)]
        action: Option<ToggleAction>,
        /// Subscription id, unique id prefix or name (default: active)
        target: Option<String>,
        #[command(flatten)]
        schedule: ScheduleArgs,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Show details of a subscription snapshot
    Show {
        /// Subscription id, unique id prefix or name
        #[arg(value_name = "TARGET")]
        target: String,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
}
#[derive(Subcommand, Debug)]
pub enum NodeCommand {
    /// List proxy groups (or the nodes of one group)
    List {
        /// Group name (omit to list all groups)
        #[arg(value_name = "GROUP")]
        group: Option<String>,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Select a node in a group
    ///
    /// Examples: `node use -g Proxy DIRECT`, `node use DIRECT` (when unique),
    /// `node use -g Proxy --index 2` (1-based).
    #[command(
        override_usage = "clush node use [OPTIONS] <NODE>\n       clush node use --group <GROUP> --index <N>"
    )]
    Use {
        /// Group name (optional when the node is unique to a non-GLOBAL group; required with --index)
        #[arg(short, long, value_name = "GROUP")]
        group: Option<String>,
        /// Select the node at this 1-based position inside --group
        #[arg(
            long,
            value_name = "N",
            value_parser = parse_positive_index,
            conflicts_with = "node",
            requires = "group"
        )]
        index: Option<usize>,
        /// Node name
        #[arg(value_name = "NODE", required_unless_present = "index")]
        node: Option<String>,
    },
    /// Mask nodes: keep their definitions but hide them from groups and selection
    Mask {
        /// Node names to mask (active subscription)
        #[arg(value_name = "NODE", required = true)]
        nodes: Vec<String>,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Unmask nodes for the active subscription
    Unmask {
        /// Node names to unmask
        #[arg(
            value_name = "NODE",
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        nodes: Vec<String>,
        /// Remove all node masks
        #[arg(long)]
        all: bool,
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// List masked nodes for the active subscription
    Masked {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
}

fn parse_positive_index(raw: &str) -> std::result::Result<usize, String> {
    let value: usize = raw
        .parse()
        .map_err(|_| "index must be a positive integer (1-based)".to_string())?;
    if value == 0 {
        return Err("index must be at least 1".to_string());
    }
    Ok(value)
}
#[derive(Subcommand, Debug)]
pub enum RulesCommand {
    /// Show rule override mode and rules
    List {
        #[arg(long)]
        json: bool,
    },
    /// Add a custom rule (appended to the override list)
    Add { rule: String },
    /// Remove an override rule by 1-based index
    Remove { index: usize },
    /// Remove all override rules
    Clear,
    /// Show or change how override rules are applied
    Mode {
        #[arg(value_enum)]
        value: Option<OverrideMode>,
    },
}

#[derive(Subcommand, Debug)]
pub enum GeoCommand {
    /// Download geo databases and load them into a running core (defaults to all)
    Update {
        /// Database to update (omit for all)
        #[arg(value_enum, value_name = "TARGET")]
        target: Option<GeoTarget>,
        /// Override the configured URL (only valid with a single target)
        #[arg(long, value_name = "URL")]
        url: Option<String>,
    },
    /// Show database presence, sizes, update times and sources
    Status {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Debug)]
pub struct TestArgs {
    /// Group to test (defaults to the first non-GLOBAL group)
    #[arg(short, long, value_name = "GROUP", conflicts_with = "all")]
    pub group: Option<String>,
    /// Test GLOBAL, which contains every proxy and group
    #[arg(short, long, conflicts_with = "group")]
    pub all: bool,
    /// Test only this node (repeatable)
    #[arg(long = "node", value_name = "NODE")]
    pub nodes: Vec<String>,
    /// URL used for the latency probe
    #[arg(long, value_name = "URL")]
    pub url: Option<String>,
    /// Timeout in milliseconds
    #[arg(long, value_name = "MS")]
    pub timeout: Option<u64>,
    /// Number of concurrent probes
    #[arg(long, value_name = "N")]
    pub concurrency: Option<usize>,
    /// Print JSON
    #[arg(long)]
    pub json: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ToggleAction {
    /// Enable the feature
    On,
    /// Disable the feature
    Off,
    /// Show the current state (default)
    Status,
}

pub fn run(cli: Cli) -> Result<std::process::ExitCode> {
    let home = cli.home.unwrap_or_else(default_home);
    let engine = Engine::new(home, cli.core)?.with_auto_update_worker("/proc/self/exe");
    match cli.command.unwrap_or(Commands::Tui) {
        Commands::Tui => {
            crate::tui::run(engine)?;
            Ok(std::process::ExitCode::SUCCESS)
        }
        command => dispatch(&engine, command),
    }
}

fn dispatch(engine: &Engine, command: Commands) -> Result<std::process::ExitCode> {
    match command {
        Commands::Tui => unreachable!("handled by run"),
        Commands::AutoUpdateWorker => {
            crate::auto_update::run(engine)?;
            Ok(std::process::ExitCode::SUCCESS)
        }
        Commands::Start(args) => cmd_start(engine, args),
        Commands::Stop => cmd_stop(engine),
        Commands::Restart(args) => cmd_restart(engine, args),
        Commands::Status { json } => cmd_status(engine, json),
        Commands::Sub(cmd) => cmd_sub(engine, cmd),
        Commands::Node(cmd) => cmd_node(engine, cmd),
        Commands::Mode { value, json } => cmd_mode(engine, value, json),
        Commands::Core(command) => cmd_core(engine, command),
        Commands::Rules(cmd) => cmd_rules(engine, cmd),
        Commands::Geo(cmd) => cmd_geo(engine, cmd),
        Commands::Test(args) => cmd_test(engine, args),
        Commands::Tun { action, json } => {
            cmd_tun(engine, action.unwrap_or(ToggleAction::Status), json)
        }
        Commands::SystemProxy { action, json } => {
            cmd_system_proxy(engine, action.unwrap_or(ToggleAction::Status), json)
        }
        Commands::Env { shell } => {
            print!("{}", engine.env_script(shell)?);
            Ok(std::process::ExitCode::SUCCESS)
        }
        Commands::ShellHook { shell } => {
            print!("{}", system_proxy::shell_hook(&engine.paths, shell));
            Ok(std::process::ExitCode::SUCCESS)
        }
        Commands::Logs { lines, follow } => cmd_logs(engine, lines, follow),
        Commands::Doctor { json } => cmd_doctor(engine, json),
    }
}

// ---------------------------------------------------------------------------
// Core lifecycle commands
// ---------------------------------------------------------------------------

fn apply_run_tun_flags(engine: &Engine, args: &RunArgs, for_restart: bool) -> Result<()> {
    let desired = if args.tun {
        Some(true)
    } else if args.no_tun {
        Some(false)
    } else {
        None
    };
    let Some(desired) = desired else {
        return Ok(());
    };
    let live = engine.live_core_state();
    if for_restart || live.is_none() {
        engine.set_tun_preference(desired)?;
    } else {
        let foreground = live.as_ref().is_some_and(|state| !state.detached);
        if desired && !foreground {
            engine.ensure_tun_privileges(true)?;
        }
        // Core is already running and start is idempotent; apply TUN now so
        // `start --tun` on a live core actually takes effect.
        let change = engine.set_tun(desired)?;
        if change.restart_required() {
            eprintln!("TUN preference saved; restart the foreground core/service to apply it.");
        }
    }
    Ok(())
}

fn cmd_start(engine: &Engine, args: RunArgs) -> Result<std::process::ExitCode> {
    apply_run_tun_flags(engine, &args, false)?;
    let cfg = engine.config()?;
    if cfg.tun.enable && engine.live_core_state().is_none() {
        engine.ensure_tun_privileges(true)?;
    }
    if args.foreground {
        let out = engine.run_foreground()?;
        for w in &out.warnings {
            eprintln!("warning: {w}");
        }
        return Ok(if out.success {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        });
    }
    let out = engine.start_core()?;
    if out.already_running {
        println!(
            "Core is already running (pid {}, mihomo {}).",
            out.state.pid, out.version.version
        );
    } else {
        println!(
            "Core started (pid {}, mihomo {}).",
            out.state.pid, out.version.version
        );
        let cfg = engine.config()?;
        println!(
            "  proxy:      {}:{}  (HTTP + SOCKS5 mixed)",
            display_bind(&cfg.proxy.bind_address),
            state_port(engine)
        );
        println!("  controller: {}", out.state.api_addr);
    }
    println!("  system proxy: {}", out.system_proxy);
    for w in &out.warnings {
        eprintln!("warning: {w}");
    }
    if !out.system_proxy.desired {
        println!("  hint: `clush system-proxy on` publishes proxy env vars for shells.");
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn state_port(engine: &Engine) -> u16 {
    engine.config().map(|c| c.proxy.mixed_port).unwrap_or(0)
}

fn display_bind(host: &str) -> &str {
    match host {
        "*" => "0.0.0.0",
        h => h,
    }
}

fn cmd_stop(engine: &Engine) -> Result<std::process::ExitCode> {
    let out = engine.stop_core()?;
    if out.was_running {
        println!("Core stopped (pid {}).", out.pid.unwrap_or_default());
    } else if out.stale_cleaned {
        println!("Removed stale core state; the core was not running.");
    } else {
        println!("Core is not running.");
    }
    for w in &out.warnings {
        eprintln!("warning: {w}");
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn cmd_restart(engine: &Engine, args: RunArgs) -> Result<std::process::ExitCode> {
    apply_run_tun_flags(engine, &args, true)?;
    if engine.config()?.tun.enable {
        engine.ensure_tun_privileges(true)?;
    }
    if args.foreground {
        // Foreground restart: stop any detached core, then attach.
        let _ = engine.stop_core()?;
        return cmd_start(
            engine,
            RunArgs {
                foreground: true,
                tun: false,
                no_tun: false,
            },
        );
    }
    let out = engine.restart_core()?;
    println!(
        "Core restarted (pid {}, mihomo {}).",
        out.start.state.pid, out.start.version.version
    );
    println!("  system proxy: {}", out.start.system_proxy);
    for w in out.warnings.iter().chain(out.start.warnings.iter()) {
        eprintln!("warning: {w}");
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn cmd_status(engine: &Engine, as_json: bool) -> Result<std::process::ExitCode> {
    let mut st = engine.status(true)?;
    if as_json {
        // Keep the on-disk state and explicit subscription commands intact.
        for state in [&mut st.state, &mut st.stale_state].into_iter().flatten() {
            state.secret.clear();
        }
        if let Some(sub) = &mut st.active_subscription {
            sub.url = crate::http::redact_url(&sub.url);
        }
        for geo in &mut st.geo {
            geo.configured_url = crate::http::redact_url(&geo.configured_url);
            geo.source_url = geo.source_url.as_deref().map(crate::http::redact_url);
        }
        println!("{}", serde_json::to_string_pretty(&st)?);
        return Ok(std::process::ExitCode::SUCCESS);
    }
    let cfg = engine.config()?;
    println!("clush {}", APP_VERSION);
    println!("  Home         {}", st.home.display());
    match (&st.state, st.running) {
        (Some(state), true) => {
            let ver = st
                .api_version
                .clone()
                .unwrap_or_else(|| state.version.clone());
            println!(
                "  Core         running (pid {}, mihomo {}) since {}",
                state.pid,
                ver,
                format_time(state.started_at)
            );
            if let Some(err) = &st.api_error {
                println!("  Controller   {} (error: {})", state.api_addr, err);
            } else {
                println!("  Controller   {}", state.api_addr);
            }
        }
        _ => {
            if let Some(stale) = &st.stale_state {
                println!(
                    "  Core         stopped (stale state file for pid {})",
                    stale.pid
                );
            } else {
                println!("  Core         stopped");
            }
        }
    }
    if let Some(path) = &st.core_path {
        match &st.core_banner {
            Some(banner) => println!("  Core binary  {} ({})", path.display(), banner),
            None => println!("  Core binary  {}", path.display()),
        }
    } else if let Some(err) = &st.core_error {
        println!("  Core binary  unavailable: {err}");
    }

    let mixed = format!(
        "{}:{}",
        display_bind(&cfg.proxy.bind_address),
        st.active_mixed_port.unwrap_or(st.mixed_port)
    );
    println!(
        "  Mixed proxy  {}{}",
        mixed,
        if st.active_allow_lan.unwrap_or(st.allow_lan) {
            " (allow-lan: yes)"
        } else {
            " (allow-lan: no)"
        }
    );
    println!("  Mode         {}", st.mode);
    match &st.active_subscription {
        Some(sub) => println!(
            "  Subscription {} [{}] (updated {})",
            sub.name,
            sub.id,
            format_time(sub.updated_at)
        ),
        None => println!("  Subscription none (add one: clush sub add --name <NAME> <URL>)"),
    }
    if let Some(err) = &st.runtime_error {
        println!("  Runtime      error: {err}");
    } else if let Some(summary) = &st.runtime_summary {
        println!(
            "  Runtime      {} rules ({} base + {} override, mode {}), {} groups",
            summary.total_rules,
            summary.cached_base_rules,
            summary.override_rules,
            summary.override_mode_applied,
            summary.groups.len()
        );
    } else {
        println!("  Runtime      not generated");
    }
    let tun_state = match (st.running, st.active_tun) {
        (true, Some(true)) => "on (active)",
        (true, Some(false)) => "off (active)",
        _ => {
            if st.desired_tun {
                "enabled, waiting for core"
            } else {
                "off"
            }
        }
    };
    println!(
        "  TUN          {} (desired: {})",
        tun_state,
        if st.desired_tun { "on" } else { "off" }
    );
    println!("  System proxy {}", st.system_proxy);
    let geo_ok: Vec<String> = st
        .geo
        .iter()
        .filter(|g| g.exists)
        .map(|g| format!("{} {}", g.filename, human_size(g.size)))
        .collect();
    if geo_ok.is_empty() {
        println!("  Geo data     none (run `clush geo update`)");
    } else {
        println!("  Geo data     {}", geo_ok.join(", "));
    }
    Ok(std::process::ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Subscription commands
// ---------------------------------------------------------------------------

fn cmd_sub(engine: &Engine, cmd: SubCommand) -> Result<std::process::ExitCode> {
    match cmd {
        SubCommand::List { json } => {
            let meta = engine.subscriptions()?;
            if json {
                let items: Vec<_> = meta
                    .subscriptions
                    .iter()
                    .map(|s| {
                        json!({
                            "id": s.id,
                            "name": s.name,
                            "url": s.url,
                            "active": meta.active.as_deref() == Some(&s.id),
                            "created_at": s.created_at,
                            "updated_at": s.updated_at,
                            "auto_update": s.auto_update,
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&items)?);
                return Ok(std::process::ExitCode::SUCCESS);
            }
            if meta.subscriptions.is_empty() {
                println!("No subscriptions. Add one with `clush sub add --name <NAME> <URL>`.");
                return Ok(std::process::ExitCode::SUCCESS);
            }
            let rows: Vec<Vec<String>> = meta
                .subscriptions
                .iter()
                .map(|s| {
                    vec![
                        if meta.active.as_deref() == Some(&s.id) {
                            "*".to_string()
                        } else {
                            String::new()
                        },
                        s.id.clone(),
                        s.name.clone(),
                        s.url.clone(),
                        format_time_short(s.updated_at),
                        s.auto_update.to_string(),
                    ]
                })
                .collect();
            print_table(&["", "ID", "NAME", "URL", "UPDATED", "AUTO"], &rows);
        }
        SubCommand::Add {
            name,
            url,
            use_now,
            schedule,
        } => {
            let auto_update = schedule
                .schedule()
                .map(|schedule| AutoUpdate {
                    enabled: true,
                    schedule,
                })
                .unwrap_or_default();
            let sub = engine.add_subscription_with_auto_update(
                name.as_deref(),
                &url,
                use_now,
                auto_update,
            )?;
            let meta = engine.subscriptions()?;
            let active = meta.active.as_deref() == Some(&sub.id);
            println!("Added subscription `{}` [{}].", sub.name, sub.id);
            println!("  snapshot: subscriptions/{}.yaml", sub.id);
            println!(
                "  status:   {}",
                if active {
                    "active (runtime config rebuilt)"
                } else {
                    "inactive (activate with `clush sub use <ID>`)"
                }
            );
        }
        SubCommand::Remove { target } => {
            let out = engine.remove_subscription(&target)?;
            println!(
                "Removed subscription `{}` [{}].",
                out.removed.name, out.removed.id
            );
            match &out.new_active {
                Some(next) => {
                    println!("  active subscription is now `{}` [{}]", next.name, next.id)
                }
                None => {
                    if out.stopped_core {
                        println!("  no subscriptions remain; the core was stopped");
                    } else {
                        println!("  no subscriptions remain");
                    }
                }
            }
        }
        SubCommand::Rename { target, new_name } => {
            let sub = engine.rename_subscription(&target, &new_name)?;
            println!("Renamed subscription [{}] to `{}`.", sub.id, sub.name);
        }
        SubCommand::Use { target } => {
            let was_running = engine.live_core_state().is_some();
            let sub = engine.use_subscription(&target)?;
            println!(
                "Active subscription: `{}` [{}]{}.",
                sub.name,
                sub.id,
                if was_running {
                    " (running core reloaded)"
                } else {
                    ""
                }
            );
        }
        SubCommand::Update { targets, all } => {
            if all && !targets.is_empty() {
                bail!("use either `--all` or explicit subscription ids, not both");
            }
            let mut failed = 0usize;
            if all {
                let results = engine.update_all_subscriptions()?;
                if results.is_empty() {
                    println!("No subscriptions to update.");
                }
                for (old, res) in results {
                    match res {
                        Ok(sub) => println!(
                            "Updated `{}` [{}] ({})",
                            sub.name,
                            sub.id,
                            format_time_short(sub.updated_at)
                        ),
                        Err(e) => {
                            failed += 1;
                            eprintln!("Failed to update `{}` [{}]: {e:#}", old.name, old.id);
                        }
                    }
                }
            } else {
                let list: Vec<String> = if targets.is_empty() {
                    let meta = engine.subscriptions()?;
                    let active = meta.active().ok_or_else(|| {
                        anyhow!("no active subscription; specify an id or use --all")
                    })?;
                    vec![active.id.clone()]
                } else {
                    targets
                };
                for target in list {
                    match engine.update_subscription(&target) {
                        Ok(sub) => println!(
                            "Updated `{}` [{}] ({})",
                            sub.name,
                            sub.id,
                            format_time_short(sub.updated_at)
                        ),
                        Err(e) => {
                            failed += 1;
                            eprintln!("Failed to update `{target}`: {e:#}");
                        }
                    }
                }
            }
            if failed > 0 {
                bail!("{failed} subscription update(s) failed");
            }
        }
        SubCommand::Auto {
            action,
            target,
            schedule,
            json,
        } => {
            let meta = engine.subscriptions()?;
            let current = match target {
                Some(query) => meta.resolve(&query)?,
                None => meta
                    .active()
                    .ok_or_else(|| anyhow!("no active subscription; specify a target"))?,
            };
            let schedule = schedule.schedule();
            let sub = match action.unwrap_or(ToggleAction::Status) {
                ToggleAction::Status if schedule.is_some() => {
                    bail!("use 'sub auto on' to set a schedule")
                }
                ToggleAction::Status => current.clone(),
                ToggleAction::Off if schedule.is_some() => {
                    bail!("'sub auto off' preserves the saved schedule")
                }
                action => {
                    let settings = AutoUpdate {
                        enabled: action == ToggleAction::On,
                        schedule: schedule.unwrap_or(current.auto_update.schedule),
                    };
                    engine.edit_subscription_with_auto_update(
                        current,
                        None,
                        None,
                        Some(settings),
                    )?
                }
            };
            let running = engine.live_core_state().is_some();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "id": sub.id,
                        "name": sub.name,
                        "auto_update": sub.auto_update,
                        "core_running": running,
                    }))?
                );
            } else {
                let settings = sub.auto_update;
                let state = if settings.enabled { "on" } else { "off" };
                let schedule = match settings.schedule {
                    Schedule::IntervalMinutes(m) => format!("every {m} min"),
                    Schedule::DailyAt(t) => format!("daily at {t} local time"),
                };
                let paused = if settings.enabled && !running {
                    " (waiting for core)"
                } else {
                    ""
                };
                println!(
                    "{} [{}]  auto-update {state}, {schedule}{paused}",
                    sub.name, sub.id
                );
            }
        }
        SubCommand::Show { target, json } => {
            let details = engine.subscription_details(&target)?;
            let sub = &details.subscription;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "id": sub.id,
                        "name": sub.name,
                        "url": sub.url,
                        "active": details.active,
                        "created_at": sub.created_at,
                        "updated_at": sub.updated_at,
                        "auto_update": sub.auto_update,
                        "snapshot_path": engine.paths.snapshot(&sub.id),
                        "snapshot": details.snapshot,
                    }))?
                );
                return Ok(std::process::ExitCode::SUCCESS);
            }
            println!("Name       {}", sub.name);
            println!("ID         {}", sub.id);
            println!("URL        {}", sub.url);
            println!("Active     {}", if details.active { "yes" } else { "no" });
            println!("Created    {}", format_time(sub.created_at));
            println!("Updated    {}", format_time(sub.updated_at));
            println!("Auto       {}", sub.auto_update);
            println!("Snapshot   {}", engine.paths.snapshot(&sub.id).display());
            println!(
                "Contents   {} proxies, {} groups, {} providers, {} rules",
                details.snapshot.proxies,
                details.snapshot.groups,
                details.snapshot.providers,
                details.snapshot.rules
            );
            if !details.snapshot.group_names.is_empty() {
                println!("Groups     {}", details.snapshot.group_names.join(", "));
            }
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Node commands
// ---------------------------------------------------------------------------

fn cmd_node(engine: &Engine, cmd: NodeCommand) -> Result<std::process::ExitCode> {
    match cmd {
        NodeCommand::List { group, json } => {
            let groups = engine.groups()?;
            if let Some(name) = group {
                let g = groups
                    .into_iter()
                    .find(|g| g.name == name)
                    .ok_or_else(|| anyhow!("proxy group `{name}` not found"))?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&g)?);
                    return Ok(std::process::ExitCode::SUCCESS);
                }
                println!("Group {} ({})", g.name, g.kind);
                let rows: Vec<Vec<String>> = g
                    .nodes
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        vec![
                            (i + 1).to_string(),
                            if n.selected {
                                "*".into()
                            } else {
                                String::new()
                            },
                            n.name.clone(),
                            n.kind.clone(),
                            n.delay
                                .map(|d| format!("{d} ms"))
                                .unwrap_or_else(|| "-".into()),
                        ]
                    })
                    .collect();
                print_table(&["#", "", "NODE", "TYPE", "DELAY"], &rows);
            } else {
                if json {
                    println!("{}", serde_json::to_string_pretty(&groups)?);
                    return Ok(std::process::ExitCode::SUCCESS);
                }
                let rows: Vec<Vec<String>> = groups
                    .iter()
                    .map(|g| {
                        vec![
                            g.name.clone(),
                            g.kind.clone(),
                            g.now.clone().unwrap_or_else(|| "-".into()),
                            g.nodes.len().to_string(),
                        ]
                    })
                    .collect();
                print_table(&["GROUP", "TYPE", "SELECTED", "NODES"], &rows);
                println!(
                    "\nShow nodes with `clush node list <GROUP>` or switch with `clush node use [-g GROUP] <NODE>`."
                );
            }
        }
        NodeCommand::Use { group, index, node } => {
            let msg = match (index, node) {
                (Some(i), None) => {
                    let g = group.ok_or_else(|| anyhow!("`--index` requires `--group <GROUP>`"))?;
                    engine.select_node(Some(&g), "", Some(i))?
                }
                (None, Some(n)) => engine.select_node(group.as_deref(), &n, None)?,
                _ => bail!(
                    "specify a node name (`node use [-g GROUP] <NODE>`) or `node use -g GROUP --index N`"
                ),
            };
            println!("Selected {msg}.");
        }
        NodeCommand::Mask { nodes, json } => {
            let out = engine.mask_nodes(&nodes)?;
            print_mask_outcome(&out, json)?;
        }
        NodeCommand::Unmask { nodes, all, json } => {
            let out = if all {
                engine.clear_node_masks()?
            } else {
                engine.unmask_nodes(&nodes)?
            };
            print_mask_outcome(&out, json)?;
        }
        NodeCommand::Masked { json } => {
            let (sub, masks) = engine.node_masks(None)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "subscription": sub.id,
                        "subscription_name": sub.name,
                        "masked": masks,
                    }))?
                );
            } else if masks.is_empty() {
                println!("No masked nodes in `{}`.", sub.name);
            } else {
                println!("Masked nodes in `{}` ({}):", sub.name, masks.len());
                for name in &masks {
                    println!("  ⊘ {name}");
                }
            }
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn print_mask_outcome(out: &crate::engine::NodeMaskOutcome, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(out)?);
        return Ok(());
    }
    if out.changed {
        println!(
            "Node masks updated for `{}`: {} node(s) masked.",
            out.subscription_name, out.masked
        );
    } else {
        println!(
            "No change: `{}` has {} masked node(s).",
            out.subscription_name, out.masked
        );
    }
    if out.active {
        if out.reloaded {
            println!("  running core reloaded");
        } else {
            println!("  core is not running; masks apply on next start");
        }
    } else {
        println!("  subscription is not active; masks apply when activated");
    }
    for w in &out.warnings {
        eprintln!("warning: {w}");
    }
    Ok(())
}

fn cmd_core(engine: &Engine, command: CoreCommand) -> Result<std::process::ExitCode> {
    let cfg = engine.config()?;
    match command {
        CoreCommand::Path { json } => {
            let path = engine.resolve_core_path(&cfg)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "path": path }))?
                );
            } else {
                println!("{}", path.display());
            }
        }
        CoreCommand::Version { json } => {
            let (path, banner) = engine.core_info(&cfg)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "path": path,
                        "banner": banner,
                    }))?
                );
            } else {
                println!("{}", path.display());
                println!("{}", banner);
            }
        }
        CoreCommand::Validate { json } => {
            let summary = engine.validate_current()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "valid": true,
                        "group_count": summary.groups.len(),
                        "groups": summary.groups,
                        "rule_count": summary.total_rules,
                        "base_rules": summary.cached_base_rules,
                        "override_rules": summary.override_rules,
                        "override_mode": summary.override_mode_applied,
                        "warnings": summary.warnings,
                    }))?
                );
            } else {
                println!(
                    "Configuration is valid: {} group(s), {} rule(s) ({} base + {} override, {})",
                    summary.groups.len(),
                    summary.total_rules,
                    summary.cached_base_rules,
                    summary.override_rules,
                    summary.override_mode_applied
                );
                for w in &summary.warnings {
                    println!("note: {w}");
                }
            }
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn cmd_mode(
    engine: &Engine,
    value: Option<ProxyMode>,
    json: bool,
) -> Result<std::process::ExitCode> {
    match value {
        Some(mode) => {
            engine.set_mode(mode)?;
            let running = engine.live_core_state().is_some();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "mode": mode.as_str(),
                        "running": running,
                    }))?
                );
            } else {
                println!("Mode set to {mode}.");
                if !running {
                    println!("  (saved; core is not running)");
                }
            }
        }
        None => {
            let state = engine.live_core_state();
            let running = state.is_some();
            let mode = match state {
                Some(state) => {
                    let api = crate::api::ApiClient::new(&state.api_addr, &state.secret)
                        .with_timeout(Duration::from_millis(900));
                    match api
                        .configs()
                        .ok()
                        .and_then(|c| c.mode.parse::<ProxyMode>().ok())
                    {
                        Some(m) => m,
                        None => engine.config()?.proxy.mode,
                    }
                }
                None => engine.config()?.proxy.mode,
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "mode": mode.as_str(),
                        "running": running,
                    }))?
                );
            } else {
                println!("{mode}");
            }
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Rule overrides
// ---------------------------------------------------------------------------

fn cmd_rules(engine: &Engine, cmd: RulesCommand) -> Result<std::process::ExitCode> {
    match cmd {
        RulesCommand::List { json } => {
            let ov = engine.overrides()?;
            let summary = engine.status(false).ok().and_then(|s| s.runtime_summary);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "mode": ov.mode,
                        "rules": ov.rules,
                        "base_rules": summary.as_ref().map(|s| s.cached_base_rules),
                        "total_rules": summary.as_ref().map(|s| s.total_rules),
                    }))?
                );
                return Ok(std::process::ExitCode::SUCCESS);
            }
            println!(
                "Override mode: {} | {} custom rule(s)",
                ov.mode,
                ov.rules.len()
            );
            if let Some(summary) = &summary {
                println!(
                    "Effective: {} subscription rule(s) + {} override(s) = {} rule(s)",
                    summary.cached_base_rules, summary.override_rules, summary.total_rules
                );
            }
            if ov.rules.is_empty() {
                println!("No custom rules. Add one with `clush rules add '<RULE>'`.");
            } else {
                for (i, rule) in ov.rules.iter().enumerate() {
                    println!("{:>3}. {}", i + 1, rule);
                }
            }
        }
        RulesCommand::Add { rule } => {
            let saved = engine.add_rule(&rule)?;
            let count = engine.overrides()?.rules.len();
            println!("Added override rule #{count}: {saved}");
        }
        RulesCommand::Remove { index } => {
            let removed = engine.remove_rule(index)?;
            println!("Removed override rule #{index}: {removed}");
        }
        RulesCommand::Clear => {
            let count = engine.clear_rules()?;
            println!("Cleared {count} override rule(s).");
        }
        RulesCommand::Mode { value } => {
            if let Some(mode) = value {
                engine.set_overrides_mode(mode)?;
                println!("Override mode set to {mode}.");
            } else {
                println!("{}", engine.overrides()?.mode);
            }
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Geo databases
// ---------------------------------------------------------------------------

fn cmd_geo(engine: &Engine, cmd: GeoCommand) -> Result<std::process::ExitCode> {
    match cmd {
        GeoCommand::Update { target, url } => {
            let target = target.unwrap_or(GeoTarget::All);
            let target_label = match target {
                GeoTarget::Geoip => "geoip",
                GeoTarget::Geosite => "geosite",
                GeoTarget::Mmdb => "mmdb",
                GeoTarget::Asn => "asn",
                GeoTarget::All => "all",
            };
            println!("Updating geo databases ({target_label})...");
            let out = engine.update_geo(target, url.as_deref())?;
            for item in &out.updated {
                println!(
                    "  {:<12} {:>9}  {}",
                    item.filename,
                    human_size(item.size),
                    item.url
                );
            }
            if out.restarted_core {
                println!("  running core restarted to load the new databases");
            } else if out.restart_required {
                println!("  restart the foreground service/core to load the new databases");
            } else {
                println!("  core is not running; new databases load on next start");
            }
            for w in &out.warnings {
                eprintln!("warning: {w}");
            }
        }
        GeoCommand::Status { json } => {
            let list = engine.geo_status()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(std::process::ExitCode::SUCCESS);
            }
            let rows: Vec<Vec<String>> = list
                .iter()
                .map(|g| {
                    vec![
                        g.filename.clone(),
                        if g.exists {
                            human_size(g.size)
                        } else {
                            "missing".to_string()
                        },
                        if g.updated_at > 0 {
                            format_time_short(g.updated_at)
                        } else {
                            "-".to_string()
                        },
                        g.source_url
                            .clone()
                            .unwrap_or_else(|| g.configured_url.clone()),
                    ]
                })
                .collect();
            print_table(&["FILE", "SIZE", "UPDATED", "SOURCE"], &rows);
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Delay tests
// ---------------------------------------------------------------------------

fn outcome_cell(outcome: &DelayOutcome) -> String {
    match outcome {
        DelayOutcome::Ok { delay_ms } => format!("{delay_ms} ms"),
        DelayOutcome::Timeout => "timeout".to_string(),
        DelayOutcome::Failed { message } => {
            if message.is_empty() {
                "failed".to_string()
            } else {
                format!("failed ({message})")
            }
        }
    }
}

fn cmd_test(engine: &Engine, args: TestArgs) -> Result<std::process::ExitCode> {
    let cfg = engine.config()?;
    let opts = TestOptions::with_overrides(&cfg, args.url, args.timeout, args.concurrency)?;
    let groups = engine.groups()?;
    let group_name = if args.all {
        "GLOBAL".to_string()
    } else {
        match &args.group {
            Some(g) => g.clone(),
            None => engine
                .default_test_group(&groups)
                .ok_or_else(|| anyhow!("no proxy groups available"))?,
        }
    };
    let group = groups
        .iter()
        .find(|g| g.name == group_name)
        .ok_or_else(|| anyhow!("proxy group `{group_name}` not found"))?;
    let targets: Vec<String> = if args.nodes.is_empty() {
        group.nodes.iter().map(|n| n.name.clone()).collect()
    } else {
        for wanted in &args.nodes {
            if !group.nodes.iter().any(|n| &n.name == wanted) {
                bail!("node `{wanted}` is not in group `{group_name}`");
            }
        }
        args.nodes.clone()
    };
    if targets.is_empty() {
        bail!("group `{group_name}` has no nodes");
    }
    if !args.json {
        println!(
            "Testing {} node(s) in `{}` via {} (timeout {} ms, concurrency {})...",
            targets.len(),
            group_name,
            opts.url,
            opts.timeout_ms,
            opts.concurrency
        );
    }
    let results = engine.test_targets(&targets, &opts, |_i, _name, _outcome| {})?;
    if args.json {
        let items: Vec<_> = results
            .iter()
            .map(|(name, outcome)| {
                json!({
                    "name": name,
                    "status": match outcome {
                        DelayOutcome::Ok { .. } => "ok",
                        DelayOutcome::Timeout => "timeout",
                        DelayOutcome::Failed { .. } => "failed",
                    },
                    "delay_ms": outcome.delay(),
                    "error": match outcome {
                        DelayOutcome::Failed { message } => Some(message.clone()),
                        _ => None,
                    }
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "group": group_name,
                "url": opts.url,
                "timeout_ms": opts.timeout_ms,
                "results": items,
            }))?
        );
    } else {
        let rows: Vec<Vec<String>> = results
            .iter()
            .map(|(name, outcome)| vec![name.clone(), outcome_cell(outcome)])
            .collect();
        print_table(&["NODE", "RESULT"], &rows);
    }
    Ok(std::process::ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// TUN / system proxy
// ---------------------------------------------------------------------------

fn cmd_tun(engine: &Engine, action: ToggleAction, json: bool) -> Result<std::process::ExitCode> {
    let live = engine.live_core_state();
    let was_running = live.is_some();
    let foreground = live.as_ref().is_some_and(|state| !state.detached);
    if matches!(action, ToggleAction::On) && was_running && !foreground {
        engine.ensure_tun_privileges(true)?;
    }
    let change = match action {
        ToggleAction::Status => crate::engine::TunChange::Unchanged,
        ToggleAction::On => engine.set_tun(true)?,
        ToggleAction::Off => engine.set_tun(false)?,
    };
    let warnings = change
        .restarted()
        .map(|o| o.warnings.clone())
        .unwrap_or_default();
    for w in &warnings {
        eprintln!("warning: {w}");
    }

    if json {
        let cfg = engine.config()?;
        let st = engine.status(false)?;
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "desired": cfg.tun.enable,
                "running": st.running,
                "active": st.active_tun,
                "stack": cfg.tun.stack.as_str(),
                "device": cfg.tun.device,
                "auto_route": cfg.tun.auto_route,
                "auto_detect_interface": cfg.tun.auto_detect_interface,
                "strict_route": cfg.tun.strict_route,
                "mtu": cfg.tun.mtu,
                "dns_hijack": cfg.tun.dns_hijack,
                "restarted": change.restarted().is_some(),
                "restart_required": change.restart_required(),
                "pid": change.restarted().map(|o| o.state.pid),
                "warnings": warnings,
            }))?
        );
        return Ok(std::process::ExitCode::SUCCESS);
    }

    match action {
        ToggleAction::Status => {
            let st = engine.status(false)?;
            println!(
                "TUN desired: {}; active: {}",
                if st.desired_tun { "on" } else { "off" },
                match (st.running, st.active_tun) {
                    (true, Some(true)) => "yes",
                    (true, Some(false)) => "no",
                    _ => "core not running",
                }
            );
        }
        ToggleAction::On | ToggleAction::Off => {
            let enable = matches!(action, ToggleAction::On);
            match change {
                crate::engine::TunChange::Unchanged => {
                    println!(
                        "TUN is already {}.",
                        if enable { "enabled" } else { "disabled" }
                    );
                }
                crate::engine::TunChange::Restarted(start) => {
                    println!(
                        "TUN {}; core restarted (pid {}, mihomo {}).",
                        if enable { "enabled" } else { "disabled" },
                        start.state.pid,
                        start.version.version
                    );
                    println!("  system proxy: {}", start.system_proxy);
                }
                crate::engine::TunChange::RestartRequired => {
                    println!(
                        "TUN {} (saved; restart the foreground service/core to apply it).",
                        if enable { "enabled" } else { "disabled" }
                    );
                }
                crate::engine::TunChange::Saved => {
                    println!(
                        "TUN {} (saved; {}).",
                        if enable { "enabled" } else { "disabled" },
                        if was_running {
                            "no restart was needed"
                        } else {
                            "core is not running, it takes effect on next start"
                        }
                    );
                }
            }
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn print_system_proxy_status(st: &system_proxy::SystemProxyStatus, running: bool) {
    println!("System proxy: {st}");
    if !st.desired {
        return;
    }
    if !running {
        println!("  Core is stopped; the preference is applied on next `clush start`.");
    }
    match st.resolved_backend {
        system_proxy::ResolvedBackend::Env if st.active => {
            println!("  Current shell: eval \"$(clush env)\"");
            println!(
                "  New shells: add eval \"$(clush shell-hook --shell bash)\" to your shell rc"
            );
        }
        system_proxy::ResolvedBackend::Gsettings => {
            println!("  GNOME proxy settings are managed through gsettings.");
        }
        _ => {}
    }
}

fn cmd_system_proxy(
    engine: &Engine,
    action: ToggleAction,
    json: bool,
) -> Result<std::process::ExitCode> {
    let running = engine.live_core_state().is_some();
    let st = match action {
        ToggleAction::Status => engine.system_proxy_status()?,
        ToggleAction::On => engine.set_system_proxy(true)?,
        ToggleAction::Off => engine.set_system_proxy(false)?,
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&st)?);
        return Ok(std::process::ExitCode::SUCCESS);
    }
    print_system_proxy_status(&st, running);
    Ok(std::process::ExitCode::SUCCESS)
}

// ---------------------------------------------------------------------------
// Logs
// ---------------------------------------------------------------------------

fn cmd_logs(engine: &Engine, lines: usize, follow: bool) -> Result<std::process::ExitCode> {
    let path = engine.log_path();
    if !follow {
        let tail = crate::util::tail_lines(&path, lines.max(1), 1024 * 1024)?;
        for line in tail {
            println!("{line}");
        }
        return Ok(std::process::ExitCode::SUCCESS);
    }
    let tail = crate::util::tail_lines(&path, lines.max(1), 1024 * 1024)?;
    for line in &tail {
        println!("{line}");
    }
    let _ = std::io::stdout().flush();
    let mut offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    loop {
        let (chunk, new_offset) = read_new_log_bytes(&path, offset)?;
        if new_offset < offset {
            offset = 0;
            continue;
        }
        if !chunk.is_empty() {
            print!("{chunk}");
            let _ = std::io::stdout().flush();
        }
        offset = new_offset;
        std::thread::sleep(Duration::from_millis(250));
    }
}

// ---------------------------------------------------------------------------
// Doctor
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
struct Check {
    name: String,
    status: CheckStatus,
    detail: String,
}

fn cmd_doctor(engine: &Engine, json: bool) -> Result<std::process::ExitCode> {
    let mut checks = Vec::new();
    let cfg = match engine.config() {
        Ok(c) => c,
        Err(e) => {
            checks.push(Check {
                name: "config".into(),
                status: CheckStatus::Fail,
                detail: e.to_string(),
            });
            return finish_doctor(checks, json);
        }
    };
    checks.push(Check {
        name: "config".into(),
        status: CheckStatus::Ok,
        detail: format!("{} (valid)", engine.paths.config().display()),
    });

    // Core binary.
    let core_path = match engine.core_info(&cfg) {
        Ok((path, banner)) => {
            checks.push(Check {
                name: "core".into(),
                status: CheckStatus::Ok,
                detail: format!("{} ({banner})", path.display()),
            });
            Some(path)
        }
        Err(e) => {
            checks.push(Check {
                name: "core".into(),
                status: CheckStatus::Fail,
                detail: format!("{e:#}"),
            });
            None
        }
    };

    // Subscriptions / runtime plan.
    match engine.subscriptions() {
        Ok(meta) if meta.active().is_none() => checks.push(Check {
            name: "subscription".into(),
            status: CheckStatus::Warn,
            detail: "no active subscription (clush sub add --name <NAME> <URL>)".into(),
        }),
        Ok(_meta) => match engine.current_plan() {
            Ok(Some((_, summary))) => checks.push(Check {
                name: "subscription".into(),
                status: CheckStatus::Ok,
                detail: format!(
                    "{} [{}]: {} groups, {} rules ({})",
                    summary.subscription_name,
                    summary.subscription,
                    summary.groups.len(),
                    summary.total_rules,
                    summary.override_mode_applied
                ),
            }),
            Ok(None) => checks.push(Check {
                name: "subscription".into(),
                status: CheckStatus::Warn,
                detail: "no active subscription".into(),
            }),
            Err(e) => checks.push(Check {
                name: "subscription".into(),
                status: CheckStatus::Fail,
                detail: format!("{e:#}"),
            }),
        },
        Err(e) => checks.push(Check {
            name: "subscription".into(),
            status: CheckStatus::Fail,
            detail: format!("{e:#}"),
        }),
    }

    // Running state.
    let st = engine.status(false).ok();
    if let Some(st) = &st {
        if st.running {
            checks.push(Check {
                name: "core state".into(),
                status: CheckStatus::Ok,
                detail: format!(
                    "running (pid {}, controller {})",
                    st.state.as_ref().map(|s| s.pid).unwrap_or(0),
                    st.state
                        .as_ref()
                        .map(|s| s.api_addr.clone())
                        .unwrap_or_default()
                ),
            });
        } else if st.stale_state.is_some() {
            checks.push(Check {
                name: "core state".into(),
                status: CheckStatus::Warn,
                detail: "stale core.state will be cleaned on next start/stop".into(),
            });
        } else {
            checks.push(Check {
                name: "core state".into(),
                status: CheckStatus::Ok,
                detail: "stopped".into(),
            });
        }
    }

    // Ports.
    if engine.live_core_state().is_none() {
        let ctrl = split_host_port(&cfg.proxy.controller)
            .map(|(_, p)| p.parse::<u16>().unwrap_or(0))
            .unwrap_or(0);
        let ctrl_host = split_host_port(&cfg.proxy.controller)
            .map(|(h, _)| h)
            .unwrap_or("127.0.0.1");
        let mut port_ok = true;
        let mut details = Vec::new();
        for (label, host, port) in [
            (
                "mixed",
                cfg.proxy.bind_address.as_str(),
                cfg.proxy.mixed_port,
            ),
            ("controller", ctrl_host, ctrl),
        ] {
            let bind_host = if host == "*" { "0.0.0.0" } else { host };
            match TcpListener::bind((bind_host, port)) {
                Ok(l) => {
                    drop(l);
                    details.push(format!("{label} {bind_host}:{port} free"));
                }
                Err(e) => {
                    port_ok = false;
                    details.push(format!("{label} {bind_host}:{port} unavailable ({e})"));
                }
            }
        }
        checks.push(Check {
            name: "ports".into(),
            status: if port_ok {
                CheckStatus::Ok
            } else {
                CheckStatus::Fail
            },
            detail: details.join("; "),
        });
    }

    // TUN prerequisites.
    match core::check_tun_privileges_for(core_path.as_deref()) {
        Ok(()) => checks.push(Check {
            name: "tun".into(),
            status: CheckStatus::Ok,
            detail: format!(
                "privileges available; desired={}",
                if cfg.tun.enable { "on" } else { "off" }
            ),
        }),
        Err(e) => checks.push(Check {
            name: "tun".into(),
            status: if cfg.tun.enable {
                CheckStatus::Fail
            } else {
                CheckStatus::Warn
            },
            detail: e.to_string(),
        }),
    }

    // System proxy backend.
    let sp = system_proxy::status(&cfg, &engine.paths);
    let sp_check = match sp.resolved_backend {
        system_proxy::ResolvedBackend::Env => Check {
            name: "system proxy".into(),
            status: CheckStatus::Ok,
            detail: format!(
                "backend env (headless-friendly); desired={}, active={}",
                sp.desired, sp.active
            ),
        },
        system_proxy::ResolvedBackend::Gsettings => {
            if system_proxy::gsettings_available() {
                Check {
                    name: "system proxy".into(),
                    status: CheckStatus::Ok,
                    detail: format!(
                        "backend gsettings; desired={}, active={}",
                        sp.desired, sp.active
                    ),
                }
            } else {
                Check {
                    name: "system proxy".into(),
                    status: if sp.desired {
                        CheckStatus::Fail
                    } else {
                        CheckStatus::Warn
                    },
                    detail: "gsettings backend requested but no GNOME session bus is available"
                        .into(),
                }
            }
        }
    };
    checks.push(sp_check);

    // Geo files.
    let geo = engine.geo_status().unwrap_or_default();
    let present: Vec<String> = geo
        .iter()
        .filter(|g| g.exists)
        .map(|g| format!("{} {}", g.filename, human_size(g.size)))
        .collect();
    let missing: Vec<String> = geo
        .iter()
        .filter(|g| !g.exists)
        .map(|g| g.filename.clone())
        .collect();
    checks.push(Check {
        name: "geo data".into(),
        status: if present.is_empty() {
            CheckStatus::Warn
        } else if missing.is_empty() {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail: if missing.is_empty() {
            present.join(", ")
        } else {
            format!(
                "present: {}; missing: {} (run `clush geo update`)",
                if present.is_empty() {
                    "none".to_string()
                } else {
                    present.join(", ")
                },
                missing.join(", ")
            )
        },
    });

    finish_doctor(checks, json)
}

fn finish_doctor(checks: Vec<Check>, json: bool) -> Result<std::process::ExitCode> {
    let failed = checks.iter().any(|c| c.status == CheckStatus::Fail);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": !failed,
                "checks": checks,
            }))?
        );
    } else {
        for check in &checks {
            let tag = match check.status {
                CheckStatus::Ok => "OK  ",
                CheckStatus::Warn => "WARN",
                CheckStatus::Fail => "FAIL",
            };
            println!("[{tag}] {:<13} {}", check.name, check.detail);
        }
    }
    Ok(if failed {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    })
}

// ---------------------------------------------------------------------------
// Output helpers
// ---------------------------------------------------------------------------

/// Print a simple aligned table using Unicode display widths.
fn print_table(headers: &[&str], rows: &[Vec<String>]) {
    let cols = headers.len();
    let mut widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate().take(cols) {
            widths[i] = widths[i].max(display_width(cell));
        }
    }
    let print_row = |cells: &[String]| {
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate().take(cols) {
            let pad = widths[i].saturating_sub(display_width(cell));
            line.push_str(cell);
            if i + 1 < cols {
                line.push_str(&" ".repeat(pad + 2));
            }
        }
        println!("{}", line.trim_end());
    };
    let header_cells: Vec<String> = headers.iter().map(|s| s.to_string()).collect();
    print_row(&header_cells);
    for row in rows {
        print_row(row);
    }
}

fn display_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// Helper for `test` and TUI reuse.
pub fn summarize_outcome(outcome: &DelayOutcome) -> String {
    outcome_cell(outcome)
}

/// Expose shell quote-independent config summary used by tests.
#[allow(dead_code)]
pub fn config_path_of(paths: &Paths) -> PathBuf {
    paths.config()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn subcommand_aliases_parse() {
        let cli = Cli::try_parse_from(["clush", "sysproxy", "status"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::SystemProxy {
                action: Some(ToggleAction::Status),
                ..
            })
        ));
        let cli = Cli::try_parse_from(["clush", "rules", "mode", "append"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Rules(RulesCommand::Mode { .. }))
        ));
        for args in [
            vec!["clush", "subscription", "list"],
            vec!["clush", "subscriptions", "list"],
            vec!["clush", "subs", "list"],
            vec!["clush", "nodes", "list"],
            vec!["clush", "kernel", "path"],
            vec!["clush", "rule", "list"],
            vec!["clush", "overrides", "list"],
            vec!["clush", "geodata", "status"],
            vec!["clush", "speedtest"],
            vec!["clush", "delay"],
            vec!["clush", "sub", "import", "https://example.com/sub.yaml"],
            vec!["clush", "sys-proxy", "status"],
        ] {
            assert!(
                Cli::try_parse_from(&args).is_ok(),
                "alias failed to parse: {args:?}"
            );
        }
    }

    #[test]
    fn sub_add_argument_grammar() {
        let cli = Cli::try_parse_from([
            "clush",
            "sub",
            "add",
            "--name",
            "Main",
            "https://example.com/sub.yaml",
            "--use",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Sub(SubCommand::Add {
                name, url, use_now, ..
            })) => {
                assert_eq!(name.as_deref(), Some("Main"));
                assert_eq!(url, "https://example.com/sub.yaml");
                assert!(use_now);
            }
            other => panic!("unexpected parse: {other:?}"),
        }
        // URL-only form and the backward-compatible --use-now alias.
        let cli = Cli::try_parse_from([
            "clush",
            "sub",
            "add",
            "https://example.com/a.yaml",
            "--use-now",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Sub(SubCommand::Add { name, use_now, .. })) => {
                assert!(name.is_none());
                assert!(use_now);
            }
            other => panic!("unexpected parse: {other:?}"),
        }
        // The old ambiguous `sub add NAME URL` form is intentionally rejected.
        assert!(
            Cli::try_parse_from(["clush", "sub", "add", "Main", "https://example.com"]).is_err()
        );
    }

    #[test]
    fn node_use_argument_grammar() {
        let parsed = |args: &[&str]| Cli::try_parse_from(args);
        assert!(parsed(&["clush", "node", "use", "-g", "Proxy", "DIRECT"]).is_ok());
        assert!(parsed(&["clush", "node", "use", "DIRECT"]).is_ok());
        assert!(parsed(&["clush", "node", "use", "-g", "Proxy", "--index", "2"]).is_ok());
        // --index requires a group, is 1-based, and cannot be combined with a node name.
        assert!(parsed(&["clush", "node", "use", "--index", "2"]).is_err());
        assert!(parsed(&["clush", "node", "use", "-g", "Proxy", "--index", "0"]).is_err());
        assert!(
            parsed(&[
                "clush", "node", "use", "-g", "Proxy", "--index", "2", "DIRECT"
            ])
            .is_err()
        );
        // Neither a node nor --index is rejected.
        assert!(parsed(&["clush", "node", "use", "-g", "Proxy"]).is_err());
        // The old two-positional form is intentionally gone.
        assert!(parsed(&["clush", "node", "use", "Proxy", "DIRECT"]).is_err());
    }

    #[test]
    fn test_all_conflicts_with_group() {
        assert!(Cli::try_parse_from(["clush", "test", "--all"]).is_ok());
        assert!(Cli::try_parse_from(["clush", "test", "-g", "GLOBAL"]).is_ok());
        assert!(Cli::try_parse_from(["clush", "test", "--all", "-g", "GLOBAL"]).is_err());
    }
}
