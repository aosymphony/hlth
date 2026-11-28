//! HOW A PROBE REACHES THE WORLD: a command with a time limit, a TCP
//! connect, an HTTP request (plain HTTP over std, HTTPS through `curl`).
//! Read-only by construction: GETs, status commands, `stat`.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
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
    let Some((bin, args)) = argv.split_first() else {
        return Output { error: Some("no command".into()), ..Default::default() };
    };
    let child = Command::new(bin)
        .args(args)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return Output { error: Some(format!("{bin}: {e}")), ..Default::default() },
    };
    if let (Some(data), Some(mut si)) = (input, child.stdin.take()) {
        let _ = si.write_all(data);
    }
    // read both pipes on threads: a chatty command never blocks on a full pipe
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(o) = so.as_mut() {
            let _ = o.read_to_end(&mut b);
        }
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        if let Some(e) = se.as_mut() {
            let _ = e.read_to_end(&mut b);
        }
        b
    });
    let start = Instant::now();
    let (code, error) = loop {
        match child.try_wait() {
            Ok(Some(s)) => break (s.code(), None),
            Ok(None) if start.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                break (None, Some(format!("{bin}: no answer within {} s", limit.as_secs())));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => break (None, Some(format!("{bin}: {e}"))),
        }
    };
    let stdout = String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
    Output { code, stdout, stderr, error }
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

/// GET `url` (http:// over std; https:// through curl), at most `limit`.
/// `headers_stdin`: curl config lines given on stdin (a credential header
/// never appears in a process list or a log).
pub fn get(url: &str, limit: Duration, headers_stdin: Option<&str>) -> Http {
    let start = Instant::now();
    let mut h = if url.starts_with("http://") && headers_stdin.is_none() { get_plain(url, limit) } else { get_curl(url, limit, headers_stdin) };
    h.millis = start.elapsed().as_millis();
    h
}

fn get_plain(url: &str, limit: Duration) -> Http {
    let rest = &url["http://".len()..];
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let target = if hostport.contains(':') { hostport.to_string() } else { format!("{hostport}:80") };
    let fail = |e: String| Http { error: Some(e), ..Default::default() };
    let addr = match target.to_socket_addrs().ok().and_then(|mut a| a.next()) {
        Some(a) => a,
        None => return fail(format!("{target}: no address")),
    };
    let mut s = match TcpStream::connect_timeout(&addr, limit) {
        Ok(s) => s,
        Err(e) => return fail(format!("{target}: {e}")),
    };
    let _ = s.set_read_timeout(Some(limit));
    let _ = s.set_write_timeout(Some(limit));
    let req = format!("GET {path} HTTP/1.1\r\nHost: {hostport}\r\nAccept: application/health+json, application/json, */*\r\nUser-Agent: aoex-hlth\r\nConnection: close\r\n\r\n");
    if let Err(e) = s.write_all(req.as_bytes()) {
        return fail(format!("{target}: {e}"));
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > 4 << 20 {
                    break;
                }
            }
            // a signal reached this thread while it waited: no answer of the
            // server's — read on (a read with a time limit is never restarted
            // by the kernel, it ends with EINTR)
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if buf.is_empty() => return fail(format!("{target}: {e}")),
            Err(_) => break,
        }
    }
    parse_response(&buf)
}

/// An HTTP/1.x response's code and body (chunked bodies joined).
pub fn parse_response(buf: &[u8]) -> Http {
    let text = String::from_utf8_lossy(buf);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return Http { error: Some("no HTTP answer".into()), ..Default::default() };
    };
    let code = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse().ok());
    if code.is_none() {
        return Http { error: Some("no HTTP status line".into()), ..Default::default() };
    }
    let chunked = head.lines().any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let body = if chunked { dechunk(body) } else { body.to_string() };
    Http { code, body, error: None, millis: 0 }
}

fn dechunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((size, after)) = rest.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim().split(';').next().unwrap_or("0"), 16) else { break };
        if n == 0 || after.len() < n {
            if n != 0 {
                out.push_str(after);
            }
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].strip_prefix("\r\n").unwrap_or(&after[n..]);
    }
    out
}

fn get_curl(url: &str, limit: Duration, headers_stdin: Option<&str>) -> Http {
    let secs = limit.as_secs().max(1).to_string();
    let mut a = argv(&["curl", "-sS", "--max-time", &secs, "-H", "Accept: application/health+json, application/json, */*", "-A", "aoex-hlth", "-w", "\n%{http_code}"]);
    if headers_stdin.is_some() {
        a.extend(argv(&["-K", "-"]));
    }
    a.push(url.to_string());
    let o = run(&a, headers_stdin.map(str::as_bytes), limit + Duration::from_secs(2));
    if let Some(e) = o.error {
        return Http { error: Some(e), ..Default::default() };
    }
    let (body, code) = o.stdout.rsplit_once('\n').unwrap_or(("", o.stdout.as_str()));
    let code: Option<u16> = code.trim().parse().ok().filter(|c| *c != 0);
    if code.is_none() {
        return Http { error: Some(o.stderr.trim().lines().last().unwrap_or("no answer").to_string()), ..Default::default() };
    }
    Http { code, body: body.to_string(), error: None, millis: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn responses_parse() {
        let r = parse_response(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"status\":\"pass\"}");
        assert_eq!(r.code, Some(200));
        assert_eq!(r.body, "{\"status\":\"pass\"}");
        let c = parse_response(b"HTTP/1.1 503 X\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n2\r\nef\r\n0\r\n\r\n");
        assert_eq!((c.code, c.body.as_str()), (Some(503), "abcdef"));
        // negatives
        assert!(parse_response(b"garbage").error.is_some());
        assert!(parse_response(b"NOPE\r\n\r\n").error.is_some());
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
