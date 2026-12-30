//! HOW A PROBE REACHES THE WORLD: a command with a time limit, a TCP
//! connect, an HTTP request (fndn-http, the fleet's one HTTP leg).
//! Read-only by construction: GETs, status commands, `stat`.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A command's outcome.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// exit code (None: not started, killed at the limit)
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// why it did not run or did not finish
    pub error: Option<String>,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && self.error.is_none()
    }
    /// What went wrong, in one line.
    pub fn why(&self) -> String {
        if let Some(e) = &self.error {
            return e.clone();
        }
        let last = self.stderr.trim().lines().last().unwrap_or("").to_string();
        match self.code {
            Some(c) if last.is_empty() => format!("exit {c}"),
            Some(c) => format!("exit {c}: {last}"),
            None => "killed".into(),
        }
    }
}

/// Run `argv` with stdin from `input` (when given), at most `limit`.
pub fn run(argv: &[String], input: Option<&[u8]>, limit: Duration) -> Output {
    run_in(argv, input, limit, None, false)
}

/// Run `argv` in a clean environment: only the variables of `env` (a
/// plugin: PATH and LANG), never the agent's own.
pub fn run_clean(argv: &[String], env: &[(&str, &str)], limit: Duration) -> Output {
    run_in(argv, None, limit, Some(env), false)
}

/// Run `aoex FAMILY ARGS…` for a call another node handed over: its right was asked
/// there, and this node's account is not asked for it again (exactly these
/// arguments, once). What a command asks of the person itself it still asks.
pub fn run_vouched(argv: &[String], limit: Duration) -> Output {
    run_in(argv, None, limit, None, true)
}

fn run_in(argv: &[String], input: Option<&[u8]>, limit: Duration, env: Option<&[(&str, &str)]>, vouched: bool) -> Output {
    let Some((bin, args)) = argv.split_first() else {
        return Output { error: Some("no command".into()), ..Default::default() };
    };
    let mut cmd = Command::new(bin);
    if let Some(env) = env {
        cmd.env_clear().envs(env.iter().copied()).current_dir("/");
    }
    if vouched {
        command_spec::access::pass_checked(&mut cmd, args.get(1..).unwrap_or_default());
    }
    let child = cmd
        .args(args)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // a group of its own: the limit ends the command with all it started
        .process_group(0)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return Output { error: Some(format!("{bin}: {e}")), ..Default::default() },
    };
    if let (Some(data), Some(mut si)) = (input.map(<[u8]>::to_vec), child.stdin.take()) {
        // on a thread: a command that does not read never holds the caller
        std::thread::spawn(move || si.write_all(&data));
    }
    // read both pipes on threads: a chatty command never blocks on a full pipe
    let so = child.stdout.take().map(gather);
    let se = child.stderr.take().map(gather);
    let start = Instant::now();
    let (code, error) = loop {
        match child.try_wait() {
            Ok(Some(s)) => break (s.code(), None),
            Ok(None) if start.elapsed() >= limit => {
                // SAFETY: the group this child leads; it is not reaped yet, so the id is its own
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                let _ = child.kill();
                // a process in an uninterruptible wait does not end: it is left, not waited for
                let killed = Instant::now();
                while matches!(child.try_wait(), Ok(None)) && killed.elapsed() < AFTER {
                    std::thread::sleep(Duration::from_millis(20));
                }
                break (None, Some(format!("{bin}: no answer within {} s", limit.as_secs())));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => break (None, Some(format!("{bin}: {e}"))),
        }
    };
    let text = |g: Option<Gathered>| g.map(|g| String::from_utf8_lossy(&g.within(AFTER)).into_owned()).unwrap_or_default();
    let (stdout, stderr) = (text(so), text(se));
    Output { code, stdout, stderr, error }
}

/// How long the pipes are still read after the command ended: what it left
/// running may hold them for ever.
const AFTER: Duration = Duration::from_secs(1);

/// A pipe read on a thread of its own.
struct Gathered {
    bytes: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    end: std::sync::mpsc::Receiver<()>,
}

fn gather(mut from: impl Read + Send + 'static) -> Gathered {
    let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (to, end) = std::sync::mpsc::channel();
    let b = bytes.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            b.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&buf[..n]);
        }
        let _ = to.send(());
    });
    Gathered { bytes, end }
}

