// SPDX-License-Identifier: GPL-3.0-or-later
//! The mod's updates, for the menu's Updates tab: the release notes of the installed version
//! and the older ones (this mod's own `CHANGELOG.md`, built in), and those of newer versions
//! from the GitHub releases page, asked once per game session in the background. Nothing is
//! downloaded or installed: the player opens the releases page.
//!
//! The request to GitHub carries no personal data: a generic client name, no identifier.

use std::sync::{Arc, Mutex};

/// The project's releases, opened by the menu.
pub const RELEASES_PAGE: &str =
    "https://github.com/Lavagnou/vicecity-uncrashed-bridge-mod/releases";
/// GitHub's API host and the releases list (newest first).
const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/Lavagnou/vicecity-uncrashed-bridge-mod/releases?per_page=20";
/// The client name sent to GitHub (its API refuses requests without one).
const USER_AGENT: &str = "vicecity-uncrashed-bridge-mod";
/// The release notes built into the mod.
pub const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

/// A version number (major, minor, patch).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// `"0.3.0"` or `"v0.3.0"` (anything after the patch number, as `-rc1`, is ignored).
    #[must_use]
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
        let mut parts = s.splitn(3, '.');
        let num = |p: Option<&str>| -> Option<u64> {
            let digits: String = p?.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        };
        Some(Version(
            num(parts.next())?,
            num(parts.next())?,
            num(parts.next())?,
        ))
    }

    /// The mod's own version.
    #[must_use]
    pub fn installed() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate's version is x.y.z")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// One line of release notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// A section title.
    Heading(String),
    /// A point, with its bold lead-in if it has one.
    Bullet { title: Option<String>, text: String },
    /// A paragraph.
    Text(String),
}

/// One version's notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// `YYYY-MM-DD`, empty if unknown.
    pub date: String,
    pub lines: Vec<Line>,
}

/// Markdown without its marks: links keep their text, `**`, `__` and backticks go.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        match (after.find("]("), after.find(')')) {
            (Some(close), Some(end)) if close < end => {
                out.push_str(&rest[..open]);
                out.push_str(&after[..close]);
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.replace("**", "").replace("__", "").replace('`', "")
}

/// A point: its bold lead-in (`**Title**: text`) and the rest.
fn bullet(text: &str) -> Line {
    let text = text.trim();
    if let Some(after) = text.strip_prefix("**")
        && let Some(end) = after.find("**")
    {
        let title = plain(after[..end].trim().trim_end_matches(':'));
        let rest = after[end + 2..].trim_start();
        let rest = rest.strip_prefix(':').unwrap_or(rest).trim();
        return Line::Bullet {
            title: Some(title),
            text: plain(rest),
        };
    }
    Line::Bullet {
        title: None,
        text: plain(text),
    }
}

/// Release notes as lines: `#` titles, `-` or `*` points (their indented continuation joined),
/// paragraphs. Quotes (`>`) read as paragraphs.
#[must_use]
pub fn parse_notes(markdown: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    // the point or paragraph being read: (is a point, text)
    let mut open: Option<(bool, String)> = None;
    let flush = |open: &mut Option<(bool, String)>, lines: &mut Vec<Line>| {
        if let Some((is_point, text)) = open.take() {
            lines.push(if is_point {
                bullet(&text)
            } else {
                Line::Text(plain(text.trim()))
            });
        }
    };
    for raw in markdown.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            flush(&mut open, &mut lines);
        } else if let Some(title) = trimmed.strip_prefix('#') {
            flush(&mut open, &mut lines);
            lines.push(Line::Heading(plain(title.trim_start_matches('#').trim())));
        } else if let Some(point) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            flush(&mut open, &mut lines);
            open = Some((true, point.to_string()));
        } else {
            let text = trimmed.trim_start_matches('>').trim_start();
            match open.as_mut() {
                Some((_, t)) => {
                    t.push(' ');
                    t.push_str(text);
                }
                None => open = Some((false, text.to_string())),
            }
        }
    }
    flush(&mut open, &mut lines);
    lines
}

