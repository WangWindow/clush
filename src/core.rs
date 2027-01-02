//! Core binary discovery, detached process spawning and process identity checks.

use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io::{IsTerminal, Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::api::{ApiClient, VersionInfo};
use crate::config::{AppConfig, Paths};
use crate::util::{atomic_write_str, now_unix, resolve_against};

/// Core binary name searched next to the executable and on `PATH`.
pub const CORE_NAMES: &[&str] = &["mihomo"];

/// Size at which `core.log` is rotated to `core.log.1` on the next start.
pub const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;

/// On-disk record of a running (or recently running) core process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreState {
    pub pid: i32,
    #[serde(default)]
    pub pgid: i32,
    pub api_addr: String,
    pub secret: String,
    pub core_path: String,
    pub config_path: String,
    /// `/proc/<pid>/stat` field 22, used to detect PID reuse.
    #[serde(default)]
    pub start_ticks: u64,
    #[serde(default)]
    pub started_at: i64,
    /// True when the core was started via double-fork and is owned by init.
    #[serde(default)]
    pub detached: bool,
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Clone, Default)]
pub struct ProcStat {
    pub state: char,
    pub start_ticks: u64,
}

/// Read process state and start time from `/proc/<pid>/stat`.
pub fn read_proc_stat(pid: i32) -> Option<ProcStat> {
    if pid <= 1 {
        return None;
    }
    let content = fs::read(format!("/proc/{pid}/stat")).ok()?;
    // The comm field is parenthesised and may itself contain spaces or ')'.
    // The executable name need not be valid UTF-8. Only parse the ASCII fields.
    let close = content.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(content.get(close + 2..)?).ok()?;
    let mut fields = rest.split_ascii_whitespace();
    let state = fields.next()?.chars().next()?; // field 3
    let start_ticks = fields.nth(18)?.parse().ok()?; // field 22
    Some(ProcStat { state, start_ticks })
}

/// True when the PID exists and is not a zombie/dead process.
pub fn process_alive(pid: i32) -> bool {
    match read_proc_stat(pid) {
        Some(st) => !matches!(st.state, 'Z' | 'X' | 'x'),
        None => false,
    }
}

/// Check that `state` still refers to the exact process we launched.
pub fn state_matches_process(state: &CoreState) -> bool {
    let Some(stat) = read_proc_stat(state.pid) else {
        return false;
    };
    if matches!(stat.state, 'Z' | 'X' | 'x') {
        return false;
    }
    if state.start_ticks == 0 || stat.start_ticks != state.start_ticks {
        return false;
    }
    let cmdline = match fs::read(format!("/proc/{}/cmdline", state.pid)) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let mut args = cmdline.split(|&b| b == 0);
    // Match the launch arguments in position. An arbitrary occurrence of the
    // config path in another program's argv is not evidence of ownership.
    args.next() == Some(state.core_path.as_bytes())
        && args.next() == Some(b"-d")
        && args.next().is_some_and(|home| !home.is_empty())
        && args.next() == Some(b"-f")
        && args.next() == Some(state.config_path.as_bytes())
}

pub fn load_state(paths: &Paths) -> Result<Option<CoreState>> {
    let path = paths.core_state();
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let state: CoreState =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(Some(state))
}

pub fn save_state(paths: &Paths, state: &CoreState) -> Result<()> {
    let body = toml::to_string_pretty(state).context("serializing core state")?;
    atomic_write_str(&paths.core_state(), &body, 0o600)
}

pub fn remove_state(paths: &Paths) {
    let _ = fs::remove_file(paths.core_state());
}

/// Rotate the core log if it grew beyond `LOG_ROTATE_BYTES`.
pub fn rotate_log(paths: &Paths) -> Result<()> {
    let log = paths.core_log();
    match fs::metadata(&log) {
        Ok(meta) if meta.len() >= LOG_ROTATE_BYTES => {
            let old = paths.core_log_old();
            match fs::rename(&log, &old) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("rotating {}", log.display())),
            }
        }
        _ => {}
    }
    Ok(())
}

/// Read a short tail of the core log for error messages and the TUI log tab.
pub fn log_tail_text(paths: &Paths, max_lines: usize) -> String {
    match crate::util::tail_lines(&paths.core_log(), max_lines, 128 * 1024) {
        Ok(lines) => lines.join("\n"),
        Err(e) => format!("(unable to read core.log: {e})"),
    }
}

