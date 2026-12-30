use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use natord::compare as natural_compare;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::UpdaterExt;
use walkdir::WalkDir;

const VIDEO_EXTENSIONS: &[&str] = &["mkv", "mp4", "avi", "webm", "mov", "m4v"];
const ANILIST_QUERY: &str = "query ($search: String) { Media(search: $search, type: ANIME) { coverImage { large extraLarge } synonyms } }";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    #[serde(default)]
    root_directory: Option<String>,
    #[serde(default)]
    player_path: Option<String>,
    #[serde(default)]
    vlc_path: Option<String>,
    #[serde(default = "empty_object")]
    preferences: Value,
}

fn empty_object() -> Value {
    json!({})
}

struct Inner {
    state_file: PathBuf,
    cache_dir: PathBuf,
    cache_lock: Mutex<()>,
    persisted: Mutex<PersistedState>,
    watcher: Mutex<Option<RecommendedWatcher>>,
    scan_generation: AtomicU64,
}

struct Shared(Arc<Inner>);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Episode {
    raw_name: String,
    full_path: String,
    uploader: String,
    show: String,
    episode: String,
    season: String,
    rest: String,
    special: bool,
    added_timestamp: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Show {
    series_id: String,
    title: String,
    folder_path: String,
    episodes: Vec<Episode>,
    added_timestamp: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cover_image: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateInfo {
    version: String,
    notes: Option<String>,
}

#[derive(Debug)]
struct VideoFile {
    file_name: String,
    full_path: PathBuf,
    added_timestamp: u64,
}

struct ParseCleanupRegexes {
    uploader: Regex,
    leading_group: Regex,
    special: Regex,
    title_groups: Regex,
    quality: Regex,
    trailing: Regex,
    spaces: Regex,
    rest_groups: Regex,
    rest_quality: Regex,
    rest_separators: Regex,
}

fn parse_cleanup_regexes() -> &'static ParseCleanupRegexes {
    static REGEXES: OnceLock<ParseCleanupRegexes> = OnceLock::new();
    REGEXES.get_or_init(|| ParseCleanupRegexes {
        uploader: Regex::new(r"^\[([^\]]+)\]").unwrap(),
        leading_group: Regex::new(r"^\[[^\]]*\]\s*").unwrap(),
        special: Regex::new(r"(?i)\b(?:special|ova|oad|recap|bonus|nced|ncop)\b").unwrap(),
        title_groups: Regex::new(r"\[[^\]]*\]|\([^)]*\)").unwrap(),
        quality: Regex::new(r"(?i)\b(?:\d{3,4}p|4k|x265|x264|HEVC|AVC|H264|H265|AAC|FLAC|AC3|Bonus|Recap|Special|OVA|OAD|NCED|NCOP)\b").unwrap(),
        trailing: Regex::new(r"[-–—\s]+$").unwrap(),
        spaces: Regex::new(r"\s+").unwrap(),
        rest_groups: Regex::new(r"\[[^\]]*\]").unwrap(),
        rest_quality: Regex::new(r"(?i)\b(?:\d{3,4}p|4k|x26[45]|HEVC|AVC|H\.?26[45]|AAC|FLAC|AC3|WEB[ -]?DL|Blu[ -]?ray|BD|HDR|DTS|OPUS|10bit|Dual Audio|MultiSub)\b").unwrap(),
        rest_separators: Regex::new(r"[._]+").unwrap(),
    })
}

fn with_state<T>(state: &State<'_, Shared>, callback: impl FnOnce(&mut PersistedState) -> T) -> T {
    let mut persisted = state.0.persisted.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    callback(&mut persisted)
}

fn save_inner(inner: &Inner) -> Result<(), String> {
    let persisted = inner.persisted.lock().map_err(|e| e.to_string())?.clone();
    let json = serde_json::to_vec_pretty(&persisted).map_err(|e| e.to_string())?;
    fs::write(&inner.state_file, json).map_err(|e| format!("Could not save app settings: {e}"))
}

fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .map(|ext| VIDEO_EXTENSIONS.iter().any(|valid| ext.eq_ignore_ascii_case(valid)))
        .unwrap_or(false)
}

