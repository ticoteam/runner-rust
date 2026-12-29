//! Which display number a synthetic screen takes. A fixture describes the lock
//! files, sockets and processes that a real computer would show. Nothing here
//! reads a file, looks up a process or starts a server.
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;

pub(super) const FIRST: u32 = 99;
const LAST: u32 = 120;
const FIRST_TURN: u32 = 121;
const LAST_TURN: u32 = 199;
const GIVE_UP: u32 = 3;

/// The socket at a display's usual path.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DisplaySocket {
    #[default]
    Absent,
    /// A file left behind by a server that has gone.
    Stale,
    Served,
    /// Served under the abstract name only, so there is no file.
    Abstract,
    /// A file on a system that cannot list who serves it.
    Unverified,
}

impl DisplaySocket {
    fn held(self) -> bool {
        matches!(self, Self::Served | Self::Abstract | Self::Unverified)
    }

    fn file(self) -> bool {
        matches!(self, Self::Stale | Self::Served | Self::Unverified)
    }
}

/// What one display number shows: the text of its lock file and its socket.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayClaim {
    pub lock: Option<String>,
    pub socket: DisplaySocket,
}

impl DisplayClaim {
    fn pid(&self) -> Option<i32> {
        let pid = self.lock.as_deref()?.trim().parse().ok()?;
        (pid > 0).then_some(pid)
    }

    /// The display belongs to the server we started only when its lock says so.
    pub fn owned_by(&self, pid: Option<i32>) -> bool {
        pid.is_some() && self.pid() == pid
    }
}

/// How a server started by the runner turns out.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServerStart {
    #[default]
    Ready,
    /// Our server has this pid and its display ends up with this claim.
    Observed { pid: i32, claim: DisplayClaim },
}

/// Who holds a display, as far as the lock and process table can tell.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayHolder {
    pub pid: Option<i32>,
    pub name: Option<String>,
}

impl DisplayHolder {
    /// The readiness reason for an override that names a held display.
    pub fn reason(&self, display: u32) -> String {
        let who = match (self.pid, &self.name) {
            (Some(pid), Some(name)) => format!(" ({name}, pid {pid})"),
            (Some(pid), None) => format!(" (pid {pid})"),
            (None, _) => String::new(),
        };
        format!(
            "Display :{display} is in use by another X server{who}. Stop it or set TICO_SCREEN_DISPLAY to a free display."
        )
    }
}

/// The synthetic computer. The default has no other servers and starts cleanly.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayFixture {
    /// Stands for `TICO_SCREEN_DISPLAY`.
    pub display: Option<String>,
    /// Stands for `TICO_TURN_DISPLAYS`.
    pub turn_displays: Option<String>,
    pub displays: BTreeMap<u32, DisplayClaim>,
    /// Live processes. The name is absent when it cannot be read.
    pub processes: BTreeMap<i32, Option<String>>,
    pub main_start: ServerStart,
    pub turn_start: ServerStart,
    /// A new value means the running main server has exited.
    pub server_run: u64,
}

impl DisplayFixture {
    /// `true` is the default fixture and an object describes one. Any other
    /// value, including an object with an unknown field, leaves the screen off.
    pub fn from_setting(setting: &Value) -> Option<Self> {
        match setting {
            Value::Bool(true) => Some(Self::default()),
            Value::Object(_) => Self::deserialize(setting).ok(),
            _ => None,
        }
    }

    /// The display a new main server would take, or the readiness reason.
    pub fn choose(&self) -> Result<u32, String> {
        self.select(|n| self.holder(n))
    }

    pub fn holder(&self, display: u32) -> Option<DisplayHolder> {
        self.examine(self.displays.get(&display)?)
    }

    pub fn turn_displays_enabled(&self) -> bool {
        let word = self.turn_displays.as_deref().unwrap_or_default().trim();
        !["0", "false", "off", "no"]
            .iter()
            .any(|off| word.eq_ignore_ascii_case(off))
    }

