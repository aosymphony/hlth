//! THE STATUS of an answer and of a check — `pass`, `warn`, `fail` (the
//! "Health Check Response Format for HTTP APIs", `application/health+json`)
//! — and THE STATUS FUNCTIONS: each turns one measured value into a status
//! by the thresholds of the check catalogue (docs/md/checks.md). Every
//! function has its negative tests (the release gate requires them).

use serde::{Deserialize, Serialize};

/// One status. The order is the severity: `Pass < Warn < Fail`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Pass,
    Warn,
    Fail,
}

impl Status {
    pub fn word(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }

    /// A status word of the contract, and the words other health formats
    /// use for it (`up`/`ok`/`UP` = pass, `degraded` = warn, `down` = fail).
    /// Anything else is `None` — an answer nobody can read is never a pass.
    pub fn parse(s: &str) -> Option<Status> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pass" | "ok" | "up" | "healthy" | "health_ok" => Some(Status::Pass),
            "warn" | "degraded" | "health_warn" | "warning" => Some(Status::Warn),
            "fail" | "down" | "error" | "unhealthy" | "health_err" | "critical" => Some(Status::Fail),
            _ => None,
        }
    }

    /// The worst of several (`Pass` for none).
    pub fn worst<I: IntoIterator<Item = Status>>(it: I) -> Status {
        it.into_iter().max().unwrap_or(Status::Pass)
    }

    /// The HTTP code a health answer carries: 200 for pass and warn, 503 for
    /// fail (the contract: warn is serving).
    pub fn http_code(self) -> u16 {
        match self {
            Status::Fail => 503,
            _ => 200,
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.word())
    }
}

/// LOW IS BAD (free space, free memory): below `fail` = fail, below `warn` = warn.
pub fn below(value: f64, warn: f64, fail: f64) -> Status {
    if value.is_nan() {
        return Status::Fail;
    }
    if value < fail {
        Status::Fail
    } else if value < warn {
        Status::Warn
    } else {
        Status::Pass
    }
}

/// HIGH IS BAD (usage, age, drift, load): above `fail` = fail, above `warn` = warn.
pub fn above(value: f64, warn: f64, fail: f64) -> Status {
    if value.is_nan() {
        return Status::Fail;
    }
    if value > fail {
        Status::Fail
    } else if value > warn {
        Status::Warn
    } else {
        Status::Pass
    }
}

/// FREE SPACE in percent of a file system (`/`, `/home`, `/dat`): warn
/// below 20 %, fail below 10 % (the catalogue's defaults).
pub fn disk(free_pct: f64, warn_pct: f64, fail_pct: f64) -> Status {
    below(free_pct, warn_pct, fail_pct)
}

/// A QUORUM SERVICE (Ceph monitors, a PostgreSQL formation): every member
/// voting = pass; a majority, but one loss closer to none = warn (2 of 3 is
/// warn, not pass); no majority = fail. No members known = fail.
pub fn quorum(voting: usize, members: usize) -> Status {
    if members == 0 || voting == 0 {
        return Status::Fail;
    }
    if voting >= members {
        Status::Pass
    } else if voting * 2 > members {
        Status::Warn
    } else {
        Status::Fail
    }
}

/// A SERVICE OF EQUAL MEMBERS ("any one of three Keycloaks may be down"):
/// all ready = pass; some ready = warn; none ready (or none known) = fail.
pub fn members(ready: usize, total: usize) -> Status {
    if total == 0 || ready == 0 {
        Status::Fail
    } else if ready >= total {
        Status::Pass
    } else {
        Status::Warn
    }
}

/// A CERTIFICATE's remaining days: warn at 21, fail at 7 (and when expired).
pub fn certificate(days_left: f64, warn_days: f64, fail_days: f64) -> Status {
    below(days_left, warn_days, fail_days)
}

/// A TOKEN's remaining days before it expires (when its expiry is known).
pub fn token_expiry(days_left: f64, warn_days: f64) -> Status {
    if days_left.is_nan() || days_left <= 0.0 {
        Status::Fail
    } else if days_left < warn_days {
        Status::Warn
    } else {
        Status::Pass
    }
}

/// A TOKEN's answer: 2xx accepted = pass; 401/403 refused = fail; anything
/// else (no answer, 5xx, a redirect) = warn — the token is not proven bad.
pub fn token_answer(http_code: Option<u16>) -> Status {
    match http_code {
        Some(c) if (200..300).contains(&c) => Status::Pass,
        Some(401) | Some(403) => Status::Fail,
        _ => Status::Warn,
    }
}