fn validated_library_video(inner: &Inner, file_path: &str) -> Result<PathBuf, String> {
    let root = inner
        .persisted
        .lock()
        .map_err(|e| e.to_string())?
        .root_directory
        .clone()
        .ok_or_else(|| "Choose a library folder first.".to_string())?;
    let root = fs::canonicalize(root).map_err(|_| "The library folder is unavailable.".to_string())?;
    let target = fs::canonicalize(file_path).map_err(|_| "The video file is unavailable.".to_string())?;
    if !target.starts_with(&root) || !target.is_file() || !is_video(&target) {
        return Err("Select a video inside the library folder.".to_string());
    }
    Ok(target)
}

fn timestamp_from_metadata(metadata: Option<fs::Metadata>) -> u64 {
    metadata
        .as_ref()
        .and_then(|metadata| metadata.created().or_else(|_| metadata.modified()).ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
                .unwrap_or_default()
        })
}

fn get_videos_recursively(root: &Path) -> Vec<VideoFile> {
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().is_file() || !is_video(entry.path()) {
                return None;
            }
            Some(VideoFile {
                file_name: entry.file_name().to_string_lossy().to_string(),
                full_path: entry.path().to_path_buf(),
                added_timestamp: timestamp_from_metadata(entry.metadata().ok()),
            })
        })
        .collect()
}

struct EpisodePattern {
    regex: Regex,
    season_group: Option<usize>,
    episode_group: usize,
    trailing_group: Option<usize>,
}

fn parse_patterns() -> &'static [EpisodePattern] {
    static PATTERNS: OnceLock<Vec<EpisodePattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        // Ordered from explicit markers to the more ambiguous dash-number form.
        // Keep this list format-based: release groups change and don't own one syntax.
        [
            (r"(?i)(?:^|[\s._-])S(\d+)[\s._-]*E(\d+(?:\.\d+)?(?:v\d+)?)([\s._-]|$)", Some(1), 2, Some(3)),
            (r"(?i)(?:^|[\s._-])(?:Season|S)[\s._-]*(\d+)[\s._-]*(?:Episode|Ep\.?)\s*(\d+(?:\.\d+)?(?:v\d+)?)([\s._-]|$)", Some(1), 2, Some(3)),
            (r"(?i)(?:^|[\s._-])S(\d+)[\s._-]+(\d+(?:\.\d+)?(?:v\d+)?)([\s._-]|\[|\(|$)", Some(1), 2, Some(3)),
            (r"(?i)(?:^|[\s._-])(?:Episode|Ep\.?)\s*(\d+(?:\.\d+)?(?:v\d+)?)([\s._-]|$)", None, 1, Some(2)),
            (r"(?i)(?:^|[\s._-])E(\d{2,3}(?:\.\d+)?(?:v\d+)?)([\s._-]|$)", None, 1, Some(2)),
            (r"(?i)\s+-\s+(\d+(?:\.\d+)?(?:v\d+)?)([\s._-]|\[|\(|$)", None, 1, Some(2)),
        ]
        .into_iter()
        .map(|(pattern, season_group, episode_group, trailing_group)| EpisodePattern {
            regex: Regex::new(pattern).expect("episode filename regex must compile"),
            season_group,
            episode_group,
            trailing_group,
        })
        .collect()
    })
}

fn pattern_match(name: &str, patterns: &[EpisodePattern]) -> Option<(usize, usize, usize, String, String)> {
    for (index, pattern) in patterns.iter().enumerate() {
        if let Some(captures) = pattern.regex.captures(name) {
            let whole = captures.get(0)?;
            let episode = captures.get(pattern.episode_group).map(|m| m.as_str())?;
            let season = pattern
                .season_group
                .and_then(|group| captures.get(group))
                .map(|m| m.as_str())
                .unwrap_or("");
            let end = pattern
                .trailing_group
                .and_then(|group| captures.get(group))
                .map(|tail| whole.end().saturating_sub(tail.as_str().len()))
                .unwrap_or(whole.end());
            return Some((whole.start(), end, index, season.to_string(), episode.to_string()));
        }
    }
    None
}

