//! Song identification and tag lookup.
//!
//! Audio recognition ("Shazam-like"), cheapest first:
//!   1. AcoustID  – Chromaprint fingerprint of the whole track, free, returns MusicBrainz ids.
//!   2. AudD      – identifies a ~12 s snippet, robust to talking/noise in music videos (paid, 300 free).
//!   3. ACRCloud  – same idea, the engine behind many commercial apps (paid, 14-day trial).
//! Text search on MusicBrainz (artist/title from the file name) is the fallback.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::media::{clip_mp3, clip_offsets, find_tool};

const MB: &str = "https://musicbrainz.org/ws/2";
const ACOUSTID: &str = "https://api.acoustid.org/v2";
const AUDD: &str = "https://api.audd.io/";

#[derive(Debug, Clone, Serialize, Default)]
pub struct Candidate {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub albumartist: String,
    pub year: String,
    pub track: String,
    pub genre: String,
    pub length: u32,
    pub score: u32,
    pub source: String,
    /// "audio" (recognised from the sound) or "text" (matched by name)
    pub kind: String,
    pub mbid: String,
}

/// API credentials from the Settings dialog. Empty = service disabled.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct Services {
    #[serde(default)]
    pub acoustid_key: String,
    #[serde(default)]
    pub acoustid_user: String,
    #[serde(default)]
    pub audd_token: String,
    #[serde(default)]
    pub acr_host: String,
    #[serde(default)]
    pub acr_key: String,
    #[serde(default)]
    pub acr_secret: String,
    /// Keep asking the paid services even when a free one already found a confident match.
    #[serde(default)]
    pub always_all: bool,
}

#[derive(Debug, Serialize)]
pub struct LookupResult {
    pub candidates: Vec<Candidate>,
    /// One line per service: what it said (shown in the lookup dialog).
    pub log: Vec<String>,
}

// ------------------------------------------------------------------------ http

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(concat!("muzsort/", env!("CARGO_PKG_VERSION"), " ( https://musicbrainz.org/doc/MusicBrainz_API )"))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap()
    })
}

/// Per-service minimum spacing between requests.
async fn throttle(service: &'static str, min: Duration) {
    static LAST: OnceLock<Mutex<HashMap<&'static str, Instant>>> = OnceLock::new();
    let mut map = LAST.get_or_init(|| Mutex::new(HashMap::new())).lock().await;
    if let Some(t) = map.get(service) {
        let elapsed = t.elapsed();
        if elapsed < min {
            tokio::time::sleep(min - elapsed).await;
        }
    }
    map.insert(service, Instant::now());
}

/// GET JSON from MusicBrainz. 503/429 mean "rate limited" (often their *global* limiter
/// when the service is busy), so honour Retry-After and try again with backoff.
async fn mb_get(url: &str) -> Result<Value, String> {
    const ATTEMPTS: u32 = 6;
    for attempt in 1..=ATTEMPTS {
        throttle("mb", Duration::from_millis(1100)).await;
        let r = client().get(url).header("Accept", "application/json").send().await.map_err(|e| e.to_string())?;
        let status = r.status();
        if status.is_success() {
            return r.json().await.map_err(|e| e.to_string());
        }
        let retryable = status.as_u16() == 429 || status.is_server_error();
        if !retryable || attempt == ATTEMPTS {
            return Err(if retryable {
                "MusicBrainz is busy right now (rate limited) – try again in a minute".into()
            } else {
                format!("HTTP {status}")
            });
        }
        let after = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(1);
        tokio::time::sleep(Duration::from_millis(after * 1000 * attempt as u64 + 250)).await;
    }
    unreachable!()
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn year_of(date: &str) -> String {
    date.chars().take(4).filter(|c| c.is_ascii_digit()).collect()
}

// ------------------------------------------------------------------ MusicBrainz

fn artist_credit(v: &Value) -> String {
    v.as_array()
        .map(|a| a.iter().map(|c| format!("{}{}", s(c, "name"), s(c, "joinphrase"))).collect())
        .unwrap_or_default()
}

/// Prefer official studio albums, then the earliest release.
fn best_release(releases: &[Value]) -> Option<&Value> {
    releases.iter().min_by_key(|r| {
        let rg = &r["release-group"];
        let primary = s(rg, "primary-type");
        let secondary = rg["secondary-types"].as_array().map(|a| a.len()).unwrap_or(0);
        let status = if s(r, "status").is_empty() || s(r, "status") == "Official" { 0 } else { 1 };
        let kind = if primary == "Album" && secondary == 0 { 0 } else if primary == "Album" || primary == "EP" { 1 } else { 2 };
        let date = s(r, "date");
        (status, kind, if date.is_empty() { "9999".to_string() } else { date })
    })
}

fn title_case(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        })
        .collect::<Vec<String>>()
        .join(" ")
}

