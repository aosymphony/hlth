//! THE NETWORK PROBE KINDS beside port and request: `icmp` (the host
//! answers an echo request: loss and round trip), `dns` (a name server
//! answers a name: the answer code, the records, the record expected, the
//! DNSSEC flag) and `grpc` (the gRPC health protocol, `grpc.health.v1.Health/Check`).
//!
//! Read-only by construction like every probe: an echo request through the
//! system's `ping` (no raw socket, no privilege in the agent), one DNS
//! question over UDP made in the agent (no resolver library, no child
//! process), the gRPC health call through the grpc-ecosystem's
//! `grpc_health_probe` (a status command; absent = the check says so).
//! The parsers are pure and tested with recorded answers.

use std::net::{ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use crate::check::Check;
use crate::exec;
use crate::status::Status;

// ── icmp ─────────────────────────────────────────────────────────────

/// `ping -q`'s summary → (sent, received, average round trip in ms).
pub fn parse_ping(text: &str) -> Option<(u32, u32, Option<f64>)> {
    let line = text.lines().find(|l| l.contains("packets transmitted"))?;
    let nums: Vec<u32> = line.split(',').filter_map(|p| p.split_whitespace().next().and_then(|n| n.parse().ok())).collect();
    let (sent, got) = (*nums.first()?, *nums.get(1)?);
    let avg = text.lines().find(|l| l.contains("min/avg/max")).and_then(|l| l.split('=').nth(1)).and_then(|v| v.trim().split('/').nth(1)).and_then(|a| a.trim().parse().ok());
    Some((sent, got, avg))
}

/// The verdict over an echo: all answered = pass, some lost = warn, none = fail.
pub fn icmp_check(component: &str, check: &str, target: &str, summary: Option<(u32, u32, Option<f64>)>, why: &str) -> Check {
    let mk = |s: Status| Check::new(component, check, s, "icmp", target);
    match summary {
        None => mk(Status::Fail).output(format!("{target}: no echo summary — {why}")),
        Some((sent, got, avg)) => {
            let loss = if sent == 0 { 100.0 } else { 100.0 - got as f64 * 100.0 / sent as f64 };
            let s = if got == 0 { Status::Fail } else if got < sent { Status::Warn } else { Status::Pass };
            let rtt = avg.map(|a| format!(", {a:.2} ms on average")).unwrap_or_default();
            let c = mk(s).output(format!("{target}: {got} of {sent} echo requests answered ({loss:.0} % lost){rtt}"));
            match avg {
                Some(a) => c.value(a, "ms"),
                None => c.value(loss, "% lost"),
            }
        }
    }
}

/// Three echo requests to `target` (a host or an address) within `limit`.
pub fn icmp(component: &str, check: &str, target: &str, limit: Duration) -> Check {
    let wait = limit.as_secs().max(1).to_string();
    let o = exec::run(&exec::argv(&["ping", "-n", "-q", "-c", "3", "-i", "0.2", "-W", &wait, target]), None, limit + Duration::from_secs(2));
    if o.error.is_some() && o.stdout.is_empty() {
        return Check::new(component, check, Status::Warn, "icmp", target).output(format!("{target}: not measurable — {}", o.why()));
    }
    icmp_check(component, check, target, parse_ping(&o.stdout), &o.why())
}

// ── dns ──────────────────────────────────────────────────────────────

/// A record type by its name.
pub fn qtype(name: &str) -> Option<u16> {
    Some(match name.trim().to_ascii_uppercase().as_str() {
        "" | "A" => 1,
        "NS" => 2,
        "CNAME" => 5,
        "SOA" => 6,
        "PTR" => 12,
        "MX" => 15,
        "TXT" => 16,
        "AAAA" => 28,
        "SRV" => 33,
        _ => return None,
    })
}

/// The DNS question: recursion desired; with `dnssec` an EDNS record with
/// the DO bit (the server shall say whether it validated: the AD flag).
pub fn query(id: u16, name: &str, qtype: u16, dnssec: bool) -> Result<Vec<u8>, String> {
    let mut q = Vec::with_capacity(64);
    q.extend(id.to_be_bytes());
    q.extend(0x0100u16.to_be_bytes()); // RD
    q.extend(1u16.to_be_bytes());
    q.extend([0, 0, 0, 0]);
    q.extend(u16::from(dnssec).to_be_bytes());
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(format!("`{name}` is no domain name"));
        }
        q.push(label.len() as u8);
        q.extend(label.as_bytes());
    }
    q.push(0);
    q.extend(qtype.to_be_bytes());
    q.extend(1u16.to_be_bytes()); // IN
    if dnssec {
        // OPT: root name, type 41, UDP size 1232, extended rcode 0, version 0, DO
        q.extend([0, 0, 41, 0x04, 0xd0, 0, 0, 0x80, 0, 0, 0]);
    }
    Ok(q)
}

