//! HTTP GET with a disk cache in the `cache` folder of the data folder. The data
//! folder is `%LOCALAPPDATA%\Hexsight`, or `Hexsight-data` next to the exe in
//! portable mode.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

/// The name this app had before it became Hexsight. Its data folder
/// `%LOCALAPPDATA%\Augur` moves to the new one at the first start. Legacy name, keep it.
const LEGACY_NAME: &str = "Augur";

/// The name of the data folder under `%LOCALAPPDATA%`.
const APP_NAME: &str = "Hexsight";

/// The marker file of portable mode. When it sits next to the exe, the data
/// folder is next to the exe too. Its content does not matter.
pub const PORTABLE_MARKER: &str = "Hexsight.portable";

/// The data folder next to the exe in portable mode.
const PORTABLE_DIR: &str = "Hexsight-data";

/// Where the data folder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// `%LOCALAPPDATA%\Hexsight`: there is no marker next to the exe.
    Local,
    /// `<exe folder>\Hexsight-data`: the marker sits next to the exe.
    Portable,
    /// The marker sits next to the exe, but Hexsight cannot write there (for
    /// example under Program Files, or on a read-only stick). The data is in
    /// `%LOCALAPPDATA%\Hexsight`.
    PortableFallback,
}

impl Place {
    /// True when the marker sits next to the exe, also when the fallback happened.
    pub fn portable(self) -> bool {
        self != Place::Local
    }
}

/// Choose the data folder. `exe_dir` is the folder of the running exe, and
/// `marker` says if the marker file is in it. `writable` checks the portable
/// folder. It runs only when the marker is there. `local` is `%LOCALAPPDATA%`.
/// Without it, the temp folder `temp` stands in, as before portable mode.
fn choose_data_dir(
    exe_dir: Option<&Path>,
    marker: bool,
    writable: impl FnOnce(&Path) -> bool,
    local: Option<&Path>,
    temp: &Path,
) -> (PathBuf, Place) {
    let local_dir = local.unwrap_or(temp).join(APP_NAME);
    match exe_dir {
        Some(exe) if marker => {
            let portable = exe.join(PORTABLE_DIR);
            if writable(&portable) {
                (portable, Place::Portable)
            } else {
                (local_dir, Place::PortableFallback)
            }
        }
        _ => (local_dir, Place::Local),
    }
}

/// Make `dir` (and its parents), then write and delete a small file in it.
/// True when all of it works. A failed check removes the folder it made.
fn can_write(dir: &Path) -> bool {
    let existed = dir.is_dir();
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    // A name of its own for each check: an old probe file or folder with the
    // same name cannot make the check fail.
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let probe = dir.join(format!(".write-test-{}-{nanos}", std::process::id()));
    let ok = std::fs::write(&probe, b"ok").is_ok();
    let _ = std::fs::remove_file(&probe);
    if !ok && !existed {
        // `remove_dir` removes an empty folder only.
        let _ = std::fs::remove_dir(dir);
    }
    ok
}

/// The data folder and where it is. Hexsight chooses it once, at the first call.
struct DataDir {
    path: PathBuf,
    place: Place,
}

static DATA: OnceLock<DataDir> = OnceLock::new();

fn data_dir() -> &'static DataDir {
    DATA.get_or_init(|| {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let marker = exe_dir
            .as_ref()
            .is_some_and(|d| d.join(PORTABLE_MARKER).is_file());
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let (path, place) = choose_data_dir(
            exe_dir.as_deref(),
            marker,
            can_write,
            local.as_deref(),
            &std::env::temp_dir(),
        );
        // The tests never touch the real data folders. Portable mode moves no legacy data.
        #[cfg(not(test))]
        if place != Place::Portable
            && let Some(base) = path.parent()
        {
            migrate_legacy_dir(base);
        }
        DataDir { path, place }
    })
}

/// Where the data folder is. The About group of the Settings page shows it.
pub fn place() -> Place {
    data_dir().place
}

/// What `migrate_legacy_dir` did.
#[derive(Debug, PartialEq, Eq)]
enum Migration {
    /// The new folder holds settings or history already, or there is no legacy folder.
    None,
    /// The legacy folder was renamed to the new name.
    Moved,
    /// The rename failed (the old app still runs, or a file is locked), or the new
    /// folder existed without settings and history. The missing settings, history
    /// and cache files were copied, and the old folder stays.
    Copied,
}

/// Move the legacy data folder to the new name when the legacy one exists and
/// the new one holds no settings and no history. Run it before anything creates
/// the new folder. A new folder with a settings or history file stays as it is.
/// A new folder without them (for example one that only holds a cache) gets the
/// missing files of the legacy folder. A file in the new folder is never replaced.
fn migrate_legacy_dir(base: &Path) -> Migration {
    let new = base.join(APP_NAME);
    let old = base.join(LEGACY_NAME);
    if !old.is_dir()
        || ["settings.json", "history.json"]
            .iter()
            .any(|name| new.join(name).exists())
    {
        return Migration::None;
    }
    if !new.exists() && std::fs::rename(&old, &new).is_ok() {
        return Migration::Moved;
    }
    // A rename can fail while the old app keeps a file open. Copy what matters.
    let _ = std::fs::create_dir_all(&new);
    for name in ["settings.json", "history.json"] {
        copy_new_file(&old.join(name), &new.join(name));
    }
    copy_dir(&old.join("cache"), &new.join("cache"));
    Migration::Copied
}

/// Copy one file, unless `to` exists already. Ignore errors.
fn copy_new_file(from: &Path, to: &Path) {
    if !to.exists() {
        let _ = std::fs::copy(from, to);
    }
}