fn is_executable_file(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(meta) => meta.is_file() && (meta.permissions().mode() & 0o111) != 0,
        Err(_) => false,
    }
}

/// Resolve which core binary to use.
///
/// Precedence: CLI/env override, `core.path` from config, a sibling `mihomo`
/// binary next to the `clush` executable, then `mihomo` on `PATH`.
/// Only mihomo is supported so the CLI flags, config schema and REST API
/// surface stay stable and compatible.
pub fn resolve_core(
    cli_override: Option<&Path>,
    cfg: &AppConfig,
    paths: &Paths,
) -> Result<PathBuf> {
    if let Some(p) = cli_override {
        if !is_executable_file(p) {
            bail!(
                "core binary {} does not exist or is not executable",
                p.display()
            );
        }
        return fs::canonicalize(p).with_context(|| format!("resolving {}", p.display()));
    }
    if let Some(configured) = cfg.core.path.as_deref() {
        let resolved = resolve_against(&paths.home, configured);
        if !is_executable_file(&resolved) {
            bail!(
                "configured core.path {} does not exist or is not executable",
                resolved.display()
            );
        }
        return fs::canonicalize(&resolved)
            .with_context(|| format!("resolving {}", resolved.display()));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for name in CORE_NAMES {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return fs::canonicalize(&candidate)
                    .with_context(|| format!("resolving {}", candidate.display()));
            }
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in CORE_NAMES {
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    return fs::canonicalize(&candidate)
                        .with_context(|| format!("resolving {}", candidate.display()));
                }
            }
        }
    }
    bail!(
        "mihomo core not found. Install `mihomo` on PATH, place it next to clush, \
         set core.path in config.toml, or pass --core <PATH>"
    )
}

struct Captured {
    success: bool,
    combined: String,
}

fn open_private_temp(path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating temporary file {}", path.display()))
}

/// Run a short-lived command with a timeout, capturing stdout+stderr to files
/// (avoiding pipe-buffer deadlocks and hanging forever on a stuck core).
fn run_captured(program: &Path, args: &[&str], cwd: &Path, timeout: Duration) -> Result<Captured> {
    let tmp_dir = std::env::temp_dir();
    let nonce = format!(
        "clush-cmd-{}-{}",
        std::process::id(),
        crate::util::random_hex(6)
    );
    let out_path = tmp_dir.join(format!("{nonce}.out"));
    let err_path = tmp_dir.join(format!("{nonce}.err"));
    let out_file = open_private_temp(&out_path)?;
    let err_file = open_private_temp(&err_path)?;

    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_file))
        .stderr(Stdio::from(err_file));
    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to run {}", program.display()))?;
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break std::process::ExitStatus::default();
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = fs::remove_file(&out_path);
                let _ = fs::remove_file(&err_path);
                return Err(e).context("waiting for core command");
            }
        }
    };
    let mut combined = String::new();
    if let Ok(mut f) = File::open(&out_path) {
        let mut s = String::new();
        let _ = f.read_to_string(&mut s);
        combined.push_str(&s);
    }
    if let Ok(mut f) = File::open(&err_path) {
        let mut s = String::new();
        let _ = f.read_to_string(&mut s);
        if !combined.is_empty() && !combined.ends_with('\n') && !s.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&s);
    }
    let _ = fs::remove_file(&out_path);
    let _ = fs::remove_file(&err_path);
    if timed_out {
        bail!(
            "command {} {:?} timed out after {}s",
            program.display(),
            args,
            timeout.as_secs()
        );
    }
    Ok(Captured {
        success: status.success(),
        combined,
    })
}

/// Run `<core> -v` and return its first output line.
pub fn core_version(core: &Path) -> Result<String> {
    let captured = run_captured(core, &["-v"], Path::new("/"), Duration::from_secs(10))?;
    let combined = captured.combined.trim();
    if !captured.success && combined.is_empty() {
        bail!("`{} -v` failed", core.display());
    }
    let line = combined
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("unknown");
    Ok(line.chars().take(160).collect())
}

