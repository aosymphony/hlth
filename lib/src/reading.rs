//! A ROOT-ONLY READING, WITHOUT PRIVILEGE FOR THE READER. The node kit's
//! read-only helpers (`ao-blk-health-read`, `ao-ib-sm-read`) need root; the
//! agent does not get it: `ao-hlth.service` runs with `NoNewPrivileges=yes`,
//! under which `sudo` cannot work. So the node PUBLISHES each reading: a
//! root oneshot unit named like the helper (`<helper>.service`, started by
//! `<helper>.timer`; the kit's fleet/nodes/install/blk-health-ro.sh and
//! ib-sm-ro.sh install both) runs the helper and puts its answer into
//! `/run/ao-read/<helper>.out` — written beside and renamed, directory 0750
//! and file 0640 `root:<the owner's group>`. The reader takes, in this order:
//!
//! 1. the published reading, when it is younger than the reader's limit;
//! 2. the helper itself, when the reader is root;
//! 3. `sudo -n <helper>` — a login shell on a host that still has the old
//!    sudoers drop-in.
//!
//! Nothing of the three: the reason names the published file, its age when
//! it is there but old (the timer stopped), and what `sudo -n` said.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the node publishes its root-only readings.
pub const DIR: &str = "/run/ao-read";

/// The published file of a helper: `<dir>/<the helper's file name>.out`.
pub fn published(dir: &Path, helper: &str) -> PathBuf {
    dir.join(format!("{}.out", Path::new(helper).file_name().and_then(|n| n.to_str()).unwrap_or("reading")))
}

/// The age of the published reading; None: there is none (or it cannot be seen).
pub fn age(file: &Path) -> Option<Duration> {
    let m = std::fs::metadata(file).ok()?.modified().ok()?;
    Some(std::time::SystemTime::now().duration_since(m).unwrap_or_default())
}

/// The helper's answer and where it came from (`published`, `root`, `sudo`).
pub fn read(helper: &str, dir: &Path, max_age: Duration, limit: Duration) -> Result<(String, &'static str), String> {
    let file = published(dir, helper);
    let old = match age(&file) {
        Some(a) if a <= max_age => match std::fs::read_to_string(&file) {
            Ok(s) => return Ok((s, "published")),
            Err(e) => Some(format!("the published reading {} does not read: {e}", file.display())),
        },
        Some(a) => Some(format!("the published reading {} is {} s old (limit {} s) — is {}.timer running?", file.display(), a.as_secs(), max_age.as_secs(), unit(helper))),
        None => None,
    };
    let root = crate::exec::run(&crate::exec::argv(&["id", "-u"]), None, Duration::from_secs(5)).stdout.trim() == "0";
    let argv = if root { vec![helper.to_string()] } else { crate::exec::argv(&["sudo", "-n", helper]) };
    let o = crate::exec::run(&argv, None, limit);
    if o.ok() {
        return Ok((o.stdout, if root { "root" } else { "sudo" }));
    }
    let first = old.unwrap_or_else(|| format!("no published reading {} ({}.timer writes it)", file.display(), unit(helper)));
    Err(format!("{first}; {} refused or failed: {}", argv.join(" "), o.why()))
}

/// The unit that publishes a helper's reading: named like the helper.
pub fn unit(helper: &str) -> String {
    Path::new(helper).file_name().and_then(|n| n.to_str()).unwrap_or("reading").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MAKE A FILE THIS TEST WROTE RUNNABLE, without "Text file busy": a file
    /// written by this process is, for a moment, open for writing in every child
    /// another test's thread forks just then (the descriptor is closed at that
    /// child's exec, not at its fork) — and running a file someone holds open for
    /// writing is ETXTBSY. So the file that is run is a fresh copy a child process
    /// (`install`) writes and this process only renames into place: no process of
    /// this test ever holds the executable open for writing.
    fn make_executable(path: impl AsRef<std::path::Path>) {
        let path = path.as_ref();
        let mut fresh = path.as_os_str().to_owned();
        fresh.push(".fresh");
        let st = std::process::Command::new("install").args(["-m", "755"]).arg(path).arg(&fresh).status().expect("run install");
        assert!(st.success(), "install {} failed", path.display());
        std::fs::rename(&fresh, path).unwrap();
    }

    fn script(dir: &Path, name: &str, body: &str) -> String {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        make_executable(&p);
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn a_fresh_published_reading_is_taken_without_running_anything() {
        let d = tempfile::tempdir().unwrap();
        // a helper that would fail if it were run: the published file answers
        let helper = script(d.path(), "ao-x-read", "echo must-not-run >&2; exit 9");
        std::fs::write(published(d.path(), &helper), "ao-x-read 1\n@@end\n").unwrap();
        assert_eq!(published(d.path(), &helper), d.path().join("ao-x-read.out"));
        let (out, from) = read(&helper, d.path(), Duration::from_secs(600), Duration::from_secs(5)).unwrap();
        assert_eq!((out.as_str(), from), ("ao-x-read 1\n@@end\n", "published"));
    }

    #[test]
    fn an_old_or_missing_reading_says_so_with_the_timer_to_look_at() {
        if crate::exec::run(&crate::exec::argv(&["id", "-u"]), None, Duration::from_secs(5)).stdout.trim() == "0" {
            return; // root runs the helper itself
        }
        let d = tempfile::tempdir().unwrap();
        let helper = script(d.path(), "ao-x-read", "echo ao-x-read 1");
        // sudo -n refuses (a stand-in first in PATH is not possible here: the reason only has to name both)
        let e = read("/nonexistent/ao-x-read", d.path(), Duration::from_secs(600), Duration::from_secs(5)).unwrap_err();
        assert!(e.contains("no published reading") && e.contains("ao-x-read.timer") && e.contains("sudo -n /nonexistent/ao-x-read refused or failed"), "{e}");
        // there, but older than the limit: its age and the timer are named
        let f = published(d.path(), &helper);
        std::fs::write(&f, "ao-x-read 1\n").unwrap();
        let then = std::time::SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(then).unwrap();
        assert!(age(&f).unwrap() >= Duration::from_secs(3599));
        let e = read("/nonexistent/ao-x-read", d.path(), Duration::from_secs(600), Duration::from_secs(5)).unwrap_err();
        assert!(e.contains("s old (limit 600 s)") && e.contains("is ao-x-read.timer running?"), "{e}");
    }
}
