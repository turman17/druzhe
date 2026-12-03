//! Flow schedules, kept in `flows.toml` next to the flow database:
//!
//! ```toml
//! [apply]
//! schedule = "daily 09:00"
//!
//! ["check prices"]
//! schedule = "hourly"
//! ```
//!
//! The daemon replays a due flow with zero model calls. Times are local. Each slot (an hour, or
//! a day from its time on) runs at most once, and slots missed while no daemon ran are skipped.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schedule {
    /// At the top of every hour.
    Hourly,
    /// Every day at `hour:minute`, local time.
    Daily { hour: u8, minute: u8 },
}

impl FromStr for Schedule {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let bad = || format!("bad schedule {s:?}: use \"hourly\" or \"daily HH:MM\"");
        let s = s.trim();
        if s.eq_ignore_ascii_case("hourly") {
            return Ok(Self::Hourly);
        }
        let (kind, at) = s.split_once(char::is_whitespace).ok_or_else(bad)?;
        if !kind.eq_ignore_ascii_case("daily") {
            return Err(bad());
        }
        let (h, m) = at.trim().split_once(':').ok_or_else(bad)?;
        let (hour, minute): (u8, u8) =
            (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
        if hour > 23 || minute > 59 || m.len() != 2 {
            return Err(bad());
        }
        Ok(Self::Daily { hour, minute })
    }
}

impl fmt::Display for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hourly => f.write_str("hourly"),
            Self::Daily { hour, minute } => write!(f, "daily {hour:02}:{minute:02}"),
        }
    }
}

impl Schedule {
    /// The slot `local` (Unix seconds shifted to local time) is in: the same number for every
    /// moment that should share one run.
    pub fn slot(&self, local: i64) -> i64 {
        match self {
            Self::Hourly => local.div_euclid(3600),
            Self::Daily { hour, minute } => {
                let at = i64::from(*hour) * 3600 + i64::from(*minute) * 60;
                (local - at).div_euclid(86_400)
            }
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    schedule: Option<String>,
}

/// Schedules by flow name. A missing file has none; an entry that does not parse is an error,
/// so a typo is reported instead of never running.
pub fn load(path: &Path) -> Result<BTreeMap<String, Schedule>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let all: BTreeMap<String, Entry> =
        toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    all.into_iter()
        .filter_map(|(name, e)| Some((name, e.schedule?)))
        .map(|(name, s)| Ok((name, s.parse()?)))
        .collect()
}

/// Sets (or with `None` clears) the schedule of flow `name`, keeping the rest of the file.
pub fn save(path: &Path, name: &str, schedule: Option<Schedule>) -> Result<(), String> {
    let err = |e: &dyn fmt::Display| format!("{}: {e}", path.display());
    let mut all: BTreeMap<String, Entry> = match std::fs::read_to_string(path) {
        Ok(t) => toml::from_str(&t).map_err(|e| err(&e))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(err(&e)),
    };
    match schedule {
        Some(s) => all.entry(name.to_string()).or_default().schedule = Some(s.to_string()),
        None => {
            all.remove(name);
        }
    }
    let text = toml::to_string(&all).map_err(|e| err(&e))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(|e| err(&e))?;
    std::fs::rename(&tmp, path).map_err(|e| err(&e))
}

/// Which flows to run now, remembering the slot each last ran (or was first seen) in.
#[derive(Debug, Default)]
pub struct Due {
    seen: BTreeMap<String, i64>,
}

impl Due {
    /// Flows whose slot changed since the last call. The first call for a flow only records
    /// its slot: starting the daemon never runs a slot that began before it.
    pub fn check(&mut self, schedules: &BTreeMap<String, Schedule>, local: i64) -> Vec<String> {
        self.seen.retain(|name, _| schedules.contains_key(name));
        schedules
            .iter()
            .filter_map(|(name, s)| {
                let slot = s.slot(local);
                match self.seen.insert(name.clone(), slot) {
                    Some(prev) if prev != slot => Some(name.clone()),
                    _ => None,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3600;
    const DAY: i64 = 86_400;

    #[test]
    fn parses_and_prints() {
        assert_eq!("hourly".parse(), Ok(Schedule::Hourly));
        assert_eq!(
            " Daily 09:05 ".parse(),
            Ok(Schedule::Daily { hour: 9, minute: 5 })
        );
        assert_eq!(
            Schedule::Daily { hour: 9, minute: 5 }.to_string(),
            "daily 09:05"
        );
        for bad in [
            "",
            "weekly",
            "daily",
            "daily 24:00",
            "daily 9:5",
            "daily 09:60",
            "daily x",
        ] {
            assert!(bad.parse::<Schedule>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_daily_slot_starts_at_its_time() {
        let s = Schedule::Daily { hour: 9, minute: 0 };
        let day = 20_000 * DAY;
        assert_eq!(s.slot(day + 9 * H - 1), s.slot(day - DAY + 9 * H));
        assert_eq!(s.slot(day + 9 * H), s.slot(day + 23 * H));
        assert_ne!(s.slot(day + 9 * H), s.slot(day + 9 * H - 1));
        assert_eq!(
            Schedule::Hourly.slot(day + 30 * 60),
            Schedule::Hourly.slot(day)
        );
    }

    #[test]
    fn due_runs_each_new_slot_once_and_never_on_start() {
        let mut all = BTreeMap::new();
        all.insert("apply".to_string(), Schedule::Daily { hour: 9, minute: 0 });
        all.insert("prices".to_string(), Schedule::Hourly);
        let mut due = Due::default();
        let day = 20_000 * DAY;
        // Started at 10:30: the 09:00 and 10:00 slots began before the daemon.
        assert!(due.check(&all, day + 10 * H + 1800).is_empty());
        assert!(due.check(&all, day + 10 * H + 1860).is_empty());
        assert_eq!(due.check(&all, day + 11 * H), ["prices"]);
        assert!(due.check(&all, day + 11 * H + 60).is_empty());
        assert_eq!(due.check(&all, day + DAY + 9 * H), ["apply", "prices"]);
        all.remove("prices");
        assert!(due.check(&all, day + DAY + 10 * H).is_empty());
    }

    #[test]
    fn save_and_load_keep_other_flows() {
        let dir = std::env::temp_dir().join(format!("bagent-sched-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("flows.toml");
        let _ = std::fs::remove_file(&p);
        assert!(load(&p).unwrap().is_empty());
        save(&p, "apply", Some(Schedule::Daily { hour: 9, minute: 0 })).unwrap();
        save(&p, "check prices", Some(Schedule::Hourly)).unwrap();
        let all = load(&p).unwrap();
        assert_eq!(all["apply"], Schedule::Daily { hour: 9, minute: 0 });
        assert_eq!(all["check prices"], Schedule::Hourly);
        save(&p, "apply", None).unwrap();
        assert_eq!(load(&p).unwrap().len(), 1);
        std::fs::write(&p, "[x]\nschedule = \"weekly\"\n").unwrap();
        assert!(load(&p).unwrap_err().contains("bad schedule"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