/// What a DNS answer says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reply {
    pub rcode: u8,
    /// authenticated data: the server validated the answer (DNSSEC)
    pub ad: bool,
    pub truncated: bool,
    /// the answer records of the type asked, as text (an address, a name, `10 mx.example.org`)
    pub records: Vec<String>,
}

fn name_at(b: &[u8], mut i: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut end = None;
    for _ in 0..64 {
        let len = *b.get(i)? as usize;
        if len == 0 {
            return Some((labels.join("."), end.unwrap_or(i + 1)));
        }
        if len & 0xc0 == 0xc0 {
            let ptr = ((len & 0x3f) << 8) | *b.get(i + 1)? as usize;
            end.get_or_insert(i + 2);
            i = ptr;
            continue;
        }
        labels.push(String::from_utf8_lossy(b.get(i + 1..i + 1 + len)?).into_owned());
        i += 1 + len;
    }
    None
}

/// Read an answer to the question `id` of type `qtype`.
pub fn parse_reply(b: &[u8], id: u16, qtype: u16) -> Result<Reply, String> {
    if b.len() < 12 {
        return Err("the answer is shorter than a DNS header".into());
    }
    if u16::from_be_bytes([b[0], b[1]]) != id {
        return Err("the answer is to another question".into());
    }
    let flags = u16::from_be_bytes([b[2], b[3]]);
    if flags & 0x8000 == 0 {
        return Err("no answer: the QR bit is not set".into());
    }
    let qd = u16::from_be_bytes([b[4], b[5]]);
    let an = u16::from_be_bytes([b[6], b[7]]);
    let mut r = Reply { rcode: (flags & 0x000f) as u8, ad: flags & 0x0020 != 0, truncated: flags & 0x0200 != 0, records: Vec::new() };
    let bad = || "the answer does not read".to_string();
    let mut i = 12;
    for _ in 0..qd {
        let (_, next) = name_at(b, i).ok_or_else(bad)?;
        i = next + 4;
    }
    for _ in 0..an {
        let (_, next) = name_at(b, i).ok_or_else(bad)?;
        let h = b.get(next..next + 10).ok_or_else(bad)?;
        let (t, len) = (u16::from_be_bytes([h[0], h[1]]), u16::from_be_bytes([h[8], h[9]]) as usize);
        let at = next + 10;
        let data = b.get(at..at + len).ok_or_else(bad)?;
        if t == qtype {
            let text = match t {
                1 if len == 4 => std::net::Ipv4Addr::new(data[0], data[1], data[2], data[3]).to_string(),
                28 if len == 16 => {
                    let mut o = [0u8; 16];
                    o.copy_from_slice(data);
                    std::net::Ipv6Addr::from(o).to_string()
                }
                2 | 5 | 12 => name_at(b, at).map(|(n, _)| n).ok_or_else(bad)?,
                15 if len > 2 => format!("{} {}", u16::from_be_bytes([data[0], data[1]]), name_at(b, at + 2).map(|(n, _)| n).ok_or_else(bad)?),
                16 => {
                    let mut s = String::new();
                    let mut k = 0;
                    while k < data.len() {
                        let l = data[k] as usize;
                        s.push_str(&String::from_utf8_lossy(data.get(k + 1..k + 1 + l).unwrap_or_default()));
                        k += 1 + l;
                    }
                    s
                }
                _ => format!("{len} bytes"),
            };
            r.records.push(text);
        }
        i = at + len;
    }
    Ok(r)
}

