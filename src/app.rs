//! What outlives the window: the settings, what the service said, the state
//! of the game, and the work under way.

use crate::t;
use crate::api::{Api, News, Release, Start, Versions};
use crate::engine::{Limit, Outcome};
use crate::game::{self, Version};
use crate::i18n::tr;
use crate::official::{Missing, Official, WrongRegion};
use crate::parts;
use crate::region::Region;
use crate::settings::Settings;
use crate::shell::Waker;
use crate::task::{Kind, Phase, Task};
use anyhow::Context;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the service is asked for a new version while the launcher runs.
const LOOK_AGAIN: Duration = Duration::from_secs(3600);
/// How often newer parts of the official launcher are looked for.
const RENEW: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Local {
    pub installed: Option<Version>,
    pub begun: bool,
    pub running: bool,
    /// The version that has been fetched ahead.
    pub preloaded: bool,
    /// Bytes the game would download itself at its next start.
    pub resources: u64,
}

/// What the main button does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Main {
    Wait,
    Retry,
    Install,
    Continue,
    Update,
    Play,
    Playing,
}

pub fn main_action(local: &Local, playing: bool, released: Option<&Release>, asking: bool) -> Main {
    if playing || local.running {
        return Main::Playing;
    }
    match (&local.installed, released) {
        (Some(have), Some(new)) if have.version != new.version_code => Main::Update,
        // Without a connection an installed game can still be started.
        (Some(_), _) => Main::Play,
        (None, Some(_)) if local.begun => Main::Continue,
        (None, Some(_)) => Main::Install,
        (None, None) if asking => Main::Wait,
        (None, None) => Main::Retry,
    }
}

pub struct Shared {
    pub rt: tokio::runtime::Handle,
    pub http: reqwest::Client,
    pub settings: Mutex<Settings>,
    pub update: crate::own_update::OwnUpdate,
    /// What the launcher this one was updated from was at: gone on with once
    /// the service has said what there is.
    resume: Mutex<Option<Kind>>,
    pub limit: Arc<Limit>,
    pub official: Mutex<Option<Arc<Official>>>,
    /// When newer parts of it were last looked for, and for which region.
    renewed: Mutex<Option<(Region, Instant)>>,
    renewing: AtomicBool,
    pub versions: Mutex<Option<Arc<Versions>>>,
    pub news: Mutex<Option<Arc<News>>>,
    pub asking: AtomicBool,
    /// Counts the changes of the region: what was asked before the last one
    /// is of no use any more.
    turn: Mutex<u64>,
    /// The looks at the game's folder that were begun, and the last one that
    /// counted: one takes seconds while the game runs, and must not take the
    /// place of what a later one has found.
    looks: Mutex<(u64, u64)>,
    pub local: Mutex<Local>,
    pub task: Mutex<Option<Arc<Task>>>,
    /// Bytes per second of the task, over the last few seconds.
    pub speed: AtomicU64,
    pub paused: Mutex<Option<Kind>>,
    pub playing: AtomicBool,
    /// Something to tell, and whether it is a failure.
    pub notice: Mutex<Option<(String, bool)>>,
    /// The window is to make way for the game.
    pub make_way: AtomicBool,
    pub hidden: AtomicBool,
    ctx: Mutex<Option<egui::Context>>,
    waker: Waker,
}

impl Shared {
    pub fn new(rt: tokio::runtime::Handle, waker: Waker) -> anyhow::Result<Arc<Self>> {
        let settings = Settings::load();
        let http = crate::trust::with_windows(reqwest::Client::builder()).https_only(true).connect_timeout(Duration::from_secs(8)).timeout(Duration::from_secs(60)).build()?;
        let shared = Arc::new(Self {
            rt,
            http,
            limit: Default::default(),
            update: Default::default(),
            resume: Mutex::new(crate::own_update::to_resume(std::env::args())),
            official: Default::default(),
            renewed: Default::default(),
            renewing: Default::default(),
            versions: Default::default(),
            news: Default::default(),
            asking: Default::default(),
            turn: Default::default(),
            looks: Default::default(),
            local: Default::default(),
            task: Default::default(),
            speed: Default::default(),
            paused: Default::default(),
            playing: Default::default(),
            notice: Default::default(),
            make_way: Default::default(),
            hidden: Default::default(),
            ctx: Default::default(),
            waker,
            settings: Mutex::new(settings),
        });
        shared.apply_limit();
        Ok(shared)
    }

