//! yt-dlp: which binary runs, its cookies, playlists and readable errors

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
};

use serde::{Deserialize, Serialize};
use tokio::{process::Command, sync::Mutex};
use url::Url;

use crate::config::Config;

/// Big enough for any album, small enough that a mix link isn't a disaster
const MAX_PLAYLIST: usize = 200;
/// Likes run long, and SoundCloud has no mix links
const MAX_SOUNDCLOUD: usize = 1000;
const LATEST_RELEASE: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp";
const COOKIES_HEADER: &str = "# Netscape HTTP Cookie File";

/// Said when SoundCloud doesn't take the cookies' login
const EXPIRED: &str = "authorization token is invalid";

/// Binary chosen by `bin`, reset after an update
static BIN: Mutex<Option<PathBuf>> = Mutex::const_new(None);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../web/src/types/Site.ts")]
#[serde(rename_all = "lowercase")]
pub enum Site {
    YouTube,
    SoundCloud,
}

impl Site {
    /// Of a link `check_url` took
    pub fn of(url: &str) -> Self {
        match Url::parse(url) {
            Ok(url) if url.host_str().is_some_and(is_soundcloud) => Self::SoundCloud,
            _ => Self::YouTube,
        }
    }
}

fn is_soundcloud(host: &str) -> bool {
    host == "soundcloud.com" || host.ends_with(".soundcloud.com")
}

/// Cookies set from the ui, they win over the config's
pub fn ui_cookies_path(config: &Config, site: Site) -> PathBuf {
    config.data_dir.join(match site {
        Site::YouTube => "yt-dlp-cookies.txt",
        Site::SoundCloud => "soundcloud-cookies.txt",
    })
}

pub async fn cookies_path(config: &Config, site: Site) -> Option<PathBuf> {
    let from_config = (site == Site::YouTube).then(|| PathBuf::from(&*config.yt_dlp_cookies_path));
    for path in [Some(ui_cookies_path(config, site)), from_config]
        .into_iter()
        .flatten()
    {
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
pub fn clean_cookies(text: &str, site: Site) -> Result<String, String> {
    let text = text.replace("\r\n", "\n");
    let has_cookie = text.lines().any(|line| {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        !line.starts_with('#') && line.split('\t').count() == 7
    });
    if !has_cookie {
        return Err("that doesn't look like a cookies.txt file".into());
    }
    if site == Site::SoundCloud && !text.contains("\toauth_token\t") {
        return Err(
            "there's no SoundCloud login in that, sign in there and export it again".into(),
        );
    }
    // yt-dlp won't read it without the header
    if text.starts_with("# Netscape HTTP Cookie File") || text.starts_with("# HTTP Cookie File") {
        Ok(text)
    } else {
        Ok(format!("{COOKIES_HEADER}\n{text}"))
    }
}

/// YouTube, YouTube Music and SoundCloud links only
pub fn check_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|_| format!("not a link: {raw}"))?;
    let youtube = matches!(
        url.host_str(),
        Some(
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtu.be"
        )
    );
    if !youtube && !url.host_str().is_some_and(is_soundcloud) {
        return Err(format!("not a YouTube or SoundCloud link: {raw}"));
    }
    Ok(url)
}

/// Where a link the SoundCloud app shares goes, others are as they are
pub async fn follow_share(url: Url) -> Result<Url, String> {
    if url.host_str() != Some("on.soundcloud.com") {
        return Ok(url);
    }
    let res = reqwest::get(url)
        .await
        .and_then(|res| res.error_for_status())
        .map_err(|e| format!("couldn't open the link: {e}"))?;
    check_url(res.url().as_str())
}

/// The playlist page for any link with one, including a video opened in it.
/// Mixes (RD...) are endless radio queues, so those stay a single video.
/// On SoundCloud a set, or someone's likes, tracks or reposts
pub fn playlist_url(url: &Url) -> Option<Url> {
    if url.host_str().is_some_and(is_soundcloud) {
        let mut path = url.path_segments()?.filter(|s| !s.is_empty()).skip(1);
        let list = matches!(
            path.next(),
            None | Some("sets" | "albums" | "likes" | "tracks" | "reposts")
        );
        return list.then(|| url.clone());
    }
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
    /// Its songs get it as their album
    pub is_album: bool,
    /// It becomes a playlist. YouTube's can be both, it doesn't say when one
    /// is an album outside of Music
    pub is_playlist: bool,
    /// The channel, without " - Topic"
    pub artist: Option<String>,
    pub videos: Vec<String>,
}

#[derive(Deserialize)]
struct FlatPlaylist {
    title: Option<String>,
    channel: Option<String>,
    uploader: Option<String>,
    /// SoundCloud's: playlist, album, ep, single or compilation
    album_type: Option<String>,
    #[serde(default)]
    entries: Vec<FlatEntry>,
}

