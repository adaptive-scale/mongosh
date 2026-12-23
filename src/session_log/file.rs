//! The file of a session, and the files of earlier ones.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use flate2::{write::GzEncoder, Compression};
use mongodb::bson::{oid::ObjectId, DateTime};

use super::json;

/// One line of the file.
pub(super) struct Entry<'a> {
    pub severity: &'a str,
    pub component: &'a str,
    pub id: u32,
    pub context: &'a str,
    pub message: &'a str,
    /// Extended JSON.
    pub attributes: Option<String>,
}

pub(super) struct SessionLog {
    pub id: String,
    pub path: PathBuf,
    target: Target,
}

enum Target {
    Plain(File),
    Gzip(Box<GzEncoder<File>>),
}

/// The time as JavaScript writes it, always with three decimals.
pub(crate) fn timestamp(now: DateTime) -> String {
    let millis = now.timestamp_millis();
    let seconds = DateTime::from_millis(millis - millis.rem_euclid(1000)).try_to_rfc3339_string().unwrap_or_default();
    format!("{}.{:03}Z", seconds.trim_end_matches('Z'), millis.rem_euclid(1000))
}

impl Target {
    fn write_line(&mut self, line: &str) -> io::Result<()> {
        match self {
            Self::Plain(file) => file.write_all(line.as_bytes()),
            Self::Gzip(encoder) => encoder.write_all(line.as_bytes()).and_then(|()| encoder.flush()),
        }
    }
}

impl SessionLog {
    pub(super) fn create(directory: &Path, prefix: &str, compress: bool) -> io::Result<Self> {
        let id = ObjectId::new().to_string();
        let path = directory.join(format!("{prefix}{id}_log{}", if compress { ".gz" } else { "" }));
        let file = crate::state_file::create_private(&path)?;
        let target = if compress {
            Target::Gzip(Box::new(GzEncoder::new(file, Compression::best())))
        } else {
            Target::Plain(file)
        };
        Ok(Self { id, path, target })
    }

    pub(super) fn write(&mut self, entry: &Entry<'_>) {
        let mut line = format!(
            r#"{{"t":{{"$date":"{}"}},"s":{},"c":{},"id":{},"ctx":{},"msg":{}"#,
            timestamp(DateTime::now()),
            json(entry.severity),
            json(entry.component),
            entry.id,
            json(entry.context),
            json(entry.message),
        );
        if let Some(attributes) = &entry.attributes {
            line.push_str(r#","attr":"#);
            line.push_str(attributes);
        }
        line.push_str("}\n");
        // A full disk must not stop the session.
        let _ = self.target.write_line(&line);
    }

    /// Finish the file.
    pub(super) fn close(self) {
        if let Target::Gzip(encoder) = self.target {
            let _ = encoder.finish();
        }
    }
}

/// What remains of the files of earlier sessions.
pub(super) struct Retention {
    pub age: Duration,
    pub files: Option<f64>,
    pub bytes: Option<f64>,
}

/// The time in the name of a log file.
fn created_at(name: &str, prefix: &str) -> Option<SystemTime> {
    let name = name.strip_prefix(prefix)?;
    let id = name.strip_suffix("_log.gz").or_else(|| name.strip_suffix("_log"))?;
    Some(ObjectId::parse_str(id).ok()?.timestamp().to_system_time())
}

/// Delete the oldest files until the rest is within the limits. A file of the
/// current session is the newest one, so it counts but stays.
pub(super) fn remove_old_files(directory: &Path, prefix: &str, limits: &Retention) {
    let Ok(entries) = fs::read_dir(directory) else { return };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| Some((created_at(entry.file_name().to_str()?, prefix)?, entry.path())))
        .collect();
    files.sort_by(|left, right| right.cmp(left));
    let now = SystemTime::now();
    let (mut count, mut bytes) = (0.0, 0.0);
    for (index, (created, path)) in files.into_iter().enumerate() {
        count += 1.0;
        bytes += fs::metadata(&path).map_or(0.0, |metadata| metadata.len() as f64);
        let expired = now.duration_since(created).is_ok_and(|age| age > limits.age);
        let excess = limits.files.is_some_and(|limit| count > limit) || limits.bytes.is_some_and(|limit| bytes > limit);
        if index > 0 && (expired || excess) {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, fs, time::Duration};

    use mongodb::bson::DateTime;

    use super::{created_at, remove_old_files, timestamp, Retention};

    #[test]
    fn old_files_are_removed_and_others_stay() {
        let directory = std::env::temp_dir().join(format!("mongo-sh-log-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let name = |age: u64| format!("{:08x}{}_log", now - age, "0".repeat(16));
        let remaining = |limits: Retention| {
            for age in [0, 100, 200, 1000] {
                fs::write(directory.join(name(age)), [0; 10]).unwrap();
            }
            for other in ["config.json", "mongosh_0123456789abcdef01234567_log", "x_log"] {
                fs::write(directory.join(other), "").unwrap();
            }
            remove_old_files(&directory, "", &limits);
            let left: BTreeSet<_> = fs::read_dir(&directory)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            assert!(["config.json", "mongosh_0123456789abcdef01234567_log", "x_log"].iter().all(|n| left.contains(*n)));
            [0, 100, 200, 1000].into_iter().filter(|age| left.contains(&name(*age))).collect::<Vec<_>>()
        };
        let age = Duration::from_secs(500);
        assert_eq!(remaining(Retention { age, files: None, bytes: None }), [0, 100, 200]);
        assert_eq!(remaining(Retention { age, files: Some(2.0), bytes: None }), [0, 100]);
        assert_eq!(remaining(Retention { age, files: None, bytes: Some(15.0) }), [0]);
        assert_eq!(remaining(Retention { age: Duration::ZERO, files: None, bytes: Some(1.0) }), [0]);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn timestamps_keep_their_trailing_zeros() {
        assert_eq!(timestamp(DateTime::from_millis(1_700)), "1970-01-01T00:00:01.700Z");
        assert_eq!(timestamp(DateTime::from_millis(0)), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn only_log_files_have_a_creation_time() {
        assert!(created_at("6b2be8c60bd2284d99076b5e_log", "").is_some());
        assert!(created_at("mongosh_6b2be8c60bd2284d99076b5e_log.gz", "mongosh_").is_some());
        for name in ["6b2be8c60bd2284d99076b5e", "config_log", "mongosh_6b2be8c60bd2284d99076b5e_log"] {
            assert!(created_at(name, "").is_none(), "{name}");
        }
    }
}
