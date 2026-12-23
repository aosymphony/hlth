//! PLUGIN CHECKS — the probe kind `plugin`: a program in the Nagios
//! plugin contract (the monitoring-plugins, Icinga's, Checkmk's local
//! checks and Zabbix's user parameters all read it): exit 0 OK, 1 WARNING,
//! 2 CRITICAL, 3 UNKNOWN; the first line `TEXT | perfdata`, further lines
//! the long output; perfdata `'label'=value[UOM];warn;crit;min;max`.
//!
//! OFF BY DEFAULT (setting `hlth.plugin.enabled`): a plugin runs a program
//! in the agent's account, so an estate switches it on knowingly — like
//! Consul's `enable_local_script_checks`. Off, a configured plugin is a
//! warn check that says so; nothing is started. On, a program runs only
//! when it is ALLOW-LISTED by place: inside one of `hlth.plugin.dirs`
//! (resolved — a link out of the directory is refused), a regular
//! executable file, not writable by group or others, owned by root or the
//! agent's account. It runs with an empty environment (PATH and LANG
//! only), `/` as its directory, no stdin, and the probe time limit.
//!
//! The agent's other probes stay read-only by construction (crate::exec);
//! what a plugin does is the plugin's — the reason for the switch and the
//! directories.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::check::Check;
use crate::config::Thresholds;
use crate::exec;
use crate::status::Status;

/// The environment a plugin gets.
pub const ENV: &[(&str, &str)] = &[("PATH", "/usr/local/bin:/usr/bin:/bin"), ("LANG", "C.UTF-8")];

/// One performance datum.
#[derive(Debug, Clone, PartialEq)]
pub struct Perf {
    pub label: String,
    pub value: f64,
    pub uom: String,
}

/// The plugin's answer: the summary (the first line's text), the
/// performance data (first line and long output), the long output.
pub fn parse_output(out: &str) -> (String, Vec<Perf>, String) {
    let mut lines = out.lines();
    let first = lines.next().unwrap_or("").trim();
    let (summary, mut perf_text) = match first.split_once('|') {
        Some((t, p)) => (t.trim().to_string(), p.trim().to_string()),
        None => (first.to_string(), String::new()),
    };
    let mut long = Vec::new();
    let mut in_perf = false;
    for l in lines {
        if in_perf {
            perf_text.push(' ');
            perf_text.push_str(l.trim());
        } else if let Some((t, p)) = l.split_once('|') {
            long.push(t.trim_end().to_string());
            perf_text.push(' ');
            perf_text.push_str(p.trim());
            in_perf = true;
        } else {
            long.push(l.to_string());
        }
    }
    (summary, parse_perf(&perf_text), long.join("\n").trim().to_string())
}

/// `'disk /'=12.5GB;20;30;0;100 load1=0.42` → the data (labels may be quoted).
pub fn parse_perf(text: &str) -> Vec<Perf> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let (label, after) = if let Some(r) = rest.strip_prefix('\'') {
            match r.find("'=") {
                Some(i) => (r[..i].replace("''", "'"), &r[i + 2..]),
                None => break,
            }
        } else {
            match rest.find('=') {
                Some(i) => (rest[..i].to_string(), &rest[i + 1..]),
                None => break,
            }
        };
        let end = after.find(char::is_whitespace).unwrap_or(after.len());
        let field = after[..end].split(';').next().unwrap_or("");
        let num_end = field.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))).unwrap_or(field.len());
        if let Ok(v) = field[..num_end].parse::<f64>() {
            out.push(Perf { label: label.trim().to_string(), value: v, uom: field[num_end..].to_string() });
        }
        rest = after[end..].trim_start();
    }
    out
}

/// The status of an exit: 0 pass, 1 warn, 3 UNKNOWN = warn (the plugin
/// could not tell), 2 and anything else = fail.
pub fn status_of(code: Option<i32>) -> Status {
    match code {
        Some(0) => Status::Pass,
        Some(1) | Some(3) => Status::Warn,
        _ => Status::Fail,
    }
}

/// The word of the contract for an exit.
pub fn word(code: Option<i32>) -> &'static str {
    match code {
        Some(0) => "OK",
        Some(1) => "WARNING",
        Some(2) => "CRITICAL",
        Some(3) => "UNKNOWN",
        _ => "no plugin answer",
    }
}