    pub fn set_ctx(&self, ctx: Option<egui::Context>) {
        *self.ctx.lock() = ctx;
    }

    pub fn repaint(&self) {
        if let Some(ctx) = self.ctx.lock().as_ref() {
            ctx.request_repaint();
        }
    }

    pub fn show(&self) -> bool {
        self.hidden.store(false, Relaxed);
        self.waker.show()
    }

    pub fn tell(&self, text: impl Into<String>, failure: bool) {
        let text = text.into();
        crate::note!("said: {}", text);
        if self.hidden.load(Relaxed) {
            crate::tray::announce(&text);
        }
        *self.notice.lock() = Some((text, failure));
        self.waker.attention();
        self.repaint();
    }

    pub fn apply_limit(&self) {
        self.limit.rate.store(self.settings.lock().limit_mb as u64 * 1_048_576, Relaxed);
    }

    pub fn game_dir(&self) -> Option<PathBuf> {
        let (region, chosen) = {
            let s = self.settings.lock();
            (s.region, s.own().game_dir)
        };
        chosen.or_else(|| game::known_dir(self.official.lock().as_ref().filter(|o| o.region == region)?))
    }

    /// The other region whose game is in `dir`, or is to go there: two in
    /// one folder would each remove what the other one has.
    pub fn taken(&self, dir: &Path) -> Option<Region> {
        let s = self.settings.lock().clone();
        Region::ALL.into_iter().filter(|r| *r != s.region).find(|r| {
            let own = s.of(*r);
            let theirs = own.game_dir.or_else(|| game::known_dir(&Official::find(*r, own.official_dir.as_deref()).ok()?));
            theirs.is_some_and(|d| crate::util::same_path(&d, dir))
        })
    }

    /// The region in the settings is another one now. Not while a task or
    /// the game is running.
    pub fn region_changed(self: &Arc<Self>) {
        {
            let mut turn = self.turn.lock();
            *turn += 1;
            *self.official.lock() = None;
            *self.versions.lock() = None;
            *self.news.lock() = None;
            let mut looks = self.looks.lock();
            looks.1 = looks.0 + 1;
            *self.local.lock() = Local::default();
            *self.paused.lock() = None;
            *self.notice.lock() = None;
            self.asking.store(false, Relaxed);
        }
        crate::note!("the region is {} now", self.settings.lock().region.id());
        self.refresh(false);
    }

    fn api(&self) -> anyhow::Result<Api> {
        let (region, dir, device) = {
            let s = self.settings.lock();
            (s.region, s.own().official_dir, s.device.clone())
        };
        let known = self.official.lock().clone();
        let official = match known {
            // It may have been updated or removed meanwhile.
            Some(known) if known.region == region && known.exe().is_file() => known,
            _ => Arc::new(Official::find(region, dir.as_deref())?),
        };
        *self.official.lock() = Some(official.clone());
        Api::new(official, device)
    }