    fn examine(&self, claim: &DisplayClaim) -> Option<DisplayHolder> {
        let live = claim
            .pid()
            .and_then(|pid| self.processes.get_key_value(&pid));
        let Some((pid, name)) = live else {
            return claim.socket.held().then(DisplayHolder::default);
        };
        // A process name has at most 15 characters on Linux.
        let name: String = name
            .iter()
            .flat_map(|s| s.trim().chars())
            .take(15)
            .collect();
        Some(DisplayHolder {
            pid: Some(*pid),
            name: (!name.is_empty()).then_some(name),
        })
    }

    fn select(&self, holder: impl Fn(u32) -> Option<DisplayHolder>) -> Result<u32, String> {
        if let Some(n) = requested(self.display.as_deref())? {
            return match holder(n) {
                Some(other) => Err(other.reason(n)),
                None => Ok(n),
            };
        }
        (FIRST..=LAST)
            .find(|n| holder(*n).is_none())
            .ok_or_else(|| {
                format!(
                    "Displays :{FIRST} to :{LAST} are all in use by other X servers. Stop one or set TICO_SCREEN_DISPLAY to a free display."
                )
            })
    }
}

fn requested(setting: Option<&str>) -> Result<Option<u32>, String> {
    let text = setting.unwrap_or_default().trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.strip_prefix(':')
        .filter(|d| d.len() <= 5 && d.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|d| d.parse().ok())
        .map(Some)
        .ok_or_else(|| {
            "TICO_SCREEN_DISPLAY is not a display: write a colon and a number, like :101".into()
        })
}

struct Server {
    display: u32,
    since: Instant,
    run: u64,
}

/// The main server and every display lent to a turn.
#[derive(Default)]
pub(super) struct Displays {
    fixture: DisplayFixture,
    /// Claims left by our own failed starts.
    left: BTreeMap<u32, DisplayClaim>,
    main: Option<Server>,
    failures: u32,
    retry: Option<Instant>,
    turns: BTreeMap<u32, Option<String>>,
    /// Turns drawing on the main display, counted by its number.
    sharing: BTreeMap<u32, usize>,
}

impl Displays {
    pub(super) fn describe(&mut self, fixture: DisplayFixture) {
        if self.fixture != fixture {
            self.left.clear();
            self.fixture = fixture;
        }
    }

    pub(super) fn main(&self) -> Option<u32> {
        self.main.as_ref().map(|server| server.display)
    }

    pub(super) fn turns(&self) -> &BTreeMap<u32, Option<String>> {
        &self.turns
    }

    pub(super) fn stop(&mut self) {
        self.main = None;
        self.failures = 0;
        self.retry = None;
    }

    /// Keep the main server on its display, or choose one and start it.
    pub(super) fn supervise(&mut self) -> Result<(), String> {
        let now = Instant::now();
        if let Some(server) = &self.main {
            if server.run == self.fixture.server_run {
                return Ok(());
            }
            if now - server.since > Duration::from_secs(60) {
                self.failures = 0;
            }
            self.main = None;
            self.failed(now);
        }
        let display = self.fixture.select(|n| self.holder(n))?;
        if self.retry.is_none_or(|at| now >= at) {
            if self.start(display, self.fixture.main_start.clone()) {
                self.main = Some(Server {
                    display,
                    since: now,
                    run: self.fixture.server_run,
                });
                return Ok(());
            }
            self.failed(now);
        }
        Err(if self.failures >= GIVE_UP {
            format!("Xvfb :{display} did not start")
        } else {
            "VNC is not running".into()
        })
    }