fn top_named(v: &Value) -> Option<String> {
    v.as_array()
        .and_then(|t| t.iter().max_by_key(|x| x["count"].as_i64().unwrap_or(0)))
        .map(|t| title_case(&s(t, "name")))
}

fn from_recording(rec: &Value, source: &str, kind: &str, score: u32) -> Candidate {
    let empty = vec![];
    let rel = best_release(rec["releases"].as_array().unwrap_or(&empty));
    let mut c = Candidate {
        artist: artist_credit(&rec["artist-credit"]),
        title: s(rec, "title"),
        year: year_of(&s(rec, "first-release-date")),
        genre: top_named(&rec["genres"]).or_else(|| top_named(&rec["tags"])).unwrap_or_default(),
        length: (rec["length"].as_u64().unwrap_or(0) / 1000) as u32,
        score,
        source: source.into(),
        kind: kind.into(),
        mbid: s(rec, "id"),
        ..Default::default()
    };
    if let Some(rel) = rel {
        c.album = s(rel, "title");
        c.albumartist = artist_credit(&rel["artist-credit"]);
        if c.year.is_empty() {
            c.year = year_of(&s(rel, "date"));
        }
        if let Some(t) = rel["media"]
            .as_array()
            .and_then(|m| m.first())
            .and_then(|m| m["track"].as_array().or(m["tracks"].as_array()).and_then(|t| t.first()).cloned())
        {
            c.track = s(&t, "number");
        }
    }
    c
}

fn lucene(s: &str) -> String {
    s.chars()
        .flat_map(|c| if "+-&|!(){}[]^\"~*?:\\/".contains(c) { vec!['\\', c] } else { vec![c] })
        .collect()
}

pub async fn search_musicbrainz(artist: &str, title: &str, duration: f64) -> Result<Vec<Candidate>, String> {
    let mut parts = vec![];
    if !title.trim().is_empty() {
        parts.push(format!("recording:\"{}\"", lucene(title.trim())));
    }
    if !artist.trim().is_empty() {
        parts.push(format!("artist:\"{}\"", lucene(artist.trim())));
    }
    if parts.is_empty() {
        return Ok(vec![]);
    }
    let base = parts.join(" AND ");
    let mut queries = vec![];
    if duration > 0.0 {
        let ms = (duration * 1000.0) as i64;
        queries.push(format!("{base} AND dur:[{} TO {}]", ms - 4000, ms + 4000));
    }
    queries.push(base);
    for q in queries {
        let url = format!("{MB}/recording?query={}&fmt=json&limit=15", urlencoding::encode(&q));
        let data = mb_get(&url).await?;
        let out: Vec<Candidate> = data["recordings"]
            .as_array()
            .map(|a| a.iter().map(|r| from_recording(r, "MusicBrainz", "text", r["score"].as_u64().unwrap_or(0) as u32)).collect())
            .unwrap_or_default();
        if !out.is_empty() {
            return Ok(out);
        }
    }
    Ok(vec![])
}

/// Full details for a recording (year, track number, album artist, genre).
pub async fn recording_details(mbid: &str) -> Result<Candidate, String> {
    let url = format!("{MB}/recording/{mbid}?inc=artist-credits+releases+release-groups+media+genres+tags&fmt=json");
    Ok(from_recording(&mb_get(&url).await?, "MusicBrainz", "text", 100))
}

// ---------------------------------------------------------------------- AcoustID