    /// `api`, once the parts of the official launcher have been fetched if it
    /// is not installed. None: the user has stopped that.
    async fn ready_api(self: &Arc<Self>) -> anyhow::Result<Option<Api>> {
        let find = || {
            let me = self.clone();
            async move { tokio::task::spawn_blocking(move || me.api()).await? }
        };
        let missing = match find().await {
            Err(e) if e.is::<Missing>() => e,
            found => return found.map(Some),
        };
        let region = missing.downcast_ref::<Missing>().unwrap().0;
        let task = Task::new(Kind::Parts);
        {
            let mut slot = self.task.lock();
            if slot.is_some() {
                return Err(missing);
            }
            *slot = Some(task.clone());
        }
        *self.notice.lock() = None;
        *self.paused.lock() = None;
        self.speed.store(0, Relaxed);
        crate::tray::task_started();
        let ticker = self.rt.spawn(tick(self.clone(), task.clone()));
        let found = tokio::select! {
            found = parts::look(region) => Some(found),
            _ = task.cancel.cancelled() => None,
        };
        let outcome = match found {
            Some(Ok(found)) => parts::fetch(region, &found, self.limit.clone(), &task).await,
            Some(Err(e)) => Err(e),
            None => Ok(Outcome::Stopped),
        };
        ticker.abort();
        *self.renewed.lock() = Some((region, Instant::now()));
        *self.paused.lock() = matches!(outcome, Ok(Outcome::Stopped)).then_some(Kind::Parts);
        *self.task.lock() = None;
        self.repaint();
        match outcome.context(tr("没能自动获取官方组件，可以稍后重试，或自己安装官方启动器"))? {
            Outcome::Stopped => Ok(None),
            Outcome::Done => find().await.map(Some),
        }
    }

    /// Look for newer parts of the official launcher, where only those are in
    /// use: an installed one sees to that itself. `refused`: the service has
    /// just not answered these, which may be why.
    fn renew_parts(self: &Arc<Self>, region: Region, have: String, refused: bool) {
        let recent = self.renewed.lock().is_some_and(|(r, at)| r == region && at.elapsed() < RENEW);
        if (recent && !refused) || self.renewing.swap(true, Relaxed) {
            return;
        }
        *self.renewed.lock() = Some((region, Instant::now()));
        let me = self.clone();
        self.rt.spawn(async move {
            let newer = parts::renew(region, &have, me.limit.clone()).await;
            me.renewing.store(false, Relaxed);
            match newer {
                Ok(true) => {
                    // The next question finds the new ones.
                    let mut official = me.official.lock();
                    if official.as_ref().is_some_and(|o| o.region == region) {
                        *official = None;
                    }
                    drop(official);
                    if refused {
                        me.refresh(false);
                    }
                }
                Ok(false) => {}
                Err(e) => crate::note!("no newer official parts: {:#}", e),
            }
        });
    }

    /// The user wants the game in `chosen`. Returns whether it can go there.
    pub fn settle(&self, chosen: &Path) -> bool {
        let region = self.settings.lock().region;
        let dir = place(region, chosen);
        if let Some(other) = self.taken(&dir) {
            self.tell(t!("{}的游戏已经在这个文件夹里，请为{}另选一个", other.name(), region.name()), true);
            return false;
        }
        let mut s = self.settings.lock();
        s.own_mut().game_dir = Some(dir);
        s.save();
        true
    }

    /// Look at the game's folder, away from the interface.
    pub fn look(self: &Arc<Self>) {
        let me = self.clone();
        self.rt.spawn_blocking(move || me.look_now());
    }

    fn look_now(&self) {
        let this = {
            let mut looks = self.looks.lock();
            looks.0 += 1;
            looks.0
        };
        let region = self.settings.lock().region;
        let ahead = self.versions.lock().as_ref().and_then(|v| Some(v.preload()?.version_code.clone()));
        let found = self.game_dir().map_or_else(Local::default, |dir| Local {
            installed: game::installed(&dir),
            begun: game::begun(&dir),
            running: game::is_running(&dir),
            preloaded: ahead.is_some_and(|v| crate::task::preloaded(&dir, &v)),
            resources: crate::resources::pending(&dir, region),
        });
        let mut looks = self.looks.lock();
        if this < looks.1 {
            return;
        }
        looks.1 = this;
        let changed = std::mem::replace(&mut *self.local.lock(), found.clone()) != found;
        drop(looks);
        if changed {
            self.repaint();
        }
    }