/// THE NEWEST BACKUP's age in hours: older than its schedule + the grace =
/// warn; older than `fail_hours` (48) or none at all = fail.
pub fn backup_age(age_hours: Option<f64>, schedule_hours: f64, grace_hours: f64, fail_hours: f64) -> Status {
    match age_hours {
        None => Status::Fail,
        Some(a) => above(a, schedule_hours + grace_hours, fail_hours),
    }
}

/// THE CLOCK's offset from its time source in milliseconds (absolute):
/// warn above 500, fail above 2000; not synchronised = warn at least.
pub fn clock(offset_ms: f64, synchronised: bool, warn_ms: f64, fail_ms: f64) -> Status {
    let s = above(offset_ms.abs(), warn_ms, fail_ms);
    if !synchronised {
        s.max(Status::Warn)
    } else {
        s
    }
}

/// A UNIT's state (`systemctl show`): active = pass; activating (a restart
/// in a loop: auto-restart) or restarted more than `restart_warn` times =
/// warn; failed, inactive, unknown = fail.
pub fn unit(active_state: &str, sub_state: &str, restarts: u64, restart_warn: u64) -> Status {
    match active_state.trim() {
        "active" | "reloading" => {
            if restarts > restart_warn {
                Status::Warn
            } else {
                Status::Pass
            }
        }
        "activating" if sub_state.trim() == "auto-restart" => Status::Warn,
        "activating" => Status::Warn,
        _ => Status::Fail,
    }
}

/// A NODE-SECRET entry: present with its mode = pass; LOOSE (a mode bit
/// beyond the allowed) = warn; absent and required = fail; absent and
/// optional = pass, unless it was present at the last run (`was_present`) —
/// then warn (configured before, unconfigured now: the 20 Nov move).
pub fn secret(present: bool, loose: bool, required: bool, was_present: bool) -> Status {
    if present {
        if loose {
            Status::Warn
        } else {
            Status::Pass
        }
    } else if required {
        Status::Fail
    } else if was_present {
        Status::Warn
    } else {
        Status::Pass
    }
}