fn fingerprint(path: &Path) -> Result<(u64, String), String> {
    let fpcalc = find_tool("fpcalc").ok_or("fpcalc (Chromaprint) not found")?;
    let mut cmd = std::process::Command::new(fpcalc);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.arg("-json").arg(path).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("fpcalc failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    Ok((v["duration"].as_f64().unwrap_or(0.0).round() as u64, s(&v, "fingerprint")))
}

pub async fn acoustid(path: &Path, sv: &Services) -> Result<Vec<Candidate>, String> {
    let p = path.to_path_buf();
    let (duration, fp) = tokio::task::spawn_blocking(move || fingerprint(&p)).await.map_err(|e| e.to_string())??;
    let dur = duration.to_string();
    let mut form = vec![
        ("duration", dur.as_str()),
        ("fingerprint", fp.as_str()),
        ("meta", "recordings releasegroups compress"),
        ("format", "json"),
    ];
    let key = app_key(sv);
    let mut req = client().post(format!("{ACOUSTID}/lookup")).header("Acoustid-App-Key", key.as_str());
    if !sv.acoustid_user.trim().is_empty() {
        req = req.header("Acoustid-User-Key", sv.acoustid_user.trim());
    }
    // Header and form both carry the key: older API versions only read the form.
    form.push(("client", key.as_str()));
    let mut data = Value::Null;
    for attempt in 1..=3u64 {
        throttle("acoustid", Duration::from_millis(400)).await;
        let r = req.try_clone().unwrap().form(&form).send().await.map_err(|e| e.to_string())?;
        let retry = r.status().as_u16() == 429 || r.status().is_server_error();
        data = r.json().await.unwrap_or(Value::Null);
        if !retry {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1000 * attempt)).await;
    }
    if s(&data, "status") != "ok" {
        let msg = s(&data["error"], "message");
        return Err(match data["error"]["code"].as_i64() {
            Some(4) => "invalid application key (the key from acoustid.org/api-key is a *user* key)".into(),
            Some(21) => "AcoustID now needs your personal user key – use “Link account” in Settings".into(),
            _ if msg.is_empty() => "lookup failed".into(),
            _ => msg,
        });
    }
    let mut out = vec![];
    for res in data["results"].as_array().into_iter().flatten() {
        let score = (res["score"].as_f64().unwrap_or(0.0) * 100.0).round() as u32;
        for rec in res["recordings"].as_array().into_iter().flatten() {
            if s(rec, "title").is_empty() {
                continue;
            }
            let groups = rec["releasegroups"].as_array().cloned().unwrap_or_default();
            let g = groups
                .iter()
                .find(|g| s(g, "type") == "Album" && g.get("secondarytypes").is_none())
                .or(groups.first());
            out.push(Candidate {
                artist: rec["artists"]
                    .as_array()
                    .map(|a| a.iter().map(|x| format!("{}{}", s(x, "name"), s(x, "joinphrase"))).collect::<String>())
                    .unwrap_or_default(),
                title: s(rec, "title"),
                album: g.map(|g| s(g, "title")).unwrap_or_default(),
                length: rec["duration"].as_f64().unwrap_or(0.0) as u32,
                score,
                source: "AcoustID".into(),
                kind: "audio".into(),
                mbid: s(rec, "id"),
                ..Default::default()
            });
        }
    }
    Ok(out)
}

#[derive(Debug, Serialize)]
pub struct LinkInfo {
    pub user_key: String,
    pub url: String,
    pub code: String,
}

/// Start AcoustID's device-link flow: the user approves in the browser, we keep the user key.
pub async fn acoustid_request_link(app_key: &str, device: &str) -> Result<LinkInfo, String> {
    let url = format!(
        "{ACOUSTID}/user/request_link?client={}&device={}&format=json",
        urlencoding::encode(app_key.trim()),
        urlencoding::encode(device)
    );
    let v: Value = client().get(url).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    if s(&v, "status") != "ok" {
        return Err(s(&v["error"], "message"));
    }
    let u = &v["user"];
    Ok(LinkInfo { user_key: s(u, "apikey"), url: s(&u["link"], "url"), code: s(&u["link"], "code") })
}

/// "pending" | "approved" | "declined" | "expired" | "revoked" | "unknown"
pub async fn acoustid_link_status(app_key: &str, user_key: &str) -> Result<String, String> {
    let url = format!(
        "{ACOUSTID}/user/link_status?client={}&user={}&format=json",
        urlencoding::encode(app_key.trim()),
        urlencoding::encode(user_key.trim())
    );
    let v: Value = client().get(url).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    let st = s(&v["key"], "state");
    Ok(if st.is_empty() { s(&v["user"], "state") } else { st })
}

// -------------------------------------------------------------------------- AudD

const CLIP_SECS: f64 = 12.0;

async fn clip(path: &Path, start: f64) -> Result<Vec<u8>, String> {
    let p = path.to_path_buf();
    tokio::task::spawn_blocking(move || clip_mp3(&p, start, CLIP_SECS)).await.map_err(|e| e.to_string())?
}

