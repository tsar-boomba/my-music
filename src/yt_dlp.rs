//! yt-dlp: which binary runs, its cookies, playlists and readable errors

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
};

use serde::Deserialize;
use tokio::{process::Command, sync::Mutex};
use url::Url;

use crate::config::Config;

/// Big enough for any album, small enough that a mix link isn't a disaster
const MAX_PLAYLIST: usize = 200;
const LATEST_RELEASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp";
const COOKIES_HEADER: &str = "# Netscape HTTP Cookie File";

/// Binary chosen by `bin`, reset after an update
static BIN: Mutex<Option<PathBuf>> = Mutex::const_new(None);

/// Cookies set from the ui, they win over the config's
pub fn ui_cookies_path(config: &Config) -> PathBuf {
    config.data_dir.join("yt-dlp-cookies.txt")
}

pub async fn cookies_path(config: &Config) -> Option<PathBuf> {
    for path in [
        ui_cookies_path(config),
        PathBuf::from(&*config.yt_dlp_cookies_path),
    ] {
        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            return Some(path);
        }
    }
    None
}

/// Kept in the data dir so updates outlive the container
fn managed_bin(config: &Config) -> PathBuf {
    config.data_dir.join("bin").join("yt-dlp")
}

/// The image's yt-dlp, or an updated one if it's newer
pub async fn bin(config: &Config) -> PathBuf {
    let mut chosen = BIN.lock().await;
    if let Some(bin) = &*chosen {
        return bin.clone();
    }
    let system = PathBuf::from("yt-dlp");
    let managed = managed_bin(config);
    let bin = match (version(&managed).await, version(&system).await) {
        // Dates, so they sort as text
        (Some(managed_version), Some(system_version)) if managed_version > system_version => {
            managed
        }
        (Some(_), None) => managed,
        _ => system,
    };
    *chosen = Some(bin.clone());
    bin
}

pub async fn version(bin: &Path) -> Option<String> {
    let output = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .await
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Puts the latest release in the data dir, returns its version
pub async fn update(config: &Config) -> Result<String, String> {
    let fail = |e: &dyn std::fmt::Display| format!("couldn't update yt-dlp: {e}");
    let bytes = reqwest::get(LATEST_RELEASE)
        .await
        .and_then(|res| res.error_for_status())
        .map_err(|e| fail(&e))?
        .bytes()
        .await
        .map_err(|e| fail(&e))?;

    let managed = managed_bin(config);
    let dir = managed.parent().unwrap();
    tokio::fs::create_dir_all(dir).await.map_err(|e| fail(&e))?;
    let downloaded = dir.join("yt-dlp.download");
    tokio::fs::write(&downloaded, &bytes)
        .await
        .map_err(|e| fail(&e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&downloaded, std::fs::Permissions::from_mode(0o755))
            .await
            .map_err(|e| fail(&e))?;
    }
    // Make sure it runs before replacing anything
    let Some(new_version) = version(&downloaded).await else {
        tokio::fs::remove_file(&downloaded).await.ok();
        return Err("the new yt-dlp doesn't run here".into());
    };
    tokio::fs::rename(&downloaded, &managed)
        .await
        .map_err(|e| fail(&e))?;
    *BIN.lock().await = None;
    tracing::info!("updated yt-dlp to {new_version}");
    Ok(new_version)
}

/// Normalizes a cookies.txt export, refusing things that aren't one
pub fn clean_cookies(text: &str) -> Result<String, String> {
    let text = text.replace("\r\n", "\n");
    let has_cookie = text.lines().any(|line| {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        !line.starts_with('#') && line.split('\t').count() == 7
    });
    if !has_cookie {
        return Err("that doesn't look like a cookies.txt file".into());
    }
    // yt-dlp won't read it without the header
    if text.starts_with("# Netscape HTTP Cookie File") || text.starts_with("# HTTP Cookie File") {
        Ok(text)
    } else {
        Ok(format!("{COOKIES_HEADER}\n{text}"))
    }
}

/// YouTube and YouTube Music links only
pub fn check_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| format!("not a link: {raw}"))?;
    let youtube = matches!(
        url.host_str(),
        Some(
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be"
        )
    );
    if !youtube {
        return Err(format!("not a YouTube link: {raw}"));
    }
    Ok(url)
}

/// The playlist page for any link with one, including a video opened in it.
/// Mixes (RD...) are endless radio queues, so those stay a single video
pub fn playlist_url(url: &Url) -> Option<Url> {
    if url.path().starts_with("/browse/") {
        return Some(url.clone());
    }
    let list = url
        .query_pairs()
        .find(|(key, _)| key == "list")
        .map(|(_, list)| list.into_owned())
        .filter(|list| !list.is_empty() && !list.starts_with("RD"))?;
    let host = match url.host_str() {
        Some("music.youtube.com") => "music.youtube.com",
        _ => "www.youtube.com",
    };
    Url::parse_with_params(&format!("https://{host}/playlist"), [("list", list)]).ok()
}

pub struct Playlist {
    /// Without YouTube Music's "Album - "
    pub title: String,
    /// The channel, without " - Topic"
    pub artist: Option<String>,
    pub videos: Vec<String>,
}

#[derive(Deserialize)]
struct FlatPlaylist {
    title: Option<String>,
    channel: Option<String>,
    uploader: Option<String>,
    #[serde(default)]
    entries: Vec<FlatEntry>,
}

#[derive(Deserialize)]
struct FlatEntry {
    id: String,
}