fn series_folder_title(path: &Path) -> Option<String> {
    let mut parent = path.parent();
    while let Some(folder) = parent {
        let name = folder.file_name()?.to_string_lossy().trim().to_string();
        if name.is_empty() {
            return None;
        }
        let lower = name.to_ascii_lowercase();
        let season_only = lower.strip_prefix("season ").or_else(|| lower.strip_prefix("season"))
            .map(|suffix| suffix.trim().chars().all(|ch| ch.is_ascii_digit()))
            .unwrap_or(false)
            || (lower.starts_with('s') && lower[1..].chars().all(|ch| ch.is_ascii_digit()));
        let generic_folder = matches!(lower.as_str(), "episodes" | "episode" | "video" | "videos");
        if !season_only && !generic_folder {
            return Some(name);
        }
        parent = folder.parent();
    }
    None
}

fn normalize_series_season(title: &str) -> (String, Option<String>) {
    static SUFFIX: OnceLock<Regex> = OnceLock::new();
    let suffix = SUFFIX.get_or_init(|| {
        Regex::new(r"(?i)^(.*?)\s+(?:(\d+)(?:st|nd|rd|th)\s+season|season\s*(\d+)|(first|second|third|fourth|fifth|sixth|seventh|eighth|ninth|tenth)\s+season)$")
            .expect("series season suffix regex must compile")
    });
    let Some(captures) = suffix.captures(title.trim()) else {
        return (title.trim().to_string(), None);
    };
    let base = captures.get(1).map(|m| m.as_str().trim()).unwrap_or("");
    let number = captures.get(2).or_else(|| captures.get(3)).map(|m| m.as_str().to_string()).or_else(|| {
        let word = captures.get(4)?.as_str().to_ascii_lowercase();
        let number = match word.as_str() {
            "first" => 1, "second" => 2, "third" => 3, "fourth" => 4, "fifth" => 5,
            "sixth" => 6, "seventh" => 7, "eighth" => 8, "ninth" => 9, "tenth" => 10,
            _ => return None,
        };
        Some(number.to_string())
    });
    if base.is_empty() { return (title.trim().to_string(), None); }
    (base.to_string(), number)
}