/// Copy the files of `from` (and its folders) into `to`. Files that exist in
/// `to` stay. Ignore errors.
fn copy_dir(from: &Path, to: &Path) {
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    let _ = std::fs::create_dir_all(to);
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else if kind.is_file() {
            copy_new_file(&e.path(), &to.join(e.file_name()));
        }
    }
}

/// The cache folder in the data folder. It makes the folder when it is missing.
pub fn dir() -> PathBuf {
    let d = data_dir().path.join("cache");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// The data folder of Hexsight: `%LOCALAPPDATA%\Hexsight`, or `Hexsight-data`
/// next to the exe in portable mode. It holds the settings, the history, the
/// cache folder, the saved scan, `crash.log`, and the data log `hexsight.log`.
/// It makes the folder when it is missing.
pub fn app_dir() -> PathBuf {
    let d = data_dir().path.clone();
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Like `app_dir`, but it never chooses the data folder and never waits. It is
/// `None` before the first choice. The panic hook uses it: a panic during the
/// choice must not start the choice again, because that can hang the app.
pub fn chosen_app_dir() -> Option<PathBuf> {
    let d = DATA.get()?.path.clone();
    let _ = std::fs::create_dir_all(&d);
    Some(d)
}

/// The file name of a URL in the cache folder.
pub(crate) fn key(url: &str) -> String {
    // FNV-1a keeps the file name short and stable.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in url.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let ext = url
        .rsplit('.')
        .next()
        .filter(|e| e.len() <= 4 && !e.contains('/'))
        .unwrap_or("bin");
    format!("{h:016x}.{ext}")
}

/// Agent for the web hosts. It starts no thread per request (see `net`). The user agent names
/// the public repo (`update::REPO`), as PRIVACY.md says.
pub fn web_agent() -> ureq::Agent {
    web_agent_for(1)
}

/// Like `web_agent`, for `threads` threads that share it and ask one host. ureq keeps only three
/// idle connections for each host. With more threads it would close and open connections all the
/// time, and each new one costs the host a TLS handshake.
pub fn web_agent_for(threads: usize) -> ureq::Agent {
    crate::net::agent(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent(user_agent())
            .max_idle_connections_per_host(threads.max(3))
            .build(),
    )
}

/// "Hexsight/0.1 (+https://github.com/<owner>/<name>)".
pub fn user_agent() -> String {
    format!("Hexsight/0.1 (+https://github.com/{})", crate::update::REPO)
}

/// Delete the cache files that are older than `max_age`. Ignore errors.
pub fn cleanup(max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return;
    };
    let now = SystemTime::now();
    for e in entries.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        let old = meta
            .modified()
            .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > max_age));
        if meta.is_file() && old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// How many bytes at the start of a file `cleanup_dead` reads.
const HEAD_LEN: u64 = 64;

/// True for a name that `key` gives to a JSON file: 16 hex digits and ".json".
fn is_json_key(name: &str) -> bool {
    name.strip_suffix(".json").is_some_and(|h| {
        h.len() == 16
            && h.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Delete the JSON files that no request can ask for any more. `urls` gets the first bytes
/// of a file and gives every URL that can still use a file of that kind. `None` means that
/// the kind is not known, and the file stays. A file also stays when it has the name of one
/// of the URLs, or when it is not older than `before`. Ignore errors. Gives the number of
/// deleted files and their bytes.
///
/// A path to delete always comes from the listing of `folder`, never from a URL. It goes
/// into no sub-folder and follows no link, also when `folder` itself is a link.
pub fn cleanup_dead(
    folder: &Path,
    before: SystemTime,
    urls: impl Fn(&[u8]) -> Option<Vec<String>>,
) -> (usize, u64) {
    let mut gone = (0, 0);
    if !std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return gone;
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return gone;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str().filter(|n| is_json_key(n)) else {
            continue;
        };
        // The metadata of an entry is the entry itself, not the target of a link.
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() || !meta.modified().is_ok_and(|t| t < before) {
            continue;
        }
        let mut head = Vec::new();
        let read = std::fs::File::open(e.path())
            .and_then(|f| f.take(HEAD_LEN).read_to_end(&mut head))
            .is_ok();
        let dead = read && urls(&head).is_some_and(|live| live.iter().all(|u| key(u) != name));
        if dead && std::fs::remove_file(e.path()).is_ok() {
            gone.0 += 1;
            gone.1 += meta.len();
        }
    }
    gone
}

/// Make sure `body` is the kind of file that `url` names. This keeps an HTML
/// error page with status 200 out of the cache. `json` forces the JSON check.
fn valid_body(url: &str, body: &[u8], json: bool) -> bool {
    let url = url.to_ascii_lowercase();
    if json || url.ends_with(".json") {
        serde_json::from_slice::<serde_json::Value>(body).is_ok()
    } else if url.ends_with(".png") {
        body.starts_with(b"\x89PNG\r\n\x1a\n")
    } else if url.ends_with(".jpg") || url.ends_with(".jpeg") {
        body.starts_with(&[0xFF, 0xD8])
    } else {
        // Any other file: not empty, and not an HTML page.
        body.first().is_some_and(|b| *b != b'<')
    }
}

/// Write to a temp file next to `path`, then rename it over `path`.
/// A cut write never leaves a broken file. A failure deletes the temp file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_temp(path, bytes, false)
}

/// Like `write_atomic`, but the bytes are on the disk before the rename. It is slower. It is for a
/// file that no download can bring back (the saved games).
pub(crate) fn write_durable(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_temp(path, bytes, true)
}

fn write_temp(path: &Path, bytes: &[u8], sync: bool) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::File::create(&tmp)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            if sync { f.sync_all() } else { Ok(()) }
        })
        .and_then(|()| std::fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// Why a download gave no usable file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fail {
    /// The server answered with this HTTP error status, for example 404.
    Status(u16),
    /// No answer in time.
    Timeout,
    /// No connection: no network, an unknown host, or a closed port.
    Network,
    /// The answer stopped early, or it was too large.
    Body,
    /// The file came, but it is not the kind that the URL names (an HTML page,
    /// or JSON that does not parse).
    Invalid,
    /// Another error of the HTTP client (TLS, a redirect, a bad address).
    Other,
}

