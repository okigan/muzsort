//! ffmpeg discovery, probing, audio extraction and tag writing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const VIDEO_EXTS: &[&str] = &["mp4", "m4v", "mov", "mkv", "webm", "avi", "flv", "3gp"];

/// Codec reported by ffmpeg -> (extension, ffmpeg muxer) for a lossless stream copy.
fn copy_target(codec: &str) -> (&'static str, &'static str) {
    match codec {
        "aac" | "alac" => ("m4a", "ipod"),
        "mp3" => ("mp3", "mp3"),
        "opus" => ("opus", "opus"),
        "vorbis" => ("ogg", "ogg"),
        "flac" => ("flac", "flac"),
        _ => ("mka", "matroska"),
    }
}

// ------------------------------------------------------------------ tool discovery

/// Find a helper binary: next to the app executable (bundled sidecar), on PATH,
/// then in well-known install locations (macOS GUI apps don't inherit the shell PATH).
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(me) = std::env::current_exe() {
        if let Some(d) = me.parent() {
            dirs.push(d.to_path_buf());
            dirs.push(d.join("bin"));
            dirs.push(d.join("../Resources")); // macOS bundle resources
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if cfg!(windows) {
        for var in ["ProgramFiles", "LOCALAPPDATA", "USERPROFILE"] {
            if let Some(base) = std::env::var_os(var) {
                let base = PathBuf::from(base);
                dirs.push(base.join("ffmpeg").join("bin"));
                dirs.push(base.join("Microsoft").join("WinGet").join("Links"));
                dirs.push(base.join("scoop").join("shims"));
                dirs.push(base.join("chromaprint"));
            }
        }
        dirs.push(PathBuf::from(r"C:\ffmpeg\bin"));
        dirs.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin"));
    } else {
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/opt/local/bin"] {
            dirs.push(PathBuf::from(d));
        }
    }
    dirs.into_iter().map(|d| d.join(&exe)).find(|p| p.is_file())
}

pub fn ffmpeg() -> Result<PathBuf, String> {
    find_tool("ffmpeg").ok_or_else(|| {
        "ffmpeg was not found. Install it (Windows: `winget install ffmpeg`, macOS: `brew install ffmpeg`) \
         or place the ffmpeg binary next to muzsort."
            .to_string()
    })
}

fn command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashing
    }
    c
}

// -------------------------------------------------------------------------- probe

#[derive(Debug, Clone, Serialize, Default)]
pub struct ProbeInfo {
    pub path: String,
    pub name: String,
    pub stem: String,
    pub size: u64,
    pub codec: String,
    pub codec_detail: String,
    pub bitrate_kbps: u32,
    pub duration: f64,
    pub tags: HashMap<String, String>,
    pub error: Option<String>,
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

pub fn probe(path: &Path) -> ProbeInfo {
    static AUDIO: OnceLock<Regex> = OnceLock::new();
    static DUR: OnceLock<Regex> = OnceLock::new();
    static META: OnceLock<Regex> = OnceLock::new();
    static KBPS: OnceLock<Regex> = OnceLock::new();

    let mut info = ProbeInfo {
        path: path.to_string_lossy().into(),
        name: path.file_name().map(|s| s.to_string_lossy().into()).unwrap_or_default(),
        stem: path.file_stem().map(|s| s.to_string_lossy().into()).unwrap_or_default(),
        size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        ..Default::default()
    };
    let ff = match ffmpeg() {
        Ok(f) => f,
        Err(e) => {
            info.error = Some(e);
            return info;
        }
    };
    let out = match command(&ff).args(["-hide_banner", "-i"]).arg(path).output() {
        Ok(o) => o,
        Err(e) => {
            info.error = Some(e.to_string());
            return info;
        }
    };
    let err = String::from_utf8_lossy(&out.stderr);

    if let Some(c) = re(&AUDIO, r"Stream #\S+.*?: Audio: (\w+)([^\n]*)").captures(&err) {
        info.codec = c[1].to_lowercase();
        info.codec_detail = c[2].trim().trim_start_matches(',').trim().to_string();
        if let Some(k) = re(&KBPS, r"(\d+) kb/s").captures(&c[2]) {
            info.bitrate_kbps = k[1].parse().unwrap_or(0);
        }
    } else {
        info.error = Some("no audio stream".into());
    }
    if let Some(c) = re(&DUR, r"Duration: (\d+):(\d+):(\d+(?:\.\d+)?)").captures(&err) {
        let h: f64 = c[1].parse().unwrap_or(0.0);
        let m: f64 = c[2].parse().unwrap_or(0.0);
        let s: f64 = c[3].parse().unwrap_or(0.0);
        info.duration = h * 3600.0 + m * 60.0 + s;
    }
    // Container-level metadata lives before the first "Stream #" line.
    let head = err.split("Stream #").next().unwrap_or("");
    for c in re(&META, r"(?m)^\s{4}(\w+)\s*: (.*)$").captures_iter(head) {
        info.tags.entry(c[1].to_lowercase()).or_insert_with(|| c[2].trim().to_string());
    }
    info
}

pub fn scan(paths: &[String]) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out);
            } else if is_video(&p) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for p in paths {
        let p = PathBuf::from(p);
        if p.is_dir() {
            walk(&p, &mut out);
        } else if p.is_file() && is_video(&p) {
            out.push(p);
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())));
    out
}

