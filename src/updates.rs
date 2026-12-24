//! Tells the user about a new version of the shell.
//!
//! The check runs in the background at most once a day, and the next start shows
//! what it found. Nothing about the user or the session is sent.

use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::{
    header::{ETAG, IF_NONE_MATCH},
    redirect::Policy,
    StatusCode,
};
use rquickjs::Ctx;
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::state_file::{self, Permissions};

const DOWNLOADS: &str = "https://github.com/adaptive-scale/mongosh/releases";
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// What the last check found.
#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    #[serde(rename = "updateURL")]
    update_url: String,
    /// Seconds since 1970.
    last_checked: u64,
    latest_version: Option<Version>,
    etag: Option<String>,
}

/// The latest release of GitHub, or a list like the one of mongosh.
#[derive(Deserialize)]
#[serde(untagged)]
enum Feed {
    Release { tag_name: String },
    Versions { versions: Vec<Release> },
}

#[derive(Deserialize)]
struct Release {
    version: String,
}

impl Feed {
    fn latest(&self) -> Option<Version> {
        let parse = |text: &str| Version::parse(text.trim_start_matches('v')).ok();
        match self {
            Self::Release { tag_name } => parse(tag_name),
            Self::Versions { versions } => {
                versions.iter().filter_map(|release| parse(&release.version)).filter(|v| v.pre.is_empty()).max()
            }
        }
    }
}

fn path() -> Option<PathBuf> {
    Some(state_file::shell_directory()?.join("update-metadata.json"))
}

fn read(update_url: &str) -> Option<Found> {
    let found: Found = serde_json::from_str(&state_file::read_to_string(&path()?).ok()?).ok()?;
    (found.update_url == update_url).then_some(found)
}

/// Where to look, unless the user does not want to know or cannot do anything about it.
fn update_url(ctx: &Ctx<'_>) -> Option<String> {
    let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let in_container = || ["/.dockerenv", "/run/.containerenv"].iter().any(|path| std::path::Path::new(path).exists());
    if is_set("CI") || is_set("IS_CI") || in_container() {
        return None;
    }
    let url: String = crate::settings::user(ctx).get("updateURL").ok()?;
    Some(url.trim().to_owned()).filter(|url| !url.is_empty())
}

/// What to show when an earlier check found a newer version.
pub(crate) fn notice(ctx: &Ctx<'_>) -> Option<String> {
    let latest = read(&update_url(ctx)?)?.latest_version?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).ok()?;
    (latest > current).then(|| format!("mongo-sh {latest} is available for download: {DOWNLOADS}"))
}

/// Look for a new version in the background, unless that happened recently.
pub(crate) fn check(ctx: &Ctx<'_>) {
    let Some(update_url) = update_url(ctx) else { return };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let known = read(&update_url).unwrap_or_default();
    if now.abs_diff(known.last_checked) < INTERVAL.as_secs() {
        return;
    }
    // Being offline is no reason to bother the user.
    crate::runtime::shared().spawn(async move {
        let found = fetch(Found { update_url, last_checked: now, ..known }).await?;
        let contents = serde_json::to_vec(&found).ok()?;
        state_file::replace(&path()?, &contents, Permissions::Private).ok()
    });
}

async fn fetch(known: Found) -> Option<Found> {
    let client = crate::http::client(&crate::tls::Settings::default(), Policy::limited(5)).ok()?;
    let mut request = client.get(&known.update_url);
    if let Some(etag) = &known.etag {
        request = request.header(IF_NONE_MATCH, etag);
    }
    let response = request.send().await.ok()?;
    if response.status() == StatusCode::NOT_MODIFIED {
        return Some(known);
    }
    let response = response.error_for_status().ok()?;
    let etag = response.headers().get(ETAG).and_then(|value| value.to_str().ok()).map(str::to_owned);
    let latest_version = response.json::<Feed>().await.ok()?.latest();
    Some(Found { latest_version, etag, ..known })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest(feed: &str) -> Option<String> {
        serde_json::from_str::<Feed>(feed).unwrap().latest().map(|version| version.to_string())
    }

    #[test]
    fn reads_the_release_of_github_and_the_list_of_mongosh() {
        assert_eq!(latest(r#"{"tag_name": "v2.10.0", "draft": false}"#).as_deref(), Some("2.10.0"));
        assert_eq!(latest(r#"{"tag_name": "nightly"}"#), None);
        let versions = r#"{"versions": [{"version": "2.9.1"}, {"version": "2.10.0"}, {"version": "3.0.0-beta.1"}]}"#;
        assert_eq!(latest(versions).as_deref(), Some("2.10.0"));
        assert_eq!(latest(r#"{"versions": []}"#), None);
    }
}