#[derive(Deserialize)]
struct FlatEntry {
    id: String,
    url: String,
}

/// Runs yt-dlp as a guest, then with the cookies only if YouTube wants a
/// login, so the account is only used when it has to be. SoundCloud gives
/// guests lower quality without saying so, so there it's always used. Returns
/// stdout
pub async fn run(config: &Config, site: Site, args: &[OsString]) -> Result<Vec<u8>, String> {
    if site == Site::SoundCloud {
        let cookies = cookies_path(config, site).await;
        return run_once(config, args, cookies.as_deref())
            .await?
            .map_err(|stderr| soundcloud_error(&stderr));
    }
    let stderr = match run_once(config, args, None).await? {
        Ok(stdout) => return Ok(stdout),
        Err(stderr) => stderr,
    };
    if needs_login(&stderr)
        && let Some(cookies) = cookies_path(config, site).await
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
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    // It goes on as a guest then
    if output.status.success() && !stderr.contains(EXPIRED) {
        return Ok(Ok(output.stdout));
    }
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
    let site = Site::of(url.as_str());
    let soundcloud = site == Site::SoundCloud;
    let stdout = run(config, site, &args).await?;
    let mut flat: FlatPlaylist =
        serde_json::from_slice(&stdout).map_err(|e| format!("couldn't read the playlist: {e}"))?;
    // Sets liked or reposted, each is a link of its own
    flat.entries
        .retain(|e| !soundcloud || !e.url.contains("/sets/"));
    if flat.entries.is_empty() {
        return Err(format!("no songs in {url}"));
    }
    let max = if soundcloud {
        MAX_SOUNDCLOUD
    } else {
        MAX_PLAYLIST
    };
    if flat.entries.len() > max {
        return Err(format!(
            "{} songs is too many, the limit is {max}",
            flat.entries.len()
        ));
    }
    let title = flat.title.unwrap_or_else(|| "Untitled playlist".into());
    let album_title = title.strip_prefix("Album - ");
    let sc_album = flat.album_type.is_some_and(|kind| kind != "playlist");
    Ok(Playlist {
        title: album_title.unwrap_or(&title).to_string(),
        is_album: !soundcloud || sc_album,
        is_playlist: album_title.is_none() && !sc_album,
        artist: flat
            .channel
            .or(flat.uploader)
            .map(|a| a.strip_suffix(" - Topic").unwrap_or(&a).to_string()),
        videos: flat
            .entries
            .into_iter()
            .map(|e| {
                if soundcloud {
                    e.url
                } else {
                    format!("https://www.youtube.com/watch?v={}", e.id)
                }
            })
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
    last_error(stderr)
}

/// yt-dlp's last error, or what it means on SoundCloud
fn soundcloud_error(stderr: &str) -> String {
    if stderr.contains(EXPIRED) {
        "SoundCloud signed the cookies' account out, update or remove them in Settings → Server"
            .into()
    } else if stderr.contains("DRM protected") {
        "SoundCloud protects this song, it can't be imported".into()
    } else if stderr.contains("Requested format is not available") {
        "SoundCloud only gives a preview of this song".into()
    } else {
        last_error(stderr)
    }
}

fn last_error(stderr: &str) -> String {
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
    fn soundcloud_links() {
        let list = |path: &str| {
            let url = check_url(&format!("https://soundcloud.com/{path}")).unwrap();
            assert!(Site::of(url.as_str()) == Site::SoundCloud);
            playlist_url(&url).is_some()
        };
        assert!(list("someone/likes"));
        assert!(list("someone"));
        assert!(list("someone/sets/an-ep/s-secret"));
        assert!(!list("someone/a-song"));
        assert!(!list("someone/a-song?in=someone/sets/an-ep"));
        assert!(check_url("https://notsoundcloud.com/a/b").is_err());
        assert!(
            soundcloud_error("ERROR: [soundcloud] 1: This video is DRM protected")
                .contains("protects")
        );
    }

    #[test]
    fn cookies_files() {
        let line = ".youtube.com\tTRUE\t/\tTRUE\t0\tSID\tabc";
        assert_eq!(
            clean_cookies(&format!("{line}\r\n"), Site::YouTube).unwrap(),
            format!("{COOKIES_HEADER}\n{line}\n")
        );
        let exported = format!("# Netscape HTTP Cookie File\n#HttpOnly_{line}\n");
        assert_eq!(clean_cookies(&exported, Site::YouTube).unwrap(), exported);
        assert!(clean_cookies("hello", Site::YouTube).is_err());
        assert!(clean_cookies(line, Site::SoundCloud).is_err());
        let line = ".soundcloud.com\tTRUE\t/\tTRUE\t0\toauth_token\tabc";
        assert!(clean_cookies(line, Site::SoundCloud).is_ok());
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