/// The versions of a changelog: its `## x.y.z — date` sections, in its order.
#[must_use]
pub fn changelog_releases(markdown: &str) -> Vec<Release> {
    let mut out = Vec::new();
    let mut current: Option<(Version, String, String)> = None;
    let finish = |c: Option<(Version, String, String)>, out: &mut Vec<Release>| {
        if let Some((version, date, body)) = c {
            out.push(Release {
                version,
                date,
                lines: parse_notes(&body),
            });
        }
    };
    for line in markdown.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            finish(current.take(), &mut out);
            let mut parts = title.splitn(2, ['—', '-']);
            let version = parts.next().and_then(Version::parse);
            let date: String = parts
                .next()
                .map(str::trim)
                .filter(|d| d.len() >= 10 && d.as_bytes()[..4].iter().all(u8::is_ascii_digit))
                .map(|d| d[..10].to_string())
                .unwrap_or_default();
            current = version.map(|v| (v, date, String::new()));
        } else if let Some((_, _, body)) = current.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    finish(current, &mut out);
    out
}

#[derive(serde::Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// The published releases of GitHub's list (drafts and pre-releases left out); `None` if the
/// answer is not a releases list.
#[must_use]
pub fn github_releases(json: &str) -> Option<Vec<Release>> {
    let list: Vec<GitHubRelease> = serde_json::from_str(json).ok()?;
    Some(
        list.into_iter()
            .filter(|r| !r.draft && !r.prerelease)
            .filter_map(|r| {
                Some(Release {
                    version: Version::parse(&r.tag_name)?,
                    date: r
                        .published_at
                        .as_deref()
                        .and_then(|d| d.get(..10))
                        .unwrap_or_default()
                        .to_string(),
                    lines: parse_notes(r.body.as_deref().unwrap_or_default()),
                })
            })
            .collect(),
    )
}

/// What the Updates tab lists, newest first: the releases newer than the installed version
/// (GitHub's notes), then the installed one and the older ones (the built-in changelog).
#[must_use]
pub fn listed(installed: Version, built_in: &[Release], online: &[Release]) -> Vec<Release> {
    let mut out: Vec<Release> = online
        .iter()
        .filter(|r| r.version > installed)
        .cloned()
        .collect();
    out.extend(built_in.iter().filter(|r| r.version <= installed).cloned());
    out.sort_by_key(|r| std::cmp::Reverse(r.version));
    out.dedup_by(|a, b| a.version == b.version);
    out
}

/// Where the check stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Asking GitHub.
    Checking,
    /// GitHub could not be reached (offline, refused): only the built-in notes show.
    Unreachable,
    /// Asked: the newest version published, if newer than the installed one.
    Checked { newer: Option<Version> },
}

/// The Updates tab's data.
#[derive(Clone, Debug)]
pub struct UpdatesView {
    pub installed: Version,
    pub status: Status,
    /// Newest first.
    pub releases: Arc<Vec<Release>>,
}

impl UpdatesView {
    /// A newer version, if one is published.
    #[must_use]
    pub fn newer(&self) -> Option<Version> {
        match self.status {
            Status::Checked { newer } => newer,
            _ => None,
        }
    }
}

/// The background check and its result.
pub struct Updates {
    /// The thread's answer: `Some(Ok(json))` or `Some(Err(()))` once it is done.
    answer: Arc<Mutex<Option<Result<String, ()>>>>,
    view: UpdatesView,
}

impl Default for Updates {
    fn default() -> Self {
        Self::new()
    }
}

impl Updates {
    /// The built-in notes; nothing asked yet.
    #[must_use]
    pub fn new() -> Updates {
        let installed = Version::installed();
        Updates {
            answer: Arc::new(Mutex::new(None)),
            view: UpdatesView {
                installed,
                status: Status::Checking,
                releases: Arc::new(listed(installed, &changelog_releases(CHANGELOG), &[])),
            },
        }
    }

    /// Asks GitHub in the background (once per session).
    pub fn start(&self) {
        let answer = Arc::clone(&self.answer);
        let spawned = std::thread::Builder::new()
            .name("ucb-update-check".into())
            .spawn(move || {
                let got = fetch(API_HOST, API_PATH).ok_or(());
                *answer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(got);
            });
        if spawned.is_err() {
            *self
                .answer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Err(()));
        }
    }

    /// Takes the answer once it is there (never waits); the view for the menu.
    pub fn view(&mut self) -> &UpdatesView {
        if self.view.status == Status::Checking
            && let Ok(mut a) = self.answer.try_lock()
            && let Some(got) = a.take()
        {
            self.view.status = match got.ok().as_deref().and_then(github_releases) {
                Some(online) => {
                    let installed = self.view.installed;
                    let newer = online
                        .iter()
                        .map(|r| r.version)
                        .filter(|v| *v > installed)
                        .max();
                    self.view.releases =
                        Arc::new(listed(installed, &changelog_releases(CHANGELOG), &online));
                    tracing::info!(
                        "updates: {}",
                        newer.map_or_else(
                            || format!("{installed} is the latest version"),
                            |v| format!("{v} is available ({installed} installed)")
                        )
                    );
                    Status::Checked { newer }
                }
                None => {
                    tracing::info!("updates: GitHub not reached, built-in notes only");
                    Status::Unreachable
                }
            };
        }
        &self.view
    }
}

