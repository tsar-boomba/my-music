use std::{path::Path, process::Stdio};

use color_eyre::eyre::{Context, Result, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::{io::AsyncReadExt, process::Command};

/// What ffprobe tells us about an audio file
#[derive(Debug, Default)]
pub struct ProbeInfo {
    pub codec: Option<String>,
    pub container: Option<String>,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub bit_depth: Option<i64>,
    pub channels: Option<i64>,
    pub duration_ms: Option<i64>,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub album_artist: Option<String>,
}

pub fn is_lossless(codec: &str) -> bool {
    matches!(codec, "flac" | "alac" | "wavpack" | "ape" | "tta") || codec.starts_with("pcm_")
}

pub async fn ffprobe(path: &Path) -> Result<ProbeInfo> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .args(["-select_streams", "a:0"])
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await
        .context("failed to spawn ffprobe")?;
    if !output.status.success() {
        bail!("ffprobe failed: {}", last_line(&output.stderr));
    }

    let json: Value = serde_json::from_slice(&output.stdout)?;
    let format = &json["format"];
    let stream = &json["streams"][0];
    if stream.is_null() {
        bail!("no audio stream");
    }

    // Ogg keeps tags on the stream, everything else on the format
    let tag = |keys: &[&str]| {
        [&format["tags"], &stream["tags"]]
            .into_iter()
            .find_map(|tags| {
                tags.as_object()?.iter().find_map(|(k, v)| {
                    keys.iter()
                        .any(|key| k.eq_ignore_ascii_case(key))
                        .then(|| v.as_str().map(str::to_string))
                        .flatten()
                })
            })
    };
    // "3/12" -> 3
    let number = |s: Option<String>| s?.split('/').next()?.trim().parse::<i64>().ok();
    let int = |v: &Value| {
        v.as_i64()
            .or_else(|| v.as_str()?.parse().ok())
            .filter(|n| *n > 0)
    };

    Ok(ProbeInfo {
        codec: stream["codec_name"].as_str().map(str::to_string),
        container: format["format_name"].as_str().map(|f| {
            if f.contains("mp4") {
                "mp4"
            } else {
                f.split(',').next().unwrap_or(f)
            }
            .to_string()
        }),
        bitrate: int(&stream["bit_rate"]).or_else(|| int(&format["bit_rate"])),
        sample_rate: int(&stream["sample_rate"]),
        bit_depth: int(&stream["bits_per_raw_sample"]).or_else(|| int(&stream["bits_per_sample"])),
        channels: int(&stream["channels"]),
        duration_ms: format["duration"]
            .as_str()
            .and_then(|d| d.parse::<f64>().ok())
            .map(|secs| (secs * 1000.0).round() as i64),
        track_no: number(tag(&["track", "tracknumber"])),
        disc_no: number(tag(&["disc", "discnumber"])),
        album_artist: tag(&["album_artist", "albumartist", "album artist"]),
    })
}

/// The embedded cover's bytes, if there is one
pub async fn extract_cover(path: &Path) -> Result<Option<Vec<u8>>> {
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v",
            "-show_entries",
            "stream=index",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await
        .context("failed to spawn ffprobe")?;
    if !probe.status.success() {
        bail!("ffprobe failed: {}", last_line(&probe.stderr));
    }
    if probe.stdout.trim_ascii().is_empty() {
        return Ok(None);
    }

    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-c",
            "copy",
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .context("failed to spawn ffmpeg")?;
    if !output.status.success() {
        bail!("ffmpeg failed: {}", last_line(&output.stderr));
    }
    Ok(Some(output.stdout).filter(|data| !data.is_empty()))
}

pub async fn sha256_file(path: &Path) -> Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Ogg Opus -> Opus in MP4 without re-encoding
pub async fn remux_opus_to_mp4(input: &Path, output: &Path) -> Result<()> {
    run(Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i"])
        .arg(input)
        .args(["-map", "0:a", "-map", "0:v?"])
        // Ogg keeps tags on the stream
        .args([
            "-map_metadata",
            "0:s:0",
            "-c",
            "copy",
            "-disposition:v",
            "attached_pic",
        ])
        // -f mp4 is required, ffmpeg picks ipod for .m4a which can't hold opus
        .args(["-movflags", "+faststart", "-f", "mp4"])
        .arg(output))
    .await
    .context("remux to mp4")
}

/// Yields the CPU to serving and the radio
fn low_priority(program: &str) -> Command {
    let mut command = Command::new("nice");
    command.args(["-n", "10", program]);
    command
}

/// soxr resamples better than ffmpeg's own, when ffmpeg has it
async fn has_soxr() -> bool {
    static HAS: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
    *HAS.get_or_init(|| async {
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100",
                "-t",
                "0.01",
            ])
            .args(["-af", "aresample=48000:resampler=soxr", "-f", "null", "-"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|s| s.success())
    })
    .await
}

/// Encodes anything ffmpeg can decode to Opus in MP4 in one pass, keeping the cover
pub async fn encode_opus_mp4(input: &Path, output: &Path, kbps: u32) -> Result<()> {
    let mut command = low_priority("ffmpeg");
    command.args(["-y", "-v", "error", "-i"]).arg(input).args([
        "-map",
        "0:a:0",
        "-map",
        "0:v?",
        "-map_metadata",
        "0",
    ]);
    if has_soxr().await {
        command.args(["-af", "aresample=48000:resampler=soxr"]);
    }
    run(command
        .args(["-c:a", "libopus", "-b:a", &format!("{kbps}k"), "-vbr", "on"])
        .args(["-c:v", "copy", "-disposition:v", "attached_pic"])
        // -f mp4 is required, ffmpeg picks ipod for .m4a which can't hold opus
        .args(["-movflags", "+faststart", "-f", "mp4"])
        .arg(output))
    .await
    .context("encode opus")
}

/// ffmpeg options for a lean copy of this type, None if it has none
fn lean_args(mime_type: &str) -> Option<&'static [&'static str]> {
    match mime_type {
        // Index first. -f mp4 since ffmpeg picks ipod for .m4a, which can't hold opus
        "audio/mp4" | "audio/x-m4a" => Some(&["-movflags", "+faststart", "-f", "mp4"]),
        "audio/mpeg" | "audio/mp3" => {
            Some(&["-id3v2_version", "0", "-write_id3v1", "0", "-f", "mp3"])
        }
        "audio/ogg" => Some(&["-f", "ogg"]),
        _ => None,
    }
}

pub fn has_lean_copy(mime_type: &str) -> bool {
    lean_args(mime_type).is_some()
}

/// The audio alone, no tags or art in front of it, so it starts sooner
pub async fn lean_copy(input: &Path, output: &Path, mime_type: &str) -> Result<()> {
    let Some(format) = lean_args(mime_type) else {
        bail!("no lean copies of {mime_type}");
    };
    run(Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i"])
        .arg(input)
        .args(["-map", "0:a", "-map_metadata", "-1", "-map_chapters", "-1"])
        .args(["-c", "copy", "-fflags", "+bitexact"])
        .args(format)
        .arg(output))
    .await
    .context("lean copy")
}

async fn run(cmd: &mut Command) -> Result<()> {
    let output = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await?;
    if !output.status.success() {
        bail!(
            "exited with {}: {}",
            output.status,
            last_line(&output.stderr)
        );
    }
    Ok(())
}

fn last_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .last()
        .unwrap_or("(no output)")
        .trim()
        .to_string()
}