fn is_video(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

// ------------------------------------------------------------------------ extract

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Tags {
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub albumartist: String,
    #[serde(default)]
    pub track: String,
    #[serde(default)]
    pub year: String,
    #[serde(default)]
    pub genre: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExtractJob {
    pub src: String,
    pub codec: String,
    pub out_dir: String,
    /// Desired file name without extension (sanitised again here).
    pub base_name: String,
    /// "copy" (keep original stream) or "mp3".
    pub mode: String,
    /// e.g. "320k" or "V0"
    pub quality: String,
    pub overwrite: bool,
    pub tags: Tags,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractResult {
    pub output: String,
    pub size: u64,
}

pub fn safe_filename(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c })
        .collect();
    s = s.trim().trim_end_matches(['.', ' ']).to_string();
    let upper = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&upper.as_str())
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && upper.as_bytes()[3].is_ascii_digit());
    if reserved {
        s.insert(0, '_');
    }
    if s.chars().count() > 180 {
        s = s.chars().take(180).collect();
    }
    if s.is_empty() {
        "untitled".into()
    } else {
        s
    }
}

fn unique_path(p: PathBuf) -> PathBuf {
    if !p.exists() {
        return p;
    }
    let stem = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let ext = p.extension().unwrap_or_default().to_string_lossy().to_string();
    (2..)
        .map(|i| p.with_file_name(format!("{stem} ({i}).{ext}")))
        .find(|c| !c.exists())
        .unwrap()
}

pub fn extract(job: &ExtractJob) -> Result<ExtractResult, String> {
    let ff = ffmpeg()?;
    let src = PathBuf::from(&job.src);
    let codec = if job.codec.is_empty() { probe(&src).codec } else { job.codec.clone() };
    if codec.is_empty() {
        return Err("no audio stream found".into());
    }
    let out_dir = PathBuf::from(&job.out_dir);
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("cannot create output folder: {e}"))?;

    // MP3 mode re-encodes only when needed: an MP3 source track is copied as-is.
    let mp3 = job.mode == "mp3" && codec != "mp3";
    let (ext, muxer) = if job.mode == "mp3" { ("mp3", "mp3") } else { copy_target(&codec) };
    let mut dest = out_dir.join(format!("{}.{}", safe_filename(&job.base_name), ext));
    if !job.overwrite {
        dest = unique_path(dest);
    }
    let tmp = dest.with_file_name(format!(
        "{}.part.{}",
        dest.file_stem().unwrap_or_default().to_string_lossy(),
        ext
    ));

    let mut cmd = command(&ff);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(&src)
        .args(["-map", "0:a:0", "-vn", "-sn", "-dn", "-map_metadata", "-1", "-map_chapters", "-1"]);
    if mp3 {
        cmd.args(["-c:a", "libmp3lame"]);
        if let Some(v) = job.quality.strip_prefix('V') {
            cmd.args(["-q:a", &v[..1]]);
        } else {
            cmd.args(["-b:a", &job.quality]);
        }
    } else {
        cmd.args(["-c:a", "copy"]);
    }
    if ext == "mp3" {
        cmd.args(["-write_xing", "1", "-id3v2_version", "0"]);
    }
    if ext == "m4a" {
        cmd.args(["-movflags", "+faststart"]);
    }
    cmd.args(["-f", muxer]).arg(&tmp);

    let out = cmd.output().map_err(|e| format!("failed to run ffmpeg: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        let msg = String::from_utf8_lossy(&out.stderr);
        return Err(msg.lines().last().unwrap_or("ffmpeg failed").to_string());
    }
    if let Err(e) = write_tags(&tmp, &job.tags) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("tagging failed: {e}"));
    }
    if job.overwrite && dest.exists() {
        let _ = std::fs::remove_file(&dest);
    }
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    let size = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    Ok(ExtractResult { output: dest.to_string_lossy().into(), size })
}