impl Fail {
    /// The kind of a ureq error. `in_body` is true for an error while the body is read.
    fn of(e: &ureq::Error, in_body: bool) -> Fail {
        match e {
            ureq::Error::StatusCode(code) => Fail::Status(*code),
            ureq::Error::Timeout(_) => Fail::Timeout,
            _ if in_body => Fail::Body,
            ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => {
                Fail::Network
            }
            ureq::Error::BodyExceedsLimit(_) | ureq::Error::BodyStalled => Fail::Body,
            _ => Fail::Other,
        }
    }
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Status(code) => write!(f, "status {code}"),
            Fail::Timeout => f.write_str("timeout"),
            Fail::Network => f.write_str("no connection"),
            Fail::Body => f.write_str("body cut or too large"),
            Fail::Invalid => f.write_str("not a valid file"),
            Fail::Other => f.write_str("client error"),
        }
    }
}

/// A failed download: why, and how many bytes came (0 when no body came).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub why: Fail,
    pub bytes: usize,
}

/// Download `url`. An error for a network error, an HTTP error status, or a
/// body that stops early.
fn download(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, Failure> {
    let failed = |in_body| {
        move |e: ureq::Error| Failure {
            why: Fail::of(&e, in_body),
            bytes: 0,
        }
    };
    let mut r = agent.get(url).call().map_err(failed(false))?;
    r.body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_vec()
        .map_err(failed(true))
}

/// What `get_in` found: the bytes (a fresh file, a download, or a stale file),
/// and why the download failed when one ran and failed. A stale file can
/// answer after a failed download, so both can be there.
#[derive(Debug)]
struct Fetched {
    bytes: Option<Vec<u8>>,
    failed: Option<Failure>,
}

/// Shared part of `get` and `get_json`. Cached bytes and downloaded bytes must
/// pass `valid`. A downloaded body that fails `valid` is not stored. Each failed
/// download goes to the data log, also when a stale file answers.
fn get_checked(
    agent: &ureq::Agent,
    url: &str,
    max_age: Duration,
    force: bool,
    valid: impl Fn(&[u8]) -> bool,
) -> Result<Vec<u8>, Failure> {
    let got = get_in(&dir(), agent, url, max_age, force, valid);
    if let Some(f) = &got.failed {
        log_failure(url, f);
    }
    match (got.bytes, got.failed) {
        (Some(bytes), _) => Ok(bytes),
        (None, Some(f)) => Err(f),
        // `get_in` always downloads when it has no file, so this does not happen.
        (None, None) => Err(Failure {
            why: Fail::Invalid,
            bytes: 0,
        }),
    }
}

/// The saved file of `url` at any age, without the network. `None` when there is no file or
/// it does not parse. The flag says if it is younger than `max_age`: `get_json` would then
/// answer with this file too.
pub fn saved_json(url: &str, max_age: Duration) -> Option<(serde_json::Value, bool)> {
    saved_json_in(&dir(), url, max_age)
}

/// `saved_json` with the cache folder as an argument, for the tests.
fn saved_json_in(folder: &Path, url: &str, max_age: Duration) -> Option<(serde_json::Value, bool)> {
    let path = folder.join(key(url));
    let value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    Some((value, is_young(&path, max_age)))
}

/// True when the file exists and is younger than `max_age`.
fn is_young(path: &Path, max_age: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() < max_age)
}

/// Write a failed download to `hexsight.log` in the data folder. The tests
/// never write it: they must not touch the real data folder.
fn log_failure(url: &str, f: &Failure) {
    #[cfg(not(test))]
    crate::datalog::append(
        &app_dir(),
        &crate::datalog::line(crate::datalog::now_ms(), url, &f.why.to_string(), f.bytes),
    );
    #[cfg(test)]
    let _ = (url, f);
}

/// `get_checked` with the cache folder as an argument, and without the data log.
/// The tests give a temp folder, so they never touch the real cache.
fn get_in(
    folder: &Path,
    agent: &ureq::Agent,
    url: &str,
    max_age: Duration,
    force: bool,
    valid: impl Fn(&[u8]) -> bool,
) -> Fetched {
    let path = folder.join(key(url));
    // A cached file counts only when it passes `valid`. This also replaces a
    // bad file that an older version stored.
    let cached = || std::fs::read(&path).ok().filter(|b| valid(b));
    if is_young(&path, max_age)
        && !force
        && let Some(b) = cached()
    {
        return Fetched {
            bytes: Some(b),
            failed: None,
        };
    }
    let failed = match download(agent, url) {
        Ok(bytes) if valid(&bytes) => {
            let _ = write_atomic(&path, &bytes);
            return Fetched {
                bytes: Some(bytes),
                failed: None,
            };
        }
        Ok(bytes) => Failure {
            why: Fail::Invalid,
            bytes: bytes.len(),
        },
        Err(f) => f,
    };
    // The download failed. A valid stale file is better than nothing.
    Fetched {
        bytes: cached(),
        failed: Some(failed),
    }
}