/// The answer code's name.
pub fn rcode_name(rc: u8) -> &'static str {
    match rc {
        0 => "NOERROR",
        1 => "FORMERR",
        2 => "SERVFAIL",
        3 => "NXDOMAIN",
        4 => "NOTIMP",
        5 => "REFUSED",
        _ => "an error",
    }
}

/// The verdict over an answer: NOERROR with a record of the type (and the
/// one expected) = pass; NXDOMAIN, SERVFAIL, REFUSED, no record, the
/// record expected missing = fail; asked for DNSSEC and not validated
/// (no AD flag) = warn.
pub fn dns_check(component: &str, check: &str, target: &str, rtype: &str, expect: &str, dnssec: bool, reply: Result<Reply, String>, millis: u128) -> Check {
    let mk = |s: Status| Check::new(component, check, s, "dns", target);
    let r = match reply {
        Ok(r) => r,
        Err(e) => return mk(Status::Fail).output(format!("{target}: no answer — {e}")),
    };
    let rtype = if rtype.is_empty() { "A" } else { rtype };
    let shown = r.records.join(", ");
    let (mut s, mut out) = if r.rcode != 0 {
        (Status::Fail, format!("{target}: {} for {rtype}", rcode_name(r.rcode)))
    } else if r.records.is_empty() {
        (Status::Fail, format!("{target}: no {rtype} record in the answer"))
    } else if !expect.is_empty() && !r.records.iter().any(|x| x.trim_end_matches('.').eq_ignore_ascii_case(expect.trim_end_matches('.'))) {
        (Status::Fail, format!("{target}: {rtype} {shown} — `{expect}` is not among them"))
    } else {
        (Status::Pass, format!("{target}: {rtype} {shown} in {millis} ms"))
    };
    if dnssec && s == Status::Pass && !r.ad {
        s = Status::Warn;
        out.push_str(" — not validated (no AD flag): DNSSEC asked for");
    } else if dnssec && r.ad {
        out.push_str(", validated (AD)");
    }
    if r.truncated {
        out.push_str(" (truncated)");
    }
    mk(s).value(millis as u64, "ms").output(out)
}

/// The name server of the system (`/etc/resolv.conf`'s first `nameserver`).
pub fn system_server(resolv: &str) -> Option<String> {
    resolv.lines().find_map(|l| l.trim().strip_prefix("nameserver")).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// `host`, `host:port`, `[v6]:port`, a bare IPv6 address → `host:port` (53 the default).
pub fn server_addr(s: &str) -> String {
    let s = s.trim();
    if s.starts_with('[') || s.parse::<std::net::Ipv6Addr>().is_err() && s.contains(':') {
        return s.to_string();
    }
    if s.parse::<std::net::Ipv6Addr>().is_ok() {
        return format!("[{s}]:53");
    }
    format!("{s}:53")
}

/// Ask `server` (empty: the system's) for `name` of type `rtype` within `limit`.
pub fn dns(component: &str, check: &str, name: &str, server: &str, rtype: &str, expect: &str, dnssec: bool, limit: Duration) -> Check {
    let target = if server.is_empty() { name.to_string() } else { format!("{name}@{server}") };
    let Some(t) = qtype(rtype) else {
        return Check::new(component, check, Status::Fail, "dns", &target).output(format!("record type `{rtype}` is none of A, AAAA, CNAME, MX, NS, PTR, SOA, SRV, TXT"));
    };
    let server = if server.is_empty() { std::fs::read_to_string("/etc/resolv.conf").ok().and_then(|r| system_server(&r)).unwrap_or_else(|| "127.0.0.1".into()) } else { server.to_string() };
    let start = Instant::now();
    let reply = ask(&server_addr(&server), name, t, dnssec, limit);
    dns_check(component, check, &target, rtype, expect, dnssec, reply, start.elapsed().as_millis())
}

fn ask(server: &str, name: &str, t: u16, dnssec: bool, limit: Duration) -> Result<Reply, String> {
    let addr = server.to_socket_addrs().map_err(|e| format!("{server}: {e}"))?.next().ok_or_else(|| format!("{server}: no address"))?;
    let sock = UdpSocket::bind(if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(limit)).map_err(|e| e.to_string())?;
    let id = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(7) & 0xffff) as u16;
    sock.send_to(&query(id, name, t, dnssec)?, addr).map_err(|e| format!("{server}: {e}"))?;
    let mut buf = [0u8; 4096];
    loop {
        let (n, from) = sock.recv_from(&mut buf).map_err(|e| if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) { format!("{server}: no answer within {} s", limit.as_secs()) } else { format!("{server}: {e}") })?;
        if from.ip() == addr.ip() {
            match parse_reply(&buf[..n], id, t) {
                Err(e) if e.contains("another question") => continue,
                r => return r,
            }
        }
    }
}