/// Opens the releases page in the player's browser (on its own thread: the shell may take a
/// moment).
pub fn open_releases_page() {
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new()
            .name("ucb-open-releases".into())
            .spawn(|| {
                use windows_sys::Win32::UI::Shell::ShellExecuteW;
                use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
                let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
                let (verb, url) = (wide("open"), wide(RELEASES_PAGE));
                // SAFETY: zero-terminated strings alive for the call; no parent window.
                unsafe {
                    ShellExecuteW(
                        std::ptr::null_mut(),
                        verb.as_ptr(),
                        url.as_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        SW_SHOWNORMAL,
                    );
                }
            });
    }
}

/// Bytes of an answer read at most.
const MAX_ANSWER: usize = 2 << 20;

/// `GET https://host/path` through Windows' own HTTP client; the body if the status is 200.
#[cfg(windows)]
fn fetch(host: &str, path: &str) -> Option<String> {
    use windows_sys::Win32::Networking::WinHttp::{
        INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    };
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    /// Closes a WinHTTP handle when dropped.
    struct Handle(*mut std::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: a handle WinHTTP returned, closed once.
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }
    let agent = wide(USER_AGENT);
    let host = wide(host);
    let (verb, path) = (wide("GET"), wide(path));
    let headers = wide("Accept: application/vnd.github+json\r\n");
    // SAFETY: WinHTTP's calls in their documented order, zero-terminated strings alive for each
    // call, handles closed by `Handle` (request, then connection, then session).
    unsafe {
        let session = Handle(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session.0, 5_000, 5_000, 10_000, 10_000);
        let connection = Handle(WinHttpConnect(
            session.0,
            host.as_ptr(),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connection.0.is_null() {
            return None;
        }
        let request = Handle(WinHttpOpenRequest(
            connection.0,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null()
            || WinHttpSendRequest(
                request.0,
                headers.as_ptr(),
                u32::MAX,
                std::ptr::null(),
                0,
                0,
                0,
            ) == 0
            || WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0
        {
            return None;
        }
        let mut status = 0u32;
        let mut size = 4u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&raw mut status).cast(),
            &raw mut size,
            std::ptr::null_mut(),
        ) == 0
            || status != 200
        {
            tracing::info!("updates: GitHub answered {status}");
            return None;
        }
        let mut body = Vec::new();
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            let mut read = 0u32;
            if WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &raw mut read,
            ) == 0
            {
                return None;
            }
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
            if body.len() > MAX_ANSWER {
                return None;
            }
        }
        String::from_utf8(body).ok()
    }
}