fn parse_video(video: &VideoFile, patterns: &[EpisodePattern]) -> Episode {
    let cleanup = parse_cleanup_regexes();
    let raw_name = video.file_name.clone();
    let uploader = cleanup.uploader
        .captures(&raw_name)
        .and_then(|capture| capture.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();
    let mut name = raw_name.clone();
    if let Some(dot) = name.rfind('.') {
        name.truncate(dot);
    }
    name = cleanup.leading_group.replace(&name, "").to_string();
    let found = pattern_match(&name, patterns);
    let (episode, mut season) = found
        .as_ref()
        .map(|(_, _, _, season, episode)| (episode.clone(), season.clone()))
        .unwrap_or_default();
    let special = cleanup.special.is_match(&name) || episode.contains('.');
    let title_end = found.as_ref().map(|(start, _, _, _, _)| *start).unwrap_or(name.len());
    let title_part = &name[..title_end.min(name.len())];
    let grouped_title = cleanup.title_groups.replace_all(title_part, " ");
    let separated_title = cleanup.rest_separators.replace_all(&grouped_title, " ");
    let cleaned_title = cleanup.quality.replace_all(&separated_title, " ");
    let trimmed_title = cleanup.trailing.replace_all(&cleaned_title, "");
    let title = cleanup.spaces.replace_all(trimmed_title.trim(), " ").trim().to_string();
    let remaining = found
        .as_ref()
        .map(|(_, end, _, _, _)| &name[*end..])
        .unwrap_or("");
    let rest = cleanup.spaces
        .replace_all(
            &cleanup.rest_separators.replace_all(
                &cleanup.rest_quality.replace_all(&cleanup.rest_groups.replace_all(remaining, " "), " "),
                " ",
            ),
            " ",
        )
        .trim()
        .to_string();
    let show = if title.is_empty() {
        series_folder_title(&video.full_path).unwrap_or(name)
    } else {
        title
    };
    let (show, folder_season) = normalize_series_season(&show);
    if season.is_empty() {
        season = folder_season.unwrap_or_default();
    }
    Episode {
        raw_name,
        full_path: video.full_path.to_string_lossy().to_string(),
        uploader,
        show,
        episode,
        season,
        rest,
        special,
        added_timestamp: video.added_timestamp,
    }
}

fn number_or_zero(value: &str) -> f64 {
    value
        .split_once('v')
        .map(|(number, _)| number)
        .unwrap_or(value)
        .parse::<f64>()
        .unwrap_or(0.0)
}

fn scan_files(root: &Path) -> Vec<Show> {
    let videos = get_videos_recursively(root);
    let patterns = parse_patterns();
    let mut shows = Vec::<Show>::new();
    let mut indices = HashMap::<String, usize>::new();
    for video in &videos {
        let episode = parse_video(video, patterns);
        let key = episode.show.to_lowercase();
        let show_index = if let Some(index) = indices.get(&key) {
            *index
        } else {
            let index = shows.len();
            indices.insert(key.clone(), index);
            shows.push(Show {
                series_id: key.clone(),
                title: episode.show.clone(),
                folder_path: root.to_string_lossy().to_string(),
                episodes: Vec::new(),
                added_timestamp: 0,
                cover_image: None,
            });
            index
        };
        let show = &mut shows[show_index];
        show.added_timestamp = show.added_timestamp.max(episode.added_timestamp);
        show.episodes.push(episode);
    }
    for show in &mut shows {
        show.episodes.sort_by(|a, b| {
            number_or_zero(&a.season)
                .total_cmp(&number_or_zero(&b.season))
                .then_with(|| number_or_zero(&a.episode).total_cmp(&number_or_zero(&b.episode)))
                .then_with(|| natural_compare(&a.raw_name.to_lowercase(), &b.raw_name.to_lowercase()))
        });
    }
    shows
}

fn hex_digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn cover_candidates(title: &str, folder_title: &str) -> Vec<String> {
    let mut result = Vec::new();
    for candidate in [
        title.to_string(),
        title.chars().filter(|c| c.is_alphanumeric()).collect(),
        title.split(|c: char| c.is_whitespace() || c == '_' || c == '-').collect(),
        folder_title.to_string(),
    ] {
        if !candidate.is_empty() && !result.contains(&candidate) {
            result.push(candidate);
        }
    }
    result
}

async fn get_cached_cover(inner: &Inner, series_id: &str, title: &str, folder_title: &str, generation: u64) -> Option<String> {
    let (resolution, search_override) = inner.persisted.lock().ok().map(|state| {
        let resolution = state.preferences.get("coverResolution")
            .and_then(Value::as_str).filter(|value| *value == "extraLarge")
            .unwrap_or("large").to_string();
        let search_override = state.preferences.get("artworkSearchOverrides")
            .and_then(|overrides| overrides.get(series_id))
            .and_then(Value::as_str).map(str::trim).filter(|query| !query.is_empty()).map(str::to_string);
        (resolution, search_override)
    }).unwrap_or_else(|| ("large".to_string(), None));
    let mut hasher = Sha256::new();
    hasher.update(title.to_lowercase());
    hasher.update(":");
    hasher.update(&resolution);
    if let Some(query) = &search_override {
        hasher.update(":manual:");
        hasher.update(query.to_lowercase());
    }
    let cache_file = inner.cache_dir.join(format!("{}.jpg", hex_digest(&hasher.finalize())));
    if let Ok(bytes) = fs::read(&cache_file) {
        return Some(format!("data:image/jpeg;base64,{}", BASE64.encode(bytes)));
    }
    static CLIENT: OnceLock<Client> = OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .expect("default artwork HTTP client should initialize")
    });
    let mut cover_url = None::<String>;
    let candidates = search_override.map(|query| vec![query]).unwrap_or_else(|| cover_candidates(title, folder_title));
    for candidate in candidates {
        let response = match client
            .post("https://graphql.anilist.co")
            .json(&json!({ "query": ANILIST_QUERY, "variables": { "search": candidate } }))
            .send()
            .await
        {
            Ok(response) => response,
            Err(_) => continue,
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(data) = response.json::<Value>().await else { continue };
        let Some(cover) = data.get("data").and_then(|data| data.get("Media")).and_then(|media| media.get("coverImage")) else { continue };
        cover_url = cover.get(&resolution).or_else(|| cover.get("large")).and_then(Value::as_str).map(str::to_string);
        if cover_url.is_some() {
            break;
        }
    }
    let image = client.get(cover_url?).send().await.ok()?;
    if !image.status().is_success() {
        return None;
    }
    let content_type = image
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();
    let bytes = image.bytes().await.ok()?;
    let Ok(_cache_lock) = inner.cache_lock.lock() else { return None };
    if inner.scan_generation.load(Ordering::SeqCst) != generation {
        return None;
    }
    let _ = fs::write(&cache_file, &bytes);
    Some(format!("data:{};base64,{}", content_type, BASE64.encode(bytes)))
}