fn audd_candidate(r: &Value) -> Candidate {
    let am = &r["apple_music"];
    let sp = &r["spotify"];
    let genre = am["genreNames"]
        .as_array()
        .and_then(|g| g.iter().filter_map(Value::as_str).find(|g| *g != "Music"))
        .unwrap_or("")
        .to_string();
    let length = am["durationInMillis"].as_u64().or(sp["duration_ms"].as_u64()).unwrap_or(0) / 1000;
    let mbid = r["musicbrainz"].as_array().and_then(|a| a.first()).map(|m| s(m, "id")).unwrap_or_default();
    Candidate {
        artist: s(r, "artist"),
        title: s(r, "title"),
        album: { let a = s(r, "album"); if a.is_empty() { s(am, "albumName") } else { a } },
        albumartist: String::new(),
        year: year_of(&s(r, "release_date")),
        track: s(am, "trackNumber"),
        genre,
        length: length as u32,
        score: 95, // AudD only returns confident matches and has no score
        source: "AudD".into(),
        kind: "audio".into(),
        mbid,
    }
}

pub async fn audd(path: &Path, duration: f64, token: &str) -> Result<Vec<Candidate>, String> {
    for start in clip_offsets(duration, CLIP_SECS).into_iter().take(2) {
        let bytes = clip(path, start).await?;
        let form = reqwest::multipart::Form::new()
            .text("api_token", token.trim().to_string())
            .text("return", "apple_music,spotify,musicbrainz")
            .part("file", reqwest::multipart::Part::bytes(bytes).file_name("clip.mp3").mime_str("audio/mpeg").unwrap());
        throttle("audd", Duration::from_millis(300)).await;
        let v: Value = client()
            .post(AUDD)
            .multipart(form)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        if s(&v, "status") == "error" {
            let code = v["error"]["error_code"].as_i64().unwrap_or(0);
            return Err(match code {
                900 | 901 => "invalid API token – check Settings".into(),
                902 => "request limit reached for this token".into(),
                _ => s(&v["error"], "error_message"),
            });
        }
        if v["result"].is_object() {
            return Ok(vec![audd_candidate(&v["result"])]);
        }
    }
    Ok(vec![])
}

// ---------------------------------------------------------------------- ACRCloud

fn acr_sign(secret: &str, key: &str, timestamp: &str) -> String {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    let msg = format!("POST\n/v1/identify\n{key}\naudio\n1\n{timestamp}");
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(msg.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

fn acr_candidate(m: &Value) -> Candidate {
    let mb = &m["external_metadata"]["musicbrainz"];
    let mbid = if mb.is_array() { s(&mb[0]["track"], "id") } else { s(&mb["track"], "id") };
    Candidate {
        artist: m["artists"]
            .as_array()
            .map(|a| a.iter().map(|x| s(x, "name")).collect::<Vec<_>>().join(", "))
            .unwrap_or_default(),
        title: s(m, "title"),
        album: s(&m["album"], "name"),
        albumartist: String::new(),
        year: year_of(&s(m, "release_date")),
        track: String::new(),
        genre: m["genres"].as_array().and_then(|g| g.first()).map(|g| s(g, "name")).unwrap_or_default(),
        length: (m["duration_ms"].as_u64().unwrap_or(0) / 1000) as u32,
        score: m["score"].as_u64().unwrap_or(90) as u32,
        source: "ACRCloud".into(),
        kind: "audio".into(),
        mbid,
    }
}

pub async fn acrcloud(path: &Path, duration: f64, sv: &Services) -> Result<Vec<Candidate>, String> {
    let host = sv.acr_host.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/');
    for start in clip_offsets(duration, CLIP_SECS).into_iter().take(2) {
        let bytes = clip(path, start).await?;
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs().to_string();
        let form = reqwest::multipart::Form::new()
            .text("access_key", sv.acr_key.trim().to_string())
            .text("data_type", "audio")
            .text("signature_version", "1")
            .text("timestamp", ts.clone())
            .text("signature", acr_sign(sv.acr_secret.trim(), sv.acr_key.trim(), &ts))
            .text("sample_bytes", bytes.len().to_string())
            .part("sample", reqwest::multipart::Part::bytes(bytes).file_name("clip.mp3").mime_str("audio/mpeg").unwrap());
        throttle("acr", Duration::from_millis(300)).await;
        let v: Value = client()
            .post(format!("https://{host}/v1/identify"))
            .multipart(form)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        match v["status"]["code"].as_i64().unwrap_or(-1) {
            0 => {
                let mut out: Vec<Candidate> =
                    v["metadata"]["music"].as_array().into_iter().flatten().map(acr_candidate).collect();
                out.sort_by(|a, b| b.score.cmp(&a.score));
                return Ok(out);
            }
            1001 => continue, // no result: try another part of the track
            3001 | 3014 => return Err("invalid access key/secret – check Settings".into()),
            3003 | 3015 => return Err("request limit reached".into()),
            _ => return Err(s(&v["status"], "msg")),
        }
    }
    Ok(vec![])
}

// ------------------------------------------------------------------- orchestration

/// Application key baked in at build time (`MUZSORT_ACOUSTID_APP_KEY=... npm run build`),
/// so end users only need their personal user key.
pub fn builtin_acoustid_key() -> Option<&'static str> {
    option_env!("MUZSORT_ACOUSTID_APP_KEY").filter(|k| !k.trim().is_empty())
}

fn app_key(sv: &Services) -> String {
    let k = sv.acoustid_key.trim();
    if k.is_empty() { builtin_acoustid_key().unwrap_or("").to_string() } else { k.to_string() }
}

pub fn audio_services(sv: &Services) -> Vec<&'static str> {
    let mut v = vec![];
    if !app_key(sv).is_empty() && find_tool("fpcalc").is_some() {
        v.push("AcoustID");
    }
    if !sv.audd_token.trim().is_empty() {
        v.push("AudD");
    }
    if !sv.acr_host.trim().is_empty() && !sv.acr_key.trim().is_empty() && !sv.acr_secret.trim().is_empty() {
        v.push("ACRCloud");
    }
    v
}

