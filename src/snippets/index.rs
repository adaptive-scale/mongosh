//! The list of snippets that can be installed.

use std::{
    fs,
    io::{Read, Write},
    path::Path,
    time::{Duration, SystemTime},
};

use mongodb::bson::{self, doc, Bson};
use regex::RegexBuilder;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};

use crate::state_file::{self, Permissions};

const MAX_AGE: Duration = Duration::from_secs(60 * 60);
const MAX_SIZE: u64 = 64 * 1024 * 1024;
const SUPPORTED_VERSION: i64 = 1;

/// The cached lists of every repository.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Cache {
    repo_data: Vec<Repository>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Repository {
    index_file_version: i64,
    pub metadata: Metadata,
    pub index: Vec<Snippet>,
    #[serde(rename = "sourceURL", default)]
    pub source_url: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Metadata {
    pub homepage: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snippet {
    /// The name of the npm package.
    pub name: String,
    pub snippet_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_spec: Option<String>,
    pub version: String,
    pub description: String,
    pub readme: String,
    #[serde(default)]
    error_matchers: Vec<ErrorMatcher>,
}

/// Advice for the errors of scripts that need a snippet.
#[derive(Clone, Deserialize, Serialize)]
struct ErrorMatcher {
    message: String,
    matches: Vec<Bson>,
}

impl Snippet {
    /// What to add to an error message, if the snippet helps against the error.
    pub(super) fn advice(&self, error: &str) -> Option<&str> {
        let is_match = |pattern: &Bson| {
            let Bson::RegularExpression(pattern) = pattern else { return false };
            RegexBuilder::new(&pattern.pattern)
                .case_insensitive(pattern.options.contains('i'))
                .build()
                .is_ok_and(|pattern| pattern.is_match(error))
        };
        let matcher = self.error_matchers.iter().find(|matcher| matcher.matches.iter().any(is_match))?;
        Some(&matcher.message)
    }
}

fn unpack<T: serde::de::DeserializeOwned>(data: &[u8]) -> Result<T, String> {
    let mut contents = Vec::new();
    let mut decoder = brotli::Decompressor::new(data, 4096).take(MAX_SIZE);
    decoder.read_to_end(&mut contents).map_err(|error| error.to_string())?;
    bson::from_slice(&contents).map_err(|error| error.to_string())
}

/// The cached lists, if they come from the addresses in the settings.
pub(super) fn cached(path: &Path, sources: &[String]) -> Option<Vec<Repository>> {
    let mut data = Vec::new();
    state_file::open_read(path).ok()?.read_to_end(&mut data).ok()?;
    let Cache { repo_data } = unpack(&data).ok()?;
    let is_current =
        repo_data.len() == sources.len() && repo_data.iter().all(|cached| sources.contains(&cached.source_url));
    is_current.then_some(repo_data)
}

pub(super) fn is_old(path: &Path) -> bool {
    let modified = fs::metadata(path).and_then(|metadata| metadata.modified());
    !modified.is_ok_and(|time| SystemTime::now().duration_since(time).is_ok_and(|age| age < MAX_AGE))
}

pub(super) async fn fetch(path: &Path, sources: &[String]) -> Result<Vec<Repository>, String> {
    let client = crate::http::client(&crate::tls::Settings::default(), Policy::limited(5))?;
    let mut repositories = Vec::new();
    for url in sources {
        let problem = |problem: String| format!("The specified index file {url} {problem}");
        let failed = |error: reqwest::Error| problem(format!("could not be read: {}", crate::http::describe(&error)));
        let response = client.get(url).send().await.and_then(reqwest::Response::error_for_status).map_err(failed)?;
        let data = response.bytes().await.map_err(failed)?;
        let mut repository: Repository =
            unpack(&data).map_err(|error| problem(format!("could not be parsed: {error}")))?;
        if repository.index_file_version > SUPPORTED_VERSION {
            return Err(problem("is not a valid index file: it needs a newer version of the shell".to_owned()));
        }
        repository.source_url.clone_from(url);
        repositories.push(repository);
    }
    // Without a cache, the next command fetches the lists again.
    let _ = save(path, &repositories);
    Ok(repositories)
}

fn save(path: &Path, repositories: &[Repository]) -> std::io::Result<()> {
    let contents = bson::to_vec(&doc! { "repoData": bson::to_bson(repositories).map_err(std::io::Error::other)? });
    let mut data = Vec::new();
    {
        let mut encoder = brotli::CompressorWriter::new(&mut data, 4096, 5, 22);
        encoder.write_all(&contents.map_err(std::io::Error::other)?)?;
    }
    state_file::replace(path, &data, Permissions::Private)
}

#[cfg(test)]
mod tests {
    use mongodb::bson::Regex;

    use super::*;

    #[test]
    fn cached_lists_keep_everything_and_belong_to_their_addresses() {
        let snippet = Snippet {
            name: "@scope/snippet".into(),
            snippet_name: "snippet".into(),
            install_spec: None,
            version: "1.0.0".into(),
            description: String::new(),
            readme: "Help".into(),
            error_matchers: vec![ErrorMatcher {
                message: "Install it".into(),
                matches: vec![Bson::RegularExpression(Regex {
                    pattern: r"\bdecode is not (defined|a function)\b".into(),
                    options: String::new(),
                })],
            }],
        };
        let source = "https://example.com/index".to_owned();
        let repository = Repository {
            index_file_version: 1,
            metadata: Metadata { homepage: String::new() },
            index: vec![snippet],
            source_url: source.clone(),
        };
        let path = std::env::temp_dir().join(format!("mongo-sh-index-{}", std::process::id()));
        save(&path, &[repository]).unwrap();
        assert!(!is_old(&path));
        assert!(cached(&path, &["https://example.com/other".to_owned()]).is_none());
        let lists = cached(&path, &[source]).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(lists[0].index[0].readme, "Help");
        assert_eq!(lists[0].index[0].advice("decode is not defined"), Some("Install it"));
        assert_eq!(lists[0].index[0].advice("other is not defined"), None);
    }
}