/// Runs yt-dlp as a guest, then with the cookies only if YouTube wants a
/// login, so the account is only used when it has to be. Returns stdout
pub async fn run(config: &Config, args: &[OsString]) -> Result<Vec<u8>, String> {
    let stderr = match run_once(config, args, None).await? {
        Ok(stdout) => return Ok(stdout),
        Err(stderr) => stderr,
    };
    if needs_login(&stderr)
        && let Some(cookies) = cookies_path(config).await
    {
        tracing::info!("youtube wants a login, retrying with cookies");
        return run_once(config, args, Some(&cookies))
            .await?
            .map_err(|stderr| readable_error(&stderr));
    }
    Err(readable_error(&stderr))
}

/// Outer error when it won't start, inner is its stderr when it fails
async fn run_once(
    config: &Config,
    args: &[OsString],
    cookies: Option<&Path>,
) -> Result<Result<Vec<u8>, String>, String> {
    let mut command = Command::new(bin(config).await);
    if let Some(cookies) = cookies {
        command.arg("--cookies").arg(cookies);
    }
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("couldn't run yt-dlp: {e}"))?;
    if output.status.success() {
        return Ok(Ok(output.stdout));
    }
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let who = if cookies.is_some() {
        "with cookies"
    } else {
        "as guest"
    };
    tracing::warn!("yt-dlp failed {who} for {args:?}: {stderr}");
    Ok(Err(stderr))
}

/// Lists a playlist's videos without downloading them
pub async fn playlist(config: &Config, url: &Url) -> Result<Playlist, String> {
    let args = ["--flat-playlist", "-J", url.as_str()].map(OsString::from);
    let stdout = run(config, &args).await?;
    let flat: FlatPlaylist =
        serde_json::from_slice(&stdout).map_err(|e| format!("couldn't read the playlist: {e}"))?;
    if flat.entries.is_empty() {
        return Err(format!("no videos in {url}"));
    }
    if flat.entries.len() > MAX_PLAYLIST {
        return Err(format!(
            "{} videos is too many, the limit is {MAX_PLAYLIST}",
            flat.entries.len()
        ));
    }
    let title = flat.title.unwrap_or_else(|| "Untitled playlist".into());
    Ok(Playlist {
        title: title.strip_prefix("Album - ").unwrap_or(&title).to_string(),
        artist: flat
            .channel
            .or(flat.uploader)
            .map(|a| a.strip_suffix(" - Topic").unwrap_or(&a).to_string()),
        videos: flat
            .entries
            .into_iter()
            .map(|e| format!("https://www.youtube.com/watch?v={}", e.id))
            .collect(),
    })
}

/// Bot checks, age limits, private and members-only videos
fn needs_login(stderr: &str) -> bool {
    [
        "Sign in",
        "sign in",
        "cookies are no longer valid",
        "--cookies",
        "members-only",
        "Join this channel",
    ]
    .iter()
    .any(|hint| stderr.contains(hint))
}

/// yt-dlp's last error, or what to do when YouTube wants a login
pub fn readable_error(stderr: &str) -> String {
    if needs_login(stderr) {
        return "YouTube wants a signed in account, add or update the cookies in Settings → Server"
            .into();
    }
    stderr
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("ERROR: "))
        .or_else(|| stderr.lines().last())
        .unwrap_or("yt-dlp failed")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_links() {
        let playlist = |raw: &str| playlist_url(&check_url(raw).unwrap()).map(|u| u.to_string());
        let pl = Some("https://www.youtube.com/playlist?list=PL123".to_string());
        assert_eq!(playlist("https://www.youtube.com/playlist?list=PL123"), pl);
        // A video opened in a playlist means the playlist
        assert_eq!(
            playlist("https://www.youtube.com/watch?v=abc&list=PL123&index=2"),
            pl
        );
        assert_eq!(playlist("https://youtu.be/abc?list=PL123"), pl);
        assert_eq!(
            playlist("https://music.youtube.com/playlist?list=OLAK5uy_abc"),
            Some("https://music.youtube.com/playlist?list=OLAK5uy_abc".to_string())
        );
        assert!(playlist("https://music.youtube.com/browse/MPREb_abc").is_some());
        // Mixes are just the video
        assert_eq!(
            playlist("https://www.youtube.com/watch?v=abc&list=RDabc"),
            None
        );
        assert_eq!(playlist("https://youtu.be/abc"), None);
        assert!(check_url("https://example.com/watch?v=abc").is_err());
    }

    #[test]
    fn cookies_files() {
        let line = ".youtube.com\tTRUE\t/\tTRUE\t0\tSID\tabc";
        assert_eq!(
            clean_cookies(&format!("{line}\r\n")).unwrap(),
            format!("{COOKIES_HEADER}\n{line}\n")
        );
        let exported = format!("# Netscape HTTP Cookie File\n#HttpOnly_{line}\n");
        assert_eq!(clean_cookies(&exported).unwrap(), exported);
        assert!(clean_cookies("hello").is_err());
    }

    #[test]
    fn errors() {
        assert!(needs_login(
            "ERROR: [youtube] x: Private video. Sign in if you've been granted access to this video"
        ));
        assert!(needs_login(
            "ERROR: [youtube] x: Sign in to confirm your age. This video may be inappropriate for some users."
        ));
        assert!(needs_login(
            "ERROR: [youtube] x: Join this channel to get access to members-only content like this video"
        ));
        assert!(!needs_login(
            "ERROR: [youtube] x: Video unavailable. This video has been removed by the uploader"
        ));
        assert!(
            readable_error("ERROR: [youtube] x: Sign in to confirm you're not a bot")
                .contains("cookies")
        );
        assert_eq!(
            readable_error("WARNING: meh\nERROR: [youtube] x: Video unavailable\n"),
            "[youtube] x: Video unavailable"
        );
    }
}
