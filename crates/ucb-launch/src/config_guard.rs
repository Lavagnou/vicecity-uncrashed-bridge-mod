// SPDX-License-Identifier: GPL-3.0-or-later
//! Protection of the player's settings: Unreal saves the bridge's launch resolution and window
//! mode (`-ResX=320 -ResY=180 -windowed`) into `GameUserSettings.ini`. The client records the
//! player's display settings before launch and restores them after Uncrashed closes;
//! a backup on disk lets them be restored at the next launch if the client was killed.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

const SECTION: &str = "[/Script/Engine.GameUserSettings]";
/// Display settings that launching the bridge changes.
pub const DISPLAY_KEYS: [&str; 9] = [
    "ResolutionSizeX",
    "ResolutionSizeY",
    "LastUserConfirmedResolutionSizeX",
    "LastUserConfirmedResolutionSizeY",
    "WindowPosX",
    "WindowPosY",
    "FullscreenMode",
    "LastConfirmedFullscreenMode",
    "PreferredFullscreenMode",
];
const MARKER_HEADER: &str = "ucb-display-v1";

/// The player's `%LOCALAPPDATA%\Uncrashed\Saved`.
pub fn saved_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(r"Uncrashed\Saved"))
}

/// `%APPDATA%\Uncrashed`: where Uncrashed keeps its saves now, one folder per Steam account.
pub fn roaming_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Uncrashed"))
}

/// The player's saves (rates, drones, OSD…): `%APPDATA%\Uncrashed\<SteamID>`, or the old
/// `%LOCALAPPDATA%\Uncrashed\Saved\SaveGames` that Uncrashed migrated from.
pub fn save_games() -> Option<PathBuf> {
    pick_save_games(&roaming_dir()?, &saved_dir()?)
}

/// The most recently used account folder of `roaming` (by its rates save), else `legacy`'s
/// `SaveGames`.
fn pick_save_games(roaming: &Path, legacy: &Path) -> Option<PathBuf> {
    let used = |d: &Path| {
        std::fs::metadata(d.join("CurrentRatesSlot.sav"))
            .or_else(|_| std::fs::metadata(d))
            .and_then(|m| m.modified())
            .ok()
    };
    let account = std::fs::read_dir(roaming)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .max_by_key(|p| used(p));
    account.or_else(|| Some(legacy.join("SaveGames")).filter(|p| p.is_dir()))
}

/// The player's `Drone` folders: the one in use, then Uncrashed's old one if it still exists.
#[must_use]
pub fn drone_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = save_games().map(|s| s.join("Drone")).into_iter().collect();
    if let Some(old) = saved_dir().map(|s| s.join("SaveGames").join("Drone"))
        && old.is_dir()
        && !v.contains(&old)
    {
        v.push(old);
    }
    v
}

/// The player's `GameUserSettings.ini`.
pub fn game_user_settings() -> Option<PathBuf> {
    saved_dir().map(|d| d.join(r"Config\WindowsNoEditor\GameUserSettings.ini"))
}

type Saved = Vec<(String, Option<String>)>;

/// Values of the `DISPLAY_KEYS` in the settings section (`None`: key missing).
fn read_keys(text: &str) -> Saved {
    let mut in_section = false;
    let mut found: BTreeMap<&str, String> = BTreeMap::new();
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_section = l == SECTION;
        } else if in_section
            && let Some((k, v)) = l.split_once('=')
            && DISPLAY_KEYS.contains(&k)
        {
            found.insert(k, v.to_owned());
        }
    }
    DISPLAY_KEYS
        .iter()
        .map(|k| (k.to_string(), found.get(k).cloned()))
        .collect()
}

/// `text` with the keys of `saved` put back (lines, order and line endings kept).
fn apply_keys(text: &str, saved: &Saved) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let want = |k: &str| saved.iter().find(|(s, _)| s == k).map(|(_, v)| v.clone());
    let mut out = String::with_capacity(text.len());
    let mut in_section = false;
    let mut seen: Vec<String> = Vec::new();
    let mut section_end: Option<usize> = None;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let l = body.trim();
        if l.starts_with('[') {
            if in_section {
                section_end.get_or_insert(out.len());
            }
            in_section = l == SECTION;
        } else if in_section
            && let Some((k, _)) = l.split_once('=')
            && let Some(v) = want(k)
        {
            seen.push(k.to_owned());
            if let Some(v) = v {
                out.push_str(&format!("{k}={v}{}", &line[body.len()..]));
            }
            continue;
        }
        if in_section && l.is_empty() {
            section_end.get_or_insert(out.len());
        }
        out.push_str(line);
    }
    // keys present before the session and removed since: put back at the end of the section
    let missing: String = saved
        .iter()
        .filter(|(k, v)| v.is_some() && !seen.contains(k))
        .map(|(k, v)| format!("{k}={}{eol}", v.as_deref().unwrap_or_default()))
        .collect();
    if !missing.is_empty() {
        match section_end {
            Some(at) => out.insert_str(at, &missing),
            None => out.push_str(&missing),
        }
    }
    out
}

fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension("ucb-tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

fn read_marker(marker: &Path) -> io::Result<Option<Saved>> {
    let text = match std::fs::read_to_string(marker) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut lines = text.lines();
    if lines.next() != Some(MARKER_HEADER) {
        return Ok(None);
    }
    Ok(Some(
        lines
            .filter(|l| !l.is_empty())
            .map(|l| match l.split_once('=') {
                Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
                None => (l.to_owned(), None),
            })
            .collect(),
    ))
}

/// Restores the settings of a backup left on disk (`marker`) and
/// deletes it: when the bridge sees Uncrashed close (client gone), or at the
/// next launch if nobody did. Returns `true` if `ini` changed.
pub fn restore_pending(ini: &Path, marker: &Path) -> io::Result<bool> {
    let Some(pending) = read_marker(marker)? else {
        return Ok(false);
    };
    let mut changed = false;
    if ini.is_file() {
        let text = std::fs::read_to_string(ini)?;
        let fixed = apply_keys(&text, &pending);
        if fixed != text {
            write_atomic(ini, &fixed)?;
            changed = true;
        }
    }
    std::fs::remove_file(marker)?;
    Ok(changed)
}

/// The player's display settings, recorded before a bridge session.
pub struct DisplayGuard {
    ini: PathBuf,
    marker: PathBuf,
    saved: Option<Saved>,
}

impl DisplayGuard {
    /// First restores a backup left by a killed client, then records the current settings.
    pub fn begin(ini: &Path, marker: &Path) -> io::Result<DisplayGuard> {
        restore_pending(ini, marker)?;
        let saved = if ini.is_file() {
            let saved = read_keys(&std::fs::read_to_string(ini)?);
            let mut m = format!("{MARKER_HEADER}\n");
            for (k, v) in &saved {
                match v {
                    Some(v) => m.push_str(&format!("{k}={v}\n")),
                    None => m.push_str(&format!("{k}\n")),
                }
            }
            write_atomic(marker, &m)?;
            Some(saved)
        } else {
            None
        };
        Ok(DisplayGuard {
            ini: ini.to_owned(),
            marker: marker.to_owned(),
            saved,
        })
    }

    /// Restores the recorded settings (Uncrashed closed). Returns `true` if anything was restored.
    pub fn restore(&self) -> io::Result<bool> {
        let Some(saved) = &self.saved else {
            return Ok(false);
        };
        let mut changed = false;
        if self.ini.is_file() {
            let text = std::fs::read_to_string(&self.ini)?;
            let fixed = apply_keys(&text, saved);
            if fixed != text {
                write_atomic(&self.ini, &fixed)?;
                changed = true;
            }
        }
        match std::fs::remove_file(&self.marker) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        Ok(changed)
    }
}

/// Fingerprint of the files under `dir` (relative path with "/" -> content fingerprint).
pub fn fingerprint(dir: &Path) -> BTreeMap<String, u64> {
    use std::hash::{Hash, Hasher};
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(bytes) = std::fs::read(&p) {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                bytes.hash(&mut h);
                let rel = p
                    .strip_prefix(dir)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, h.finish());
            }
        }
    }
    out
}