/// THE ALLOW-LIST BY PLACE: the program resolved inside one of `dirs`, a
/// regular executable file, not writable by group or others, owned by root
/// or `uid`. The resolved path, or why not.
pub fn allowed(program: &str, dirs: &[String], uid: u32) -> Result<PathBuf, String> {
    let p = Path::new(program);
    if !p.is_absolute() {
        return Err(format!("{program}: a plugin is named by its absolute path"));
    }
    let real = std::fs::canonicalize(p).map_err(|e| format!("{program}: {e}"))?;
    let inside = dirs.iter().filter_map(|d| std::fs::canonicalize(d).ok()).any(|d| real.starts_with(&d) && real != d);
    if !inside {
        return Err(format!("{program}: not inside the plugin directories ({}) — hlth.plugin.dirs", dirs.join(", ")));
    }
    let m = std::fs::metadata(&real).map_err(|e| format!("{program}: {e}"))?;
    let mode = m.permissions().mode();
    if !m.is_file() {
        return Err(format!("{program}: not a regular file"));
    }
    if mode & 0o111 == 0 {
        return Err(format!("{program}: not executable"));
    }
    if mode & 0o022 != 0 {
        return Err(format!("{program}: writable by group or others ({:04o}) — refused", mode & 0o7777));
    }
    if m.uid() != 0 && m.uid() != uid {
        return Err(format!("{program}: owned by uid {}, neither root nor the agent's account — refused", m.uid()));
    }
    Ok(real)
}

/// The check of one run's outcome.
pub fn plugin_check(component: &str, check: &str, program: &str, o: &exec::Output, millis: u128) -> Check {
    let mk = |s: Status| Check::new(component, check, s, "plugin", program);
    if let Some(e) = &o.error {
        return mk(Status::Fail).output(format!("{program}: {e}")).value(millis as u64, "ms");
    }
    let (summary, perf, long) = parse_output(&o.stdout);
    let s = status_of(o.code);
    let said = if summary.is_empty() { o.stderr.trim().lines().last().unwrap_or("").to_string() } else { summary };
    let code = o.code.map(|c| c.to_string()).unwrap_or_else(|| "none".into());
    let c = mk(s).output(format!("{} (exit {code}): {said}", word(o.code)));
    let c = match perf.first() {
        Some(p) => c.value(p.value, &p.uom),
        None => c.value(millis as u64, "ms"),
    };
    let mut detail: Vec<String> = perf.iter().map(|p| format!("{}={}{}", p.label, p.value, p.uom)).collect();
    if !long.is_empty() {
        detail.push(long);
    }
    c.detail(detail.join("\n"))
}

/// The agent's own account.
fn own_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail
    unsafe { libc::getuid() }
}