/// Extract the most useful error lines from mihomo's config-test output.
fn summarize_config_error(output: &str) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let interesting: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("error")
                || low.contains("failed")
                || low.contains("fatal")
                || low.contains("invalid")
                || low.contains("parse")
        })
        .collect();
    let chosen: Vec<&str> = if interesting.is_empty() {
        lines
            .iter()
            .rev()
            .take(8)
            .copied()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    } else {
        interesting
            .into_iter()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    };
    let joined = chosen.join("\n");
    joined.chars().take(1800).collect()
}

/// Validate a generated config with `<core> -t`.
pub fn test_config(core: &Path, paths: &Paths, config: &Path, timeout: Duration) -> Result<()> {
    let home = paths.home.to_string_lossy().into_owned();
    let config_s = config.to_string_lossy().into_owned();
    let captured = run_captured(
        core,
        &["-t", "-d", &home, "-f", &config_s],
        &paths.home,
        timeout,
    )?;
    if captured.success {
        return Ok(());
    }
    let summary = summarize_config_error(&captured.combined);
    if summary.is_empty() {
        bail!("core rejected the configuration (mihomo -t failed)");
    }
    bail!("core rejected the configuration:\n{summary}");
}

/// Poll the controller API until it responds or the timeout expires.
pub fn wait_for_api(api: &ApiClient, pid: Option<i32>, timeout: Duration) -> Result<VersionInfo> {
    let deadline = Instant::now() + timeout;
    let mut last_err;
    loop {
        if let Some(pid) = pid
            && !process_alive(pid)
        {
            bail!("core process {pid} exited during startup");
        }
        match api.version() {
            Ok(v) => return Ok(v),
            Err(e) => last_err = e.to_string(),
        }
        if Instant::now() >= deadline {
            bail!(
                "core controller did not become ready within {}s ({last_err})",
                timeout.as_secs()
            );
        }
        thread::sleep(Duration::from_millis(80));
    }
}

/// Wait until `pid` exits; returns true if it exited before the timeout.
pub fn wait_for_exit(pid: i32, start_ticks: u64, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let alive = match read_proc_stat(pid) {
            Some(stat) => {
                !matches!(stat.state, 'Z' | 'X' | 'x')
                    && (start_ticks == 0 || stat.start_ticks == start_ticks)
            }
            None => false,
        };
        if !alive {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(60));
    }
}

/// Send a signal to the core process (or its process group when detached).
fn signal_core(state: &CoreState, sig: i32) {
    let mut sent = false;
    if state.detached && state.pgid > 1 && state.pgid == state.pid {
        // SAFETY: plain libc::kill with a validated pid/pgid from state.
        let rc = unsafe { libc::kill(-state.pgid, sig) };
        sent = rc == 0;
    }
    if !sent {
        // SAFETY: plain libc::kill with a validated positive pid.
        unsafe {
            libc::kill(state.pid, sig);
        }
    }
}

/// Terminate a verified core process, escalating to SIGKILL after `timeout`.
pub fn terminate_core(state: &CoreState, timeout: Duration) -> Result<()> {
    if !state_matches_process(state) {
        return Ok(());
    }
    signal_core(state, libc::SIGTERM);
    if wait_for_exit(state.pid, state.start_ticks, timeout) {
        return Ok(());
    }
    // A process can exit or exec a different program during the grace period.
    if !state_matches_process(state) {
        if wait_for_exit(state.pid, state.start_ticks, Duration::ZERO) {
            return Ok(());
        }
        bail!(
            "core identity changed while stopping pid {}, refusing SIGKILL",
            state.pid
        );
    }
    signal_core(state, libc::SIGKILL);
    if wait_for_exit(state.pid, state.start_ticks, Duration::from_secs(3)) {
        return Ok(());
    }
    bail!(
        "core process {} did not exit after SIGKILL (check permissions or process state)",
        state.pid
    );
}

// ---------------------------------------------------------------------------
// Detached spawn (double fork + exec)
// ---------------------------------------------------------------------------

fn write_fd_all(fd: i32, mut data: &[u8]) {
    while !data.is_empty() {
        // SAFETY: writing a valid buffer to an open fd.
        let n = unsafe { libc::write(fd, data.as_ptr() as *const libc::c_void, data.len()) };
        if n <= 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        data = &data[n as usize..];
    }
}