    /// A display of the turn's own, else the main one, else none.
    pub(super) fn lend(&mut self, bot: Option<String>) -> Option<u32> {
        let main = self.main()?;
        let own = (FIRST_TURN..=LAST_TURN)
            .filter(|_| self.fixture.turn_displays_enabled())
            .find(|n| self.holder(*n).is_none() && !self.sharing.contains_key(n));
        if let Some(n) = own
            && self.start(n, self.fixture.turn_start.clone())
        {
            self.turns.insert(n, bot);
            return Some(n);
        }
        *self.sharing.entry(main).or_default() += 1;
        Some(main)
    }

    /// The standalone relay has no main server and counts up from `:99`.
    pub(super) fn lend_plain(&mut self, bot: Option<String>) -> Option<u32> {
        let n = (FIRST..=LAST_TURN).find(|n| !self.turns.contains_key(n))?;
        self.turns.insert(n, bot);
        Some(n)
    }

    /// Whether this ended a display of the turn's own.
    pub(super) fn release(&mut self, display: u32) -> bool {
        if self.turns.remove(&display).is_some() {
            return true;
        }
        if let Some(count) = self.sharing.get_mut(&display) {
            *count -= 1;
            if *count == 0 {
                self.sharing.remove(&display);
            }
        }
        false
    }

    fn holder(&self, display: u32) -> Option<DisplayHolder> {
        if self.main() == Some(display) || self.turns.contains_key(&display) {
            return Some(DisplayHolder::default());
        }
        match self.left.get(&display) {
            Some(claim) => self.fixture.examine(claim),
            None => self.fixture.holder(display),
        }
    }

    fn start(&mut self, display: u32, outcome: ServerStart) -> bool {
        let ServerStart::Observed { pid, claim } = outcome else {
            return true;
        };
        let ready = claim.socket.file() && claim.owned_by(Some(pid));
        if !ready {
            self.left.insert(display, claim);
        }
        ready
    }