async fn scan_directory(app: AppHandle, inner: Arc<Inner>, root: PathBuf) -> Result<Vec<Show>, String> {
    if !root.is_dir() {
        return Err("The selected folder is not available.".to_string());
    }
    let generation = inner.scan_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let scan_root = root.clone();
    let shows = tauri::async_runtime::spawn_blocking(move || scan_files(&scan_root))
        .await
        .map_err(|error| format!("Could not scan the library: {error}"))?;
    let semaphore = Arc::new(tokio::sync::Semaphore::new(3));
    // Keep only the data needed by background artwork work. Cloning the full
    // Show vector here also duplicated every episode/path during startup scans.
    let cover_requests = shows
        .iter()
        .map(|show| {
            let folder = show
                .episodes
                .first()
                .and_then(|episode| Path::new(&episode.full_path).parent())
                .and_then(Path::file_name)
                .unwrap_or_else(|| root.file_name().unwrap_or_default())
                .to_string_lossy()
                .to_string();
            (show.series_id.clone(), show.title.clone(), folder)
        })
        .collect::<Vec<_>>();
    for (series_id, title, folder) in cover_requests {
        let permit_source = semaphore.clone();
        let shared = inner.clone();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let Ok(_permit) = permit_source.acquire_owned().await else { return };
            if shared.scan_generation.load(Ordering::SeqCst) != generation {
                return;
            }
            if let Some(cover) = get_cached_cover(&shared, &series_id, &title, &folder, generation).await {
                if shared.scan_generation.load(Ordering::SeqCst) == generation {
                    let _ = app.emit("cover-ready", json!({ "seriesId": series_id, "title": title, "cover": cover }));
                }
            }
        });
    }
    Ok(shows)
}

#[tauri::command]
async fn set_artwork_search(
    title: String,
    series_id: String,
    folder_title: String,
    search_term: String,
    app: AppHandle,
    state: State<'_, Shared>,
) -> Result<(), String> {
    let search_term = search_term.trim().to_string();
    {
        let mut persisted = state.0.persisted.lock().map_err(|error| error.to_string())?;
        if !persisted.preferences.is_object() {
            persisted.preferences = empty_object();
        }
        let preferences = persisted.preferences.as_object_mut().ok_or("App preferences are unavailable.")?;
        let overrides = preferences.entry("artworkSearchOverrides").or_insert_with(|| json!({}));
        let overrides = overrides.as_object_mut().ok_or("Artwork search settings are invalid.")?;
        if search_term.is_empty() {
            overrides.remove(&series_id);
        } else {
            overrides.insert(series_id.clone(), Value::String(search_term));
        }
    }
    save_inner(&state.0)?;

    let generation = state.0.scan_generation.load(Ordering::SeqCst);
    let cover = get_cached_cover(&state.0, &series_id, &title, &folder_title, generation)
        .await
        .ok_or_else(|| "AniList did not return artwork for that search. Try the series' exact AniList title.".to_string())?;
    let _ = app.emit("cover-ready", json!({ "seriesId": series_id, "title": title, "cover": cover }));
    Ok(())
}