impl Gathered {
    /// All of it; what is there after `limit` when the pipe stays open.
    fn within(self, limit: Duration) -> Vec<u8> {
        let _ = self.end.recv_timeout(limit);
        std::mem::take(&mut *self.bytes.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

pub fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|s| s.to_string()).collect()
}

/// A TCP connect (the handshake) to `host:port` within `limit`: the time it
/// took, or why not.
pub fn connect(target: &str, limit: Duration) -> Result<Duration, String> {
    let addrs: Vec<_> = target.to_socket_addrs().map_err(|e| format!("{target}: {e}"))?.collect();
    if addrs.is_empty() {
        return Err(format!("{target}: no address"));
    }
    let start = Instant::now();
    let mut last = String::new();
    for a in addrs {
        match TcpStream::connect_timeout(&a, limit) {
            Ok(_) => return Ok(start.elapsed()),
            Err(e) => last = format!("{a}: {e}"),
        }
    }
    Err(last)
}

/// An HTTP answer.
#[derive(Debug, Clone, Default)]
pub struct Http {
    pub code: Option<u16>,
    pub body: String,
    pub error: Option<String>,
    pub millis: u128,
}

/// The credential and the trust of a call (in memory, for the call only).
#[derive(Debug, Clone, Default)]
pub struct Call {
    pub auth: fndn_http::Auth,
    /// a CA bundle verified against instead of the system's store
    pub ca_file: Option<String>,
}

/// GET `url` through fndn-http, at most `limit`. Without a credential plain
/// http is read anywhere (a daemon's health on the node network); with one,
/// https or http to a loopback address — the credential never in clear.
pub fn get(url: &str, limit: Duration, call: Option<&Call>) -> Http {
    let start = Instant::now();
    let mut h = get_leg(url, limit, call);
    h.millis = start.elapsed().as_millis();
    h
}

fn get_leg(url: &str, limit: Duration, call: Option<&Call>) -> Http {
    let fail = |e: String| Http { error: Some(e), ..Default::default() };
    let mut q = match fndn_http::Request::get(url) {
        Ok(q) => q.header("Accept", "application/health+json, application/json, */*").header("User-Agent", "aoex-hlth").timeout(limit).connect_timeout(limit).max_response(4 << 20),
        Err(e) => return fail(e.to_string()),
    };
    match call {
        Some(c) => {
            q = q.auth(c.auth.clone());
            if let Some(ca) = c.ca_file.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
                q = q.tls(fndn_http::TlsOpts { ca_file: Some(ca.into()), ..Default::default() });
            }
            if matches!(c.auth, fndn_http::Auth::None) {
                q = q.schemes(fndn_http::Schemes::Any);
            }
        }
        None => q = q.schemes(fndn_http::Schemes::Any),
    }
    match fndn_http::Http::blocking().send(q) {
        Ok(a) => Http { code: Some(a.status), body: a.text(), error: None, millis: 0 },
        Err(e) => fail(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_command_left_running_holds_nobody() {
        let start = Instant::now();
        // the command ends, a process it started keeps its output open
        let o = run(&argv(&["sh", "-c", "echo here; sleep 30 &"]), None, Duration::from_secs(10));
        assert_eq!((o.code, o.stdout.trim()), (Some(0), "here"));
        // at the limit the processes it started end with it
        let d = tempfile::tempdir().unwrap();
        let pid = d.path().join("pid");
        let o = run(&argv(&["sh", "-c", &format!("sleep 30 & echo $! > {}; wait", pid.display())]), None, Duration::from_secs(1));
        assert!(o.error.unwrap().contains("no answer within 1 s"));
        let p = std::fs::read_to_string(&pid).unwrap();
        let gone = || std::fs::read_to_string(format!("/proc/{}/stat", p.trim())).map_or(true, |s| s.contains(") Z"));
        while !gone() && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(gone(), "the sleep outlived its command");
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
    }

    #[test]
    fn run_captures_and_limits() {
        let o = run(&argv(&["sh", "-c", "echo out; echo err >&2; exit 3"]), None, Duration::from_secs(5));
        assert_eq!(o.code, Some(3));
        assert_eq!(o.stdout.trim(), "out");
        assert!(o.why().contains("exit 3: err"), "{}", o.why());
        let slow = run(&argv(&["sleep", "5"]), None, Duration::from_millis(200));
        assert!(!slow.ok() && slow.why().contains("no answer"), "{}", slow.why());
        let none = run(&argv(&["/nonexistent/bin"]), None, Duration::from_secs(1));
        assert!(!none.ok() && none.error.is_some());
        let stdin = run(&argv(&["cat"]), Some(b"fed"), Duration::from_secs(5));
        assert_eq!(stdin.stdout, "fed");
        // a clean run: only the variables given, `/` its directory
        let clean = run_clean(&argv(&["/bin/sh", "-c", "echo \"${HOME:-none} ${LANG} $(pwd)\""]), &[("LANG", "C"), ("PATH", "/usr/bin:/bin")], Duration::from_secs(5));
        assert_eq!(clean.stdout.trim(), "none C /");
    }

    #[test]
    fn plain_get_and_connect_against_a_local_listener() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut b = [0u8; 1024];
            let _ = s.read(&mut b);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
        });
        let h = get(&format!("http://{addr}/health"), Duration::from_secs(3), None);
        t.join().unwrap();
        assert_eq!((h.code, h.body.as_str()), (Some(200), "ok"));
        // negative: a port nobody listens on — held for the test (a listener's
        // freed port is handed to the next socket that asks, and answers)
        let dead = crate::testnet::dead_port();
        assert!(connect(&dead.to_string(), Duration::from_secs(1)).is_err());
        assert!(get(&format!("http://{dead}/"), Duration::from_secs(1), None).error.is_some());
    }
}