    /// Ask the service what there is; `told`: by the user, who is to hear of
    /// a failure even though the game can be started without it.
    pub fn refresh(self: &Arc<Self>, told: bool) {
        if self.asking.swap(true, Relaxed) {
            return;
        }
        let turn = *self.turn.lock();
        let me = self.clone();
        self.rt.spawn(async move {
            let api = match me.ready_api().await {
                Ok(Some(api)) => Ok(api),
                Ok(None) => {
                    // Stopped by the user, who knows.
                    if *me.turn.lock() == turn {
                        me.asking.store(false, Relaxed);
                    }
                    me.look();
                    return me.repaint();
                }
                Err(e) => Err(e),
            };
            let only_parts = api.as_ref().ok().map(|a| a.official.clone()).filter(|o| o.is_only_parts());
            let looker = me.clone();
            // Beside the questions: it takes seconds while the game runs.
            let looked = tokio::task::spawn_blocking(move || looker.look_now());
            let answer = match api {
                Ok(api) => Ok(tokio::join!(api.versions(), api.news())),
                Err(e) => Err(e),
            };
            if !matches!(answer, Ok((Ok(_), _))) {
                // Whether to tell of it depends on what is there.
                let _ = looked.await;
            }
            let now = me.turn.lock();
            if *now != turn {
                return;
            }
            me.asking.store(false, Relaxed);
            let outcome = answer.and_then(|(versions, news)| {
                match news {
                    Ok(news) => *me.news.lock() = Some(Arc::new(news)),
                    Err(e) => crate::note!("no news: {:#}", e),
                }
                *me.versions.lock() = Some(Arc::new(versions?));
                Ok(())
            });
            let wrong = outcome.as_ref().is_err_and(|e| e.is::<WrongRegion>());
            if let Some(parts) = only_parts {
                me.renew_parts(parts.region, parts.version(), outcome.is_err());
            }
            if wrong {
                // The settings then ask for the right one.
                *me.official.lock() = None;
                let mut s = me.settings.lock();
                s.own_mut().official_dir = None;
                s.save();
            }
            match outcome {
                Ok(()) if told => *me.notice.lock() = None,
                Ok(()) => {}
                Err(e) if told || wrong || me.local.lock().installed.is_none() => me.tell(format!("{:#}", e), true),
                Err(e) => crate::note!("the service could not be asked: {:#}", e),
            }
            drop(now);
            if me.versions.lock().is_some() {
                let resume = me.resume.lock().take();
                if let Some(kind) = resume {
                    me.begin(kind);
                }
            }
            me.look();
            me.repaint();
        });
    }

    /// Look around now and then for as long as the launcher runs.
    pub fn watch(self: &Arc<Self>) {
        // Before anything is asked of the parts that are to stay.
        parts::prune();
        self.refresh(false);
        self.check_update_if_due();
        let me = self.clone();
        self.rt.spawn(async move {
            loop {
                tokio::time::sleep(LOOK_AGAIN).await;
                me.check_update_if_due();
                // Nor is a download gone on with that the user has stopped.
                if me.task.lock().is_none() && *me.paused.lock() != Some(Kind::Parts) {
                    me.refresh(false);
                }
            }
        });
    }