    fn failed(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        let wait = (1_u64 << self.failures.min(6)).min(60);
        self.retry = Some(now + Duration::from_secs(wait));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    fn silent(pid: i32) -> ServerStart {
        ServerStart::Observed {
            pid,
            claim: DisplayClaim::default(),
        }
    }

    fn held(pid: i32) -> DisplayClaim {
        DisplayClaim {
            lock: Some(format!("{pid:>10}\n")),
            socket: DisplaySocket::Served,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_server_backs_off_then_names_its_display() {
        let mut displays = Displays::default();
        displays.describe(DisplayFixture {
            main_start: silent(41),
            ..Default::default()
        });
        for (failures, wait) in [(1, 2), (2, 4), (3, 8), (4, 16), (5, 32), (6, 60), (7, 60)] {
            let reason = displays.supervise().unwrap_err();
            assert_eq!(displays.failures, failures);
            if failures < 3 {
                assert_eq!(reason, "VNC is not running");
            } else {
                assert_eq!(reason, "Xvfb :99 did not start");
            }
            assert_eq!(displays.main(), None);
            assert_eq!(displays.lend(None), None);
            advance(Duration::from_secs(wait) - Duration::from_millis(1)).await;
            displays.supervise().unwrap_err();
            assert_eq!(displays.failures, failures, "started before its wait ended");
            advance(Duration::from_millis(1)).await;
        }
        displays.describe(DisplayFixture::default());
        assert_eq!(displays.supervise(), Ok(()));
        assert_eq!(displays.main(), Some(99));
    }

    #[tokio::test(start_paused = true)]
    async fn a_display_taken_during_our_start_is_passed_over() {
        let mut displays = Displays::default();
        let mut fixture = DisplayFixture {
            main_start: ServerStart::Observed {
                pid: 41,
                claim: held(70),
            },
            ..Default::default()
        };
        fixture.processes.insert(70, Some("Xorg".into()));
        displays.describe(fixture);
        displays.supervise().unwrap_err();
        assert_eq!(displays.main(), None);
        assert_eq!(displays.holder(99).unwrap().pid, Some(70));
        // Still waiting to start again, now with the next number in mind.
        displays.supervise().unwrap_err();
        assert_eq!(displays.failures, 1);
        advance(Duration::from_secs(2)).await;
        displays.supervise().unwrap_err();
        assert_eq!(displays.holder(100).unwrap().pid, Some(70));
        assert_eq!(displays.holder(101), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_running_server_keeps_its_display_until_it_exits() {
        let mut displays = Displays::default();
        displays.supervise().unwrap();
        let mut fixture = DisplayFixture::default();
        fixture.processes.insert(70, None);
        fixture.displays.insert(99, held(70));
        displays.describe(fixture.clone());
        displays.supervise().unwrap();
        assert_eq!(displays.main(), Some(99));

        fixture.server_run = 1;
        displays.describe(fixture.clone());
        assert_eq!(displays.supervise().unwrap_err(), "VNC is not running");
        assert_eq!(displays.main(), None);
        advance(Duration::from_secs(2)).await;
        displays.supervise().unwrap();
        assert_eq!(displays.main(), Some(100));

        // A second quick exit waits longer. One after a long run does not.
        fixture.server_run = 2;
        displays.describe(fixture.clone());
        displays.supervise().unwrap_err();
        assert_eq!(displays.failures, 2);
        advance(Duration::from_secs(4)).await;
        displays.supervise().unwrap();
        advance(Duration::from_secs(61)).await;
        fixture.server_run = 3;
        displays.describe(fixture);
        displays.supervise().unwrap_err();
        assert_eq!(displays.failures, 1);
    }

    #[tokio::test]
    async fn turns_skip_held_numbers_and_share_the_main_display_as_a_last_resort() {
        let mut displays = Displays::default();
        let mut fixture = DisplayFixture::default();
        fixture.processes.insert(70, None);
        fixture.displays.insert(121, held(70));
        fixture.displays.insert(123, held(71));
        fixture.displays.get_mut(&123).unwrap().socket = DisplaySocket::Stale;
        displays.describe(fixture.clone());
        assert_eq!(displays.lend(None), None, "no main server");
        displays.supervise().unwrap();
        let lent: Vec<_> = (0..78).map(|_| displays.lend(None).unwrap()).collect();
        assert_eq!(lent, (122..=199).collect::<Vec<_>>());
        assert_eq!(displays.lend(None), Some(99));
        assert!(!displays.release(99));
        assert!(displays.release(150));
        assert_eq!(displays.lend(None), Some(150));

        displays.release(150);
        fixture.turn_displays = Some(" OFF ".into());
        displays.describe(fixture.clone());
        assert_eq!(displays.lend(None), Some(99));
        fixture.turn_displays = None;
        fixture.turn_start = silent(41);
        displays.describe(fixture);
        assert_eq!(displays.lend(None), Some(99));
        assert!(!displays.turns().contains_key(&99));
        assert_eq!(displays.main(), Some(99));
    }

    #[tokio::test(start_paused = true)]
    async fn an_override_inside_the_turn_range_never_doubles_up() {
        let mut displays = Displays::default();
        let mut fixture = DisplayFixture {
            display: Some(":121".into()),
            turn_displays: Some("no".into()),
            ..Default::default()
        };
        displays.describe(fixture.clone());
        displays.supervise().unwrap();
        assert_eq!(displays.lend(None), Some(121));
        fixture.turn_displays = None;
        fixture.display = Some(":100".into());
        fixture.server_run = 1;
        displays.describe(fixture.clone());
        displays.supervise().unwrap_err();
        advance(Duration::from_secs(2)).await;
        displays.supervise().unwrap();
        // The first turn still names :121, so its release cannot end this one.
        assert_eq!(displays.lend(None), Some(122));
        assert!(!displays.release(121));
        assert_eq!(displays.lend(None), Some(121));

        fixture.display = Some(":121".into());
        fixture.server_run = 2;
        displays.describe(fixture);
        assert_eq!(
            displays.supervise().unwrap_err(),
            DisplayHolder::default().reason(121)
        );
    }
}
