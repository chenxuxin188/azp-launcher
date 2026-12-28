//! The commands the launcher runs without its window.

use crate::api::Api;
use crate::engine::{Limit, Outcome};
use crate::official::{Missing, Official};
use crate::parts;
use crate::region::Region;
use crate::settings::Settings;
use crate::task::{Kind, Phase, Task};
use crate::util::{fmt_bytes, fmt_speed};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const HELP: &str = "\
AZP Launcher

azp                     打开窗口
azp status  [选项]      显示已安装的版本和服务器上的版本
azp install [选项]      安装、继续安装或更新
azp repair  [选项]      校验全部文件并重新下载有问题的
azp preload [选项]      预下载下一个版本
azp resources [选项]    下载进入游戏后要下载的资源（先进一次游戏，看到下载提示后退出）
azp quit                让正在运行的启动器退出（下载进度会保留）
azp self-install <文件夹> [--no-shortcuts]   不经过安装窗口直接安装启动器
azp self-update [--check]   更新启动器；--check 只查询不更新
azp self-uninstall      卸载启动器（保留游戏和设置）
azp help                显示这些说明

选项：
  --region <区服>   cn 国服、bili B 服、tc 台服（默认：设置里的）
  --dir <文件夹>    游戏文件夹（默认：已知的那个）
  --conns <数量>    连接数，4-128（默认：设置里的）
  --limit <MB/s>    限速，0 为不限
  --secs <秒>       到时间后暂停

发布启动器用（见 VERSIONING.md）：
azp new-update-key --key <私钥文件> [--pub update-key.pub]
azp sign-update --exe <文件> --version <版本> [--prerelease] [--previous <清单>] --out <文件>
";

pub fn is_command(arg: &str) -> bool {
    matches!(arg, "status" | "install" | "repair" | "preload" | "resources" | "quit" | "self-install" | "self-uninstall" | "self-update" | "new-update-key" | "sign-update" | "help" | "--help" | "-h")
}