    pub fn begin(self: &Arc<Self>, kind: Kind) {
        if kind == Kind::Parts {
            return self.refresh(true);
        }
        let Some(versions) = self.versions.lock().clone() else { return self.refresh(true) };
        let Some(dir) = self.game_dir() else { return self.tell(tr("请先在设置里选择游戏文件夹"), true) };
        if self.playing.load(Relaxed) {
            return self.tell(tr("游戏正在运行，请先退出游戏"), true);
        }
        if let Some(other) = self.taken(&dir) {
            return self.tell(t!("{}的游戏已经在这个文件夹里，请为{}另选一个", other.name(), self.settings.lock().region.name()), true);
        }
        let task = Task::new(kind);
        {
            let mut slot = self.task.lock();
            if slot.is_some() {
                return;
            }
            *slot = Some(task.clone());
        }
        *self.notice.lock() = None;
        *self.paused.lock() = None;
        self.speed.store(0, Relaxed);
        crate::tray::task_started();
        let connections = self.settings.lock().connections;
        let ticker = self.rt.spawn(tick(self.clone(), task.clone()));
        let me = self.clone();
        self.rt.spawn(async move {
            // In a task of its own: should it fail in a way nobody thought
            // of, the launcher must not stay at work for ever.
            let worker = {
                let (me, task) = (me.clone(), task.clone());
                tokio::spawn(async move {
                    if kind == Kind::Resources {
                        let region = me.settings.lock().region;
                        return crate::resources::run(&dir, region, connections, me.limit.clone(), &task).await;
                    }
                    let api = me.api()?;
                    crate::task::run(&api, &versions, &dir, connections, me.limit.clone(), &task).await
                })
            };
            let outcome = worker.await.map_err(anyhow::Error::from).and_then(|o| o);
            ticker.abort();
            *me.paused.lock() = matches!(outcome, Ok(Outcome::Stopped)).then_some(kind);
            *me.task.lock() = None;
            match outcome {
                Ok(Outcome::Stopped) => {}
                Ok(Outcome::Done) => me.tell(
                    match kind {
                        Kind::Install => tr("游戏已安装到最新版本"),
                        Kind::Repair => tr("校验完成，游戏文件完整"),
                        Kind::Preload => tr("预下载完成，版本更新后会直接使用"),
                        Kind::Resources => tr("游戏内资源已下载完成，可以开始游戏"),
                        Kind::Parts => "", // Not begun here, see above.
                    },
                    false,
                ),
                Err(e) => me.tell(format!("{:#}", e), true),
            }
            me.look();
            me.repaint();
        });
    }

    pub fn pause(&self) {
        if let Some(task) = self.task.lock().as_ref() {
            task.cancel.cancel();
        }
    }

    pub fn play(self: &Arc<Self>) {
        let (Some(dir), Some(have)) = (self.game_dir(), self.local.lock().installed.clone()) else { return };
        // A pre-download is beside the game and not in its way.
        if self.task.lock().as_ref().is_some_and(|t| t.kind != Kind::Preload) || self.playing.swap(true, Relaxed) {
            return;
        }
        *self.notice.lock() = None;
        let me = self.clone();
        self.rt.spawn(async move {
            let outcome = me.play_now(dir.clone(), have).await;
            me.playing.store(false, Relaxed);
            let made_way = me.make_way.swap(false, Relaxed);
            if let Err(e) = outcome {
                me.tell(format!("{:#}", e), true);
            } else {
                // The game has just saved which resources it wants.
                let region = me.settings.lock().region;
                let left = tokio::task::spawn_blocking(move || crate::resources::pending(&dir, region)).await.unwrap_or(0);
                if left > 0 {
                    me.tell(t!("游戏内还有 {} 资源要下载，点「下载资源」由启动器下载会更快", crate::util::fmt_bytes(left)), false);
                }
            }
            me.look();
            if made_way && me.hidden.load(Relaxed) {
                me.show();
            }
            me.repaint();
        });
    }

    async fn play_now(self: &Arc<Self>, dir: PathBuf, have: Version) -> anyhow::Result<()> {
        let Some(api) = self.ready_api().await? else { return Ok(()) };
        let start = match api.start(&have.version).await {
            Ok(start) => {
                let mut s = self.settings.lock();
                let own = s.own_mut();
                (own.last_entry, own.last_params) = (start.launch_entry.clone(), start.launch_params.clone());
                s.save();
                start
            }
            Err(e) if e.is::<WrongRegion>() => return Err(e),
            Err(e) => {
                crate::note!("started as the last time: {:#}", e);
                let own = self.settings.lock().own();
                Start { launch_entry: own.last_entry, launch_params: own.last_params, ..Default::default() }
            }
        };
        let (extra, hide) = {
            let s = self.settings.lock();
            (s.own().extra_args, s.hide_while_playing)
        };
        let me = self.clone();
        let official = api.official.clone();
        tokio::task::spawn_blocking(move || {
            game::play(&official, &dir, &start, &extra, || {
                if hide && !me.hidden.load(Relaxed) {
                    me.make_way.store(true, Relaxed);
                }
                me.repaint();
            })
        })
        .await?
    }

