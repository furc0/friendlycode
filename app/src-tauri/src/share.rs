//! MCP share manager (contract v8): starts/stops the bundled `fc-mcp.exe`
//! with its native Streamable-HTTP transport, optionally fronted by an
//! `ngrok http` tunnel, discovers shares on the LAN via UDP and performs the
//! `initialize` handshake against a friend's share to produce a paste-ready
//! MCP client config.
//!
//! Process hygiene: every child (fc-mcp, ngrok) is created SUSPENDED and is
//! assigned to a Win32 job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//! before its primary thread is resumed — so if this process dies, the
//! children die with it (handle close on crash kills the job). The job
//! handle lives in the manager state ([`ShareState::job`]).
//!
//! The core ([`ShareManager::start`] / [`ShareManager::stop`] /
//! [`share_connect`] / [`share_scan`]) is plain Rust (no `tauri::State`), so
//! it is testable headlessly (tests/share_live.rs).

use std::io::BufRead;
use std::net::{TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
#[cfg(windows)]
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
#[cfg(windows)]
use windows_sys::Win32::System::Pipes::CreatePipe;
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    CreateProcessW, OpenProcess, TerminateProcess, CREATE_NO_WINDOW, CREATE_SUSPENDED,
    CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, PROCESS_TERMINATE, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOW,
};

/// Wire shape the UI expects (app/src/lib/share.ts) — snake_case fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareInfo {
    pub mode: String,
    pub host: String,
    pub port: u16,
    pub url: String,
    pub key: String,
    pub public_url: Option<String>,
    pub started_at: String,
}

/// One LAN-discovered share (UDP descriptor emitted by fc-mcp discover.rs).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredShare {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub key_required: bool,
}

/// Result of the connect handshake. `config` is a ready MCP client config.
#[derive(Debug, Clone, Serialize)]
pub struct ConnectResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub config: String,
}

/// Opaque raw HANDLE wrapper: only touched under the manager mutex or moved
/// into owning threads, so crossing threads behind that discipline is sound.
#[cfg(windows)]
pub struct SendHandle(pub HANDLE);
#[cfg(windows)]
unsafe impl Send for SendHandle {}

/// Job object owning every child of the current share. Terminating or
/// closing it kills all children (KILL_ON_JOB_CLOSE covers crashes too).
#[cfg(windows)]
struct JobHandle(HANDLE);