// -------------------------------------------------------------------------- clips

/// Cut a short mono MP3 clip (for snippet-based recognisers) starting at `start` seconds.
pub fn clip_mp3(src: &Path, start: f64, seconds: f64) -> Result<Vec<u8>, String> {
    let ff = ffmpeg()?;
    let out = command(&ff)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss"])
        .arg(format!("{start:.2}"))
        .args(["-t"])
        .arg(format!("{seconds:.2}"))
        .arg("-i")
        .arg(src)
        .args(["-map", "0:a:0", "-vn", "-ac", "1", "-ar", "44100", "-c:a", "libmp3lame", "-b:a", "128k", "-f", "mp3", "pipe:1"])
        .output()
        .map_err(|e| format!("failed to run ffmpeg: {e}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("could not cut clip").to_string());
    }
    Ok(out.stdout)
}

/// Where to sample a track: skip intros (music videos often start with talking/noise).
pub fn clip_offsets(duration: f64, clip: f64) -> Vec<f64> {
    if duration <= clip + 1.0 {
        return vec![0.0];
    }
    let max = duration - clip - 0.5;
    let mut v: Vec<f64> = [0.33, 0.6, 0.15].iter().map(|f| (duration * f).min(max).max(0.0)).collect();
    v.dedup_by(|a, b| (*a - *b).abs() < clip);
    v
}

// -------------------------------------------------------------------------- tags

pub fn write_tags(path: &Path, t: &Tags) -> Result<(), String> {
    use lofty::config::WriteOptions;
    use lofty::prelude::*;
    use lofty::tag::{ItemKey, Tag};

    let mut file = lofty::read_from_path(path).map_err(|e| e.to_string())?;
    let tag_type = file.primary_tag_type();
    if file.primary_tag().is_none() {
        file.insert_tag(Tag::new(tag_type));
    }
    let tag = file.primary_tag_mut().unwrap();

    let set = |tag: &mut Tag, key: ItemKey, v: &str| {
        if !v.trim().is_empty() {
            tag.insert_text(key, v.trim().to_string());
        }
    };
    set(tag, ItemKey::TrackArtist, &t.artist);
    set(tag, ItemKey::TrackTitle, &t.title);
    set(tag, ItemKey::AlbumTitle, &t.album);
    set(tag, ItemKey::AlbumArtist, &t.albumartist);
    set(tag, ItemKey::Genre, &t.genre);
    set(tag, ItemKey::RecordingDate, &t.year);
    if let Ok(n) = t.track.split('/').next().unwrap_or("").trim().parse::<u32>() {
        tag.set_track(n);
    }
    // ID3v2.3 is what Windows Explorer and most car stereos read reliably.
    tag.save_to_path(path, WriteOptions::default().use_id3v23(true))
        .map_err(|e| e.to_string())
}

/// Read tags back (used for verification / showing what was written).
pub fn read_tags(path: &Path) -> Result<HashMap<String, String>, String> {
    use lofty::prelude::*;
    use lofty::tag::ItemKey;
    let file = lofty::read_from_path(path).map_err(|e| e.to_string())?;
    let mut m = HashMap::new();
    if let Some(tag) = file.primary_tag() {
        for (k, key) in [
            ("artist", ItemKey::TrackArtist),
            ("title", ItemKey::TrackTitle),
            ("album", ItemKey::AlbumTitle),
            ("albumartist", ItemKey::AlbumArtist),
            ("genre", ItemKey::Genre),
            ("year", ItemKey::RecordingDate),
            ("track", ItemKey::TrackNumber),
        ] {
            if let Some(v) = tag.get_string(&key) {
                m.insert(k.to_string(), v.to_string());
            }
        }
        m.insert("format".into(), format!("{:?}", tag.tag_type()));
    }
    Ok(m)
}