fn start_watcher(app: AppHandle, inner: Arc<Inner>, root: Option<PathBuf>) {
    if let Ok(mut old) = inner.watcher.lock() {
        *old = None;
    }
    let Some(root) = root.filter(|path| path.is_dir()) else { return };
    let (sender, receiver) = mpsc::channel::<()>();
    let callback_sender = sender.clone();
    let mut watcher = match notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok() {
            let _ = callback_sender.send(());
        }
    }) {
        Ok(watcher) => watcher,
        Err(_) => return,
    };
    if watcher.watch(&root, RecursiveMode::Recursive).is_err() {
        return;
    }
    let weak: Weak<Inner> = Arc::downgrade(&inner);
    let thread_app = app.clone();
    let thread_root = root.clone();
    std::thread::spawn(move || loop {
        let timed_out = match receiver.recv_timeout(Duration::from_secs(120)) {
            Ok(()) => {
                loop {
                    match receiver.recv_timeout(Duration::from_millis(900)) {
                        Ok(()) => continue,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                false
            }
            Err(mpsc::RecvTimeoutError::Timeout) => true,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let Some(shared) = weak.upgrade() else { return };
        let future = scan_directory(thread_app.clone(), shared, thread_root.clone());
        if let Ok(shows) = tauri::async_runtime::block_on(future) {
            let _ = thread_app.emit("library-updated", shows);
        }
        if timed_out && weak.strong_count() == 0 {
            return;
        }
    });
    if let Ok(mut current) = inner.watcher.lock() {
        *current = Some(watcher);
    }
}

#[tauri::command]
fn get_root_directory(state: State<'_, Shared>) -> String {
    state
        .0
        .persisted
        .lock()
        .ok()
        .and_then(|data| data.root_directory.clone())
        .filter(|path| Path::new(path).is_dir())
        .unwrap_or_default()
}

#[tauri::command]
async fn select_directory(folder_path: String, app: AppHandle, state: State<'_, Shared>) -> Result<Vec<Show>, String> {
    let root = fs::canonicalize(&folder_path).map_err(|_| "Choose an available folder.".to_string())?;
    if !root.is_dir() {
        return Err("Choose a folder, not a file.".to_string());
    }
    with_state(&state, |persisted| persisted.root_directory = Some(root.to_string_lossy().to_string()));
    save_inner(&state.0)?;
    start_watcher(app.clone(), state.0.clone(), Some(root.clone()));
    scan_directory(app, state.0.clone(), root).await
}

#[tauri::command]
async fn check_initial_directory(app: AppHandle, state: State<'_, Shared>) -> Result<Option<Vec<Show>>, String> {
    let root = state
        .0
        .persisted
        .lock()
        .map_err(|e| e.to_string())?
        .root_directory
        .clone()
        .map(PathBuf::from);
    match root.filter(|path| path.is_dir()) {
        Some(root) => scan_directory(app, state.0.clone(), root).await.map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
async fn rescan_library(app: AppHandle, state: State<'_, Shared>) -> Result<Option<Vec<Show>>, String> {
    check_initial_directory(app, state).await
}

#[tauri::command]
async fn process_dropped_folder(folder_path: String, app: AppHandle, state: State<'_, Shared>) -> Result<Vec<Show>, String> {
    let root = fs::canonicalize(folder_path).map_err(|_| "Choose an available folder.".to_string())?;
    if !root.is_dir() {
        return Err("Choose a folder, not a file.".to_string());
    }
    scan_directory(app, state.0.clone(), root).await
}

#[tauri::command]
fn get_preferences(state: State<'_, Shared>) -> Value {
    state
        .0
        .persisted
        .lock()
        .map(|data| data.preferences.clone())
        .unwrap_or_else(|_| empty_object())
}

#[tauri::command]
fn save_preferences(preferences: Value, state: State<'_, Shared>) -> Result<(), String> {
    with_state(&state, |persisted| persisted.preferences = preferences);
    save_inner(&state.0)
}

#[tauri::command]
fn get_player_path(state: State<'_, Shared>) -> String {
    state
        .0
        .persisted
        .lock()
        .ok()
        .and_then(|data| data.player_path.clone().or(data.vlc_path.clone()))
        .unwrap_or_default()
}

#[tauri::command]
fn set_player_path(player_path: String, state: State<'_, Shared>) -> Result<String, String> {
    let path = fs::canonicalize(&player_path).map_err(|_| "Choose an available player executable.".to_string())?;
    if !path.is_file() || !path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("exe")) {
        return Err("Choose a Windows player executable (.exe).".to_string());
    }
    with_state(&state, |persisted| {
        persisted.player_path = Some(path.to_string_lossy().to_string());
        persisted.vlc_path = None;
    });
    save_inner(&state.0)?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
fn clear_player(state: State<'_, Shared>) -> Result<String, String> {
    with_state(&state, |persisted| {
        persisted.player_path = None;
        persisted.vlc_path = None;
    });
    save_inner(&state.0)?;
    Ok(String::new())
}

fn display_player_name(path: &str) -> String {
    let name = Path::new(path)
        .file_stem()
        .unwrap_or_else(|| OsStr::new(path))
        .to_string_lossy()
        .replace(['-', '_'], " ");
    let mut output = String::new();
    for (index, word) in name.split_whitespace().enumerate() {
        if index > 0 {
            output.push(' ');
        }
        if word.chars().count() <= 4 {
            output.push_str(&word.to_uppercase());
        } else {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                output.extend(first.to_uppercase());
                output.push_str(chars.as_str());
            }
        }
    }
    output
}

#[cfg(windows)]
fn windows_default_player() -> String {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "Shlwapi")]
    unsafe extern "system" {
        fn AssocQueryStringW(
            flags: u32,
            string: u32,
            association: *const u16,
            extra: *const u16,
            output: *mut u16,
            output_length: *mut u32,
        ) -> i32;
    }
    let association: Vec<u16> = OsStr::new(".mkv").encode_wide().chain(Some(0)).collect();
    let operation: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let mut output = vec![0u16; 2048];
    let mut length = output.len() as u32;
    let result = unsafe {
        AssocQueryStringW(0, 4, association.as_ptr(), operation.as_ptr(), output.as_mut_ptr(), &mut length)
    };
    if result == 0 {
        let end = output.iter().position(|unit| *unit == 0).unwrap_or(output.len());
        let value = String::from_utf16_lossy(&output[..end]);
        if !value.trim().is_empty() {
            return value;
        }
    }
    "Windows default player".to_string()
}

#[cfg(not(windows))]
fn windows_default_player() -> String {
    "system default player".to_string()
}

#[tauri::command]
fn get_player_label(state: State<'_, Shared>) -> String {
    state
        .0
        .persisted
        .lock()
        .ok()
        .and_then(|data| data.player_path.clone().or(data.vlc_path.clone()))
        .map(|path| display_player_name(&path))
        .unwrap_or_else(windows_default_player)
}

#[cfg(windows)]
fn shell_open(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(hwnd: *mut std::ffi::c_void, operation: *const u16, file: *const u16, parameters: *const u16, directory: *const u16, show_command: i32) -> isize;
    }
    let operation: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let file: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let result = unsafe { ShellExecuteW(std::ptr::null_mut(), operation.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
    if result > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open the video (shell error {result})."))
    }
}

#[cfg(not(windows))]
fn shell_open(path: &Path) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn open_video_file(file_path: String, state: State<'_, Shared>) -> Result<(), String> {
    let target = validated_library_video(&state.0, &file_path)?;
    let player = {
        let persisted = state.0.persisted.lock().map_err(|e| e.to_string())?;
        persisted.player_path.clone().or_else(|| persisted.vlc_path.clone())
    };
    if let Some(player) = player {
        Command::new(player)
            .arg(&target)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open video player: {error}"))
    } else {
        shell_open(&target)
    }
}

#[tauri::command]
fn trash_item(file_path: String, state: State<'_, Shared>) -> Result<Value, String> {
    let target = validated_library_video(&state.0, &file_path)?;
    trash::delete(&target).map_err(|error| error.to_string())?;
    Ok(json!({ "success": true }))
}

#[tauri::command]
fn clear_cover_cache(state: State<'_, Shared>) -> Result<(), String> {
    let _cache_lock = state.0.cache_lock.lock().map_err(|_| "The cover cache is busy.".to_string())?;
    state.0.scan_generation.fetch_add(1, Ordering::SeqCst);
    let entries = fs::read_dir(&state.0.cache_dir).map_err(|error| format!("Could not read the cover cache: {error}"))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("Could not inspect the cover cache: {error}"))?;
        if entry.file_type().map_err(|error| format!("Could not inspect a cached cover: {error}"))?.is_file() {
            fs::remove_file(entry.path()).map_err(|error| format!("Could not remove a cached cover: {error}"))?;
        }
    }
    Ok(())
}