/// Files added, modified or removed between two fingerprints.
pub fn changed(before: &BTreeMap<String, u64>, after: &BTreeMap<String, u64>) -> Vec<String> {
    let mut keys: Vec<&String> = before.keys().chain(after.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        // Unreal writes an empty crash report at every launch (purged after 2 days)
        .filter(|k| before.get(*k) != after.get(*k) && !k.starts_with("Config/CrashReportClient/"))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path, age_s: u64) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
        let when = std::time::SystemTime::now() - std::time::Duration::from_secs(age_s);
        std::fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    /// Uncrashed moved its saves to `%APPDATA%\Uncrashed\<SteamID>`: the most recent account
    /// wins, the old `Saved\SaveGames` only when there is none.
    #[test]
    fn save_games_location() {
        let d = tempfile::tempdir().unwrap();
        let roaming = d.path().join("Roaming");
        let legacy = d.path().join("Saved");
        assert_eq!(pick_save_games(&roaming, &legacy), None);
        std::fs::create_dir_all(legacy.join("SaveGames")).unwrap();
        assert_eq!(
            pick_save_games(&roaming, &legacy),
            Some(legacy.join("SaveGames"))
        );
        touch(&roaming.join("111").join("CurrentRatesSlot.sav"), 3600);
        touch(&roaming.join("222").join("CurrentRatesSlot.sav"), 10);
        touch(
            &roaming.join("not-an-account").join("CurrentRatesSlot.sav"),
            0,
        );
        assert_eq!(
            pick_save_games(&roaming, &legacy),
            Some(roaming.join("222"))
        );
    }
    use std::fs;

    const INI: &str = "[ScalabilityGroups]\r\nsg.ShadowQuality=3\r\n\r\n[/Script/Engine.GameUserSettings]\r\nbUseVSync=False\r\nResolutionSizeX=1920\r\nResolutionSizeY=1080\r\nLastUserConfirmedResolutionSizeX=1920\r\nLastUserConfirmedResolutionSizeY=1080\r\nWindowPosX=-1\r\nWindowPosY=-1\r\nFullscreenMode=1\r\nLastConfirmedFullscreenMode=1\r\nPreferredFullscreenMode=1\r\nVersion=5\r\n";

    fn written_by_uncrashed(ini: &Path) {
        // what Unreal writes when closing a bridge session, plus a real change by the player
        let t = fs::read_to_string(ini).unwrap();
        let t = t
            .replace("ResolutionSizeX=1920\r\n", "ResolutionSizeX=320\r\n")
            .replace("ResolutionSizeY=1080\r\n", "ResolutionSizeY=180\r\n")
            .replace("FullscreenMode=1\r\nLast", "FullscreenMode=2\r\nLast")
            .replace("sg.ShadowQuality=3", "sg.ShadowQuality=1");
        fs::write(ini, t).unwrap();
    }

    #[test]
    fn display_restored_rest_kept() {
        let d = tempfile::tempdir().unwrap();
        let (ini, marker) = (
            d.path().join("GameUserSettings.ini"),
            d.path().join("backup.txt"),
        );
        fs::write(&ini, INI).unwrap();
        let g = DisplayGuard::begin(&ini, &marker).unwrap();
        assert!(marker.is_file());
        written_by_uncrashed(&ini);
        assert!(g.restore().unwrap(), "values were restored");
        let after = fs::read_to_string(&ini).unwrap();
        assert_eq!(
            after,
            INI.replace("sg.ShadowQuality=3", "sg.ShadowQuality=1")
        );
        assert!(!marker.exists());
    }

    #[test]
    fn restore_after_client_crash() {
        let d = tempfile::tempdir().unwrap();
        let (ini, marker) = (
            d.path().join("GameUserSettings.ini"),
            d.path().join("backup.txt"),
        );
        fs::write(&ini, INI).unwrap();
        let g = DisplayGuard::begin(&ini, &marker).unwrap();
        written_by_uncrashed(&ini);
        drop(g); // client killed: no `restore`
        let g2 = DisplayGuard::begin(&ini, &marker).unwrap();
        assert!(
            fs::read_to_string(&ini)
                .unwrap()
                .contains("ResolutionSizeX=1920\r\n")
        );
        assert!(
            fs::read_to_string(&ini)
                .unwrap()
                .contains("\r\nFullscreenMode=1\r\n")
        );
        assert!(!g2.restore().unwrap(), "nothing has changed since");
    }

    /// The bridge, when Uncrashed closes (client gone with GTA), restores
    /// the backup; the client, if still there, finds nothing left.
    #[test]
    fn bridge_restores_on_close() {
        let d = tempfile::tempdir().unwrap();
        let (ini, marker) = (
            d.path().join("GameUserSettings.ini"),
            d.path().join("backup.txt"),
        );
        assert!(
            !restore_pending(&ini, &marker).unwrap(),
            "neither backup nor file"
        );
        fs::write(&ini, INI).unwrap();
        let g = DisplayGuard::begin(&ini, &marker).unwrap();
        written_by_uncrashed(&ini);
        assert!(restore_pending(&ini, &marker).unwrap());
        assert_eq!(
            fs::read_to_string(&ini).unwrap(),
            INI.replace("sg.ShadowQuality=3", "sg.ShadowQuality=1")
        );
        assert!(!marker.exists());
        assert!(!g.restore().unwrap(), "already restored by the bridge");
        assert!(!restore_pending(&ini, &marker).unwrap(), "no backup left");
    }

    #[test]
    fn no_file_nothing_to_do() {
        let d = tempfile::tempdir().unwrap();
        let (ini, marker) = (d.path().join("absent.ini"), d.path().join("backup.txt"));
        let g = DisplayGuard::begin(&ini, &marker).unwrap();
        assert!(!g.restore().unwrap());
        assert!(!ini.exists());
    }

    #[test]
    fn fingerprint_reports_changes() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("Config/WindowsNoEditor")).unwrap();
        fs::write(d.path().join("Config/WindowsNoEditor/Engine.ini"), "a").unwrap();
        fs::write(d.path().join("Config/WindowsNoEditor/Input.ini"), "b").unwrap();
        let before = fingerprint(d.path());
        assert_eq!(before.len(), 2);
        fs::write(d.path().join("Config/WindowsNoEditor/Input.ini"), "c").unwrap();
        fs::write(d.path().join("Config/new.ini"), "d").unwrap();
        // Unreal creates a CrashReportClient.ini per launch (purged after 2 days): expected
        fs::create_dir_all(d.path().join("Config/CrashReportClient/UE4CC-Windows-1")).unwrap();
        fs::write(
            d.path()
                .join("Config/CrashReportClient/UE4CC-Windows-1/CrashReportClient.ini"),
            "e",
        )
        .unwrap();
        let after = fingerprint(d.path());
        assert_eq!(
            changed(&before, &after),
            vec![
                "Config/WindowsNoEditor/Input.ini".to_string(),
                "Config/new.ini".to_string()
            ]
        );
    }
}