/// A HEALTH ANSWER over HTTP: a status word in its body wins; without one
/// the code decides — 2xx = pass; 4xx, 5xx and no answer = fail. A 503
/// with a status word is read like a 2xx (the contract's fail answer).
pub fn http_answer(code: Option<u16>, body_status: Option<Status>) -> Status {
    match (code, body_status) {
        (None, _) => Status::Fail,
        (Some(c), Some(s)) if (200..300).contains(&c) || c == 503 => s,
        (Some(c), None) if (200..300).contains(&c) => Status::Pass,
        _ => Status::Fail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_severity() {
        assert!(Status::Pass < Status::Warn && Status::Warn < Status::Fail);
        assert_eq!(Status::worst([Status::Pass, Status::Fail, Status::Warn]), Status::Fail);
        assert_eq!(Status::worst([]), Status::Pass);
        assert_eq!(Status::Fail.http_code(), 503);
        assert_eq!(Status::Warn.http_code(), 200);
    }

    #[test]
    fn parse_accepts_the_contract_and_refuses_noise() {
        assert_eq!(Status::parse("PASS"), Some(Status::Pass));
        assert_eq!(Status::parse("UP"), Some(Status::Pass));
        assert_eq!(Status::parse("HEALTH_WARN"), Some(Status::Warn));
        assert_eq!(Status::parse("down"), Some(Status::Fail));
        // negative: an unreadable word is no pass
        assert_eq!(Status::parse(""), None);
        assert_eq!(Status::parse("maybe"), None);
    }

    #[test]
    fn disk_levels_and_negatives() {
        assert_eq!(disk(50.0, 20.0, 10.0), Status::Pass);
        assert_eq!(disk(20.0, 20.0, 10.0), Status::Pass, "the edge is not below");
        assert_eq!(disk(19.9, 20.0, 10.0), Status::Warn);
        assert_eq!(disk(9.0, 20.0, 10.0), Status::Fail);
        assert_eq!(disk(0.0, 20.0, 10.0), Status::Fail);
        assert_eq!(disk(f64::NAN, 20.0, 10.0), Status::Fail, "an unmeasured disk is never pass");
    }

    #[test]
    fn quorum_two_of_three_is_warn() {
        assert_eq!(quorum(3, 3), Status::Pass);
        assert_eq!(quorum(2, 3), Status::Warn);
        assert_eq!(quorum(1, 3), Status::Fail);
        assert_eq!(quorum(0, 3), Status::Fail);
        assert_eq!(quorum(3, 5), Status::Warn);
        assert_eq!(quorum(2, 4), Status::Fail, "half is no majority");
        assert_eq!(quorum(0, 0), Status::Fail, "no members known is no pass");
    }

    #[test]
    fn members_rule() {
        assert_eq!(members(3, 3), Status::Pass);
        assert_eq!(members(2, 3), Status::Warn);
        assert_eq!(members(0, 3), Status::Fail);
        assert_eq!(members(0, 0), Status::Fail);
    }

    #[test]
    fn certificate_and_token_expiry() {
        assert_eq!(certificate(90.0, 21.0, 7.0), Status::Pass);
        assert_eq!(certificate(20.0, 21.0, 7.0), Status::Warn);
        assert_eq!(certificate(6.0, 21.0, 7.0), Status::Fail);
        assert_eq!(certificate(-3.0, 21.0, 7.0), Status::Fail, "expired");
        assert_eq!(token_expiry(30.0, 21.0), Status::Pass);
        assert_eq!(token_expiry(10.0, 21.0), Status::Warn);
        assert_eq!(token_expiry(0.0, 21.0), Status::Fail);
        assert_eq!(token_expiry(f64::NAN, 21.0), Status::Fail);
    }

    #[test]
    fn token_answer_codes() {
        assert_eq!(token_answer(Some(200)), Status::Pass);
        assert_eq!(token_answer(Some(401)), Status::Fail);
        assert_eq!(token_answer(Some(403)), Status::Fail);
        assert_eq!(token_answer(Some(500)), Status::Warn);
        assert_eq!(token_answer(Some(302)), Status::Warn);
        assert_eq!(token_answer(None), Status::Warn);
    }

    #[test]
    fn backup_age_levels() {
        assert_eq!(backup_age(Some(3.0), 24.0, 2.0, 48.0), Status::Pass);
        assert_eq!(backup_age(Some(26.5), 24.0, 2.0, 48.0), Status::Warn);
        assert_eq!(backup_age(Some(49.0), 24.0, 2.0, 48.0), Status::Fail);
        assert_eq!(backup_age(None, 24.0, 2.0, 48.0), Status::Fail, "no backup at all");
    }

    #[test]
    fn clock_offsets() {
        assert_eq!(clock(12.0, true, 500.0, 2000.0), Status::Pass);
        assert_eq!(clock(-700.0, true, 500.0, 2000.0), Status::Warn);
        assert_eq!(clock(2500.0, true, 500.0, 2000.0), Status::Fail);
        assert_eq!(clock(1.0, false, 500.0, 2000.0), Status::Warn, "unsynchronised is never pass");
        assert_eq!(clock(f64::NAN, true, 500.0, 2000.0), Status::Fail);
    }

    #[test]
    fn unit_states() {
        assert_eq!(unit("active", "running", 0, 5), Status::Pass);
        assert_eq!(unit("active", "running", 9, 5), Status::Warn, "a restart loop");
        assert_eq!(unit("activating", "auto-restart", 0, 5), Status::Warn);
        assert_eq!(unit("failed", "failed", 0, 5), Status::Fail);
        assert_eq!(unit("inactive", "dead", 0, 5), Status::Fail);
        assert_eq!(unit("", "", 0, 5), Status::Fail, "an unknown unit is no pass");
    }

    #[test]
    fn secret_states() {
        assert_eq!(secret(true, false, true, true), Status::Pass);
        assert_eq!(secret(true, true, false, true), Status::Warn, "loose");
        assert_eq!(secret(false, false, true, false), Status::Fail, "required and absent");
        assert_eq!(secret(false, false, false, false), Status::Pass, "optional, never there");
        assert_eq!(secret(false, false, false, true), Status::Warn, "configured before, gone now");
    }

    #[test]
    fn above_below_edges() {
        assert_eq!(above(2.0, 2.0, 4.0), Status::Pass);
        assert_eq!(above(2.1, 2.0, 4.0), Status::Warn);
        assert_eq!(above(4.1, 2.0, 4.0), Status::Fail);
        assert_eq!(below(f64::NAN, 1.0, 0.5), Status::Fail);
        assert_eq!(above(f64::NAN, 1.0, 2.0), Status::Fail);
    }

    #[test]
    fn http_answers() {
        assert_eq!(http_answer(Some(200), None), Status::Pass);
        assert_eq!(http_answer(Some(200), Some(Status::Warn)), Status::Warn);
        assert_eq!(http_answer(Some(503), Some(Status::Fail)), Status::Fail);
        assert_eq!(http_answer(Some(503), None), Status::Fail);
        assert_eq!(http_answer(Some(404), None), Status::Fail);
        assert_eq!(http_answer(None, None), Status::Fail);
    }
}