#[tauri::command]
fn get_local_fonts() -> Vec<String> {
    let mut fonts = std::collections::BTreeSet::<String>::new();
    let face_style = Regex::new(r"(?i)\b(?:Bold|Italic|Oblique|Semibold|SemiBold|Light|Thin|Medium|ExtraBold|ExtraLight)\b").unwrap();
    let font_format = Regex::new(r"(?i)\s*\((?:TrueType|OpenType)\)$").unwrap();
    for key in [
        r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts",
        r"HKCU\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts",
    ] {
        let Ok(output) = Command::new("reg.exe").args(["query", key]).output() else { continue };
        if !output.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            let Some(reg_index) = line.find("REG_") else { continue };
            let name = line[..reg_index].trim().trim_end_matches([' ', '\t']);
            if name.is_empty() || face_style.is_match(name) {
                continue;
            }
            let clean = font_format.replace(name, "");
            for family in clean.split('&') {
                let family = family.trim();
                if !family.is_empty() {
                    fonts.insert(family.to_string());
                }
            }
        }
    }
    fonts.into_iter().collect()
}

#[tauri::command]
fn show_first_run() -> bool {
    std::env::args().any(|argument| argument == "--show-first-run")
}

#[tauri::command]
async fn check_for_updates(app: AppHandle) -> Result<Option<UpdateInfo>, String> {
    let update = app
        .updater()
        .map_err(|error| format!("Could not start update check: {error}"))?
        .check()
        .await
        .map_err(|error| format!("Could not check for updates: {error}"))?;

    Ok(update.map(|update| UpdateInfo {
        version: update.version,
        notes: update.body,
    }))
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    let update = app
        .updater()
        .map_err(|error| format!("Could not start update check: {error}"))?
        .check()
        .await
        .map_err(|error| format!("Could not check for updates: {error}"))?;

    let Some(update) = update else {
        return Err("No update is available right now.".to_string());
    };

    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|error| format!("Could not install update: {error}"))?;
    app.restart();
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let config_dir = app.path().app_config_dir()?;
            let cache_dir = config_dir.join("cover_cache");
            fs::create_dir_all(&cache_dir)?;
            let state_file = config_dir.join("library-state.json");
            let persisted = fs::read(&state_file)
                .ok()
                .and_then(|contents| serde_json::from_slice::<PersistedState>(&contents).ok())
                .unwrap_or_default();
            let root = persisted.root_directory.clone().map(PathBuf::from);
            let shared = Arc::new(Inner {
                state_file,
                cache_dir,
                cache_lock: Mutex::new(()),
                persisted: Mutex::new(persisted),
                watcher: Mutex::new(None),
                scan_generation: AtomicU64::new(0),
            });
            app.manage(Shared(shared.clone()));
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_zoom(1.0);
            }
            start_watcher(app.handle().clone(), shared, root);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_root_directory,
            select_directory,
            check_initial_directory,
            rescan_library,
            process_dropped_folder,
            get_preferences,
            save_preferences,
            get_player_path,
            set_player_path,
            clear_player,
            get_player_label,
            open_video_file,
            trash_item,
            clear_cover_cache,
            set_artwork_search,
            get_local_fonts,
            show_first_run,
            check_for_updates,
            install_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running Nyaa Viewer");
}
