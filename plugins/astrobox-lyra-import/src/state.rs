use std::{
    fs,
    sync::{Mutex, OnceLock},
};

const NETEASE_SESSION_DIR: &str = "data";
const NETEASE_SESSION_PATH: &str = "data/netease-session.cookie";
const NETEASE_SESSION_TMP: &str = "data/netease-session.cookie.tmp";
const MAX_SESSION_BYTES: usize = 64 * 1024;
const SETTINGS_PATH: &str = "data/settings.json";

#[derive(Default, serde::Deserialize, serde::Serialize)]
struct Settings {
    #[serde(default)]
    audio_bitrate: u32,
}

/// The compression choice is remembered so a new page or a new file starts with it.
pub fn load_audio_bitrate() -> Option<u32> {
    let bytes = fs::read(SETTINGS_PATH).ok()?;
    let settings: Settings = serde_json::from_slice(&bytes).ok()?;
    Some(crate::audio::normalized(settings.audio_bitrate))
}

pub fn save_audio_bitrate(bitrate: u32) -> Result<(), String> {
    fs::create_dir_all(NETEASE_SESSION_DIR)
        .map_err(|error| format!("无法创建设置目录：{error}"))?;
    let settings = Settings {
        audio_bitrate: crate::audio::normalized(bitrate),
    };
    let bytes =
        serde_json::to_vec(&settings).map_err(|error| format!("无法编码设置：{error}"))?;
    fs::write(SETTINGS_PATH, bytes).map_err(|error| format!("无法保存设置：{error}"))
}