/// Return cached bytes when younger than `max_age`. Else download and store.
/// A body that fails the `valid_body` check is not stored. It counts as a
/// failed download. After a failed download, return stale bytes when they
/// exist and pass the check.
pub fn get(agent: &ureq::Agent, url: &str, max_age: Duration) -> Result<Vec<u8>, Failure> {
    get_checked(agent, url, max_age, false, |b| valid_body(url, b, false))
}

/// Like `get`. The bytes must also parse as JSON.
/// With `force`, download again even when the cached file is young.
pub fn get_json(
    agent: &ureq::Agent,
    url: &str,
    max_age: Duration,
    force: bool,
) -> Option<serde_json::Value> {
    get_json_why(agent, url, max_age, force).ok()
}

/// Like `get_json`, with the reason when no file came.
pub fn get_json_why(
    agent: &ureq::Agent,
    url: &str,
    max_age: Duration,
    force: bool,
) -> Result<serde_json::Value, Failure> {
    let bytes = get_checked(agent, url, max_age, force, |b| valid_body(url, b, true))?;
    serde_json::from_slice(&bytes).map_err(|_| Failure {
        why: Fail::Invalid,
        bytes: bytes.len(),
    })
}

/// Like `get_json`, for a question that needs a real answer: `None` when the download failed, also
/// when an old file is there. A body that `ok` refuses is no answer. It is not stored, and a stored
/// one does not count.
pub fn get_answer(
    agent: &ureq::Agent,
    url: &str,
    max_age: Duration,
    ok: impl Fn(&serde_json::Value) -> bool,
) -> Option<serde_json::Value> {
    answer_in(&dir(), agent, url, max_age, ok)
}