/// THE PLUGIN PROBE: off unless switched on; the program allow-listed by
/// place; run clean, within the probe time limit.
pub fn plugin(component: &str, check: &str, program: &str, args: &[String], t: &Thresholds) -> Check {
    let mk = |s: Status| Check::new(component, check, s, "plugin", program);
    if !t.plugin_enabled {
        return mk(Status::Warn).output(format!("{program}: plugin checks are off (hlth.plugin.enabled) — the program is not started"));
    }
    let real = match allowed(program, &t.plugin_dirs, own_uid()) {
        Ok(r) => r,
        Err(why) => return mk(Status::Fail).output(why),
    };
    let mut argv = vec![real.display().to_string()];
    argv.extend(args.iter().cloned());
    let limit = Duration::from_secs(t.probe_timeout_s);
    let start = Instant::now();
    let o = exec::run_clean(&argv, ENV, limit);
    plugin_check(component, check, program, &o, start.elapsed().as_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nagios_contract_reads() {
        let (s, p, l) = parse_output("DISK OK - free space: / 3326 MB (56%) | '/'=2643MB;5948;5958;0;5968 'inodes x'=12%;;;0;100\n/ 15272 MB (77%)\n/boot 68 MB (69%) | /boot=68MB;88;93;0;98\n/home=69357MB;253404;253409;0;253414\n");
        assert_eq!(s, "DISK OK - free space: / 3326 MB (56%)");
        assert_eq!(p.iter().map(|x| (x.label.as_str(), x.value, x.uom.as_str())).collect::<Vec<_>>(), [("/", 2643.0, "MB"), ("inodes x", 12.0, "%"), ("/boot", 68.0, "MB"), ("/home", 69357.0, "MB")]);
        assert_eq!(l, "/ 15272 MB (77%)\n/boot 68 MB (69%)");
        let (s, p, _) = parse_output("PING OK - Packet loss = 0%, RTA = 0.05 ms\n");
        assert!(p.is_empty() && s.starts_with("PING OK"));
        assert_eq!(parse_perf("load1=0.420;5;10;0 load5=0.3"), vec![Perf { label: "load1".into(), value: 0.42, uom: String::new() }, Perf { label: "load5".into(), value: 0.3, uom: String::new() }]);
        // negatives: nothing, broken data
        assert!(parse_perf("").is_empty());
        assert!(parse_perf("novalue").is_empty());
        assert!(parse_perf("x=abc").is_empty());
        assert_eq!(parse_output(""), (String::new(), vec![], String::new()));
    }

    #[test]
    fn exits_are_statuses() {
        assert_eq!(status_of(Some(0)), Status::Pass);
        assert_eq!(status_of(Some(1)), Status::Warn);
        assert_eq!(status_of(Some(2)), Status::Fail);
        assert_eq!(status_of(Some(3)), Status::Warn, "UNKNOWN: the plugin could not tell");
        assert_eq!(status_of(Some(7)), Status::Fail);
        assert_eq!(status_of(None), Status::Fail, "killed at the limit");
    }

    fn plugin_dir() -> (tempfile::TempDir, String) {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("plugins");
        std::fs::create_dir(&dir).unwrap();
        let s = dir.display().to_string();
        (d, s)
    }

    fn write_exec(p: &Path, body: &str, mode: u32) {
        std::fs::write(p, body).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn only_an_allow_listed_program_runs() {
        let (d, dir) = plugin_dir();
        let ok = Path::new(&dir).join("check_ok");
        write_exec(&ok, "#!/bin/sh\necho 'OK - fine | x=1'\n", 0o755);
        assert!(allowed(&ok.display().to_string(), &[dir.clone()], own_uid()).is_ok());
        // negatives: outside, a link out, writable by others, not executable, relative, another owner
        let outside = d.path().join("check_out");
        write_exec(&outside, "#!/bin/sh\nexit 0\n", 0o755);
        assert!(allowed(&outside.display().to_string(), &[dir.clone()], own_uid()).unwrap_err().contains("not inside"));
        let link = Path::new(&dir).join("check_link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(allowed(&link.display().to_string(), &[dir.clone()], own_uid()).unwrap_err().contains("not inside"), "a link out of the directory");
        let loose = Path::new(&dir).join("check_loose");
        write_exec(&loose, "#!/bin/sh\nexit 0\n", 0o777);
        assert!(allowed(&loose.display().to_string(), &[dir.clone()], own_uid()).unwrap_err().contains("writable"));
        let plain = Path::new(&dir).join("check_plain");
        write_exec(&plain, "x", 0o644);
        assert!(allowed(&plain.display().to_string(), &[dir.clone()], own_uid()).unwrap_err().contains("not executable"));
        assert!(allowed("check_ok", &[dir.clone()], own_uid()).unwrap_err().contains("absolute"));
        if own_uid() != 0 {
            assert!(allowed(&ok.display().to_string(), &[dir.clone()], own_uid() + 1).unwrap_err().contains("owned by uid"));
        }
        assert!(allowed(&dir, &[dir.clone()], own_uid()).is_err(), "the directory itself is no plugin");
    }

    #[test]
    fn a_plugin_runs_clean_within_its_limit() {
        let (_d, dir) = plugin_dir();
        let p = |n: &str| Path::new(&dir).join(n).display().to_string();
        write_exec(Path::new(&p("check_warn")), "#!/bin/sh\necho \"DISK WARNING - 15% free | '/'=15%;20;10\"\necho \"HOME=${HOME:-unset} SECRET=${AO_SECRET:-unset}\"\nexit 1\n", 0o755);
        write_exec(Path::new(&p("check_slow")), "#!/bin/sh\nsleep 5\n", 0o755);
        let mut t = Thresholds { plugin_enabled: true, plugin_dirs: vec![dir.clone()], probe_timeout_s: 1, ..Thresholds::default() };
        std::env::set_var("AO_SECRET", "never-passed");
        let c = plugin("disk", "plugin:disk", &p("check_warn"), &[], &t);
        assert_eq!(c.status, Status::Warn, "{}", c.output);
        assert_eq!(c.output, "WARNING (exit 1): DISK WARNING - 15% free");
        assert_eq!((c.value.clone().unwrap().as_f64(), c.unit.as_str()), (Some(15.0), "%"));
        assert!(c.detail.contains("HOME=unset SECRET=unset"), "an empty environment: {}", c.detail);
        let slow = plugin("x", "plugin:slow", &p("check_slow"), &[], &t);
        assert!(slow.status == Status::Fail && slow.output.contains("no answer within 1 s"), "{}", slow.output);
        // off: nothing is started, said as warn
        t.plugin_enabled = false;
        let off = plugin("disk", "plugin:disk", &p("check_warn"), &[], &t);
        assert!(off.status == Status::Warn && off.output.contains("plugin checks are off"), "{}", off.output);
        // refused by place: fail, never started
        t.plugin_enabled = true;
        let refused = plugin("x", "y", "/bin/true", &[], &t);
        assert!(refused.status == Status::Fail && refused.output.contains("not inside"), "{}", refused.output);
    }
}