#[derive(Clone, Debug, Default)]
pub struct DeviceInfo {
    pub addr: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct SelectedFile {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub duration_ms: u32,
    /// Detected from the file's content: "mp3", "jpeg", "png", "json" or "lrc".
    pub format: &'static str,
}

#[derive(Clone, Debug)]
pub struct LocalQueuedTrack {
    /// Identifies the row in the upload list; used by its cancel button.
    pub id: u64,
    pub name: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: u32,
    pub audio_path: String,
    /// Size of the audio file, kept from the moment the song is read.
    pub size: u64,
    pub cover_path: Option<String>,
    pub lyrics_path: Option<String>,
    pub lyrics_format: &'static str,
    /// Bitrate this song is compressed to when it reaches the front; 0 keeps the original.
    pub bitrate: u32,
    /// Directories the queued files live in; removed once the item is dropped.
    pub source_dirs: Vec<std::sync::Arc<crate::import::TempDirectory>>,
    /// Whether the compression decision was already made for this song.
    pub prepared: bool,
    /// Compressed copy ready to upload; `None` with `prepared` means no compression is needed.
    pub prepared_audio: Option<String>,
    pub prepared_dir: Option<std::sync::Arc<crate::import::TempDirectory>>,
}

#[derive(Clone, Debug, Default)]
pub struct CloudSong {
    pub id: u64,
    pub name: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: u32,
    pub cover_url: String,
}

#[derive(Clone, Debug, Default)]
pub struct CloudPlaylist {
    pub id: u64,
    pub name: String,
    pub creator: String,
    pub track_count: u32,
}

#[derive(Clone, Debug, Default)]
pub struct DeviceLibraryTrack {
    pub id: u64,
    pub name: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration_ms: u32,
}

/// A playlist on the watch: only references to songs.
#[derive(Clone, Debug, Default)]
pub struct DevicePlaylist {
    pub id: u64,
    pub name: String,
    pub tracks: Vec<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct PlaylistEditor {
    /// `None` creates a playlist; `Some` renames the existing one.
    pub id: Option<u64>,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NeteaseView {
    #[default]
    Home,
    SearchResults,
    Playlists,
    PlaylistTracks,
}

/// The page's three tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Cloud,
    Local,
    Library,
}

#[derive(Clone, Debug, Default)]
pub struct UiState {
    pub root: Option<String>,
    pub tab: Tab,
    /// The song the running (or last) import carries.
    pub import_title: String,
    /// The watch playlist whose songs are listed open.
    pub expanded_playlist: Option<u64>,
    pub playlist_editor: Option<PlaylistEditor>,
    pub devices: Vec<DeviceInfo>,
    pub selected_addr: String,
    pub audio: Option<SelectedFile>,
    pub cover: Option<SelectedFile>,
    pub lyrics: Option<SelectedFile>,
    /// Whether the cover/lyrics came out of the picked MP3's ID3 tag.
    pub cover_embedded: bool,
    pub lyrics_embedded: bool,
    /// Bitrate the whole-ZIP import is compressed to; 0 keeps the original.
    pub local_audio_bitrate: u32,
    /// Bitrate shown in the per-song editor; kept apart so switching back to "for all"
    /// still shows the bitrate chosen there.
    pub editor_bitrate: u32,
    /// Local imports waiting for their turn; the running one is not in here.
    pub local_queue: Vec<LocalQueuedTrack>,
    pub local_driving: bool,
    /// Queue id of the local import that is being transferred.
    pub local_current: Option<u64>,
    /// Songs in the current upload batch and how many of them already finished.
    pub local_batch_total: usize,
    pub local_batch_done: usize,
    /// The queued track taken out into the editor; put back when editing is cancelled.
    pub editing_local: Option<LocalQueuedTrack>,
    /// Where that track sat in the queue, so cancelling restores its place.
    pub editing_index: Option<usize>,
    /// Songs read from the selected ZIP; they go to the queue one by one.
    pub zip_tracks: Vec<LocalQueuedTrack>,
    /// Index into `zip_tracks`; `None` is the "for all songs" entry.
    pub zip_index: Option<usize>,
    pub track_name: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u32,
    pub status: String,
    pub sent: u64,
    pub total: u64,
    pub speed_bytes_per_second: u64,
    /// Average time the watch took to take one frame, over the last speed sample.
    pub round_trip_ms: u32,
    pub active: bool,
    /// A confirmation dialog is waiting for an answer; duplicate clicks are ignored.
    pub confirm_open: bool,
    /// Songs whose deletion was confirmed and has not finished refreshing yet.
    pub deleting_tracks: Vec<u64>,
    pub cloud_downloading: Vec<u64>,
    pub cloud_current: Option<u64>,
    pub cloud_queue: Vec<crate::import::ImportRequest>,
    pub cloud_driving: bool,
    pub cloud_error: String,
    pub cloud_warnings: Vec<String>,
    pub device_library: Vec<DeviceLibraryTrack>,
    pub library_revision: String,
    pub library_total: usize,
    pub library_busy: bool,
    pub library_target: Option<u64>,
    /// The protocol version the module on the watch speaks; 0 until it has answered.
    pub device_version: u8,
    pub device_playlists: Vec<DevicePlaylist>,
    pub netease_cookie: String,
    pub netease_view: NeteaseView,
    pub netease_audio_bitrate: u32,
    pub netease_query: String,
    pub netease_results: Vec<CloudSong>,
    pub netease_playlists: Vec<CloudPlaylist>,
    pub netease_playlist_name: String,
    pub netease_playlist_tracks: Vec<CloudSong>,
    pub netease_playlist_page: usize,
    pub qr_key: String,
    pub qr_url: String,
}

impl UiState {
    pub fn cloud_song_pending(&self, id: u64) -> bool {
        self.cloud_downloading.contains(&id)
            || self.cloud_current == Some(id)
            || self.cloud_queue.iter().any(|request| request.track_id == id)
    }
}

static STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

pub fn with_state<R>(f: impl FnOnce(&mut UiState) -> R) -> R {
    let mut state = STATE
        .get_or_init(|| {
            Mutex::new(UiState {
                local_audio_bitrate: crate::audio::DEFAULT,
                editor_bitrate: crate::audio::DEFAULT,
                ..UiState::default()
            })
        })
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut state)
}

pub fn snapshot() -> UiState {
    with_state(|state| state.clone())
}

pub fn load_netease_session() -> Result<Option<String>, String> {
    let bytes = match fs::read(NETEASE_SESSION_PATH) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("无法读取网易云登录状态：{error}")),
    };
    if bytes.is_empty() || bytes.len() > MAX_SESSION_BYTES {
        return Err("网易云登录状态文件为空或过大".to_string());
    }
    let cookie =
        String::from_utf8(bytes).map_err(|_| "网易云登录状态文件不是有效 UTF-8".to_string())?;
    let cookie = cookie.trim().to_string();
    if cookie.is_empty() {
        Ok(None)
    } else {
        Ok(Some(cookie))
    }
}

pub fn save_netease_session(cookie: &str) -> Result<(), String> {
    let cookie = cookie.trim();
    if cookie.is_empty() || cookie.len() > MAX_SESSION_BYTES {
        return Err("网易云登录数据为空或过大".to_string());
    }
    fs::create_dir_all(NETEASE_SESSION_DIR)
        .map_err(|error| format!("无法创建登录状态目录：{error}"))?;
    fs::write(NETEASE_SESSION_TMP, cookie.as_bytes())
        .map_err(|error| format!("无法写入网易云登录状态：{error}"))?;
    if let Err(first_error) = fs::rename(NETEASE_SESSION_TMP, NETEASE_SESSION_PATH) {
        if first_error.kind() != std::io::ErrorKind::AlreadyExists {
            let _ = fs::remove_file(NETEASE_SESSION_TMP);
            return Err(format!("无法发布网易云登录状态：{first_error}"));
        }
        fs::remove_file(NETEASE_SESSION_PATH)
            .map_err(|error| format!("无法替换网易云登录状态：{error}"))?;
        fs::rename(NETEASE_SESSION_TMP, NETEASE_SESSION_PATH)
            .map_err(|error| format!("无法发布网易云登录状态：{error}"))?;
    }
    Ok(())
}

pub fn clear_netease_session() -> Result<(), String> {
    match fs::remove_file(NETEASE_SESSION_PATH) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法删除网易云登录状态：{error}")),
    }
}
