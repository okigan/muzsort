mod lookup;
mod media;

use std::collections::HashMap;
use std::path::PathBuf;

use serde::Serialize;

#[derive(Serialize)]
struct Tools {
    ffmpeg: Option<String>,
    fpcalc: Option<String>,
    platform: &'static str,
    default_out_dir: Option<String>,
    builtin_acoustid: bool,
}

#[tauri::command]
fn check_tools(app: tauri::AppHandle) -> Tools {
    use tauri::Manager;
    let music = app.path().audio_dir().ok().map(|p| p.join("muzsort").to_string_lossy().to_string());
    Tools {
        ffmpeg: media::find_tool("ffmpeg").map(|p| p.to_string_lossy().into()),
        fpcalc: media::find_tool("fpcalc").map(|p| p.to_string_lossy().into()),
        platform: std::env::consts::OS,
        default_out_dir: music,
        builtin_acoustid: lookup::builtin_acoustid_key().is_some(),
    }
}

/// Expand files/folders into video files and probe each one.
#[tauri::command]
async fn add_paths(paths: Vec<String>) -> Result<Vec<media::ProbeInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let files = media::scan(&paths);
        std::thread::scope(|s| {
            let handles: Vec<_> = files
                .chunks(files.len().div_ceil(4).max(1))
                .map(|chunk| s.spawn(move || chunk.iter().map(|p| media::probe(p)).collect::<Vec<_>>()))
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        })
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn extract(job: media::ExtractJob) -> Result<media::ExtractResult, String> {
    tauri::async_runtime::spawn_blocking(move || media::extract(&job))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn lookup(path: String, artist: String, title: String, duration: f64, services: lookup::Services) -> lookup::LookupResult {
    lookup::lookup(&PathBuf::from(path), &artist, &title, duration, &services).await
}

#[tauri::command]
async fn acoustid_request_link(app_key: String) -> Result<lookup::LinkInfo, String> {
    let app_key = if app_key.trim().is_empty() { lookup::builtin_acoustid_key().unwrap_or("").to_string() } else { app_key };
    let device = format!("muzsort on {}", std::env::consts::OS);
    lookup::acoustid_request_link(&app_key, &device).await
}

#[tauri::command]
async fn acoustid_link_status(app_key: String, user_key: String) -> Result<String, String> {
    let app_key = if app_key.trim().is_empty() { lookup::builtin_acoustid_key().unwrap_or("").to_string() } else { app_key };
    lookup::acoustid_link_status(&app_key, &user_key).await
}

#[tauri::command]
async fn lookup_details(mbid: String) -> Result<lookup::Candidate, String> {
    lookup::recording_details(&mbid).await
}

#[tauri::command]
fn read_tags(path: String) -> Result<HashMap<String, String>, String> {
    media::read_tags(&PathBuf::from(path))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![check_tools, add_paths, extract, lookup, lookup_details, read_tags, acoustid_request_link, acoustid_link_status])
        .run(tauri::generate_context!())
        .expect("error while running muzsort");
}

#[cfg(test)]
mod tests {
    use super::media::*;

    #[test]
    fn sanitises_names() {
        assert_eq!(safe_filename("AC/DC: Back in Black?"), "AC_DC_ Back in Black_");
        assert_eq!(safe_filename("con"), "_con");
        assert_eq!(safe_filename("  dots... "), "dots");
    }

    /// End-to-end on the sample in data/ (skipped if missing or ffmpeg absent).
    #[test]
    fn extracts_sample() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/1789.mp4");
        if !src.exists() || find_tool("ffmpeg").is_none() {
            return;
        }
        let info = probe(&src);
        assert_eq!(info.codec, "aac");
        let out = std::env::temp_dir().join("muzsort-test");
        let _ = std::fs::remove_dir_all(&out);
        for (mode, ext) in [("copy", "m4a"), ("mp3", "mp3")] {
            let job = ExtractJob {
                src: src.to_string_lossy().into(),
                codec: info.codec.clone(),
                out_dir: out.to_string_lossy().into(),
                base_name: "Test Artist - Test: Title".into(),
                mode: mode.into(),
                quality: "192k".into(),
                overwrite: true,
                tags: Tags { artist: "Test Artist".into(), title: "Test: Title".into(), album: "Album".into(),
                             track: "3".into(), year: "2011".into(), ..Default::default() },
            };
            let r = extract(&job).unwrap();
            assert!(r.output.ends_with(&format!("Test Artist - Test_ Title.{ext}")), "{}", r.output);
            let t = read_tags(std::path::Path::new(&r.output)).unwrap();
            assert_eq!(t.get("artist").map(String::as_str), Some("Test Artist"));
            assert_eq!(t.get("title").map(String::as_str), Some("Test: Title"));
            assert_eq!(t.get("track").map(String::as_str), Some("3"));
            let p = probe(std::path::Path::new(&r.output));
            assert!((p.duration - info.duration).abs() < 1.0, "duration {} vs {}", p.duration, info.duration);
        }
    }
}