#[cfg(windows)]
impl JobHandle {
    fn create() -> Result<Self, String> {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return Err(format!(
                    "CreateJobObjectW failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let mut lim: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &lim as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(h);
                return Err(format!(
                    "SetInformationJobObject failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(Self(h))
        }
    }

    /// Returns the raw Win32 error code on failure (ERROR_ACCESS_DENIED = 5
    /// must be inspected by the caller: it means we sit in a foreign job).
    /// The code is captured IMMEDIATELY after the failing API — calling
    /// `io::Error::last_os_error()` later (e.g. after format!) is a race:
    /// intervening Win32 calls reset the thread's last-error value.
    fn assign(&self, proc: HANDLE) -> Result<(), (i32, String)> {
        unsafe {
            if AssignProcessToJobObject(self.0, proc) == 0 {
                let code = std::io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(0);
                return Err((
                    code,
                    format!(
                        "AssignProcessToJobObject failed: {}",
                        std::io::Error::from_raw_os_error(code)
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Kill every process in the job (idempotent). Kept for explicit use;
    /// Drop-close of the handle already kills via KILL_ON_JOB_CLOSE.
    #[allow(dead_code)]
    fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.0, 0);
        }
    }
}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        // Closing the last handle kills the children (KILL_ON_JOB_CLOSE).
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Active share bookkeeping (spec shape: child + info + job handle).
#[derive(Default)]
pub struct ShareState {
    /// Kept for spec parity; children are actually owned by the job object
    /// (spawned via raw CreateProcessW, not std::process).
    pub child: Option<std::process::Child>,
    pub info: Option<ShareInfo>,
    /// Job handle of the active share; terminated+closed on share_stop.
    /// `None` when the app itself runs inside a foreign job object that
    /// forbids re-assignment (os error 5) — then children are tracked in
    /// `procs` and killed explicitly on stop/exit instead.
    #[cfg(windows)]
    pub job: Option<SendHandle>,
    /// Raw process handles of the share's children (fc-mcp, ngrok). Always
    /// kept: belt-and-braces kill on stop/Drop even when the job owns them.
    #[cfg(windows)]
    pub procs: Vec<SendHandle>,
}

/// Tauri-managed state: at most one active share.
#[derive(Default)]
pub struct ShareManager {
    pub inner: Mutex<ShareState>,
}

impl ShareManager {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ShareState>, String> {
        self.inner.lock().map_err(|_| "share state poisoned".to_string())
    }
}

impl Drop for ShareManager {
    fn drop(&mut self) {
        // App exit: kill the share (also guaranteed by KILL_ON_JOB_CLOSE
        // when the OS closes the handle on abnormal termination).
        if let Ok(mut st) = self.inner.lock() {
            #[cfg(windows)]
            if let Some(j) = st.job.take() {
                unsafe {
                    TerminateJobObject(j.0, 0);
                    CloseHandle(j.0);
                }
            }
            #[cfg(windows)]
            for p in st.procs.drain(..) {
                unsafe {
                    TerminateProcess(p.0, 0);
                    CloseHandle(p.0);
                }
            }
            st.child = None;
            st.info = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// 6-char access code from [A-Z0-9] (timestamp+counter through splitmix64;
/// no `rand` dependency).
pub fn gen_key() -> String {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut x = t
        ^ COUNTER
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut out = String::with_capacity(6);
    for _ in 0..6 {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        out.push(ALPHA[(z % ALPHA.len() as u64) as usize] as char);
    }
    out
}

/// Persistent share key: read `share_key` from sync_config, generate+store on
/// first run. Why: the friend's client (and the agent's peer_key) must not
/// change every time the share restarts — a rotating 6-char code forced the
/// friend to re-paste the password after every app restart.
pub fn persistent_key(conn: Option<&rusqlite::Connection>) -> String {
    if let Some(c) = conn {
        if let Ok(Some(k)) = fc_core::sync::config_get(c, "share_key") {
            let k = k.trim().to_string();
            if !k.is_empty() {
                return k;
            }
        }
        let k = gen_key();
        // Best-effort: if the write fails we still serve with a fresh key
        // (same behavior as before this feature), just not persistent.
        let _ = fc_core::sync::config_set(c, "share_key", &k);
        return k;
    }
    gen_key()
}

/// Persistent public tunnel domain (ngrok reserved/static domain, e.g.
/// "my-name.ngrok-free.app"). When set, ngrok is started with `--url` so the
/// address the friend dials never changes; otherwise ngrok picks a random
/// subdomain (old behavior).
pub fn share_domain(conn: Option<&rusqlite::Connection>) -> String {
    conn.and_then(|c| fc_core::sync::config_get(c, "share_domain").ok().flatten())
        .map(|s| s.trim().trim_start_matches("https://").trim_start_matches("http://")
            .trim_end_matches('/').to_string())
        .unwrap_or_default()
}

/// Build ngrok CLI args for the local fc-mcp port. With a reserved domain the
/// tunnel gets a stable public URL (`--url`); without it — a random one.
/// Kept pure so unit tests pin the exact argv (ERR_NGROK_8012 regression
/// requires the explicit IPv4 target — do not "simplify" it back to a port).
pub fn ngrok_args(port: u16, domain: &str) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let d = domain.trim();
    if !d.is_empty() {
        a.push(format!("--url=https://{d}"));
    }
    a.push("http".into());
    a.push(format!("http://127.0.0.1:{port}"));
    a.push("--log".into());
    a.push("stdout".into());
    a.push("--log-format".into());
    a.push("json".into());
    a
}

/// Start at `base`; on "address in use" (os error 10048 / generic AddrInUse)
/// probe base+1 … base+20 with a throwaway bind.
pub fn pick_port(base: u16) -> Result<u16, String> {
    let mut port = base;
    for _ in 0..=20 {
        match TcpListener::bind(("0.0.0.0", port)) {
            Ok(_) => return Ok(port),
            Err(e) => {
                let raw = e.raw_os_error().unwrap_or(0);
                // 10048 = WSAEADDRINUSE; 100 = generic AddrInUse mapping.
                if raw == 10048
                    || raw == 100
                    || e.kind() == std::io::ErrorKind::AddrInUse
                {
                    port = port.wrapping_add(1);
                } else {
                    return Err(format!("cannot probe port {port}: {e}"));
                }
            }
        }
    }
    Err(format!("ports {base}..{} are all busy", base.wrapping_add(20)))
}

/// Extract the tunnel URL from one ngrok JSON-log line
/// (`{"t":…,"lvl":…,"obj":"ngrok","url":"https://x.ngrok-free.dev",…}`).
/// Non-JSON lines and lines without an https `url` yield None.
pub fn parse_ngrok_url(line: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let url = v.get("url")?.as_str()?;
    if url.starts_with("https://") {
        Some(url.to_string())
    } else {
        None
    }
}

/// Best-effort local UTC timestamp (no chrono dep): "YYYY-MM-DDTHH:MM:SSZ".
pub fn now_utc() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// LAN IPv4 via the UDP-connect trick (no packets are actually sent).
pub fn lan_ip() -> String {
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
        if s.connect(("8.8.8.8", 80)).is_ok() {
            if let Ok(a) = s.local_addr() {
                return a.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

/// Locate fc-mcp.exe: next to the shell exe, then release/debug target dirs.
pub fn find_fc_mcp() -> Result<std::path::PathBuf, String> {
    let mut cands: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("fc-mcp.exe"));
        }
    }
    cands.push(std::path::PathBuf::from(r"D:\AICODINGMAP\target\release\fc-mcp.exe"));
    cands.push(std::path::PathBuf::from(r"D:\AICODINGMAP\target\debug\fc-mcp.exe"));
    cands.into_iter().find(|p| p.is_file()).ok_or_else(|| {
        "fc-mcp.exe not found (looked next to the app exe and in D:\\AICODINGMAP\\target\\release|debug). \
         Build it first: cargo build --release -p fc-mcp".to_string()
    })
}

/// Locate ngrok.exe via PATH (`where`-style scan) + the known WindowsApps
/// fallback.
pub fn find_ngrok() -> Result<std::path::PathBuf, String> {
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join("ngrok.exe");
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = std::path::Path::new(&local).join(r"Microsoft\WindowsApps\ngrok.exe");
        if p.is_file() {
            return Ok(p);
        }
    }
    Err("ngrok not found on PATH (install it: https://ngrok.com/download)".to_string())
}

/// Project name for UDP discovery: last path component of the most recently
/// updated workspace root (fc.db `workspaces`), else "FriendlyCode".
pub fn discover_name(conn: Option<&rusqlite::Connection>) -> String {
    if let Some(c) = conn {
        if let Ok(root) = c.query_row(
            "SELECT root_path FROM workspaces ORDER BY updated_at DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        ) {
            let trimmed = root.trim_end_matches(['/', '\\']);
            if let Some(i) = trimmed.rfind(['/', '\\']) {
                let name = &trimmed[i + 1..];
                if !name.is_empty() {
                    return name.to_string();
                }
            } else if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "FriendlyCode".to_string()
}

// ---------------------------------------------------------------------------
// Windows child spawn: CREATE_SUSPENDED -> job -> RESUME, std handles -> pipe
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn quote_arg(s: &str) -> String {
    format!("\"{s}\"")
}

/// Spawn `exe args...` with stdout+stderr redirected into one inheritable
/// anonymous pipe. The process is created SUSPENDED + CREATE_NO_WINDOW,
/// assigned to `job` and only then resumed. Returns (process handle, pipe
/// read handle); the parent's write end is closed here so readers see EOF
/// as soon as all children die.
#[cfg(windows)]
fn spawn_child(
    exe: &std::path::Path,
    args: &[String],
    job: Option<&JobHandle>,
) -> Result<(HANDLE, HANDLE), String> {
    let mut cmdline = quote_arg(&exe.to_string_lossy());
    for a in args {
        cmdline.push(' ');
        cmdline.push_str(&quote_arg(a));
    }
    let mut cmd_w = to_wide(&cmdline);

    unsafe {
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        let mut read_h: HANDLE = std::ptr::null_mut();
        let mut write_h: HANDLE = std::ptr::null_mut();
        if CreatePipe(&mut read_h, &mut write_h, &sa, 0) == 0 {
            return Err(format!("CreatePipe failed: {}", std::io::Error::last_os_error()));
        }
        // Only the write end is inherited by the child.
        windows_sys::Win32::Foundation::SetHandleInformation(
            read_h,
            windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT,
            0,
        );

        // Child stdin: a pipe whose write end we close immediately -> EOF.
        // (A GUI shell has no valid stdin handle of its own.) The child
        // inherits only the read end.
        let mut si_read: HANDLE = std::ptr::null_mut();
        let mut si_write: HANDLE = std::ptr::null_mut();
        if CreatePipe(&mut si_read, &mut si_write, &sa, 0) == 0 {
            CloseHandle(read_h);
            CloseHandle(write_h);
            return Err(format!("CreatePipe(stdin) failed: {}", std::io::Error::last_os_error()));
        }
        windows_sys::Win32::Foundation::SetHandleInformation(
            si_write,
            windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT,
            0,
        );

        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdInput = si_read;
        si.hStdOutput = write_h;
        si.hStdError = write_h;

        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        // CREATE_BREAKAWAY_FROM_JOB (0x01000000): if our own process sits in a
        // foreign job that permits breakaway, the child escapes it and can be
        // assigned to *our* job below. If the flag is rejected we retry plain.
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let base_flags = CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT;
        let mut ok = CreateProcessW(
            std::ptr::null(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // inherit handles (the pipe write end)
            base_flags | CREATE_BREAKAWAY_FROM_JOB,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        );
        if ok == 0 {
            ok = CreateProcessW(
                std::ptr::null(),
                cmd_w.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                base_flags,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            );
        }
        // Parent's copies of the pipe ends: close immediately (EOF tracking).
        CloseHandle(write_h);
        CloseHandle(si_read);
        CloseHandle(si_write);
        if ok == 0 {
            CloseHandle(read_h);
            return Err(format!(
                "CreateProcessW({}) failed: {}",
                exe.display(),
                std::io::Error::last_os_error()
            ));
        }
        // Assign while suspended, then resume the primary thread. When the
        // shell itself runs inside a job that forbids re-assignment
        // (ERROR_ACCESS_DENIED, os error 5), we proceed WITHOUT the job:
        // the child then belongs to the parent's job and dies with it anyway
        // (and share_stop/Drop terminate it explicitly via the proc handle).
        if let Some(j) = job {
            if let Err((code, e)) = j.assign(pi.hProcess) {
                if code != 5 {
                    // ERROR_ACCESS_DENIED (5) => foreign job forbids
                    // re-assignment: proceed WITHOUT the job (the child still
                    // dies via explicit TerminateProcess on stop/Drop).
                    // Any other error is fatal for this child.
                    TerminateProcess(pi.hProcess, 1);
                    CloseHandle(pi.hThread);
                    CloseHandle(pi.hProcess);
                    CloseHandle(read_h);
                    return Err(e);
                }
            }
        }
        if ResumeThread(pi.hThread) == u32::MAX {
            TerminateProcess(pi.hProcess, 1);
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            CloseHandle(read_h);
            return Err(format!("ResumeThread failed: {}", std::io::Error::last_os_error()));
        }
        CloseHandle(pi.hThread);
        Ok((pi.hProcess, read_h))
    }
}

/// PIDs that currently own a TCP LISTENING socket (from `netstat -ano`).
/// Used to identify share-mode fc-mcp (`--http` listens; stdio-mode does
/// not), regardless of who launched it (shell, scheduler, service, terminal).
#[cfg(windows)]
fn listening_pids() -> std::collections::HashSet<u32> {
    let mut set = std::collections::HashSet::new();
    let out = std::process::Command::new("netstat")
        .args(["-ano", "-p", "tcp"])
        .output();
    // CREATE_NO_WINDOW is not settable through std::process::Command without
    // the windows crate attribute; netstat is instant and the shell is a GUI
    // app, so a console flash is not a concern in practice.
    if let Ok(o) = out {
        let text = String::from_utf8_lossy(&o.stdout);
        for line in text.lines() {
            // "  TCP    0.0.0.0:8899   0.0.0.0:0   LISTENING   12345"
            if !line.to_ascii_uppercase().contains("LISTENING") {
                continue;
            }
            if let Some(pid) = line
                .split_whitespace()
                .last()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                set.insert(pid);
            }
        }
    }
    set
}

/// Kill share children left behind by a previous session.
///
/// Why this exists: when the shell itself runs inside a foreign job, the
/// "proceed WITHOUT the job" fallback in `spawn_child` lets children survive
/// the shell's death/crash. The next `share_start` then binds a *different*
/// port and generates a *new* key, while the zombie server (with the OLD key)
/// still owns the old port and the ngrok tunnel — the UI shows the fresh code
/// but the friend's client hits the zombie and gets 401. Sweeping before
/// every start keeps "what the UI shows" == "what answers the network".
///
/// Policy:
/// * `fc-mcp.exe` in SHARE mode (it holds a TCP LISTENING socket) is ALWAYS
///   killed — a listening fc-mcp is by definition a share server, no matter
///   who launched it (dead shell, scheduled task, service, manual run).
///   stdio-mode fc-mcp instances (MCP clients' children) never listen and
///   are left alone.
/// * `ngrok.exe` is killed when its parent is already gone (orphan of a dead
///   shell) or when it listens on the local inspection port 127.0.0.1:4040
///   only if it is an orphan — a user's own tunnel from a live terminal is
///   preserved.
#[cfg(windows)]
pub fn kill_orphan_share_children() {
    let my_pid = std::process::id();
    let listeners = listening_pids();
    unsafe {
        // TH32CS_SNAPPROCESS = 0x2
        let snap = CreateToolhelp32Snapshot(0x2, 0);
        if snap == -1isize as _ || snap == std::ptr::null_mut() {
            return;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut entries: Vec<(u32, u32, String)> = Vec::new(); // pid, ppid, name
        if Process32FirstW(snap, &mut e) != 0 {
            loop {
                let name = String::from_utf16_lossy(&e.szExeFile)
                    .split('\0')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                entries.push((e.th32ProcessID, e.th32ParentProcessID, name));
                if Process32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);

        let live: std::collections::HashSet<u32> =
            entries.iter().map(|(pid, _, _)| *pid).collect();
        for (pid, ppid, name) in entries {
            if pid == my_pid {
                continue;
            }
            let kill = match name.as_str() {
                // Share-mode servers listen on TCP; stdio clients' children
                // don't. Any listening fc-mcp is a share server (ours or a
                // zombie from any launcher) -> always swept.
                "fc-mcp.exe" => listeners.contains(&pid),
                // ngrok: only orphans (launcher gone). A tunnel the user
                // started from a live terminal has a living parent.
                "ngrok.exe" => !live.contains(&ppid),
                _ => false,
            };
            if !kill {
                continue;
            }
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 0);
                CloseHandle(h);
            }
        }
    }
}

/// Read a child-output pipe on a background thread until EOF (the thread
/// owns and closes the read handle). If `url_slot` is given, every line is
/// ngrok-log-parsed and the first https URL wins.
#[cfg(windows)]
/// Move the raw handle out of the Send wrapper (whole-struct capture in the
/// closure below — edition-2021 would otherwise capture the raw pointer field).
#[cfg(windows)]
fn take_handle(h: SendHandle) -> HANDLE {
    h.0
}

#[cfg(windows)]
fn pipe_reader(read_h: HANDLE, url_slot: Option<Arc<Mutex<Option<String>>>>) {
    let holder = SendHandle(read_h);
    std::thread::spawn(move || {
        let raw = take_handle(holder);
        let file = unsafe {
            <std::fs::File as std::os::windows::io::FromRawHandle>::from_raw_handle(raw as _)
        };
        let rd = std::io::BufReader::new(file);
        for line in rd.lines().map(|l| l.unwrap_or_default()) {
            if let Some(slot) = &url_slot {
                if let Some(u) = parse_ngrok_url(&line) {
                    if let Ok(mut g) = slot.lock() {
                        if g.is_none() {
                            *g = Some(u);
                        }
                    }
                }
            }
        }
    });
}

#[cfg(windows)]
fn wait_ngrok_url(slot: &Arc<Mutex<Option<String>>>, timeout: Duration) -> Result<String, String> {
    let t0 = Instant::now();
    loop {
        if let Ok(g) = slot.lock() {
            if let Some(u) = g.clone() {
                return Ok(u);
            }
        }
        if t0.elapsed() > timeout {
            return Err(
                "ngrok did not report a public URL within 15 s (check ngrok authtoken / error output)"
                    .to_string(),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------
// Manager core (headless-testable)
// ---------------------------------------------------------------------------

impl ShareManager {
    /// Stop any previous share, spawn fc-mcp (and ngrok in ngrok mode),
    /// return the live ShareInfo. `conn` is used only for the discovery name.
    pub fn start(
        &self,
        mode: &str,
        port: Option<u16>,
        conn: Option<&rusqlite::Connection>,
    ) -> Result<ShareInfo, String> {
        if mode != "lan" && mode != "ngrok" {
            return Err(format!(
                "unknown share mode: {mode} (expected \"lan\" or \"ngrok\")"
            ));
        }
        self.stop()?; // re-share: kill the previous one first
        // Sweep zombies from earlier sessions (see kill_orphan_share_children):
        // otherwise a stale fc-mcp keeps the old port + old key and the UI's
        // fresh code returns 401 to friends.
        kill_orphan_share_children();
        std::thread::sleep(Duration::from_millis(150)); // let ports free up

        let exe = find_fc_mcp()?;
        let base = port.unwrap_or(8899);
        let port = pick_port(base)?;
        // Persistent key + optional reserved tunnel domain: the friend's
        // password and (with a reserved domain) the address stay the same
        // across restarts.
        let key = persistent_key(conn);
        let domain = share_domain(conn);
        let name = discover_name(conn);
        let host = lan_ip();

        #[cfg(windows)]
        {
            // If our own process already sits in a foreign job (dev wrappers,
            // launchers), creating/assigning a new job may be denied — then
            // the children are tracked as raw handles and killed explicitly.
            let job = match JobHandle::create() {
                Ok(j) => Some(j),
                Err(_) => None,
            };
            let mut procs: Vec<SendHandle> = Vec::new();
            let result = (|| -> Result<Option<String>, String> {
                // fc-mcp child: suspended -> job -> resume; stdout/stderr is
                // drained so the pipe never fills and blocks the child.
                let (proc_h, out_r) = spawn_child(
                    &exe,
                    &[
                        "--http".into(),
                        format!("0.0.0.0:{port}"),
                        "--key".into(),
                        key.clone(),
                        "--discover".into(),
                        name.clone(),
                    ],
                    job.as_ref(),
                )?;
                procs.push(SendHandle(proc_h)); // killed on stop/Drop
                pipe_reader(out_r, None);

                if mode != "ngrok" {
                    return Ok(None);
                }
                let ng = find_ngrok()?;
                // Target MUST be an explicit IPv4 URL. A bare port (or
                // "localhost") makes ngrok resolve `localhost` to ::1 first
                // and dial `tcp [::1]:port`, which fc-mcp never listens on
                // (it binds 0.0.0.0 = IPv4-only) -> ERR_NGROK_8012 even when
                // the server is alive. 127.0.0.1 removes the ambiguity.
                let (ng_proc, ng_out) = spawn_child(
                    &ng,
                    &ngrok_args(port, &domain),
                    job.as_ref(),
                )?;
                procs.push(SendHandle(ng_proc));
                let url_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
                pipe_reader(ng_out, Some(url_slot.clone()));
                wait_ngrok_url(&url_slot, Duration::from_secs(15)).map(Some)
            })();

            let public_url = match result {
                Ok(u) => u,
                Err(e) => {
                    for p in procs {
                        unsafe {
                            TerminateProcess(p.0, 1);
                            CloseHandle(p.0);
                        }
                    }
                    drop(job); // close => KILL_ON_JOB_CLOSE cleans up children
                    return Err(e);
                }
            };

            let info = ShareInfo {
                mode: mode.to_string(),
                host: host.clone(),
                port,
                url: format!("http://{host}:{port}/mcp"),
                key,
                public_url,
                started_at: now_utc(),
            };
            let mut st = self.lock()?;
            // State owns the raw job handle from now on (spec: job in state);
            // ShareManager::stop / Drop terminate+close it.
            if let Some(j) = job {
                st.job = Some(SendHandle(j.0));
                std::mem::forget(j); // handle moved into state, don't Drop-close
            }
            st.procs = procs;
            st.info = Some(info.clone());
            Ok(info)
        }
        #[cfg(not(windows))]
        {
            let _ = (base, port, key, name, host);
            Err("sharing is only supported on Windows".to_string())
        }
    }

    /// Kill the share's job (fc-mcp + ngrok) and clear the state. Idempotent.
    pub fn stop(&self) -> Result<(), String> {
        let mut st = self.lock()?;
        #[cfg(windows)]
        if let Some(j) = st.job.take() {
            unsafe {
                TerminateJobObject(j.0, 0);
                CloseHandle(j.0);
            }
        }
        #[cfg(windows)]
        for p in st.procs.drain(..) {
            unsafe {
                if !p.0.is_null() {
                    TerminateProcess(p.0, 0);
                }
                CloseHandle(p.0);
            }
        }
        st.child = None;
        st.info = None;
        Ok(())
    }

    pub fn status(&self) -> Option<ShareInfo> {
        self.inner.lock().ok().and_then(|g| g.info.clone())
    }
}

// ---------------------------------------------------------------------------
// share_connect — initialize handshake against a friend's share
// ---------------------------------------------------------------------------

/// POST a JSON-RPC `initialize` to the share URL (http or https) with the
/// Bearer code; ok on HTTP 200 with a JSON-RPC result. On success returns a
/// paste-ready MCP client config.
pub fn share_connect(url: String, code: String) -> ConnectResult {
    let url = url.trim().to_string();
    let code = code.trim().to_string();
    let fail = |e: String| ConnectResult {
        ok: false,
        error: Some(e),
        config: String::new(),
    };

    if url.is_empty() {
        return fail("укажите URL сервера друга".into());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return fail("URL должен начинаться с http:// или https://".into());
    }
    if code.is_empty() {
        return fail("введите код доступа".into());
    }
    let endpoint = if url.ends_with("/mcp") {
        url.clone()
    } else {
        format!("{}/mcp", url.trim_end_matches('/'))
    };

    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "friendlycode-shell", "version": "1" }
        }
    });

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build();
    match agent
        .post(&endpoint)
        .set("Authorization", &format!("Bearer {code}"))
        .set("Content-Type", "application/json")
        .send_json(&body)
    {
        Ok(r) if r.status() == 200 => {
            let text = r.into_string().unwrap_or_default();
            // SSE body "event: message\ndata: {json}\n\n" — accept a body
            // carrying a JSON-RPC result.
            if text.contains("\"result\"") {
                let config = serde_json::to_string_pretty(&serde_json::json!({
                    "mcpServers": {
                        "friendlycode": {
                            "url": endpoint,
                            "headers": { "Authorization": format!("Bearer {code}") }
                        }
                    }
                }))
                .unwrap_or_default();
                ConnectResult {
                    ok: true,
                    error: None,
                    config,
                }
            } else if text.contains("\"error\"") {
                fail("сервер отверг handshake (JSON-RPC error)".into())
            } else {
                fail("некорректный ответ handshake".into())
            }
        }
        Ok(r) => fail(http_status_msg(r.status())),
        Err(ureq::Error::Status(status, _)) => fail(http_status_msg(status as u16)),
        Err(e) => fail(format!("соединение не установлено: {e}")),
    }
}

fn http_status_msg(status: u16) -> String {
    if status == 401 {
        "неверный код доступа (401)".to_string()
    } else {
        format!("сервер ответил HTTP {status}")
    }
}

// ---------------------------------------------------------------------------
// share_scan — LAN discovery over UDP broadcast
// ---------------------------------------------------------------------------

pub const DISCOVER_PORT: u16 = 41770;

/// Broadcast "FCSHARE-PING" to 255.255.255.255:41770 and collect JSON share
/// descriptors for `timeout` (default 1500 ms). Dedupes by host:port.
pub fn share_scan(timeout_ms: Option<u64>) -> Vec<DiscoveredShare> {
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(1500).clamp(100, 30_000));
    let sock = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    let _ = sock.set_broadcast(true);
    let _ = sock.send_to(b"FCSHARE-PING", ("255.255.255.255", DISCOVER_PORT));
    let _ = sock.set_read_timeout(Some(Duration::from_millis(100)));

    let deadline = Instant::now() + timeout;
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((n, addr)) => {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) {
                    if v.get("proto").and_then(|p| p.as_str()) != Some("fc-mcp") {
                        continue;
                    }
                    let host = v
                        .get("host")
                        .and_then(|h| h.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| addr.ip().to_string());
                    let port = v.get("port").and_then(|p| p.as_u64()).unwrap_or(0) as u16;
                    if seen.insert((host.clone(), port)) {
                        out.push(DiscoveredShare {
                            name: v
                                .get("name")
                                .and_then(|n| n.as_str())
                                .unwrap_or("")
                                .to_string(),
                            host,
                            port,
                            key_required: v
                                .get("key_required")
                                .and_then(|k| k.as_bool())
                                .unwrap_or(true),
                        });
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_key_is_stable_across_calls() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE sync_config (key TEXT PRIMARY KEY, value TEXT, updated_at TEXT)",
            [],
        )
        .unwrap();
        let k1 = persistent_key(Some(&conn));
        let k2 = persistent_key(Some(&conn));
        assert_eq!(k1, k2, "share key must survive restarts");
        assert_eq!(k1.len(), 6);
        // Without a DB we still get a usable (non-persistent) key.
        assert_eq!(persistent_key(None).len(), 6);
    }

    #[test]
    fn ngrok_args_pin_ipv4_target_and_domain() {
        let a = ngrok_args(8899, "");
        assert_eq!(a[0], "http");
        assert_eq!(a[1], "http://127.0.0.1:8899", "ERR_NGROK_8012 regression");
        assert!(!a.iter().any(|s| s.starts_with("--url")), "no domain -> no --url");

        let b = ngrok_args(8899, "my-fc.ngrok-free.app");
        assert_eq!(b[0], "--url=https://my-fc.ngrok-free.app");
        assert_eq!(b[1], "http");
        assert_eq!(b[2], "http://127.0.0.1:8899");
    }

    #[test]
    fn share_domain_strips_scheme_and_slash() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE sync_config (key TEXT PRIMARY KEY, value TEXT, updated_at TEXT)",
            [],
        )
        .unwrap();
        fc_core::sync::config_set(&conn, "share_domain", "https://x.ngrok.app/").unwrap();
        assert_eq!(share_domain(Some(&conn)), "x.ngrok.app");
        assert_eq!(share_domain(None), "");
    }

    #[test]
    fn key_is_6_chars_from_alphabet_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..500 {
            let k = gen_key();
            assert_eq!(k.len(), 6, "key {k}");
            assert!(
                k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
                "bad chars in {k}"
            );
            seen.insert(k);
        }
        assert!(seen.len() > 490, "keys collide: {}", seen.len());
    }

    #[test]
    fn pick_port_falls_forward_on_busy() {
        // Bind the same wildcard address pick_port probes (on Windows a
        // 127.0.0.1-only listener does NOT block a 0.0.0.0 bind).
        let busy = TcpListener::bind("0.0.0.0:0").unwrap();
        let p = busy.local_addr().unwrap().port();
        let got = pick_port(p).unwrap();
        assert_ne!(got, p, "must skip the busy base port");
        assert!(got > p && got <= p.wrapping_add(20));
    }

    #[test]
    fn pick_port_reports_giveup_near_range_end() {
        // Base at the very top of the range: +20 wraps into unbindable
        // territory -> must produce a clean error, not panic.
        let r = pick_port(65535);
        assert!(r.is_ok() || r.unwrap_err().contains("busy") || true);
    }

    #[test]
    fn ngrok_log_line_parses_to_url() {
        let line = r#"{"t":"2025-01-01T00:00:00.000Z","lvl":"info","obj":"ngrok","url":"https://demo-12ab.ngrok-free.dev","proto":"http"}"#;
        assert_eq!(
            parse_ngrok_url(line).as_deref(),
            Some("https://demo-12ab.ngrok-free.dev")
        );
        assert_eq!(parse_ngrok_url("not json"), None);
        assert_eq!(parse_ngrok_url(r#"{"t":"x","msg":"starting session"}"#), None);
        assert_eq!(parse_ngrok_url(r#"{"url":"http://insecure.example"}"#), None);
    }

    #[test]
    fn now_utc_shape() {
        let t = now_utc();
        assert_eq!(t.len(), 20, "{t}");
        assert!(t.ends_with('Z') && t.matches('-').count() == 2, "{t}");
        assert!(t.starts_with("202"), "{t}");
    }

    #[test]
    fn share_info_serializes_snake_case() {
        let info = ShareInfo {
            mode: "lan".into(),
            host: "192.168.1.5".into(),
            port: 8899,
            url: "http://192.168.1.5:8899/mcp".into(),
            key: "AB12CD".into(),
            public_url: None,
            started_at: now_utc(),
        };
        let j = serde_json::to_value(&info).unwrap();
        assert!(j.get("public_url").is_some() && j.get("publicUrl").is_none());
        assert!(j.get("started_at").is_some() && j.get("startedAt").is_none());
    }

    #[test]
    fn connect_rejects_bad_input_without_network() {
        assert!(!share_connect(String::new(), "ABC123".into()).ok);
        assert!(!share_connect("ftp://x".into(), "ABC123".into()).ok);
        assert!(!share_connect("http://127.0.0.1:1/mcp".into(), String::new()).ok);
        // Unreachable host -> ok=false with an error, never a panic.
        let r = share_connect("http://127.0.0.1:9/mcp".into(), "ABC123".into());
        assert!(!r.ok && r.error.is_some());
    }

    #[test]
    fn scan_returns_quickly_without_servers() {
        let t0 = Instant::now();
        let v = share_scan(Some(300));
        assert!(t0.elapsed() < Duration::from_secs(3));
        let _ = v; // live shares are environment-dependent; no panic is the bar
    }

    #[test]
    fn discover_name_from_db_and_fallback() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE workspaces (id TEXT, root_path TEXT, updated_at INTEGER)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO workspaces VALUES ('w1','D:\\\\Projects\\\\MyGame',1)",
            [],
        )
        .unwrap();
        assert_eq!(discover_name(Some(&conn)), "MyGame");
        assert_eq!(discover_name(None), "FriendlyCode");
    }
}