    /// Before the launcher ends: what is under way is stopped so that it can
    /// be gone on with.
    pub fn shutdown(&self) {
        self.settings.lock().save();
        self.pause();
        let begun = Instant::now();
        while self.task.lock().is_some() && begun.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(20));
        }
        crate::awake::keep(false);
    }
}

/// Measure the speed while a task runs, and have the window show it.
async fn tick(shared: Arc<Shared>, task: Arc<Task>) {
    let mut seen = std::collections::VecDeque::from([(Instant::now(), 0u64)]);
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        seen.push_back((Instant::now(), task.progress.received.load(Relaxed)));
        if seen.len() > 8 {
            seen.pop_front();
        }
        let ((from, a), (to, b)) = (seen[0], seen[seen.len() - 1]);
        let speed = (b - a) as f64 / (to - from).as_secs_f64().max(0.1);
        shared.speed.store(if task.phase() == Phase::Downloading { speed as u64 } else { 0 }, Relaxed);
        shared.repaint();
    }
}

/// How far the task has got, from 0 to 1; none where there is no telling.
pub fn fraction(task: &Task) -> Option<f32> {
    let of = |done: u64, total: u64| (total > 0).then(|| (done as f64 / total as f64).min(1.0) as f32);
    match task.phase() {
        Phase::Checking => of(task.checked.load(Relaxed), task.to_check.load(Relaxed)),
        Phase::Downloading => of(task.progress.done.load(Relaxed), task.progress.total.load(Relaxed)),
        Phase::Preparing | Phase::Finishing => None,
    }
}

/// Where the game goes when the user picks `chosen`: there if it is the
/// game's folder or an empty one, else into a folder of its own inside it.
pub fn place(region: Region, chosen: &Path) -> PathBuf {
    let own = chosen.join(region.folder());
    let is_game = |d: &Path| game::begun(d) || d.join(game::EXE).is_file();
    if is_game(chosen) {
        return chosen.to_path_buf();
    }
    let empty = std::fs::read_dir(chosen).is_ok_and(|mut d| d.next().is_none());
    if empty && !is_game(&own) { chosen.to_path_buf() } else { own }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_button_does_what_is_next() {
        let have = |v: &str| Some(Version { version: v.into(), version_name: v.into() });
        let new = Release { version_code: "2".into(), ..Default::default() };
        let local = |installed, begun| Local { installed, begun, ..Default::default() };
        assert_eq!(main_action(&local(None, false), false, None, true), Main::Wait);
        assert_eq!(main_action(&local(None, false), false, None, false), Main::Retry);
        assert_eq!(main_action(&local(None, false), false, Some(&new), false), Main::Install);
        assert_eq!(main_action(&local(None, true), false, Some(&new), false), Main::Continue);
        assert_eq!(main_action(&local(have("1"), true), false, Some(&new), false), Main::Update);
        assert_eq!(main_action(&local(have("2"), true), false, Some(&new), false), Main::Play);
        assert_eq!(main_action(&local(have("1"), true), false, None, false), Main::Play, "without a connection");
        assert_eq!(main_action(&local(have("2"), true), true, Some(&new), false), Main::Playing);
    }

    #[test]
    fn the_game_never_goes_among_other_files() {
        let dir = std::env::temp_dir().join(format!("promilia-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(place(Region::Cn, &dir), dir);
        std::fs::write(dir.join("photo.jpg"), b"x").unwrap();
        assert_eq!(place(Region::Cn, &dir), dir.join("AzurPromilia_Game"));
        assert_eq!(place(Region::Tc, &dir), dir.join("AzurPromilia_TC_game"));
        std::fs::create_dir_all(dir.join("_index")).unwrap();
        assert_eq!(place(Region::Cn, &dir), dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