pub async fn lookup(path: &Path, artist: &str, title: &str, duration: f64, sv: &Services) -> LookupResult {
    let mut results: Vec<Candidate> = vec![];
    let mut log = vec![];
    let confident = |r: &[Candidate]| r.iter().any(|c| c.kind == "audio" && c.score >= 80);

    for svc in audio_services(sv) {
        if confident(&results) && !sv.always_all {
            log.push(format!("{svc}: skipped (already identified)"));
            continue;
        }
        let r = match svc {
            "AcoustID" => acoustid(path, sv).await,
            "AudD" => audd(path, duration, &sv.audd_token).await,
            _ => acrcloud(path, duration, sv).await,
        };
        match r {
            Ok(r) if r.is_empty() => log.push(format!("{svc}: not recognised")),
            Ok(r) => {
                log.push(format!("{svc}: {} match{}", r.len(), if r.len() == 1 { "" } else { "es" }));
                results.extend(r);
            }
            Err(e) => log.push(format!("{svc}: {e}")),
        }
    }
    if audio_services(sv).is_empty() {
        log.push("Audio recognition is off – add a service in Settings".into());
    }

    // Name-based search: always useful as extra options, essential when nothing was recognised.
    if !confident(&results) || results.len() < 3 {
        match search_musicbrainz(artist, title, duration).await {
            Ok(r) => {
                log.push(format!("MusicBrainz text search: {} result{}", r.len(), if r.len() == 1 { "" } else { "s" }));
                results.extend(r);
            }
            Err(e) => log.push(format!("MusicBrainz: {e}")),
        }
    }

    // De-duplicate: same recording id, or same artist+title from different services.
    let mut seen = std::collections::HashSet::new();
    results.retain(|c| {
        let k1 = (!c.mbid.is_empty()).then(|| c.mbid.clone());
        let k2 = format!("{}|{}", c.artist.to_lowercase(), c.title.to_lowercase());
        let new = k1.map(|k| seen.insert(k)).unwrap_or(true) & seen.insert(k2);
        new
    });
    LookupResult { candidates: results, log }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Example from ACRCloud's signing docs shape: deterministic HMAC-SHA1/base64.
    #[test]
    fn acr_signature_is_stable() {
        let sig = acr_sign("secret", "key", "1700000000");
        assert_eq!(sig.len(), 28);
        assert_eq!(sig, acr_sign("secret", "key", "1700000000"));
    }

    #[test]
    fn offsets_skip_intro() {
        let o = clip_offsets(238.0, 12.0);
        assert!(o[0] > 60.0 && o[0] < 100.0, "{o:?}");
        assert_eq!(clip_offsets(8.0, 12.0), vec![0.0]);
    }
}