/// The official launcher, or the parts of it, which are fetched if they are
/// not there or there are newer ones.
async fn official(region: Region, chosen: Option<&Path>, limit_mb: u32) -> Result<Official> {
    let limit = Arc::new(Limit::default());
    limit.rate.store(limit_mb as u64 * 1_048_576, Relaxed);
    match Official::find(region, chosen) {
        Ok(found) => {
            let newer = found.is_only_parts() && match parts::renew(region, &found.version(), limit).await {
                Ok(newer) => newer,
                Err(e) => {
                    crate::note!("no newer official parts: {:#}", e);
                    false
                }
            };
            if newer { Official::find(region, chosen) } else { Ok(found) }
        }
        Err(e) if e.is::<Missing>() => {
            let found = parts::look(region).await?;
            println!("没有安装官方启动器，正在下载它的组件");
            let task = Task::new(Kind::Parts);
            let fetching = parts::fetch(region, &found, limit, &task);
            tokio::pin!(fetching);
            loop {
                tokio::select! {
                    done = &mut fetching => {
                        done?;
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {
                        println!("下载 {} / {}", fmt_bytes(task.progress.done.load(Relaxed)), fmt_bytes(task.progress.total.load(Relaxed)));
                    }
                }
            }
            Official::find(region, chosen)
        }
        Err(e) => Err(e),
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let kind = match args[0].as_str() {
        "self-install" => return crate::setup::cli(&args[1..]),
        "self-uninstall" => return crate::setup::uninstall_cli(&args[1..]),
        "self-update" => return crate::update::cli(&args[1..]),
        "new-update-key" => return crate::manifest::new_key_cli(&args[1..]),
        "sign-update" => return crate::manifest::sign_cli(&args[1..]),
        "quit" => {
            if !crate::instance::quit_running(Duration::from_secs(10)) {
                bail!("启动器没有在 10 秒内退出");
            }
            return Ok(());
        }
        "status" => None,
        "install" => Some(Kind::Install),
        "repair" => Some(Kind::Repair),
        "preload" => Some(Kind::Preload),
        "resources" => Some(Kind::Resources),
        _ => {
            print!("{}", HELP);
            return Ok(());
        }
    };
    // These commands are described in this language only.
    crate::i18n::set(crate::i18n::Lang::Hans);
    crate::log::start();
    let mut settings = Settings::load();
    let (mut dir, mut conns, mut limit, mut secs) = (None, settings.connections, settings.limit_mb, None);
    let mut rest = args[1..].iter();
    while let Some(name) = rest.next() {
        let value = rest.next().with_context(|| format!("{} 后面缺少内容", name))?;
        match name.as_str() {
            "--region" => settings.region = Region::ALL.into_iter().find(|r| r.id() == value).with_context(|| format!("没有区服 {}，可选 cn、bili、tc", value))?,
            "--dir" => dir = Some(std::path::absolute(PathBuf::from(value))?),
            "--conns" => conns = value.parse().context("--conns 要一个数字")?,
            "--limit" => limit = value.parse().context("--limit 要一个数字")?,
            "--secs" => secs = Some(value.parse().context("--secs 要一个数字")?),
            _ => bail!("不认识的选项 {}", name),
        }
    }
    let own = settings.own();
    let rt = tokio::runtime::Runtime::new()?;
    let official = Arc::new(rt.block_on(official(settings.region, own.official_dir.as_deref(), limit))?);
    let dir = dir.or(own.game_dir).or_else(|| crate::game::known_dir(&official));
    if kind.is_some() && dir.is_none() {
        bail!("请用 --dir 指定游戏文件夹");
    }
    let dir = dir.unwrap_or_default();
    let api = Api::new(official, settings.device.clone())?;
    rt.block_on(async {
        let versions = api.versions().await?;
        let Some(kind) = kind else {
            println!("区服        {}", settings.region.name());
            let what = if api.official.is_only_parts() { "官方组件  " } else { "官方启动器" };
            println!("{}  {}  {}", what, api.official.version(), api.official.base.display());
            println!("游戏文件夹  {}", if dir.as_os_str().is_empty() { "未选择".into() } else { dir.display().to_string() });
            let state = match crate::game::installed(&dir) {
                Some(v) => format!("{} ({})", v.version_name, v.version),
                None if crate::game::begun(&dir) => "未完成的安装".into(),
                None => "未安装".into(),
            };
            println!("已安装      {}", state);
            if let Some(r) = &versions.released {
                println!("最新版本    {} ({})，{}", r.version_name, r.version_code, fmt_bytes(r.package_size));
                let start = api.start(&r.version_code).await?;
                println!("启动参数    {} {}", start.launch_entry, start.launch_params);
            }
            println!("预下载      {}", versions.preload().map_or("无", |p| p.version_name.as_str()));
            if settings.region.resources().is_some() {
                let left = crate::resources::pending(&dir, settings.region);
                println!("游戏内资源  {}", if left == 0 { "没有已知要下载的".into() } else { format!("还要下载 {}", fmt_bytes(left)) });
            }
            return Ok(());
        };
        // The window may be at work on the same folder.
        if crate::instance::is_running() {
            bail!("启动器的窗口已经打开，请在窗口里操作，或先退出它");
        }
        let task = Task::new(kind);
        let share = Arc::new(Limit::default());
        share.rate.store(limit as u64 * 1_048_576, Relaxed);
        let begun = Instant::now();
        let job = {
            let (api, task, dir, region) = (api.clone(), task.clone(), dir.clone(), settings.region);
            tokio::spawn(async move {
                match kind {
                    Kind::Resources => crate::resources::run(&dir, region, conns, share, &task).await,
                    _ => crate::task::run(&api, &versions, &dir, conns, share, &task).await,
                }
            })
        };
        let (mut last, mut since) = (0, None);
        while !job.is_finished() {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let p = &task.progress;
            match task.phase() {
                Phase::Preparing => println!("准备中"),
                Phase::Checking => println!("校验 {} / {}", fmt_bytes(task.checked.load(Relaxed)), fmt_bytes(task.to_check.load(Relaxed))),
                Phase::Downloading => {
                    let now = p.received.load(Relaxed);
                    println!("下载 {} / {}  {} / {} 个文件  {}", fmt_bytes(p.done.load(Relaxed)), fmt_bytes(p.total.load(Relaxed)), p.files_done.load(Relaxed), p.files.load(Relaxed), fmt_speed(now - last));
                    last = now;
                    let started = *since.get_or_insert_with(Instant::now);
                    if secs.is_some_and(|s| started.elapsed() >= Duration::from_secs(s)) {
                        task.cancel.cancel();
                    }
                }
                Phase::Finishing => println!("收尾"),
            }
        }
        let outcome = job.await??;
        if let Some(since) = since {
            let took = since.elapsed().as_secs_f64();
            println!("平均 {}（{:.0} 秒）", fmt_speed((task.progress.received.load(Relaxed) as f64 / took) as u64), took);
        }
        println!("{}，共 {:.0} 秒", if outcome == Outcome::Done { "完成" } else { "已暂停" }, begun.elapsed().as_secs_f64());
        Ok(())
    })
}
