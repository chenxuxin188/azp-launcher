//! The official launcher's service: which version is current, what it is
//! made of, how the game is started, and the news.

use crate::i18n::tr;
use crate::official::Official;
use crate::t;
use anyhow::{anyhow, bail, Context, Result};
use serde::{de::DeserializeOwned, Deserialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// The kind of package that lists the game's files one by one (the other is
/// one archive in pieces, which needs twice the room).
const BY_FILE: u32 = 2;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Package {
    pub package_type: u32,
    pub download_url: String,
    pub file_size: u64,
    pub file_md5: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Release {
    pub version_code: String,
    pub version_name: String,
    pub package_size: u64,
    pub game_package_list: Vec<Package>,
    pub domain_list: Vec<String>,
}

impl Release {
    pub fn index(&self) -> Result<&Package> {
        let found = self.game_package_list.iter().find(|p| p.package_type == BY_FILE && !p.download_url.is_empty());
        found.ok_or_else(|| anyhow!(tr("服务器没有给出逐文件的清单")))
    }

    pub fn hosts(&self) -> Result<Vec<String>> {
        let hosts: Vec<String> = self.domain_list.iter().filter(|d| d.starts_with("https://")).map(|d| format!("{}/", d.trim_end_matches('/'))).collect();
        if hosts.is_empty() {
            bail!(tr("服务器没有给出下载地址"));
        }
        Ok(hosts)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Versions {
    pub released: Option<Release>,
    pub preload: Option<Release>,
}

impl Versions {
    pub fn preload(&self) -> Option<&Release> {
        self.preload.as_ref().filter(|p| !p.version_code.is_empty())
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Start {
    pub launch_entry: String,
    pub launch_params: String,
    pub game_runtime_params: serde_json::Value,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Media {
    pub image: Option<String>,
    pub link_url: Option<String>,
    pub icon: Option<String>,
    pub title: Option<String>,
    pub sort: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Article {
    pub title: String,
    pub link_url: Option<String>,
    pub publish_date: Option<String>,
    pub sort: i64,
}

/// Pictures by place (1: the wallpaper, 2: banners, 11: links) and texts by
/// kind (1: announcements, 2: guides, 3: events).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct News {
    pub media_content_map: BTreeMap<String, Vec<Media>>,
    pub txt_content_map: BTreeMap<String, Vec<Article>>,
}

#[derive(Clone)]
pub struct Api {
    pub official: Arc<Official>,
    http: reqwest::Client,
    device: String,
}

/// One request: its path, and what goes with it in the address.
struct Call<'a>(&'static str, Vec<(&'static str, &'a str)>);

impl Api {
    /// `device` tells this PC from others and is made up: the service wants
    /// one and is not given anything about the hardware.
    pub fn new(official: Arc<Official>, device: String) -> Result<Self> {
        let http = crate::trust::with_windows(reqwest::Client::builder()).https_only(true).connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(10)).build()?;
        Ok(Self { official, http, device })
    }

    pub async fn versions(&self) -> Result<Versions> {
        self.get(Call("/pc-launcher/client/gameversion/packageconfig", vec![("launcherId", "{launcherId}"), ("uid", "")])).await
    }

    pub async fn start(&self, version: &str) -> Result<Start> {
        self.get(Call("/pc-launcher/client/gameversion/pre/check", vec![("gameVersionCode", version), ("launcherId", "{launcherId}"), ("uid", "")])).await
    }

    pub async fn news(&self) -> Result<News> {
        self.get(Call("/pc-launcher/client/launcher/contentconfig", vec![("launcherId", "{launcherId}")])).await
    }

    async fn get<T: DeserializeOwned>(&self, call: Call<'_>) -> Result<T> {
        let mut last = anyhow!(tr("没有可用的服务器"));
        let bases = self.official.region.bases();
        for base in bases.iter().chain(&bases) {
            match self.once(base, &call).await {
                Ok(value) => return Ok(value),
                Err(e) if e.is::<crate::official::WrongRegion>() => return Err(e),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn once<T: DeserializeOwned>(&self, base: &str, call: &Call<'_>) -> Result<T> {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis().to_string();
        let text = format!("{}{}", at, signed_text(&call.1));
        let official = self.official.clone();
        let signed = tokio::task::spawn_blocking(move || official.sign(&[text])).await??;
        let query: Vec<(&str, &str)> = call.1.iter().map(|(k, v)| (*k, if *v == "{launcherId}" { signed.launcher_id.as_str() } else { v })).collect();
        let version = self.official.version();
        let origin = self.official.origin();
        let trace = crate::util::random_id().replace('-', "");
        let response = self
            .http
            .get(format!("{}{}", base, call.0))
            .query(&query)
            .header("timestamp", &at)
            .header("sign", &signed.signs[0])
            .header("device-id", &self.device)
            .header("grp-trace-id", trace)
            .header("grp-app-id", &signed.app_id)
            .header("grp-platform", "Launcher")
            .header("grp-channel-code", &signed.channel_code)
            .header("grp-sub-channel-code", origin.get("sub_channel_code").and_then(|v| v.as_str()).unwrap_or("SC000"))
            .header("sdk-version", &version)
            .header("channel-sdk-version", &version)
            .header("grp-launcher-version-code", &version)
            .header("grp-client-info", "{}")
            .header("lang", self.official.region.lang())
            .send()
            .await
            .context(tr("连接不上官方服务器"))?;
        let body: serde_json::Value = response.json().await.context(tr("官方服务器的回答无法识别"))?;
        unwrap(body)
    }
}

/// What is signed after the time: the parameters by name, as they are.
fn signed_text(query: &[(&str, &str)]) -> String {
    let mut sorted = query.to_vec();
    sorted.sort();
    sorted.iter().map(|(k, v)| format!("{}={}", k, v)).collect::<Vec<_>>().join("&")
}

/// What an answer of the services has to say.
pub fn unwrap<T: DeserializeOwned>(mut body: serde_json::Value) -> Result<T> {
    if body.get("code").and_then(|c| c.as_i64()) != Some(0) {
        let why = ["msg", "message", "error"].iter().find_map(|k| body.get(*k)?.as_str()).unwrap_or(tr("没有说明原因"));
        bail!("{}", t!("官方服务器拒绝了请求：{}", why));
    }
    serde_json::from_value(body["data"].take()).context(tr("官方服务器的回答无法识别"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_of_the_service_is_understood() {
        let body = serde_json::json!({"code":0,"msg":"success","data":{"downloadMode":2,"released":{"versionCode":"1.0.0.30","versionName":"1.0.0","packageSize":84840079623u64,
            "gamePackageList":[{"packageType":1,"downloadUrl":"a","fileSize":1,"fileMd5":"x"},{"packageType":2,"downloadUrl":"b","fileSize":2,"fileMd5":"y"}],
            "gameExcludedFileList":[],"domainList":["https://one/","http://plain/","https://two"]}}});
        let v: Versions = unwrap(body).unwrap();
        assert!(v.preload().is_none());
        let r = v.released.unwrap();
        assert_eq!(r.index().unwrap().download_url, "b");
        assert_eq!(r.hosts().unwrap(), ["https://one/", "https://two/"]);
    }

    #[test]
    fn a_refusal_is_an_error() {
        assert!(unwrap::<Versions>(serde_json::json!({"code":1,"msg":"no"})).is_err());
        assert!(unwrap::<Versions>(serde_json::json!({"status":400,"error":"Bad Request"})).is_err());
    }

    #[test]
    fn parameters_are_signed_in_order_of_their_names() {
        assert_eq!(signed_text(&[("uid", ""), ("gameVersionCode", "1"), ("launcherId", "L")]), "gameVersionCode=1&launcherId=L&uid=");
    }
}
