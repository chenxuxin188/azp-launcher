//! The launcher's own update: looking for a newer version, and putting it in
//! the place of this one (see `update` for how).

use crate::app::Shared;
use crate::t;
use crate::task::Kind;
use crate::update::{self, Failure, State};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often a newer launcher is looked for while this one runs.
const EVERY: Duration = Duration::from_secs(6 * 3600);
/// Tells the launcher started after an update what the one before it was at.
const RESUME: &str = "--resume=";

#[derive(Default)]
pub struct OwnUpdate {
    pub state: Mutex<State>,
    /// When a newer version was last looked for.
    asked: Mutex<Option<Instant>>,
}

/// The arguments for the launcher that takes the place of this one: those
/// this one was started with, and what it is to go on with.
fn handed_on(args: impl Iterator<Item = String>, at_work: Option<Kind>) -> Vec<String> {
    let resume = at_work.map(|kind| format!("{}{}", RESUME, kind.id()));
    args.filter(|a| !a.starts_with(RESUME)).chain(resume).collect()
}

/// What the launcher before this one was at when it was updated.
pub fn to_resume(mut args: impl Iterator<Item = String>) -> Option<Kind> {
    args.find_map(|a| Kind::ALL.into_iter().find(|kind| a.strip_prefix(RESUME) == Some(kind.id())))
}

impl Shared {
    /// Look for a newer launcher if that was last done long enough ago and
    /// the user has not said no to it.
    pub fn check_update_if_due(self: &Arc<Self>) {
        let due = self.update.asked.lock().is_none_or(|at| at.elapsed() >= EVERY);
        if due && self.settings.lock().check_updates && self.update.state.lock().gives_way_to_a_check() {
            self.check_update(false);
        }
    }

    /// Look for a newer launcher; `told`: by the user, who is to hear of a
    /// failure.
    pub fn check_update(self: &Arc<Self>, told: bool) {
        *self.update.asked.lock() = Some(Instant::now());
        {
            let mut state = self.update.state.lock();
            if matches!(*state, State::Checking | State::Downloading(..)) {
                return;
            }
            *state = State::Checking;
        }
        let me = self.clone();
        self.rt.spawn(async move {
            let next = match update::check().await {
                Ok(Some(release)) => {
                    crate::note!("launcher {} is available", release.version);
                    if me.hidden.load(Relaxed) {
                        crate::tray::announce(&t!("启动器有新版本 {}", release.version));
                    }
                    State::Available(release)
                }
                Ok(None) => State::UpToDate,
                Err(e) => {
                    crate::note!("could not look for a newer launcher: {:#}", e);
                    let failure = Failure { kind: update::trouble_of(&e), detail: format!("{:#}", e), retry: None };
                    if told {
                        me.tell(failure.said(), true);
                    }
                    State::Failed(failure)
                }
            };
            *me.update.state.lock() = next;
            me.repaint();
        });
    }

    /// Whether the launcher can be restarted: not while the game runs, which
    /// this launcher is waiting for to show its window again.
    pub fn can_restart(&self) -> bool {
        !self.playing.load(Relaxed) && !self.local.lock().running
    }

    /// Download the update on offer, put it in place of this launcher and
    /// start it. Also the one that could not be put in place a moment ago.
    pub fn install_update(self: &Arc<Self>) {
        if !self.can_restart() {
            return;
        }
        let release = {
            let mut state = self.update.state.lock();
            let (State::Available(release) | State::Failed(Failure { retry: Some(release), .. })) = &*state else { return };
            let release = release.clone();
            *state = State::Downloading(release.clone(), 0.0);
            release
        };
        let me = self.clone();
        self.rt.spawn(async move {
            let shown = AtomicU32::new(0);
            let progress = |fraction: f32| {
                // One picture per percent is plenty.
                let percent = (fraction * 100.0) as u32;
                if shown.swap(percent, Relaxed) != percent {
                    *me.update.state.lock() = State::Downloading(release.clone(), fraction);
                    me.repaint();
                }
            };
            crate::note!("updating the launcher to {}", release.version);
            match update::install(&release, progress).await {
                Ok(from) => {
                    crate::note!("updated from {}", from);
                    // The game may have been started meanwhile.
                    while !me.can_restart() {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    let _ = tokio::task::spawn_blocking(move || me.restart()).await;
                }
                Err(e) => {
                    crate::note!("the launcher was not updated: {:#}", e);
                    let next = update::not_installed(release.clone(), &e);
                    let said = match &next {
                        State::Failed(failure) => failure.said(),
                        _ => update::Trouble::Declined.advice().into(),
                    };
                    *me.update.state.lock() = next;
                    me.tell(said, true);
                }
            }
        });
    }

    /// Start the exe that is in this one's place now, and make way for it.
    fn restart(&self) {
        let at_work = self.task.lock().as_ref().map(|t| t.kind);
        self.shutdown();
        crate::tray::remove();
        crate::instance::release();
        // What a test asked of this run is not asked of the next again.
        std::env::remove_var("PROMILIA_DEBUG_STEPS");
        let started = std::env::current_exe().map_err(anyhow::Error::from)
            .and_then(|exe| crate::setup::launch(&exe, &handed_on(std::env::args().skip(1), at_work)));
        if let Err(e) = started {
            crate::note!("the updated launcher was not started: {:#}", e);
        }
        std::process::exit(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_goes_on_after_an_update() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let handed = handed_on(args(&["--portable", "--resume=repair"]).into_iter(), Some(Kind::Install));
        assert_eq!(handed, args(&["--portable", "--resume=install"]));
        for kind in Kind::ALL {
            assert_eq!(to_resume(handed_on(std::iter::empty(), Some(kind)).into_iter()), Some(kind));
        }
        // Nothing at work, or nothing known: nothing is begun.
        assert_eq!(handed_on(args(&["--resume=install"]).into_iter(), None), args(&[]));
        assert_eq!(to_resume(args(&["--portable", "--resume=else", "install"]).into_iter()), None);
    }
}