/// Format a positive i32 into a stack buffer without allocating.
fn format_pid(mut pid: i32, buf: &mut [u8; 24]) -> usize {
    let mut digits = [0u8; 12];
    let mut n = 0;
    while pid > 0 {
        digits[n] = b'0' + (pid % 10) as u8;
        pid /= 10;
        n += 1;
    }
    let prefix = b"PID ";
    let mut idx = 0;
    buf[idx..idx + 4].copy_from_slice(prefix);
    idx += 4;
    for i in (0..n).rev() {
        buf[idx] = digits[i];
        idx += 1;
    }
    buf[idx] = b'\n';
    idx += 1;
    idx
}

/// Start `<core> -d <home> -f <config>` in a new session, detached from the
/// parent (double fork). Stdout/stderr are appended to `paths.core_log()`.
///
/// Returns the PID of the running core. The caller must wait for the REST API
/// and persist a [`CoreState`].
pub fn spawn_detached(core: &Path, paths: &Paths, config: &Path) -> Result<i32> {
    spawn_detached_command(
        core,
        &[
            "-d".as_ref(),
            paths.home.as_os_str(),
            "-f".as_ref(),
            config.as_os_str(),
        ],
        paths,
    )
}

/// Launch a background command without inheriting terminal or pipe handles.
pub(crate) fn spawn_detached_command(
    program: &Path,
    args: &[&OsStr],
    paths: &Paths,
) -> Result<i32> {
    let strings = std::iter::once(program.as_os_str())
        .chain(args.iter().copied())
        .map(|arg| CString::new(arg.as_bytes()))
        .collect::<Result<Vec<_>, _>>()
        .context("command argument contains a NUL byte")?;
    let mut argv: Vec<_> = strings.iter().map(|arg| arg.as_ptr()).collect();
    argv.push(std::ptr::null());
    let log_c = CString::new(paths.core_log().as_os_str().as_bytes())
        .map_err(|_| anyhow!("log path contains a NUL byte"))?;
    let devnull_c = CString::new("/dev/null").unwrap();

    // SAFETY: pipe2 with a valid fd array.
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error()).context("creating launch pipe");
    }
    let (read_fd, write_fd) = (fds[0], fds[1]);

    // SAFETY: single-threaded fork semantics; the child only performs
    // async-signal-safe syscalls using buffers prepared above.
    let first = unsafe { libc::fork() };
    if first < 0 {
        let err = std::io::Error::last_os_error();
        unsafe {
            libc::close(read_fd);
            libc::close(write_fd);
        }
        return Err(err).context("forking background launcher");
    }

    if first == 0 {
        // First child forks the background process and exits. The grandchild
        // is not a process-group leader, so its own setsid() succeeds and it
        // becomes both session leader and process-group leader (pgid == pid).
        unsafe {
            libc::close(read_fd);
            let second = libc::fork();
            if second < 0 {
                write_fd_all(write_fd, b"ERR second fork failed\n");
                libc::_exit(126);
            }
            if second > 0 {
                // Intermediate child: report grandchild PID and exit.
                let mut buf = [0u8; 24];
                let len = format_pid(second, &mut buf);
                write_fd_all(write_fd, &buf[..len]);
                libc::close(write_fd);
                libc::_exit(0);
            }

            // Grandchild: new session + process group, then run the command.
            if libc::setsid() < 0 {
                write_fd_all(write_fd, b"ERR setsid failed\n");
                libc::_exit(126);
            }
            let devnull = libc::open(devnull_c.as_ptr(), libc::O_RDONLY);
            if devnull >= 0 {
                libc::dup2(devnull, 0);
                if devnull > 2 {
                    libc::close(devnull);
                }
            }
            let logfd = libc::open(
                log_c.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND,
                0o600,
            );
            if logfd < 0 {
                write_fd_all(write_fd, b"ERR cannot open core.log\n");
                libc::_exit(126);
            }
            libc::dup2(logfd, 1);
            libc::dup2(logfd, 2);
            if logfd > 2 {
                libc::close(logfd);
            }
            libc::execv(argv[0], argv.as_ptr());
            write_fd_all(write_fd, b"ERR cannot execute background command\n");
            libc::_exit(127);
        }
    }

    // Parent: close write end, collect the grandchild PID (or error message)
    // until the pipe closes on exec or child exit.
    unsafe {
        libc::close(write_fd);
    }
    let mut message = Vec::new();
    let mut buf = [0u8; 128];
    loop {
        // SAFETY: reading into a stack buffer from the pipe.
        let n = unsafe { libc::read(read_fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n > 0 {
            message.extend_from_slice(&buf[..n as usize]);
        } else if n == 0 {
            break;
        } else {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
    }
    unsafe {
        libc::close(read_fd);
    }

    // Reap the intermediate child.
    let mut status = 0i32;
    loop {
        // SAFETY: waiting for our direct child.
        let rc = unsafe { libc::waitpid(first, &mut status, 0) };
        if rc < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        break;
    }

    let text = String::from_utf8_lossy(&message);
    if let Some(err_line) = text.lines().find(|l| l.starts_with("ERR ")) {
        bail!(
            "failed to launch {}: {}",
            program.display(),
            err_line.trim_start_matches("ERR ")
        );
    }
    let pid = text
        .lines()
        .find_map(|l| {
            l.strip_prefix("PID ")
                .and_then(|p| p.trim().parse::<i32>().ok())
        })
        .ok_or_else(|| anyhow!("background launcher did not report a PID"))?;
    Ok(pid)
}

/// Spawn a foreground core process (used by `start --foreground`).
pub fn spawn_foreground(core: &Path, paths: &Paths, config: &Path) -> Result<std::process::Child> {
    let mut cmd = Command::new(core);
    cmd.arg("-d")
        .arg(&paths.home)
        .arg("-f")
        .arg(config)
        .current_dir(&paths.home)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    cmd.spawn()
        .with_context(|| format!("failed to start {}", core.display()))
}

/// File capabilities granted to the mihomo binary for TUN mode.
pub const TUN_CAPABILITIES: &str = "cap_net_admin,cap_net_bind_service+ep";

/// CAP_NET_ADMIN bit number in the Linux capability set.
const CAP_NET_ADMIN: u32 = 12;

fn process_has_net_admin() -> bool {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|l| l.starts_with("CapEff:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        })
        .map(|caps| (caps & (1u64 << CAP_NET_ADMIN)) != 0)
        .unwrap_or(false)
}

/// Parse the Linux `security.capability` xattr and check whether `CAP_NET_ADMIN`
/// is both permitted and effective for an unprivileged exec of the file.
///
/// Layout (little-endian): `u32 magic_etc`, then `{ permitted, inheritable }`
/// pairs. v1 has one pair (12 bytes total), v2 two pairs (20 bytes), and v3 two
/// pairs plus `u32 rootid` (24 bytes). The effective flag is bit 0 of the magic.
fn file_capability_has_net_admin(data: &[u8]) -> bool {
    if data.len() < 12 {
        return false;
    }
    let magic = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let revision = magic & 0xff00_0000;
    if magic & 0x1 == 0 {
        return false;
    }
    let expected_len = match revision {
        0x0100_0000 => 12,
        0x0200_0000 => 20,
        0x0300_0000 => 24,
        _ => return false,
    };
    if data.len() < expected_len {
        return false;
    }
    if revision == 0x0300_0000 {
        let rootid = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);
        if rootid != 0 {
            return false;
        }
    }
    let permitted = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    permitted & (1u32 << CAP_NET_ADMIN) != 0
}

/// Whether the core binary itself carries CAP_NET_ADMIN via file capabilities.
/// This lets `clush` (an unprivileged process) spawn `mihomo` without granting
/// capabilities to the whole frontend.
pub fn core_has_tun_capability(core: &Path) -> bool {
    let Ok(cpath) = CString::new(core.as_os_str().as_bytes()) else {
        return false;
    };
    let name = b"security.capability\0";
    let mut buf = [0u8; 64];
    // SAFETY: valid NUL-terminated path/name and a writable buffer of the given size.
    let size = unsafe {
        libc::getxattr(
            cpath.as_ptr(),
            name.as_ptr().cast(),
            std::ptr::null_mut(),
            0,
        )
    };
    if size <= 0 || size as usize > buf.len() {
        return false;
    }
    // SAFETY: same arguments as above, now with a non-null output buffer.
    let read = unsafe {
        libc::getxattr(
            cpath.as_ptr(),
            name.as_ptr().cast(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if read <= 0 {
        return false;
    }
    file_capability_has_net_admin(&buf[..read as usize])
}

/// Check whether the current process can create a TUN device and adjust routes.
///
/// Root always can. Otherwise `CAP_NET_ADMIN` (capability bit 12) must be in
/// the current process's effective set or attached to the mihomo core binary
/// (`setcap cap_net_admin,cap_net_bind_service+ep <mihomo>`).
pub fn check_tun_privileges() -> Result<()> {
    check_tun_privileges_for(None)
}

/// Like [`check_tun_privileges`], but also accepts a core binary that carries
/// `CAP_NET_ADMIN` as a file capability.
pub fn check_tun_privileges_for(core: Option<&Path>) -> Result<()> {
    if !Path::new("/dev/net/tun").exists() {
        bail!("/dev/net/tun does not exist; TUN mode is unavailable in this environment");
    }
    if unsafe { libc::geteuid() } == 0 || process_has_net_admin() {
        return Ok(());
    }
    if core.is_some_and(core_has_tun_capability) {
        return Ok(());
    }
    match core {
        Some(path) => bail!(
            "TUN mode requires root or CAP_NET_ADMIN. Grant the capability to the mihomo core \
             with `{}`, or run clush with sudo / under a systemd unit with \
             AmbientCapabilities=CAP_NET_ADMIN",
            tun_capability_command(path)
        ),
        None => bail!(
            "TUN mode requires root or CAP_NET_ADMIN. Run clush with sudo or grant the \
             capability to the core binary"
        ),
    }
}

fn shell_quote_path(path: &Path) -> String {
    let text = path.display().to_string();
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
    {
        text
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// Shell command that grants the TUN capability to the core binary.
pub fn tun_capability_command(core: &Path) -> String {
    format!("sudo setcap {TUN_CAPABILITIES} {}", shell_quote_path(core))
}

/// Ask `sudo setcap` to grant `CAP_NET_ADMIN` to the mihomo core binary.
/// `sudo` interacts with its controlling terminal and prompts for a password.
/// Callers must make sure the terminal is in normal (not raw TUI) mode.
pub fn elevate_tun_capability(core: &Path) -> Result<()> {
    let core = fs::canonicalize(core).unwrap_or_else(|_| core.to_path_buf());
    let command = tun_capability_command(&core);
    eprintln!("TUN mode needs CAP_NET_ADMIN; requesting privileges via sudo:\n  {command}");
    let status = match Command::new("sudo")
        .arg("setcap")
        .arg(TUN_CAPABILITIES)
        .arg(&core)
        .status()
    {
        Ok(status) => status,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!(
                "`sudo` is not installed. Run `{command}` manually, or use a systemd unit \
                 with AmbientCapabilities=CAP_NET_ADMIN"
            )
        }
        Err(e) => return Err(e).context("running sudo setcap"),
    };
    if !status.success() {
        bail!(
            "`{command}` failed. Run it manually, or grant CAP_NET_ADMIN to the service via \
             systemd AmbientCapabilities"
        );
    }
    check_tun_privileges_for(Some(&core)).with_context(|| {
        format!(
            "CAP_NET_ADMIN is still unavailable after `{command}`; the filesystem may not \
             support file capabilities"
        )
    })
}

/// Ensure TUN privileges are available, optionally asking `sudo setcap` to
/// grant `CAP_NET_ADMIN` to the mihomo core binary when running interactively.
pub fn ensure_tun_privileges(core: &Path, allow_prompt: bool) -> Result<()> {
    if check_tun_privileges_for(Some(core)).is_ok() {
        return Ok(());
    }
    if !Path::new("/dev/net/tun").exists() {
        return check_tun_privileges_for(Some(core));
    }
    if !allow_prompt || !std::io::stdin().is_terminal() {
        return check_tun_privileges_for(Some(core));
    }
    elevate_tun_capability(core)
}

/// Read new bytes appended to a file from `offset`, for `logs -f`.
pub fn read_new_log_bytes(path: &Path, offset: u64) -> Result<(String, u64)> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((String::new(), 0)),
        Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
    };
    let len = file.metadata()?.len();
    if len < offset {
        // File was truncated or rotated.
        file.seek(SeekFrom::Start(0))?;
    } else {
        file.seek(SeekFrom::Start(offset))?;
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok((String::from_utf8_lossy(&buf).into_owned(), len))
}

/// Helper for tests and callers that want to read the last bytes of a log.
pub fn read_log_from(path: &Path, offset: u64) -> Result<(String, u64)> {
    read_new_log_bytes(path, offset)
}

/// Build a state record for a just-spawned process.
pub fn make_state(
    pid: i32,
    detached: bool,
    api_addr: &str,
    secret: &str,
    core: &Path,
    config: &Path,
    version: &str,
) -> CoreState {
    let stat = read_proc_stat(pid);
    CoreState {
        pid,
        pgid: if detached { pid } else { 0 },
        api_addr: api_addr.to_string(),
        secret: secret.to_string(),
        core_path: core.to_string_lossy().into_owned(),
        config_path: config.to_string_lossy().into_owned(),
        start_ticks: stat.map(|s| s.start_ticks).unwrap_or(0),
        started_at: now_unix(),
        detached,
        version: version.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_of_self() {
        let stat = read_proc_stat(std::process::id() as i32).unwrap();
        assert_ne!(stat.state, 'Z');
        assert!(stat.start_ticks > 0);
        assert!(process_alive(std::process::id() as i32));
        assert!(!process_alive(-5));
    }

    #[test]
    fn resolve_prefers_explicit_and_reports_missing() {
        let dir =
            std::env::temp_dir().join(format!("clush-core-test-{}", crate::util::random_hex(6)));
        let paths = Paths::new(&dir);
        let cfg = {
            let mut c = AppConfig::default();
            c.proxy.secret = "s".into();
            c
        };
        let err =
            resolve_core(Some(Path::new("/definitely/not/mihomo")), &cfg, &paths).unwrap_err();
        assert!(err.to_string().contains("does not exist"));
        let fake = dir.join("fake-core");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&fake, "#!/bin/sh\necho fake 1.0\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let resolved = resolve_core(Some(&fake), &cfg, &paths).unwrap();
        assert_eq!(resolved.file_name().unwrap(), "fake-core");
        let _ = fs::remove_dir_all(&dir);
    }

    fn capability_xattr(revision: u32, effective: bool, permitted: u32, rootid: u32) -> Vec<u8> {
        let mut data = Vec::new();
        let magic = (revision << 24) | u32::from(effective);
        data.extend_from_slice(&magic.to_le_bytes());
        data.extend_from_slice(&permitted.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        if revision >= 2 {
            data.extend_from_slice(&0u32.to_le_bytes());
            data.extend_from_slice(&0u32.to_le_bytes());
        }
        if revision == 3 {
            data.extend_from_slice(&rootid.to_le_bytes());
        }
        data
    }

    #[test]
    fn parses_file_capability_xattr() {
        let net_admin = 1u32 << CAP_NET_ADMIN;
        let other = 1u32 << 10;
        assert!(!file_capability_has_net_admin(&[]));
        assert!(file_capability_has_net_admin(&capability_xattr(
            2, true, net_admin, 0
        )));
        assert!(file_capability_has_net_admin(&capability_xattr(
            3, true, net_admin, 0
        )));
        assert!(file_capability_has_net_admin(&capability_xattr(
            1, true, net_admin, 0
        )));
        // Effective flag missing: non-root exec would not get the capability.
        assert!(!file_capability_has_net_admin(&capability_xattr(
            2, false, net_admin, 0
        )));
        assert!(!file_capability_has_net_admin(&capability_xattr(
            2, true, other, 0
        )));
        assert!(!file_capability_has_net_admin(&capability_xattr(
            3, true, net_admin, 1000
        )));
        let mut truncated = capability_xattr(2, true, net_admin, 0);
        truncated.truncate(12);
        assert!(!file_capability_has_net_admin(&truncated));
    }

    #[test]
    fn missing_file_capability_is_reported() {
        let dir =
            std::env::temp_dir().join(format!("clush-core-test-{}", crate::util::random_hex(6)));
        let file = dir.join("mihomo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&file, b"fake").unwrap();
        assert!(!core_has_tun_capability(&file));
        assert!(!core_has_tun_capability(&dir.join("missing")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_config_test_reports_error() {
        // Uses /bin/false as a fake core that always rejects configs.
        let dir =
            std::env::temp_dir().join(format!("clush-core-test-{}", crate::util::random_hex(6)));
        let paths = Paths::new(&dir);
        paths.ensure_dirs().unwrap();
        fs::write(paths.runtime_config(), "x").unwrap();
        let err = test_config(
            Path::new("/bin/false"),
            &paths,
            &paths.runtime_config(),
            Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(err.to_string().contains("rejected") || err.to_string().contains("failed"));
        let _ = fs::remove_dir_all(&dir);
    }
}