/// `get_answer` with the cache folder as an argument.
fn answer_in(
    folder: &Path,
    agent: &ureq::Agent,
    url: &str,
    max_age: Duration,
    ok: impl Fn(&serde_json::Value) -> bool,
) -> Option<serde_json::Value> {
    let got = get_in(folder, agent, url, max_age, false, |b| {
        serde_json::from_slice(b).is_ok_and(|v| ok(&v))
    });
    if let Some(f) = &got.failed {
        log_failure(url, f);
        return None;
    }
    serde_json::from_slice(&got.bytes?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suggest::testkit::temp_dir;

    #[test]
    fn the_user_agent_names_the_public_repo() {
        // PRIVACY.md says that each request carries the address of the project.
        assert_eq!(
            user_agent(),
            format!("Hexsight/0.1 (+https://github.com/{})", crate::update::REPO)
        );
    }

    fn legacy_folder(base: &Path) -> PathBuf {
        let old = base.join(LEGACY_NAME);
        std::fs::create_dir_all(old.join("cache")).unwrap();
        std::fs::write(old.join("settings.json"), "{\"language\":\"tr\"}").unwrap();
        std::fs::write(old.join("history.json"), "[]").unwrap();
        std::fs::write(old.join("cache").join("a.json"), "{}").unwrap();
        old
    }

    #[test]
    fn the_legacy_folder_moves_to_the_new_name() {
        let base = temp_dir("cache-move");
        let old = legacy_folder(&base);
        assert_eq!(migrate_legacy_dir(&base), Migration::Moved);
        assert!(!old.exists());
        let new = base.join(APP_NAME);
        assert_eq!(
            std::fs::read_to_string(new.join("settings.json")).unwrap(),
            "{\"language\":\"tr\"}"
        );
        assert!(new.join("history.json").is_file() && new.join("cache").join("a.json").is_file());
        // The second start finds the new folder and does nothing.
        assert_eq!(migrate_legacy_dir(&base), Migration::None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_existing_new_folder_or_no_legacy_folder_means_no_move() {
        let base = temp_dir("cache-none");
        assert_eq!(migrate_legacy_dir(&base), Migration::None);
        let old = legacy_folder(&base);
        // A new folder with a settings file is the real one: nothing moves, nothing is replaced.
        std::fs::create_dir_all(base.join(APP_NAME)).unwrap();
        std::fs::write(
            base.join(APP_NAME).join("settings.json"),
            "{\"language\":\"en\"}",
        )
        .unwrap();
        assert_eq!(migrate_legacy_dir(&base), Migration::None);
        assert!(old.join("settings.json").is_file());
        assert!(!base.join(APP_NAME).join("history.json").exists());
        assert_eq!(
            std::fs::read_to_string(base.join(APP_NAME).join("settings.json")).unwrap(),
            "{\"language\":\"en\"}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_new_folder_without_settings_and_history_gets_the_missing_files_only() {
        let base = temp_dir("cache-empty-new");
        let old = legacy_folder(&base);
        // The new folder exists with a cache file only (for example from a run before the first start).
        let new = base.join(APP_NAME);
        std::fs::create_dir_all(new.join("cache")).unwrap();
        std::fs::write(new.join("cache").join("a.json"), "{\"fresh\":true}").unwrap();
        assert_eq!(migrate_legacy_dir(&base), Migration::Copied);
        assert_eq!(
            std::fs::read_to_string(new.join("settings.json")).unwrap(),
            "{\"language\":\"tr\"}"
        );
        assert!(new.join("history.json").is_file());
        // The old folder stays, and a file of the new folder is not replaced.
        assert!(old.join("settings.json").is_file());
        assert_eq!(
            std::fs::read_to_string(new.join("cache").join("a.json")).unwrap(),
            "{\"fresh\":true}"
        );
        // The next start finds the settings and does nothing.
        assert_eq!(migrate_legacy_dir(&base), Migration::None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_rename_copies_the_files_and_keeps_the_old_folder() {
        use std::os::windows::fs::OpenOptionsExt;
        let base = temp_dir("cache-copy");
        let old = legacy_folder(&base);
        // An open handle with no sharing blocks the rename of the folder, as the old app would.
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(old.join("history.json"))
            .unwrap();
        assert_eq!(migrate_legacy_dir(&base), Migration::Copied);
        let new = base.join(APP_NAME);
        assert!(old.join("settings.json").is_file());
        assert_eq!(
            std::fs::read_to_string(new.join("settings.json")).unwrap(),
            "{\"language\":\"tr\"}"
        );
        assert!(new.join("cache").join("a.json").is_file());
        drop(lock);
        let _ = std::fs::remove_dir_all(&base);
    }

    // ---- Portable mode.

    #[test]
    fn a_marker_and_a_writable_folder_put_the_data_next_to_the_exe() {
        let exe = Path::new(r"D:\Games\Hexsight");
        let (path, place) = choose_data_dir(
            Some(exe),
            true,
            |_| true,
            Some(Path::new(r"C:\Profile\AppData\Local")),
            Path::new(r"C:\Temp"),
        );
        assert_eq!(path, exe.join("Hexsight-data"));
        assert_eq!(place, Place::Portable);
        assert!(place.portable());
    }

    #[test]
    fn a_marker_and_a_folder_that_is_not_writable_fall_back_to_localappdata() {
        let local = Path::new(r"C:\Profile\AppData\Local");
        let mut checked = None;
        let writable = |d: &Path| {
            checked = Some(d.to_path_buf());
            false
        };
        let (path, place) = choose_data_dir(
            Some(Path::new(r"C:\Program Files\Hexsight")),
            true,
            writable,
            Some(local),
            Path::new(r"C:\Temp"),
        );
        assert_eq!(path, local.join("Hexsight"));
        assert_eq!(place, Place::PortableFallback);
        assert!(place.portable());
        // The check ran on the portable folder, not on the exe folder.
        assert_eq!(
            checked,
            Some(PathBuf::from(r"C:\Program Files\Hexsight\Hexsight-data"))
        );
    }

    #[test]
    fn no_marker_keeps_the_data_in_localappdata_and_checks_nothing() {
        let local = Path::new(r"C:\Profile\AppData\Local");
        let (path, place) = choose_data_dir(
            Some(Path::new(r"D:\Games\Hexsight")),
            false,
            |_| panic!("no check without the marker"),
            Some(local),
            Path::new(r"C:\Temp"),
        );
        assert_eq!(path, local.join("Hexsight"));
        assert_eq!(place, Place::Local);
        assert!(!place.portable());
        // No exe folder (current_exe failed) is the same as no marker.
        assert_eq!(
            choose_data_dir(None, false, |_| true, Some(local), Path::new(r"C:\Temp")),
            (local.join("Hexsight"), Place::Local)
        );
    }

    #[test]
    fn no_localappdata_means_the_temp_folder_unless_the_portable_folder_works() {
        let temp = Path::new(r"C:\Temp");
        let exe = Path::new(r"E:\Hexsight");
        assert_eq!(
            choose_data_dir(Some(exe), false, |_| true, None, temp),
            (temp.join("Hexsight"), Place::Local)
        );
        assert_eq!(
            choose_data_dir(Some(exe), true, |_| true, None, temp),
            (exe.join("Hexsight-data"), Place::Portable)
        );
        assert_eq!(
            choose_data_dir(Some(exe), true, |_| false, None, temp),
            (temp.join("Hexsight"), Place::PortableFallback)
        );
    }

    #[test]
    fn a_new_folder_is_writable_and_a_folder_under_a_file_is_not() {
        let base = temp_dir("cache-write");
        let d = base.join("stick").join("Hexsight-data");
        assert!(can_write(&d));
        assert!(d.is_dir());
        // The check leaves no file behind.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        // A file with the name of a folder in the path blocks the folder.
        std::fs::write(base.join("file"), "x").unwrap();
        assert!(!can_write(&base.join("file").join("Hexsight-data")));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_old_probe_file_or_folder_does_not_block_the_check() {
        let base = temp_dir("cache-old-probe");
        let d = base.join("Hexsight-data");
        // A probe folder from an older version.
        std::fs::create_dir_all(d.join(".write-test")).unwrap();
        assert!(can_write(&d));
        // The check leaves only the old entry.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_panic_hook_gets_the_chosen_folder_without_a_new_choice() {
        // After the choice, the hook gets the same folder as everyone else.
        let _ = place();
        assert_eq!(chosen_app_dir(), Some(app_dir()));
    }

    #[test]
    fn the_test_exe_in_the_target_folder_has_no_marker() {
        // A debug or release exe in the cargo target folder runs in the normal mode,
        // so the test hooks that set LOCALAPPDATA keep working.
        let exe = std::env::current_exe().unwrap();
        assert!(!exe.parent().unwrap().join(PORTABLE_MARKER).exists());
        assert_eq!(place(), Place::Local);
    }

    const HTML: &[u8] = b"<!DOCTYPE html><html><body>Login</body></html>";
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn json_url_needs_a_json_body() {
        let url = "https://example.test/v1/items.json";
        assert!(valid_body(url, br#"[{"id":1}]"#, false));
        assert!(!valid_body(url, HTML, false));
        assert!(!valid_body(url, b"", false));
        // A download that stopped early is not JSON.
        assert!(!valid_body(url, br#"[{"id":1},"#, false));
    }

    #[test]
    fn json_flag_forces_the_json_check() {
        let url = "https://example.test/mayham/16.20/augments_tr_tr";
        assert!(valid_body(url, br#"{"1":{}}"#, true));
        assert!(!valid_body(url, HTML, true));
        // Without the flag, this URL names a plain file.
        assert!(valid_body(url, br#"{"1":{}}"#, false));
        assert!(!valid_body(url, HTML, false));
    }

    #[test]
    fn png_url_needs_the_png_signature() {
        let url = "https://example.test/icons/a.png";
        assert!(valid_body(url, PNG, false));
        assert!(!valid_body(url, HTML, false));
        assert!(!valid_body(url, b"\x89PNG", false));
        assert!(!valid_body(url, b"", false));
    }

    #[test]
    fn jpeg_url_needs_the_jpeg_signature() {
        for url in [
            "https://example.test/a.jpg",
            "https://example.test/a.jpeg",
            "https://example.test/A.JPG",
        ] {
            assert!(valid_body(url, &[0xFF, 0xD8, 0xFF, 0xE0], false));
            assert!(!valid_body(url, HTML, false));
            assert!(!valid_body(url, PNG, false));
            assert!(!valid_body(url, b"", false));
        }
    }

    #[test]
    fn other_url_needs_a_body_that_is_not_html() {
        let url = "https://example.test/data.bin";
        assert!(valid_body(url, b"abc", false));
        assert!(!valid_body(url, b"", false));
        assert!(!valid_body(url, HTML, false));
    }

    // ---- Downloads and the cache folder. A temp folder stands in for the real one.

    const DETAILS: &[u8] =
        br#"{"augments":{"all":[{"id":3036,"tier":"S","sampleCount":900,"winRate":0.6}]}}"#;

    /// The URL of a champion file on a local port that nothing listens on: the network is down.
    fn offline_url() -> String {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        format!("http://127.0.0.1:{port}/stats/all/champion-details/74.json")
    }

    /// A local server that answers one request with `body` and status 200.
    fn serve_once(body: &'static [u8]) -> String {
        serve_status(200, body)
    }

    /// A local server that answers one request with `body` and this HTTP status.
    fn serve_status(status: u16, body: &'static [u8]) -> String {
        serve_part(status, body, body.len())
    }

    /// Like `serve_status`, but the connection drops after the first `sent` bytes of the body.
    fn serve_part(status: u16, body: &'static [u8], sent: usize) -> String {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
            }
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(&body[..sent]);
        });
        format!("http://127.0.0.1:{port}/stats/all/champion-details/74.json")
    }

    fn json_ok(url: &str) -> impl Fn(&[u8]) -> bool + '_ {
        move |b| valid_body(url, b, true)
    }

    /// Make the cached file of `url` older than the stats age (6 hours).
    fn make_stale(folder: &Path, url: &str) {
        let f = std::fs::File::options()
            .write(true)
            .open(folder.join(key(url)))
            .unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(7 * 3600))
            .unwrap();
    }

    const STATS_AGE: Duration = Duration::from_secs(6 * 3600);

    #[test]
    fn a_saved_file_answers_at_any_age_and_a_broken_one_does_not() {
        let folder = temp_dir("cache-saved");
        let url = offline_url();
        let young = || saved_json_in(&folder, &url, STATS_AGE).map(|f| f.1);
        assert_eq!(young(), None);
        std::fs::write(folder.join(key(&url)), DETAILS).unwrap();
        assert_eq!(young(), Some(true));
        make_stale(&folder, &url);
        assert_eq!(young(), Some(false));
        // A file that a power cut left empty or half written.
        for bad in [&b""[..], &DETAILS[..40]] {
            std::fs::write(folder.join(key(&url)), bad).unwrap();
            assert_eq!(young(), None);
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn only_the_forced_call_tries_the_network_for_a_fresh_file() {
        let folder = temp_dir("cache-force-scope");
        let url = offline_url();
        std::fs::write(folder.join(key(&url)), DETAILS).unwrap();
        let agent = web_agent();
        // A normal call answers from the fresh file and starts no download.
        let normal = get_in(&folder, &agent, &url, STATS_AGE, false, json_ok(&url));
        assert!(normal.failed.is_none());
        assert_eq!(normal.bytes.as_deref(), Some(DETAILS));
        // A forced call tries the download. It fails here, and the file still answers.
        let forced = get_in(&folder, &agent, &url, STATS_AGE, true, json_ok(&url));
        assert!(forced.failed.is_some());
        assert_eq!(forced.bytes.as_deref(), Some(DETAILS));
        // The next normal call is not affected: nothing global remembers the force.
        let after = get_in(&folder, &agent, &url, STATS_AGE, false, json_ok(&url));
        assert!(after.failed.is_none());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_old_answer_never_hides_a_failed_check() {
        let folder = temp_dir("cache-answer-stale");
        let ask = |url: &str| {
            answer_in(
                &folder,
                &web_agent(),
                url,
                STATS_AGE,
                crate::update::is_release,
            )
        };
        let url = offline_url();
        std::fs::write(folder.join(key(&url)), br#"{"tag_name":"v0.1.0"}"#).unwrap();
        // The answer of today needs no request.
        assert_eq!(ask(&url).unwrap()["tag_name"], "v0.1.0");
        // An older one does not stand in for the request that failed.
        make_stale(&folder, &url);
        assert_eq!(ask(&url), None);
        // JSON that is no release is no answer, and it does not stay as the answer of today.
        let url = serve_once(br#"{"message":"API rate limit exceeded"}"#);
        assert_eq!(ask(&url), None);
        assert!(!folder.join(key(&url)).exists());
        // A real answer is stored.
        let url = serve_once(br#"{"tag_name":"v9.0.0"}"#);
        assert_eq!(ask(&url).unwrap()["tag_name"], "v9.0.0");
        assert_eq!(ask(&url).unwrap()["tag_name"], "v9.0.0");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn no_file_and_no_network_give_nothing() {
        // The first look at a champion in a new patch while the network is down.
        // `fetch_loop` then marks the champion for a new try, and the window says it tries again.
        let folder = temp_dir("cache-missing-offline");
        let url = offline_url();
        let got = get_in(&folder, &web_agent(), &url, STATS_AGE, false, json_ok(&url));
        assert_eq!(got.bytes, None);
        assert_eq!(
            got.failed,
            Some(Failure {
                why: Fail::Network,
                bytes: 0
            })
        );
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_download_fills_the_cache_and_the_next_call_needs_no_network() {
        let folder = temp_dir("cache-download");
        let url = serve_once(DETAILS);
        let agent = web_agent();
        assert_eq!(
            get_in(&folder, &agent, &url, STATS_AGE, false, json_ok(&url))
                .bytes
                .as_deref(),
            Some(DETAILS)
        );
        // The server answered once and is gone. The fresh file answers now.
        assert_eq!(
            get_in(&folder, &agent, &url, STATS_AGE, false, json_ok(&url))
                .bytes
                .as_deref(),
            Some(DETAILS)
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_fresh_file_and_no_network_give_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        // Another program (a virus scan, a script) holds the file with no sharing.
        // The valid, fresh file then gives nothing, as a missing file would.
        let folder = temp_dir("cache-locked-offline");
        let url = offline_url();
        let path = folder.join(key(&url));
        std::fs::write(&path, DETAILS).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert_eq!(
            get_in(&folder, &web_agent(), &url, STATS_AGE, false, json_ok(&url)).bytes,
            None
        );
        drop(lock);
        assert_eq!(
            get_in(&folder, &web_agent(), &url, STATS_AGE, false, json_ok(&url))
                .bytes
                .as_deref(),
            Some(DETAILS)
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(windows)]
    #[test]
    fn a_blocked_rename_keeps_the_old_file_but_returns_the_download() {
        use std::os::windows::fs::OpenOptionsExt;
        // A second writer or reader holds the cached file without delete sharing.
        // The new download still answers, but the file on disk keeps the old bytes
        // and the old time. The time of a cache file is no proof of what the app got.
        const OLD: &[u8] = br#"{"augments":{"all":[]}}"#;
        let folder = temp_dir("cache-rename-blocked");
        let url = serve_once(DETAILS);
        let path = folder.join(key(&url));
        std::fs::write(&path, OLD).unwrap();
        make_stale(&folder, &url);
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        let reader = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert_eq!(
            get_in(&folder, &web_agent(), &url, STATS_AGE, false, json_ok(&url))
                .bytes
                .as_deref(),
            Some(DETAILS)
        );
        drop(reader);
        assert_eq!(std::fs::read(&path).unwrap(), OLD);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
        // No temp file stays behind.
        assert!(!path.with_extension("tmp").exists());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_stale_file_answers_and_the_failed_download_is_still_reported() {
        // The data log gets a line also when the old file covers the failure.
        let folder = temp_dir("cache-stale-reported");
        let url = offline_url();
        std::fs::write(folder.join(key(&url)), DETAILS).unwrap();
        make_stale(&folder, &url);
        let got = get_in(&folder, &web_agent(), &url, STATS_AGE, false, json_ok(&url));
        assert_eq!(got.bytes.as_deref(), Some(DETAILS));
        assert_eq!(got.failed.map(|f| f.why), Some(Fail::Network));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_missing_file_on_the_server_is_status_404() {
        let folder = temp_dir("cache-status-404");
        let url = serve_status(404, b"{\"error\":\"not found\"}");
        let got = get_in(&folder, &web_agent(), &url, STATS_AGE, false, json_ok(&url));
        assert_eq!(got.bytes, None);
        assert_eq!(
            got.failed,
            Some(Failure {
                why: Fail::Status(404),
                bytes: 0
            })
        );
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_connection_that_drops_in_the_middle_of_an_icon_stores_nothing() {
        // The first half has the PNG signature, so only the length shows that the file is cut.
        const ICON: &[u8] = b"\x89PNG\r\n\x1a\n0123456789abcdef";
        let folder = temp_dir("cache-cut-icon");
        let png = |b: &[u8]| valid_body("https://example.test/a.png", b, false);
        for sent in [8, 16, ICON.len() - 1] {
            let url = serve_part(200, ICON, sent);
            assert!(png(&ICON[..sent]));
            let got = get_in(&folder, &web_agent(), &url, STATS_AGE, false, png);
            assert_eq!(got.bytes, None, "{sent}");
            assert_eq!(got.failed.map(|f| f.why), Some(Fail::Body), "{sent}");
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "{sent}");
        }
        // The next try gets the whole icon and stores it.
        let url = serve_once(ICON);
        let got = get_in(&folder, &web_agent(), &url, STATS_AGE, false, png);
        assert_eq!(got.bytes.as_deref(), Some(ICON));
        assert_eq!(std::fs::read(folder.join(key(&url))).unwrap(), ICON);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn threads_that_share_an_agent_keep_one_connection_each() {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};
        const THREADS: usize = crate::icons::WORKERS;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.png", listener.local_addr().unwrap());
        let connections = Arc::new(AtomicUsize::new(0));
        let count = connections.clone();
        // A server that keeps each connection open for the next request.
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let (mut req, mut buf) = (Vec::new(), [0u8; 1024]);
                    while let Ok(n @ 1..) = s.read(&mut buf) {
                        req.extend_from_slice(&buf[..n]);
                        if req.ends_with(b"\r\n\r\n") {
                            req.clear();
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                        }
                    }
                });
            }
        });
        let agent = web_agent_for(THREADS);
        let round = Barrier::new(THREADS);
        std::thread::scope(|s| {
            for _ in 0..THREADS {
                s.spawn(|| {
                    for _ in 0..5 {
                        round.wait();
                        let mut r = agent.get(&url).call().unwrap();
                        // All connections are in use at the same time, and then all are idle.
                        round.wait();
                        assert_eq!(r.body_mut().read_to_vec().unwrap(), b"ok");
                    }
                });
            }
        });
        assert_eq!(connections.load(Ordering::SeqCst), THREADS);
    }

    #[test]
    fn an_html_page_with_status_200_is_an_invalid_file_with_its_size() {
        let folder = temp_dir("cache-invalid-body");
        let url = serve_once(HTML);
        let got = get_in(&folder, &web_agent(), &url, STATS_AGE, false, json_ok(&url));
        assert_eq!(got.bytes, None);
        assert_eq!(
            got.failed,
            Some(Failure {
                why: Fail::Invalid,
                bytes: HTML.len()
            })
        );
        // The page is not stored.
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn each_reason_has_a_short_text_for_the_log() {
        let texts: Vec<String> = [
            Fail::Status(503),
            Fail::Timeout,
            Fail::Network,
            Fail::Body,
            Fail::Invalid,
            Fail::Other,
        ]
        .iter()
        .map(|f| f.to_string())
        .collect();
        assert_eq!(
            texts,
            [
                "status 503",
                "timeout",
                "no connection",
                "body cut or too large",
                "not a valid file",
                "client error"
            ]
        );
    }

    // ---- The clean-up of dead files.

    const LIVE: &str = "https://example.test/new/1.json";
    const DEAD: &str = "https://example.test/old/1.json";

    /// The live URL for a file that starts with "{", and `None` for any other file.
    fn live_url(head: &[u8]) -> Option<Vec<String>> {
        head.starts_with(b"{").then(|| vec![LIVE.to_string()])
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        out.sort();
        out
    }

    fn soon() -> SystemTime {
        SystemTime::now() + Duration::from_secs(60)
    }

    #[test]
    fn only_a_known_file_without_a_live_url_is_deleted() {
        let folder = temp_dir("cache-dead");
        std::fs::write(folder.join(key(LIVE)), "{}").unwrap();
        std::fs::write(folder.join(key(DEAD)), "{\"a\":1}").unwrap();
        let mut stay = vec![
            key(LIVE),
            // A kind that `urls` does not know, and an empty file.
            key("https://example.test/list.json"),
            key("https://example.test/empty.json"),
            // Names that `key` does not give to a JSON file.
            key("https://example.test/a.png"),
            "0123456789ABCDEF.json".to_string(),
            "0123456789abcdef.json.tmp".to_string(),
            "settings.json".to_string(),
        ];
        std::fs::write(folder.join(&stay[1]), "[]").unwrap();
        std::fs::write(folder.join(&stay[2]), "").unwrap();
        for name in &stay[3..] {
            std::fs::write(folder.join(name), "{}").unwrap();
        }
        // A folder with the name of a cache file, with a dead file in it.
        let sub = "00000000000000aa.json".to_string();
        std::fs::create_dir(folder.join(&sub)).unwrap();
        std::fs::write(folder.join(&sub).join(key(DEAD)), "{}").unwrap();
        stay.push(sub.clone());
        stay.sort();
        assert_eq!(cleanup_dead(&folder, soon(), live_url), (1, 7));
        assert_eq!(names(&folder), stay);
        assert_eq!(names(&folder.join(&sub)), [key(DEAD)]);
        // The next run has nothing to do.
        assert_eq!(cleanup_dead(&folder, soon(), live_url), (0, 0));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_file_that_is_newer_than_the_index_stays() {
        // Another copy of Hexsight can have a newer index and write files of a version
        // that this copy does not know yet.
        let folder = temp_dir("cache-dead-new");
        let before = SystemTime::now() - Duration::from_secs(60);
        std::fs::write(folder.join(key(DEAD)), "{}").unwrap();
        assert_eq!(cleanup_dead(&folder, before, live_url), (0, 0));
        assert_eq!(names(&folder), [key(DEAD)]);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_missing_folder_deletes_nothing() {
        let base = temp_dir("cache-dead-none");
        assert_eq!(cleanup_dead(&base.join("cache"), soon(), live_url), (0, 0));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn the_clean_up_follows_no_junction() {
        let base = temp_dir("cache-dead-link");
        let (outside, folder) = (base.join("outside"), base.join("cache"));
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(outside.join(key(DEAD)), "{}").unwrap();
        // A junction in the cache folder with the name of a cache file, and a junction in
        // the place of the cache folder. A junction needs no admin rights.
        let (inner, whole) = (folder.join("00000000000000aa.json"), base.join("linked"));
        for link in [&inner, &whole] {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(&outside)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        assert_eq!(cleanup_dead(&folder, soon(), live_url), (0, 0));
        assert_eq!(cleanup_dead(&whole, soon(), live_url), (0, 0));
        assert_eq!(names(&outside), [key(DEAD)]);
        assert_eq!(names(&folder), ["00000000000000aa.json"]);
        // `remove_dir` removes a junction and not its target.
        std::fs::remove_dir(&inner).unwrap();
        std::fs::remove_dir(&whole).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_dead_file_does_not_stop_the_clean_up() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = temp_dir("cache-dead-locked");
        let others = [
            "https://example.test/old/2.json",
            "https://example.test/old/3.json",
        ];
        for url in [DEAD, others[0], others[1]] {
            std::fs::write(folder.join(key(url)), "{}").unwrap();
        }
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(folder.join(key(DEAD)))
            .unwrap();
        assert_eq!(cleanup_dead(&folder, soon(), live_url), (2, 4));
        drop(lock);
        // The next run gets it.
        assert_eq!(cleanup_dead(&folder, soon(), live_url), (1, 2));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