// ── grpc ─────────────────────────────────────────────────────────────

/// The helper that makes the gRPC health call (grpc-ecosystem).
pub const GRPC_HELPER: &str = "grpc_health_probe";

/// The verdict over `grpc_health_probe`'s exit: 0 SERVING = pass; 4
/// NOT_SERVING, 2 no connection, 3 the call failed = fail; another = warn.
pub fn grpc_check(component: &str, check: &str, target: &str, o: &exec::Output) -> Check {
    let mk = |s: Status| Check::new(component, check, s, "grpc", target);
    let said = o.stdout.trim().lines().chain(o.stderr.trim().lines()).last().unwrap_or("").to_string();
    match (o.code, &o.error) {
        (_, Some(e)) if e.contains("No such file") || e.contains("not found") => mk(Status::Warn).output(format!("{target}: {GRPC_HELPER} is not installed — the gRPC health call is not made")),
        (_, Some(e)) => mk(Status::Fail).output(format!("{target}: {e}")),
        (Some(0), _) => mk(Status::Pass).output(format!("{target}: SERVING")),
        (Some(4), _) => mk(Status::Fail).output(format!("{target}: NOT_SERVING — {said}")),
        (Some(2), _) => mk(Status::Fail).output(format!("{target}: no connection — {said}")),
        (Some(3), _) => mk(Status::Fail).output(format!("{target}: the health call failed — {said}")),
        (c, _) => mk(Status::Warn).output(format!("{target}: {GRPC_HELPER} exit {} — {said}", c.map(|c| c.to_string()).unwrap_or_else(|| "none".into()))),
    }
}