#[cfg(not(windows))]
fn fetch(_: &str, _: &str) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_order() {
        assert_eq!(Version::parse("v0.3.0"), Some(Version(0, 3, 0)));
        assert_eq!(Version::parse(" 1.10.2-rc1 "), Some(Version(1, 10, 2)));
        assert_eq!(Version::parse("0.3"), None);
        assert_eq!(Version::parse("latest"), None);
        assert!(Version(0, 10, 0) > Version(0, 9, 9));
        assert_eq!(Version(0, 2, 0).to_string(), "0.2.0");
        assert_eq!(Version::installed().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn notes_read_as_titles_points_and_paragraphs() {
        let md = "### What's in it\n\n- **Drone races**: fly the race drone\n  with Uncrashed's physics.\n- A plain point with `code` and a [link](https://example.com).\n\n> **Vibe-coded** project.\n";
        assert_eq!(
            parse_notes(md),
            vec![
                Line::Heading("What's in it".into()),
                Line::Bullet {
                    title: Some("Drone races".into()),
                    text: "fly the race drone with Uncrashed's physics.".into()
                },
                Line::Bullet {
                    title: None,
                    text: "A plain point with code and a link.".into()
                },
                Line::Text("Vibe-coded project.".into()),
            ]
        );
    }

    /// The built-in changelog holds the installed version's notes, dated.
    #[test]
    fn built_in_changelog_has_the_installed_version() {
        let releases = changelog_releases(CHANGELOG);
        let installed = releases
            .iter()
            .find(|r| r.version == Version::installed())
            .expect("CHANGELOG.md has a section for the crate's version");
        assert!(!installed.lines.is_empty());
        assert!(releases.iter().any(|r| r.version == Version(0, 1, 0)));
        assert!(
            releases.windows(2).all(|w| w[0].version > w[1].version),
            "newest first"
        );
    }

    #[test]
    fn changelog_sections_and_dates() {
        let md = "# Changelog\n\n## 0.3.0 — unreleased\n\n- **New**: thing\n\n## 0.2.0 — 2026-12-12\n\n- Old thing\n";
        let r = changelog_releases(md);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].version, r[0].date.as_str()), (Version(0, 3, 0), ""));
        assert_eq!(
            (r[1].version, r[1].date.as_str()),
            (Version(0, 2, 0), "2026-12-12")
        );
        assert_eq!(
            r[1].lines,
            vec![Line::Bullet {
                title: None,
                text: "Old thing".into()
            }]
        );
    }

    #[test]
    fn github_list_without_drafts_and_pre_releases() {
        let json = r#"[
            {"tag_name":"v0.4.0","published_at":"2027-03-01T10:00:00Z","body":"- draft","draft":true,"prerelease":false},
            {"tag_name":"v0.3.1-rc1","published_at":"2027-02-01T10:00:00Z","body":"- rc","draft":false,"prerelease":true},
            {"tag_name":"v0.3.0","published_at":"2027-01-20T10:00:00Z","body":"- **Races**: yes\r\n- \"quoted\" é","draft":false,"prerelease":false,"assets":[]},
            {"tag_name":"nightly","published_at":null,"body":null,"draft":false,"prerelease":false}
        ]"#;
        let r = github_releases(json).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].version, Version(0, 3, 0));
        assert_eq!(r[0].date, "2027-01-20");
        assert_eq!(r[0].lines.len(), 2);
        assert_eq!(
            r[0].lines[1],
            Line::Bullet {
                title: None,
                text: "\"quoted\" é".into()
            }
        );
        assert!(github_releases(r#"{"message":"API rate limit exceeded"}"#).is_none());
    }

    /// Newer versions from GitHub, the installed one and older from the built-in notes.
    #[test]
    fn listed_newest_first() {
        let r = |v: Version, tag: &str| Release {
            version: v,
            date: String::new(),
            lines: vec![Line::Text(tag.into())],
        };
        let built_in = [r(Version(0, 2, 0), "local"), r(Version(0, 1, 0), "local")];
        let online = [
            r(Version(0, 3, 0), "online"),
            r(Version(0, 2, 0), "online"),
            r(Version(0, 1, 0), "online"),
        ];
        let l = listed(Version(0, 2, 0), &built_in, &online);
        let shown: Vec<(Version, String)> = l
            .iter()
            .map(|x| (x.version, format!("{:?}", x.lines[0])))
            .collect();
        assert_eq!(shown.len(), 3);
        assert_eq!(shown[0].0, Version(0, 3, 0));
        assert!(shown[0].1.contains("online"));
        assert!(shown[1].1.contains("local"), "the installed one: built in");
        assert_eq!(listed(Version(0, 2, 0), &built_in, &[]).len(), 2, "offline");
    }

    #[test]
    fn view_takes_the_answer_once() {
        let mut u = Updates::new();
        assert_eq!(u.view().status, Status::Checking);
        let next = Version(u.view().installed.0, u.view().installed.1 + 1, 0);
        let json = format!(
            r#"[{{"tag_name":"v{next}","published_at":"2027-01-20T00:00:00Z","body":"- **New**: x","draft":false,"prerelease":false}}]"#
        );
        *u.answer.lock().unwrap() = Some(Ok(json));
        assert_eq!(u.view().status, Status::Checked { newer: Some(next) });
        assert_eq!(u.view().newer(), Some(next));
        assert_eq!(u.view().releases[0].version, next);
        let mut offline = Updates::new();
        *offline.answer.lock().unwrap() = Some(Err(()));
        assert_eq!(offline.view().status, Status::Unreachable);
        assert_eq!(offline.view().newer(), None);
    }

    /// The real releases list (network): run with `--ignored`.
    #[test]
    #[ignore = "asks GitHub"]
    fn live_releases_list() {
        let json = fetch(API_HOST, API_PATH).expect("GitHub reached");
        let r = github_releases(&json).expect("a releases list");
        assert!(r.iter().any(|x| x.version == Version(0, 1, 0)), "{r:?}");
    }
}