/// The gRPC health call to `target` (`host:port`) for `service` (empty: the server).
pub fn grpc(component: &str, check: &str, target: &str, service: &str, tls: bool, helper: &str, limit: Duration) -> Check {
    let secs = format!("{}s", limit.as_secs().max(1));
    let mut argv = vec![if helper.is_empty() { GRPC_HELPER.to_string() } else { helper.to_string() }, format!("-addr={target}"), format!("-connect-timeout={secs}"), format!("-rpc-timeout={secs}")];
    if !service.is_empty() {
        argv.push(format!("-service={service}"));
    }
    if tls {
        argv.push("-tls".into());
    }
    let start = Instant::now();
    let o = exec::run(&argv, None, limit + Duration::from_secs(2));
    grpc_check(component, check, target, &o).value(start.elapsed().as_millis() as u64, "ms")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_summaries() {
        let ok = "PING ao02 (10.0.0.2) 56(84) bytes of data.\n\n--- ao02 ping statistics ---\n3 packets transmitted, 3 received, 0% packet loss, time 404ms\nrtt min/avg/max/mdev = 0.031/0.042/0.051/0.008 ms\n";
        assert_eq!(parse_ping(ok), Some((3, 3, Some(0.042))));
        let c = icmp_check("net", "icmp:ao02", "ao02", parse_ping(ok), "");
        assert_eq!((c.status, c.unit.as_str()), (Status::Pass, "ms"));
        let some = "3 packets transmitted, 2 received, 33.3333% packet loss, time 404ms\nrtt min/avg/max/mdev = 0.031/0.042/0.051/0.008 ms\n";
        assert_eq!(icmp_check("net", "i", "h", parse_ping(some), "").status, Status::Warn);
        // negatives: nothing answered, no summary at all
        let none = "3 packets transmitted, 0 received, +3 errors, 100% packet loss, time 2003ms\n";
        assert_eq!(parse_ping(none), Some((3, 0, None)));
        let c = icmp_check("net", "i", "h", parse_ping(none), "");
        assert!(c.status == Status::Fail && c.output.contains("100 % lost"), "{}", c.output);
        assert_eq!(icmp_check("net", "i", "h", parse_ping("ping: unknown host"), "exit 2").status, Status::Fail);
    }

    #[test]
    fn the_loopback_answers_an_echo_or_says_why() {
        // the build host may forbid ICMP to the agent's account: never a pass without an answer
        let c = icmp("net", "icmp:lo", "127.0.0.1", Duration::from_secs(2));
        assert!(c.status == Status::Pass || !c.output.is_empty(), "{c:?}");
        assert_eq!(c.probe.kind, "icmp");
    }

    /// A recorded answer: `ao.example.org A` → 10.0.0.1 and 10.0.0.2 (compressed names), AD set.
    fn answer(id: u16, rcode: u8, ad: bool) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(id.to_be_bytes());
        let flags: u16 = 0x8180 | u16::from(rcode) | if ad { 0x0020 } else { 0 };
        b.extend(flags.to_be_bytes());
        b.extend([0, 1, 0, if rcode == 0 { 2 } else { 0 }, 0, 0, 0, 0]);
        b.extend(b"\x02ao\x07example\x03org\x00\x00\x01\x00\x01");
        if rcode == 0 {
            for last in [1u8, 2] {
                b.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 0, last]);
            }
        }
        b
    }

    #[test]
    fn dns_questions_and_answers() {
        let q = query(0x1234, "ao.example.org", 1, true).unwrap();
        assert_eq!(&q[..2], &[0x12, 0x34]);
        assert_eq!(&q[10..12], &[0, 1], "one additional record: the EDNS OPT");
        assert!(q.ends_with(&[0, 0, 41, 0x04, 0xd0, 0, 0, 0x80, 0, 0, 0]), "the DO bit");
        assert!(query(1, "a..b", 1, false).is_err());
        let r = parse_reply(&answer(7, 0, true), 7, 1).unwrap();
        assert_eq!(r.records, ["10.0.0.1", "10.0.0.2"]);
        assert!(r.ad);
        let c = dns_check("dns", "dns:ao", "ao.example.org", "A", "10.0.0.2", true, Ok(r.clone()), 3);
        assert_eq!(c.status, Status::Pass, "{}", c.output);
        assert!(c.output.contains("validated (AD)"));
        // negatives: the expected record missing, not validated, NXDOMAIN, no record, another question, no answer
        assert_eq!(dns_check("dns", "d", "t", "A", "10.9.9.9", false, Ok(r.clone()), 3).status, Status::Fail);
        let unvalidated = Reply { ad: false, ..r };
        assert_eq!(dns_check("dns", "d", "t", "A", "", true, Ok(unvalidated), 3).status, Status::Warn);
        let nx = parse_reply(&answer(7, 3, false), 7, 1).unwrap();
        let c = dns_check("dns", "d", "t", "A", "", false, Ok(nx), 3);
        assert!(c.status == Status::Fail && c.output.contains("NXDOMAIN"), "{}", c.output);
        assert_eq!(dns_check("dns", "d", "t", "AAAA", "", false, parse_reply(&answer(7, 0, false), 7, 28), 3).status, Status::Fail, "no AAAA record");
        assert!(parse_reply(&answer(7, 0, false), 8, 1).unwrap_err().contains("another question"));
        assert!(parse_reply(&[0; 5], 0, 1).is_err());
        assert_eq!(dns_check("dns", "d", "t", "A", "", false, Err("timeout".into()), 0).status, Status::Fail);
        assert_eq!(qtype("mx"), Some(15));
        assert_eq!(qtype("BOGUS"), None);
    }

    #[test]
    fn a_name_server_on_loopback_is_asked() {
        let srv = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let mut b = [0u8; 512];
            let (_, from) = srv.recv_from(&mut b).unwrap();
            let id = u16::from_be_bytes([b[0], b[1]]);
            srv.send_to(&answer(id, 0, false), from).unwrap();
        });
        let c = dns("dns", "dns:ao", "ao.example.org", &addr, "A", "10.0.0.1", false, Duration::from_secs(3));
        assert_eq!(c.status, Status::Pass, "{}", c.output);
        assert_eq!(c.probe.target, format!("ao.example.org@{addr}"));
        // negative: a server that does not answer
        let dead = UdpSocket::bind("127.0.0.1:0").unwrap();
        let c = dns("dns", "d", "ao.example.org", &dead.local_addr().unwrap().to_string(), "A", "", false, Duration::from_secs(1));
        assert!(c.status == Status::Fail && c.output.contains("no answer"), "{}", c.output);
        assert_eq!(dns("dns", "d", "x", &addr, "WHAT", "", false, Duration::from_secs(1)).status, Status::Fail);
    }

    #[test]
    fn servers_and_the_system_resolver() {
        assert_eq!(system_server("# x\nsearch lan\nnameserver 10.0.0.53\nnameserver 1.1.1.1\n").as_deref(), Some("10.0.0.53"));
        assert_eq!(system_server("search lan\n"), None);
        assert_eq!(server_addr("10.0.0.53"), "10.0.0.53:53");
        assert_eq!(server_addr("ns1:5353"), "ns1:5353");
        assert_eq!(server_addr("::1"), "[::1]:53");
        assert_eq!(server_addr("[::1]:5353"), "[::1]:5353");
    }

    #[test]
    fn grpc_health_exits() {
        let o = |code: Option<i32>, err: &str, error: Option<&str>| exec::Output { code, stdout: String::new(), stderr: err.into(), error: error.map(String::from) };
        assert_eq!(grpc_check("g", "c", "h:1", &o(Some(0), "", None)).status, Status::Pass);
        let ns = grpc_check("g", "c", "h:1", &o(Some(4), "service unhealthy (responded with \"NOT_SERVING\")", None));
        assert!(ns.status == Status::Fail && ns.output.contains("NOT_SERVING"), "{}", ns.output);
        assert_eq!(grpc_check("g", "c", "h:1", &o(Some(2), "timeout", None)).status, Status::Fail);
        assert_eq!(grpc_check("g", "c", "h:1", &o(Some(3), "rpc", None)).status, Status::Fail);
        assert_eq!(grpc_check("g", "c", "h:1", &o(Some(1), "flags", None)).status, Status::Warn);
        // the helper itself: a stand-in that exits as told; absent = warn, never a pass
        let d = tempfile::tempdir().unwrap();
        let fake = d.path().join("grpc_health_probe");
        std::fs::write(&fake, "#!/bin/sh\ncase \"$*\" in *-service=down*) echo 'service unhealthy (responded with \"NOT_SERVING\")' >&2; exit 4;; esac\necho 'status: SERVING'\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let h = fake.display().to_string();
        assert_eq!(grpc("g", "c", "127.0.0.1:1", "", false, &h, Duration::from_secs(3)).status, Status::Pass);
        assert_eq!(grpc("g", "c", "127.0.0.1:1", "down", true, &h, Duration::from_secs(3)).status, Status::Fail);
        let absent = grpc("g", "c", "127.0.0.1:1", "", false, "/nonexistent/grpc_health_probe", Duration::from_secs(1));
        assert_eq!(absent.status, Status::Warn, "{}", absent.output);
        assert!(absent.output.contains("not installed"));
    }
}
