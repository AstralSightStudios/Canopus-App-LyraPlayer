use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use qrcode::{QrCode, render::svg};
use serde::Deserialize;

use crate::astrobox::psys_host_v4::{
    dialog::{self, DialogButton, DialogInfo, DialogStyle, DialogType, FilterConfig, PickConfig},
    ui,
};
use crate::state::{self, NeteaseView, PlaylistEditor, Tab, UiState};
use crate::view::{Kind, On, View};
use crate::{artwork, audio, connect, id3, import, library, netease};

const EVENT_TAB_PREFIX: &str = "action:tab.";
const EVENT_PICK_AUDIO: &str = "action:file.audio";
const EVENT_PICK_ZIP: &str = "action:file.zip";
const EVENT_PICK_COVER: &str = "action:file.cover";
const EVENT_PICK_LYRICS: &str = "action:file.lyrics";
const EVENT_REFRESH: &str = "action:devices.refresh";
const EVENT_LOCAL_ADD: &str = "action:local.queue.add";
const EVENT_LOCAL_ADD_ALL: &str = "action:local.queue.add-all";
const EVENT_START_QUEUE: &str = "action:local.queue.start";
const EVENT_CANCEL_EDIT: &str = "action:local.queue.cancel-edit";
/// `action:local.queue.edit.<queue id>`
const EVENT_LOCAL_EDIT_PREFIX: &str = "action:local.queue.edit.";
const EVENT_ZIP_SELECT: &str = "input:zip.track";
/// `action:local.queue.cancel.<queue id>`
const EVENT_LOCAL_QUEUE_CANCEL_PREFIX: &str = "action:local.queue.cancel.";
const EVENT_CANCEL: &str = "action:import.cancel";
const EVENT_DISMISS: &str = "action:import.dismiss";
const EVENT_DEVICE: &str = "input:device";
const EVENT_NAME: &str = "input:name";
const EVENT_ARTIST: &str = "input:artist";
const EVENT_ALBUM: &str = "input:album";
const EVENT_QUERY: &str = "input:netease.query";
const EVENT_AUDIO_QUALITY: &str = "input:netease.audio-quality";
const EVENT_LOCAL_QUALITY: &str = "input:local.audio-quality";
/// Pseudo value of the "for all" quality picker when the ZIP's songs differ.
const MIXED_BITRATE: &str = "mixed";
const EVENT_SEARCH_CLOUD: &str = "action:netease.search";
const EVENT_LOAD_PLAYLISTS: &str = "action:netease.playlists";
const EVENT_CLOSE_PLAYLIST: &str = "action:netease.playlist.close";
const EVENT_PLAYLIST_PAGE_PREVIOUS: &str = "action:netease.playlist.page.previous";
const EVENT_PLAYLIST_PAGE_NEXT: &str = "action:netease.playlist.page.next";
const PLAYLIST_PAGE_SIZE: usize = 50;
const EVENT_SEARCH_RESULT_PREFIX: &str = "action:netease.result.";
const EVENT_PLAYLIST_PREFIX: &str = "action:netease.playlist.";
const EVENT_PLAYLIST_TRACK_PREFIX: &str = "action:netease.track.";
const EVENT_QR_BEGIN: &str = "action:netease.qr.begin";
const EVENT_QR_POLL: &str = "action:netease.qr.poll";
const EVENT_LOGOUT: &str = "action:netease.logout";
const EVENT_LIBRARY_REFRESH: &str = "action:library.refresh";
const EVENT_LIBRARY_MOVE_UP_PREFIX: &str = "action:library.move.up.";
const EVENT_LIBRARY_MOVE_DOWN_PREFIX: &str = "action:library.move.down.";
const EVENT_LIBRARY_DELETE_PREFIX: &str = "action:library.delete.";
const EVENT_PL_CREATE: &str = "action:playlist.create";
const EVENT_PL_NAME: &str = "input:playlist.name";
const EVENT_PL_SAVE: &str = "action:playlist.save";
const EVENT_PL_CANCEL: &str = "action:playlist.cancel";
const EVENT_PL_RENAME_PREFIX: &str = "action:playlist.rename.";
const EVENT_PL_DELETE_PREFIX: &str = "action:playlist.delete.";
const EVENT_PL_TOGGLE_PREFIX: &str = "action:playlist.toggle.";
/// `action:playlist.add.<playlist id>.<song id>`
const EVENT_PL_ADD_PREFIX: &str = "action:playlist.add.";
/// `action:playlist.remove.<playlist id>.<song id>`
const EVENT_PL_REMOVE_PREFIX: &str = "action:playlist.remove.";

#[derive(Default, Deserialize)]
struct UiPayload {
    #[serde(default)]
    value: Option<String>,
}

pub fn render_main_ui(root: &str) {
    state::with_state(|state| state.root = Some(root.to_string()));
    rerender();
}

pub fn rerender() {
    let state = state::snapshot();
    if let Some(root) = &state.root {
        ui::render(root, page(&state).into_element());
    }
}

fn ids(event: &str, prefix: &str) -> Option<(u64, u64)> {
    let (first, second) = event.strip_prefix(prefix)?.split_once('.')?;
    Some((first.parse().ok()?, second.parse().ok()?))
}

fn id(event: &str, prefix: &str) -> Option<u64> {
    event.strip_prefix(prefix)?.parse().ok()
}

pub async fn on_event(event_id: &str, payload: &str) {
    tracing::info!(event_id, "received Lyra Import UI event");
    let payload = serde_json::from_str::<UiPayload>(payload).unwrap_or_default();
    let value = payload.value.unwrap_or_default();
    match event_id {
        // Typing only updates the state; the input keeps its own text.
        EVENT_NAME => return state::with_state(|state| state.track_name = value),
        EVENT_ARTIST => return state::with_state(|state| state.artist = value),
        EVENT_ALBUM => return state::with_state(|state| state.album = value),
        EVENT_QUERY => return state::with_state(|state| state.netease_query = value),
        EVENT_PL_NAME => {
            return state::with_state(|state| {
                if let Some(editor) = &mut state.playlist_editor {
                    editor.name = value;
                }
            });
        }
        EVENT_DEVICE => state::with_state(|state| {
            if state.selected_addr != value {
                state.device_library.clear();
                state.device_playlists.clear();
                state.device_version = 0;
                state.library_revision.clear();
                state.library_total = 0;
                state.library_busy = false;
                state.library_target = None;
                state.expanded_playlist = None;
                state.playlist_editor = None;
            }
            state.selected_addr = value;
        }),
        event if event.starts_with(EVENT_TAB_PREFIX) => {
            let tab = match &event[EVENT_TAB_PREFIX.len()..] {
                "local" => Tab::Local,
                "library" => Tab::Library,
                _ => Tab::Cloud,
            };
            state::with_state(|state| state.tab = tab);
            let snapshot = state::snapshot();
            // The first visit reads the watch's library without asking.
            if tab == Tab::Library
                && snapshot.library_revision.is_empty()
                && !snapshot.library_busy
                && !snapshot.active
                && !snapshot.selected_addr.is_empty()
            {
                rerender();
                library::refresh().await;
            }
        }
        EVENT_PICK_AUDIO => pick_asset("audio", &["mp3"]).await,
        EVENT_PICK_ZIP => pick_zip().await,
        EVENT_PICK_COVER => pick_asset("cover", &["jpg", "jpeg", "png"]).await,
        EVENT_PICK_LYRICS => pick_asset("lyrics", &["lrc", "json", "txt"]).await,
        EVENT_REFRESH => {
            connect::refresh_devices().await;
            state::with_state(|state| {
                state.status = if state.devices.is_empty() {
                    "没有找到已连接的手表。".to_string()
                } else {
                    "已刷新连接设备。".to_string()
                }
            });
        }
        EVENT_AUDIO_QUALITY => {
            let bitrate = value.parse().unwrap_or(netease::AUDIO_BITRATE_LOW);
            state::with_state(|state| {
                state.netease_audio_bitrate = netease::normalized_audio_bitrate(bitrate);
            });
        }
        EVENT_LOCAL_QUALITY => {
            // The "mixed" entry only reports that the songs differ; picking it changes nothing.
            if value != MIXED_BITRATE {
                let bitrate = audio::normalized(value.parse().unwrap_or(audio::DEFAULT));
                state::with_state(|state| {
                    let whole_zip = !state.zip_tracks.is_empty()
                        && state.zip_index.is_none()
                        && state.editing_local.is_none();
                    if whole_zip {
                        state.local_audio_bitrate = bitrate;
                        for track in &mut state.zip_tracks {
                            track.bitrate = bitrate;
                        }
                    } else {
                        state.editor_bitrate = bitrate;
                        if let Some(track) = state
                            .zip_index
                            .and_then(|index| state.zip_tracks.get_mut(index))
                        {
                            track.bitrate = bitrate;
                        }
                        if let Some(track) = &mut state.editing_local {
                            track.bitrate = bitrate;
                        }
                    }
                });
                if let Err(error) = state::save_audio_bitrate(bitrate) {
                    state::with_state(|state| state.status = error);
                }
                rerender();
            }
        }
        EVENT_LOCAL_ADD => add_to_queue().await,
        EVENT_LOCAL_ADD_ALL => add_all_zip_tracks().await,
        EVENT_START_QUEUE => import::drive_local_queue().await,
        EVENT_CANCEL_EDIT => cancel_edit(),
        EVENT_ZIP_SELECT => select_zip_entry(&value),
        EVENT_SEARCH_CLOUD => search_cloud(),
        EVENT_LOAD_PLAYLISTS => load_playlists(),
        EVENT_CLOSE_PLAYLIST => state::with_state(|state| {
            state.netease_playlist_name.clear();
            state.netease_playlist_tracks.clear();
            state.netease_playlist_page = 0;
            state.netease_view = NeteaseView::Playlists;
        }),
        EVENT_PLAYLIST_PAGE_PREVIOUS => state::with_state(|state| {
            state.netease_playlist_page = state.netease_playlist_page.saturating_sub(1);
        }),
        EVENT_PLAYLIST_PAGE_NEXT => state::with_state(|state| {
            if (state.netease_playlist_page + 1) * PLAYLIST_PAGE_SIZE
                < state.netease_playlist_tracks.len()
            {
                state.netease_playlist_page += 1;
            }
        }),
        EVENT_QR_BEGIN => begin_qr(),
        EVENT_QR_POLL => poll_qr(),
        EVENT_LOGOUT => logout_netease(),
        EVENT_CANCEL => {
            import::cancel().await;
            import::drive_queue().await;
        },
        EVENT_DISMISS => state::with_state(|state| {
            if !state.active {
                state.sent = 0;
                state.total = 0;
                state.status.clear();
            }
        }),
        event if event.starts_with(EVENT_LOCAL_EDIT_PREFIX) => {
            if let Some(id) = id(event, EVENT_LOCAL_EDIT_PREFIX) {
                edit_local_item(id);
            }
        }
        event if event.starts_with(EVENT_LOCAL_QUEUE_CANCEL_PREFIX) => {
            if let Some(id) = id(event, EVENT_LOCAL_QUEUE_CANCEL_PREFIX) {
                state::with_state(|state| {
                    let before = state.local_queue.len();
                    state.local_queue.retain(|item| item.id != id);
                    let removed = before - state.local_queue.len();
                    state.local_batch_total = state.local_batch_total.saturating_sub(removed);
                });
                rerender();
            }
        }
        EVENT_LIBRARY_REFRESH => library::refresh().await,
        EVENT_PL_CREATE => state::with_state(|state| {
            state.playlist_editor = Some(PlaylistEditor::default());
        }),
        EVENT_PL_CANCEL => state::with_state(|state| state.playlist_editor = None),
        EVENT_PL_SAVE => {
            if let Some(editor) = state::snapshot().playlist_editor {
                match editor.id {
                    Some(id) => library::rename_playlist(id, &editor.name).await,
                    None => library::create_playlist(&editor.name).await,
                }
            }
        }
        event if event.starts_with(EVENT_PL_RENAME_PREFIX) => {
            if let Some(id) = id(event, EVENT_PL_RENAME_PREFIX) {
                let name = playlist_name(id);
                state::with_state(|state| {
                    state.playlist_editor = Some(PlaylistEditor { id: Some(id), name })
                });
            }
        }
        event if event.starts_with(EVENT_PL_DELETE_PREFIX) => {
            if let Some(id) = id(event, EVENT_PL_DELETE_PREFIX) {
                confirm_delete_playlist(id, &playlist_name(id)).await;
            }
        }
        event if event.starts_with(EVENT_PL_TOGGLE_PREFIX) => {
            if let Some(id) = id(event, EVENT_PL_TOGGLE_PREFIX) {
                state::with_state(|state| {
                    state.expanded_playlist =
                        (state.expanded_playlist != Some(id)).then_some(id);
                });
            }
        }
        event if event.starts_with(EVENT_PL_ADD_PREFIX) => {
            if let Some((playlist, song)) = ids(event, EVENT_PL_ADD_PREFIX) {
                library::playlist_track(playlist, song, true).await;
            }
        }
        event if event.starts_with(EVENT_PL_REMOVE_PREFIX) => {
            if let Some((playlist, song)) = ids(event, EVENT_PL_REMOVE_PREFIX) {
                library::playlist_track(playlist, song, false).await;
            }
        }
        event if event.starts_with(EVENT_LIBRARY_MOVE_UP_PREFIX) => {
            if let Some(track) = id(event, EVENT_LIBRARY_MOVE_UP_PREFIX) {
                library::move_track(track, "up").await;
            }
        }
        event if event.starts_with(EVENT_LIBRARY_MOVE_DOWN_PREFIX) => {
            if let Some(track) = id(event, EVENT_LIBRARY_MOVE_DOWN_PREFIX) {
                library::move_track(track, "down").await;
            }
        }
        event if event.starts_with(EVENT_LIBRARY_DELETE_PREFIX) => {
            if let Some(track) = id(event, EVENT_LIBRARY_DELETE_PREFIX) {
                let name = state::snapshot()
                    .device_library
                    .iter()
                    .find(|item| item.id == track)
                    .map(|item| item.name.clone())
                    .unwrap_or_else(|| "这首歌".to_string());
                confirm_delete(track, &name).await;
            }
        }
        event if event.starts_with(EVENT_SEARCH_RESULT_PREFIX) => {
            if let Some(index) = id(event, EVENT_SEARCH_RESULT_PREFIX) {
                start_search_result(index as usize).await;
            }
        }
        event if event.starts_with(EVENT_PLAYLIST_TRACK_PREFIX) => {
            if let Some(index) = id(event, EVENT_PLAYLIST_TRACK_PREFIX) {
                start_playlist_track(index as usize).await;
            }
        }
        event if event.starts_with(EVENT_PLAYLIST_PREFIX) => match id(event, EVENT_PLAYLIST_PREFIX) {
            Some(id) => open_playlist(id),
            None => tracing::warn!(event_id = event, "invalid NetEase playlist UI event"),
        },
        _ => {}
    }
    rerender();
}

fn playlist_name(id: u64) -> String {
    state::snapshot()
        .device_playlists
        .iter()
        .find(|list| list.id == id)
        .map(|list| list.name.clone())
        .unwrap_or_else(|| "这个歌单".to_string())
}

fn dialog_buttons(cancel: &str, confirm: &str) -> Vec<DialogButton> {
    vec![
        DialogButton {
            id: "cancel".to_string(),
            primary: false,
            content: cancel.to_string(),
        },
        DialogButton {
            id: "confirm".to_string(),
            primary: true,
            content: confirm.to_string(),
        },
    ]
}

async fn confirm(title: &str, content: String, confirm: &str) -> bool {
    // The menu can deliver the same click twice; only the first one opens a dialog.
    if state::with_state(|state| state.confirm_open) {
        return false;
    }
    state::with_state(|state| state.confirm_open = true);
    let confirmed = dialog::show_dialog(
        DialogType::Alert,
        DialogStyle::System,
        DialogInfo {
            title: title.to_string(),
            content,
            buttons: dialog_buttons("取消", confirm),
        },
    )
    .await
    .clicked_btn_id
        == "confirm";
    state::with_state(|state| state.confirm_open = false);
    confirmed
}

async fn confirm_delete(track_id: u64, track_name: &str) {
    // A duplicate click must not ask a second time while the first delete is still running.
    let snapshot = state::snapshot();
    if snapshot.library_busy || snapshot.deleting_tracks.contains(&track_id) {
        return;
    }
    state::with_state(|state| state.deleting_tracks.push(track_id));
    let content = format!("确定从手表删除《{track_name}》吗？音频、封面、背景和歌词都会被永久删除。");
    if confirm("删除歌曲", content, "删除").await {
        library::delete_track(track_id).await;
        // The request was refused before it started; allow deleting the song again.
        state::with_state(|state| {
            if !state.library_busy {
                state.deleting_tracks.retain(|id| *id != track_id);
            }
        });
    } else {
        state::with_state(|state| state.deleting_tracks.retain(|id| *id != track_id));
    }
}

async fn confirm_delete_playlist(id: u64, name: &str) {
    let content = format!("确定删除歌单《{name}》吗？里面的歌曲仍会留在手表上。");
    if confirm("删除歌单", content, "删除歌单").await {
        library::delete_playlist(id).await;
    }
}

async fn pick_asset(kind: &str, extensions: &[&str]) {
    let result = dialog::pick_file(
        PickConfig {
            read: false,
            copy_to: Some("media".to_string()),
        },
        FilterConfig {
            multiple: false,
            extensions: extensions
                .iter()
                .map(|value| (*value).to_string())
                .collect(),
            default_directory: String::new(),
            default_file_name: String::new(),
        },
    )
    .await;
    let result = match result {
        Ok(result) if !result.name.is_empty() => result,
        Ok(_) => return,
        Err(error) => {
            state::with_state(|state| state.status = format!("无法选择文件：{error}"));
            return;
        }
    };
    let path = format!("media/{}", result.name);
    if kind == "audio" {
        state::with_state(|state| state.status = "正在读取 MP3 文件…".to_string());
        rerender();
    }
    let inspected = import::inspect_file(&path, &result.name, kind);
    // On Android the name is a content URI segment such as "audio%3A1000012345",
    // so the file's own tags are the only meaningful source for these fields.
    let media = match &inspected {
        Ok(selected) if kind == "audio" => id3::read_media(Path::new(&selected.path)),
        _ => id3::EmbeddedMedia::default(),
    };
    let (use_embedded_cover, use_embedded_lyrics) = state::with_state(|state| {
        (
            state.cover_embedded || state.cover.is_none(),
            state.lyrics_embedded || state.lyrics.is_none(),
        )
    });
    let embedded_cover = if use_embedded_cover {
        media.cover.and_then(store_embedded_cover)
    } else {
        None
    };
    let embedded_lyrics = match &inspected {
        Ok(selected) if kind == "audio" && use_embedded_lyrics => media
            .lyrics
            .and_then(|lyrics| store_embedded_lyrics(lyrics, selected.duration_ms)),
        _ => None,
    };
    let tags = media.tags;
    match inspected {
        Ok(selected) => state::with_state(|state| {
            if kind == "audio" {
                // A new audio file replaces the form's metadata wholesale, so
                // nothing from the previously picked song lingers.
                state.track_name = tags.title.unwrap_or_else(|| {
                    selected
                        .name
                        .rsplit_once('.')
                        .map(|item| item.0)
                        .unwrap_or(&selected.name)
                        .to_string()
                });
                // A standalone file is not part of the ZIP being edited, but files
                // that a queued song still points at must not be deleted.
                let keep_previous_files =
                    !state.zip_tracks.is_empty() || state.editing_local.is_some();
                state.zip_tracks.clear();
                state.zip_index = None;
                state.artist = tags.artist.unwrap_or_default();
                state.album = tags.album.unwrap_or_default();
                state.duration_ms = selected.duration_ms;
                state.audio = Some(selected);

                // Embedded artwork and lyrics are used unless the user picked
                // their own after the previous song.
                if state.cover_embedded || state.cover.is_none() {
                    if keep_previous_files {
                        state.cover = None;
                    } else {
                        remove_embedded(&mut state.cover);
                    }
                    state.cover = embedded_cover;
                    state.cover_embedded = state.cover.is_some();
                }
                if state.lyrics_embedded || state.lyrics.is_none() {
                    if keep_previous_files {
                        state.lyrics = None;
                    } else {
                        remove_embedded(&mut state.lyrics);
                    }
                    state.lyrics = embedded_lyrics;
                    state.lyrics_embedded = state.lyrics.is_some();
                }
            } else if kind == "cover" {
                if state.cover_embedded {
                    remove_embedded(&mut state.cover);
                }
                state.cover = Some(selected);
                state.cover_embedded = false;
            } else {
                if state.lyrics_embedded {
                    remove_embedded(&mut state.lyrics);
                }
                state.lyrics = Some(selected);
                state.lyrics_embedded = false;
            }
            state.status.clear();
        }),
        Err(error) => state::with_state(|state| state.status = format!("文件读取失败：{error}")),
    }
}

/// Drops a previously extracted file; manually picked files are left alone
/// because their copies already live in `media/`.
fn remove_embedded(file: &mut Option<state::SelectedFile>) {
    if let Some(file) = file.take() {
        let _ = std::fs::remove_file(&file.path);
    }
}

fn store_embedded_cover(cover: id3::EmbeddedCover) -> Option<state::SelectedFile> {
    let (extension, format) = match cover.kind {
        crate::sniff::ImageFormat::Jpeg => ("jpg", "jpeg"),
        crate::sniff::ImageFormat::Png => ("png", "png"),
    };
    let directory = artwork::unique_output_directory("embedded-cover");
    std::fs::create_dir_all(&directory).ok()?;
    let path = directory.join(format!("cover.{extension}"));
    std::fs::write(&path, &cover.bytes).ok()?;
    Some(state::SelectedFile {
        name: "内嵌封面".to_string(),
        path: path.to_string_lossy().into_owned(),
        size: cover.bytes.len() as u64,
        duration_ms: 0,
        format,
    })
}

fn store_embedded_lyrics(
    lyrics: id3::EmbeddedLyrics,
    duration_ms: u32,
) -> Option<state::SelectedFile> {
    let bytes = crate::lyrics::embedded_to_lrc(&lyrics.text, lyrics.timed, duration_ms)?;
    let directory = artwork::unique_output_directory("embedded-lyrics");
    std::fs::create_dir_all(&directory).ok()?;
    let path = directory.join("lyrics.lrc");
    std::fs::write(&path, &bytes).ok()?;
    Some(state::SelectedFile {
        name: "内嵌歌词".to_string(),
        path: path.to_string_lossy().into_owned(),
        size: bytes.len() as u64,
        duration_ms: 0,
        format: "lrc",
    })
}

/// Puts the song in the editor into the upload list, reusing the queue row it
/// came from when the user is editing one.
async fn add_to_queue() {
    let snapshot = state::snapshot();
    let Some(audio) = snapshot.audio else {
        state::with_state(|state| state.status = "请先选择 MP3。".to_string());
        return;
    };
    if snapshot.track_name.trim().is_empty() {
        state::with_state(|state| state.status = "曲名不能为空。".to_string());
        return;
    }
    let zip_pick = snapshot
        .zip_index
        .and_then(|index| snapshot.zip_tracks.get(index));
    let artists = if snapshot.artist.trim().is_empty() {
        Vec::new()
    } else {
        vec![snapshot.artist.trim().to_string()]
    };
    let (lyrics_path, lyrics_format) = match &snapshot.lyrics {
        Some(lyrics) => (Some(lyrics.path.clone()), lyrics.format),
        None => (None, "lrc"),
    };
    let source_dirs = snapshot
        .editing_local
        .as_ref()
        .or(zip_pick)
        .map(|track| track.source_dirs.clone())
        .unwrap_or_default();
    let id = snapshot
        .editing_local
        .as_ref()
        .or(zip_pick)
        .map(|track| track.id)
        .unwrap_or_else(local_track_id);
    let bitrate = audio::normalized(snapshot.editor_bitrate);
    // Renaming a queued song keeps the copy that was already compressed for it; a new
    // audio file or another bitrate throws that copy away.
    let reusable = snapshot.editing_local.as_ref().filter(|track| {
        track.prepared && track.bitrate == bitrate && track.audio_path == audio.path
    });
    let track = state::LocalQueuedTrack {
        id,
        name: snapshot.track_name.trim().to_string(),
        artists,
        album: snapshot.album.trim().to_string(),
        duration_ms: snapshot.duration_ms,
        audio_path: audio.path,
        size: audio.size,
        cover_path: snapshot.cover.as_ref().map(|cover| cover.path.clone()),
        lyrics_path,
        lyrics_format,
        bitrate,
        source_dirs,
        prepared: reusable.is_some(),
        prepared_audio: reusable.and_then(|track| track.prepared_audio.clone()),
        prepared_dir: reusable.and_then(|track| track.prepared_dir.clone()),
    };
    let start = state::with_state(|state| {
        state.status = "已添加到上传列表。".to_string();
        if !state.active && state.local_queue.is_empty() {
            state.local_batch_total = 1;
            state.local_batch_done = 0;
        } else {
            state.local_batch_total = state.local_batch_total.saturating_add(1);
        }
        state.local_queue.push(track);
        state.editing_local = None;
        state.editing_index = None;
        let edited_zip_song = state.zip_index.take();
        if let Some(index) = edited_zip_song {
            // The song that was just queued leaves the dropdown; the next one takes its place.
            let index = index.min(state.zip_tracks.len().saturating_sub(1));
            state.zip_tracks.remove(index);
            if state.zip_tracks.is_empty() {
                clear_editor(state);
            } else {
                let index = index.min(state.zip_tracks.len() - 1);
                state.zip_index = Some(index);
                let next = state.zip_tracks[index].clone();
                load_track_into_editor(state, &next);
            }
        } else {
            clear_editor(state);
        }
        !state.active && !state.local_driving && !state.local_queue.is_empty()
    });
    rerender();
    if start {
        import::drive_local_queue().await;
    } else if state::with_state(|state| state.active) {
        // A transfer is running; get the newly queued song ready meanwhile.
        import::precompress_next();
    }
}

/// Queues every song left in the ZIP with the bitrate chosen in the "for all" entry.
async fn add_all_zip_tracks() {
    let start = state::with_state(|state| {
        if state.zip_tracks.is_empty() {
            state.status = "请先选择 ZIP 文件。".to_string();
            return false;
        }
        let bitrate = state.local_audio_bitrate;
        let count = state.zip_tracks.len();
        if !state.active && state.local_queue.is_empty() {
            state.local_batch_total = count;
            state.local_batch_done = 0;
        } else {
            state.local_batch_total = state.local_batch_total.saturating_add(count);
        }
        for mut track in state.zip_tracks.drain(..) {
            track.bitrate = bitrate;
            state.local_queue.push(track);
        }
        state.zip_index = None;
        clear_editor(state);
        state.status = format!("已添加 {count} 首到上传列表。");
        !state.active && !state.local_driving && !state.local_queue.is_empty()
    });
    rerender();
    if start {
        import::drive_local_queue().await;
    } else if state::with_state(|state| state.active) {
        import::precompress_next();
    }
}

/// Takes a queued song out of the list and into the editor.
fn edit_local_item(item_id: u64) {
    let taken = state::with_state(|state| {
        let index = state
            .local_queue
            .iter()
            .position(|track| track.id == item_id)?;
        let track = state.local_queue.remove(index);
        Some((index, track))
    });
    let Some((index, track)) = taken else { return };
    state::with_state(|state| {
        // The ZIP songs stay where they are: editing a queued song must not lose them.
        state.zip_index = None;
        state.editing_index = Some(index);
        load_track_into_editor(state, &track);
        state.editing_local = Some(track);
        state.status = "修改后点击「保存修改」。".to_string();
    });
    rerender();
}

fn cancel_edit() {
    state::with_state(|state| {
        return_editing_to_queue(state);
        clear_editor(state);
        state.status.clear();
    });
    rerender();
}

/// Puts the song that was taken out for editing back where it sat in the queue.
fn return_editing_to_queue(state: &mut UiState) {
    if let Some(track) = state.editing_local.take() {
        let index = state
            .editing_index
            .take()
            .unwrap_or(state.local_queue.len())
            .min(state.local_queue.len());
        state.local_queue.insert(index, track);
    }
}

/// Switches the editor between "for all songs" and one song of the ZIP.
fn select_zip_entry(value: &str) {
    state::with_state(|state| {
        if state.zip_tracks.is_empty() {
            return;
        }
        // Whatever was being edited goes back to the queue before the form is reused.
        return_editing_to_queue(state);
        if value == "all" {
            state.zip_index = None;
            clear_editor(state);
            return;
        }
        let Ok(index) = value.parse::<usize>() else {
            return;
        };
        if index >= state.zip_tracks.len() {
            return;
        }
        state.zip_index = Some(index);
        let track = state.zip_tracks[index].clone();
        load_track_into_editor(state, &track);
    });
    rerender();
}

/// Fills the form from a track that already carries its files on disk.
fn load_track_into_editor(state: &mut UiState, track: &state::LocalQueuedTrack) {
    state.track_name = track.name.clone();
    state.artist = track.artists.join(" / ");
    state.album = track.album.clone();
    state.duration_ms = track.duration_ms;
    state.editor_bitrate = audio::normalized(track.bitrate);
    state.audio = Some(state::SelectedFile {
        name: Path::new(&track.audio_path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| track.name.clone()),
        path: track.audio_path.clone(),
        size: std::fs::metadata(&track.audio_path)
            .map(|meta| meta.len())
            .unwrap_or(0),
        duration_ms: track.duration_ms,
        format: "mp3",
    });
    state.cover = track
        .cover_path
        .as_deref()
        .and_then(|path| file_from_path(path, 0, "jpeg"));
    state.cover_embedded = track
        .cover_path
        .as_deref()
        .is_some_and(|path| path.contains("embedded-cover"));
    state.lyrics = track
        .lyrics_path
        .as_deref()
        .and_then(|path| file_from_path(path, 0, track.lyrics_format));
    state.lyrics_embedded = track
        .lyrics_path
        .as_deref()
        .is_some_and(|path| path.contains("embedded-lyrics"));
}

/// Empty form; the files themselves are owned by the queue entry or the ZIP.
fn clear_editor(state: &mut UiState) {
    state.audio = None;
    state.cover = None;
    state.lyrics = None;
    state.cover_embedded = false;
    state.lyrics_embedded = false;
    state.track_name.clear();
    state.artist.clear();
    state.album.clear();
    state.duration_ms = 0;
}

fn file_from_path(path: &str, duration_ms: u32, fallback: &'static str) -> Option<state::SelectedFile> {
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase());
    let format = match extension.as_deref() {
        Some("mp3") => "mp3",
        Some("jpg") | Some("jpeg") => "jpeg",
        Some("png") => "png",
        Some("json") => "json",
        Some("lrc") => "lrc",
        _ => fallback,
    };
    Some(state::SelectedFile {
        name: Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string()),
        path: path.to_string(),
        size: std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0),
        duration_ms,
        format,
    })
}

async fn pick_zip() {
    let result = dialog::pick_file(
        PickConfig {
            read: false,
            copy_to: Some("media".to_string()),
        },
        FilterConfig {
            multiple: false,
            extensions: vec!["zip".to_string()],
            default_directory: String::new(),
            default_file_name: String::new(),
        },
    )
    .await;
    let picked = match result {
        Ok(result) if !result.name.is_empty() => result,
        Ok(_) => return,
        Err(error) => {
            state::with_state(|state| state.status = format!("无法选择文件：{error}"));
            return;
        }
    };
    let path = format!("media/{}", picked.name);
    state::with_state(|state| state.status = "正在导入 ZIP 文件…".to_string());
    rerender();
    match queue_zip(Path::new(&path)) {
        Ok(tracks) => {
            let count = tracks.len();
            state::with_state(|state| {
                return_editing_to_queue(state);
                state.zip_tracks = tracks;
                state.zip_index = None;
                let bitrate = audio::normalized(state.local_audio_bitrate);
                for track in &mut state.zip_tracks {
                    track.bitrate = bitrate;
                }
                clear_editor(state);
                state.status =
                    format!("ZIP 文件已读取，共 {count} 首。可统一设置音质后全部添加，也可逐首编辑。");
            });
            rerender();
        }
        Err(error) => {
            state::with_state(|state| state.status = error);
            rerender();
        }
    }
}

const MAX_ZIP_ENTRIES: usize = 200;
/// Reading more than this out of one ZIP would not fit on the watch anyway; the cap
/// keeps a malicious archive from filling the phone's disk.
const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;

/// Files macOS and Windows put into archives on their own; their presence is not the
/// user's fault, so they are skipped instead of rejected.
fn is_archive_noise(name: &str) -> bool {
    name == ".DS_Store"
        || name == "__MACOSX"
        || name.starts_with("__MACOSX/")
        || name.starts_with("__MACOSX\\")
        || name == "Thumbs.db"
}

/// Reads a ZIP that must be flat and hold nothing but MP3 files, and returns its tracks.
fn queue_zip(path: &Path) -> Result<Vec<state::LocalQueuedTrack>, String> {
    let file = std::fs::File::open(path).map_err(|error| format!("无法打开 ZIP：{error}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| "ZIP 文件不规范".to_string())?;
    // Only files, directly at the root: no folders and nothing else in the archive.
    let mut entries = Vec::new();
    let mut unpacked: u64 = 0;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|_| "ZIP 文件不规范".to_string())?;
        let name = entry
            .name()
            .map_err(|_| "ZIP 文件不规范".to_string())?
            .to_string();
        if is_archive_noise(&name) {
            continue;
        }
        if entry.is_dir() || name.contains('/') || name.contains('\\') || name.starts_with('.') {
            return Err("ZIP 文件不规范：里面有其他文件或文件夹".to_string());
        }
        unpacked = unpacked.saturating_add(entry.size());
        if unpacked > MAX_UNPACKED_BYTES {
            return Err("ZIP 文件过大：解压后超过 512 MB".to_string());
        }
        entries.push((index, name));
    }
    if entries.is_empty() {
        return Err("ZIP 文件不规范：里面没有 MP3 文件".to_string());
    }
    if entries.len() > MAX_ZIP_ENTRIES {
        return Err(format!("ZIP 内文件过多，最多 {MAX_ZIP_ENTRIES} 首"));
    }
    let directory = artwork::unique_output_directory("zip-import");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("无法创建解压目录：{error}"))?;
    let owner = std::sync::Arc::new(import::TempDirectory(directory.clone()));
    let mut tracks = Vec::new();
    for (index, name) in entries {
        let mut entry = archive
            .by_index(index)
            .map_err(|_| "ZIP 文件不规范".to_string())?;
        // The index keeps two entries with the same name from overwriting each other.
        let output = directory.join(format!("{index:03}-{name}"));
        let mut target = std::fs::File::create(&output)
            .map_err(|error| format!("无法写入解压文件：{error}"))?;
        std::io::copy(&mut entry, &mut target)
            .map_err(|error| format!("无法读取 ZIP 内的 {name}：{error}"))?;
        drop(target);
        let size = std::fs::metadata(&output).map(|meta| meta.len()).unwrap_or(0);
        if !crate::sniff::is_mp3(&output).unwrap_or(false) {
            let _ = std::fs::remove_dir_all(&directory);
            return Err("ZIP 文件不规范：里面有其他文件或文件夹".to_string());
        }
        let id3::EmbeddedMedia { tags, cover, lyrics } = id3::read_media(&output);
        let duration_ms = mp3_duration::from_path(&output)
            .ok()
            .map(|duration| duration.as_millis().min(u128::from(u32::MAX)) as u32)
            .unwrap_or(0);
        let stem = name
            .rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .unwrap_or_else(|| name.clone());
        let cover_path = cover.and_then(store_embedded_cover).map(|file| file.path);
        let lyrics_path = lyrics
            .and_then(|lyrics| store_embedded_lyrics(lyrics, duration_ms))
            .map(|file| file.path);
        let artist = tags.artist.unwrap_or_default();
        tracks.push(state::LocalQueuedTrack {
            id: local_track_id(),
            name: tags
                .title
                .filter(|title| !title.trim().is_empty())
                .unwrap_or(stem),
            artists: if artist.trim().is_empty() {
                Vec::new()
            } else {
                vec![artist.trim().to_string()]
            },
            album: tags.album.unwrap_or_default(),
            duration_ms,
            audio_path: output.to_string_lossy().into_owned(),
            size,
            cover_path,
            lyrics_path,
            lyrics_format: "lrc",
            bitrate: audio::DEFAULT,
            source_dirs: vec![owner.clone()],
            prepared: false,
            prepared_audio: None,
            prepared_dir: None,
        });
    }
    Ok(tracks)
}

fn search_cloud() {
    let snapshot = state::snapshot();
    if snapshot.netease_query.trim().is_empty() {
        state::with_state(|state| state.status = "请输入要搜索的歌曲。".to_string());
        return;
    }
    match netease::search(&snapshot.netease_query, &snapshot.netease_cookie) {
        Ok(results) => state::with_state(|state| {
            state.netease_results = results;
            state.netease_view = NeteaseView::SearchResults;
            state.status.clear();
        }),
        Err(error) => state::with_state(|state| state.status = error),
    }
}

fn load_playlists() {
    let snapshot = state::snapshot();
    match netease::user_playlists(&snapshot.netease_cookie) {
        Ok(playlists) => state::with_state(|state| {
            state.netease_playlists = playlists;
            state.netease_playlist_name.clear();
            state.netease_playlist_tracks.clear();
            state.netease_playlist_page = 0;
            state.netease_view = NeteaseView::Playlists;
            state.status.clear();
        }),
        Err(error) => state::with_state(|state| state.status = error),
    }
}

fn open_playlist(id: u64) {
    let snapshot = state::snapshot();
    tracing::info!(
        playlist_id = id,
        has_login = !snapshot.netease_cookie.is_empty(),
        "requesting NetEase playlist tracks"
    );
    match netease::playlist_tracks(id, &snapshot.netease_cookie) {
        Ok((name, tracks)) => state::with_state(|state| {
            tracing::info!(
                playlist_id = id,
                track_count = tracks.len(),
                playlist_name = %name,
                "NetEase playlist tracks loaded"
            );
            state.netease_playlist_name = name;
            state.netease_playlist_tracks = tracks;
            state.netease_playlist_page = 0;
            state.netease_view = NeteaseView::PlaylistTracks;
            state.status.clear();
        }),
        Err(error) => {
            tracing::warn!(playlist_id = id, error = %error, "NetEase playlist request failed");
            state::with_state(|state| state.status = error);
        }
    }
}

async fn start_search_result(index: usize) {
    let snapshot = state::snapshot();
    let Some(song) = snapshot.netease_results.get(index).cloned() else {
        state::with_state(|state| state.status = "搜索结果已失效，请重新搜索。".to_string());
        return;
    };
    start_cloud_song(song, snapshot).await;
}

async fn start_playlist_track(index: usize) {
    let snapshot = state::snapshot();
    let Some(song) = snapshot.netease_playlist_tracks.get(index).cloned() else {
        state::with_state(|state| state.status = "歌单歌曲已失效，请重新打开歌单。".to_string());
        return;
    };
    start_cloud_song(song, snapshot).await;
}

async fn start_cloud_song(song: state::CloudSong, snapshot: UiState) {
    let accepted = state::with_state(|state| {
        if state.selected_addr.is_empty() || state.cloud_song_pending(song.id) {
            return false;
        }
        state.cloud_error.clear();
        state.cloud_downloading.push(song.id);
        if !state.active {
            state.status = format!("正在下载《{}》…", song.name);
        }
        true
    });
    if !accepted {
        return;
    }
    rerender();
    let prepared = match netease::prepare(
        &song,
        &snapshot.netease_cookie,
        snapshot.netease_audio_bitrate,
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            state::with_state(|state| {
                state.cloud_downloading.retain(|id| *id != song.id);
                state.cloud_error = format!("《{}》下载失败：{error}", song.name);
            });
            return;
        }
    };
    let temp_directory = Some(std::sync::Arc::new(import::TempDirectory(
        prepared.temp_directory,
    )));
    state::with_state(|state| {
        state.cloud_downloading.retain(|id| *id != song.id);
        state.cloud_warnings.extend(prepared.warnings.iter().map(|warning| format!("《{}》：{warning}", song.name)));
        state.status = format!("《{}》下载完成，等待排队导入。", prepared.song.name);
        state.cloud_queue.push(import::ImportRequest {
            addr: snapshot.selected_addr,
            track_id: prepared.song.id,
            name: prepared.song.name,
            artists: prepared.song.artists,
            album: prepared.song.album,
            duration_ms: prepared.song.duration_ms,
            palette: prepared.palette,
            assets: prepared.assets,
            temp_directory,
            extra_dirs: Vec::new(),
        });
    });
    rerender();
    import::drive_queue().await;
}

fn begin_qr() {
    match netease::begin_qr_login() {
        Ok((key, url)) => state::with_state(|state| {
            state.qr_key = key;
            state.qr_url = url;
            state.status.clear();
        }),
        Err(error) => state::with_state(|state| state.status = error),
    }
}

fn poll_qr() {
    let snapshot = state::snapshot();
    if snapshot.qr_key.is_empty() {
        return;
    }
    match netease::poll_qr_login(&snapshot.qr_key) {
        Ok(Some(cookie)) => {
            let saved = state::save_netease_session(&cookie);
            state::with_state(|state| {
                state.netease_cookie = cookie;
                state.qr_key.clear();
                state.qr_url.clear();
                state.status = "网易云登录成功。".to_string();
            });
            load_playlists();
            if let Err(error) = saved {
                state::with_state(|state| state.status = error);
            }
        }
        Ok(None) => state::with_state(|state| {
            state.status = "还没有确认登录：请在网易云音乐 App 里扫码，并在手机上点确认。".to_string()
        }),
        Err(error) => state::with_state(|state| state.status = error),
    }
}

fn logout_netease() {
    let result = state::clear_netease_session();
    state::with_state(|state| {
        state.netease_cookie.clear();
        state.netease_view = NeteaseView::Home;
        state.netease_results.clear();
        state.netease_playlists.clear();
        state.netease_playlist_name.clear();
        state.netease_playlist_tracks.clear();
        state.netease_playlist_page = 0;
        state.qr_key.clear();
        state.qr_url.clear();
        state.status = match result {
            Ok(()) => "已退出网易云登录。".to_string(),
            Err(error) => error,
        };
    });
}

// ---------------------------------------------------------------------------------------------
// Page
// ---------------------------------------------------------------------------------------------

/// Colours come from the host's Radix theme, so the page follows light and dark mode.
mod tone {
    pub const TEXT: &str = "var(--gray-12)";
    pub const MUTED: &str = "var(--gray-11)";
    pub const FAINT: &str = "var(--gray-9)";
    pub const WELL: &str = "var(--gray-a3)";
    pub const ACCENT: &str = "var(--accent-11)";
    pub const RED_WELL: &str = "var(--red-a3)";
    pub const RED: &str = "var(--red-11)";
    pub const GREEN_WELL: &str = "var(--green-a3)";
    pub const GREEN: &str = "var(--green-11)";
}

/// The few controls whose icon is their label (Lucide outlines, MIT).
mod icon {
    pub const MORE: &str = r#"<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>"#;
    pub const CHEVRON_RIGHT: &str = r#"<path d="m9 18 6-6-6-6"/>"#;
    pub const CHEVRON_DOWN: &str = r#"<path d="m6 9 6 6 6-6"/>"#;
    pub const X: &str = r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#;
}

fn svg(paths: &str, size: u32, color: &str) -> View {
    let markup = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{paths}</svg>"#
    );
    View::new(Kind::Svg, Some(&markup)).row().color(color)
}

fn text(content: &str, size: u32, color: &str) -> View {
    View::new(Kind::P, Some(content)).font_size(size).color(color)
}

/// One line that ends in an ellipsis when it does not fit.
fn line(content: &str, size: u32, color: &str) -> View {
    text(content, size, color).class("rt-truncate")
}

fn title(content: &str, size: u32) -> View {
    line(content, size, tone::TEXT).class("rt-r-weight-medium")
}

fn heading(content: &str, size: u32) -> View {
    text(content, size, tone::TEXT).class("rt-r-weight-bold")
}

fn button(label: &str, event: &str, variant: &str, color: &str, size: &str) -> View {
    View::new(Kind::Button, None)
        .prop("variant", variant)
        .prop("color", color)
        .prop("size", size)
        .on(On::Click, event)
        .child(View::new(Kind::Span, Some(label)))
}

fn badge(label: &str, color: &str) -> View {
    View::new(Kind::Badge, Some(label))
        .prop("color", color)
        .prop("variant", "soft")
        .prop("radius", "full")
}

fn card() -> View {
    View::new(Kind::Card, None).prop("size", "2").column().gap(12)
}

/// A list inside one card, rows separated by hairlines.
fn list(rows: Vec<View>) -> View {
    let mut card = View::new(Kind::Card, None).prop("size", "1").column();
    let count = rows.len();
    for (index, row) in rows.into_iter().enumerate() {
        card = card.child(row.padding_y(8));
        if index + 1 < count {
            card = card.child(View::new(Kind::Separator, None).prop("size", "4"));
        }
    }
    card
}

fn row() -> View {
    View::new(Kind::Div, None).row().align_center().gap(12)
}

fn stack(gap: u32) -> View {
    View::new(Kind::Div, None).column().gap(gap)
}

fn spacer() -> View {
    View::new(Kind::Div, None).grow()
}

fn section_header(label: &str, detail: &str, action: Option<View>) -> View {
    row()
        .padding_x(4)
        .child(
            stack(2)
                .grow()
                .child(heading(label, 16))
                .maybe((!detail.is_empty()).then(|| line(detail, 12, tone::MUTED))),
        )
        .maybe(action)
}

fn empty_state(label: &str, detail: &str, action: Option<View>) -> View {
    card()
        .align_center()
        .padding(28)
        .child(heading(label, 16))
        .child(
            text(detail, 13, tone::MUTED)
                .class("rt-r-ta-center")
                .max_width(320),
        )
        .maybe(action)
}

/// A dropdown behind a `⋯` button.
fn menu(items: Vec<View>, disabled: bool) -> View {
    let trigger = View::new(Kind::Button, None)
        .prop("variant", "ghost")
        .prop("color", "gray")
        .prop("size", "1")
        .disabled_if(disabled)
        .child(svg(icon::MORE, 18, "currentColor"));
    View::new(Kind::MenuRoot, None)
        .child(View::new(Kind::MenuTrigger, None).child(trigger))
        .child(
            View::new(Kind::MenuContent, None)
                .prop("size", "2")
                .prop("align", "end")
                .children(items),
        )
}

fn menu_item(label: &str, event: &str, color: Option<&str>, disabled: bool) -> View {
    let item = View::new(Kind::MenuItem, Some(label)).on(On::Click, event);
    let item = match color {
        Some(color) => item.prop("color", color),
        None => item,
    };
    item.disabled_if(disabled)
}

fn input(placeholder: &str, value: &str, event_id: &str) -> View {
    View::new(Kind::Input, None)
        .width_full()
        .prop("size", "3")
        .prop("placeholder", placeholder)
        .prop("default-value", value)
        .prop("key", event_id)
        .on(On::Input, event_id)
}

fn field(label: &str, control: View) -> View {
    stack(6)
        .grow()
        .child(text(label, 12, tone::MUTED).class("rt-r-weight-medium"))
        .child(control)
}

/// The whole plugin page.
pub fn page(state: &UiState) -> View {
    let device = !state.selected_addr.is_empty();
    stack(16)
        .width_full()
        .padding(16)
        .child(header(state))
        .maybe(device_picker(state))
        .maybe((!device).then(no_device))
        // The local tab shows the transfer card under its upload list.
        .maybe(if state.tab == Tab::Local {
            None
        } else {
            transfer(state)
        })
        .maybe(notice(state))
        .maybe(import::abort_blocked().then(|| button("重试取消", EVENT_CANCEL, "soft", "red", "1")))
        .child(tabs(state))
}

fn header(state: &UiState) -> View {
    let device_name = state
        .devices
        .iter()
        .find(|device| device.addr == state.selected_addr)
        .map(|device| device.name.as_str());
    let (dot, status) = match device_name {
        Some(name) => ("var(--green-9)", name.to_string()),
        None => ("var(--gray-8)", "未连接手表".to_string()),
    };
    row()
        .child(
            stack(4)
                .grow()
                .child(heading("Lyra 音乐导入", 20))
                .child(
                    row()
                        .gap(6)
                        .child(View::new(Kind::Div, None).square(8).radius(4).bg(dot))
                        .child(line(&status, 13, tone::MUTED)),
                ),
        )
        .child(button("刷新", EVENT_REFRESH, "soft", "gray", "2"))
}

/// Only worth showing when there is something to choose.
fn device_picker(state: &UiState) -> Option<View> {
    if state.devices.len() < 2 {
        return None;
    }
    let mut select = View::new(Kind::Select, None)
        .width_full()
        .prop("size", "2")
        .prop("default-value", &state.selected_addr)
        .prop("key", EVENT_DEVICE)
        .on(On::Change, EVENT_DEVICE);
    for device in &state.devices {
        select = select.child(View::new(Kind::Option, Some(&device.name)).prop("value", &device.addr));
    }
    Some(field("导入到", select))
}

fn no_device() -> View {
    callout("没有连接手表",
        "请先在 AstroBox 里连接手环，并确认手表上的 Lyra Player 已启用。",
        tone::WELL,
        tone::MUTED,
    )
}

fn callout(label: &str, detail: &str, background: &str, color: &str) -> View {
    View::new(Kind::Div, None)
        .row()
        .align_start()
        .gap(10)
        .padding(12)
        .radius(10)
        .bg(background)
        .child(
            stack(2)
                .grow()
                .maybe((!label.is_empty()).then(|| text(label, 14, color).class("rt-r-weight-medium")))
                .child(text(detail, 13, color)),
        )
}

/// The status line, when no transfer card carries it.
fn notice(state: &UiState) -> Option<View> {
    if state.status.is_empty() || transfer_visible(state) {
        return None;
    }
    let status = state.status.as_str();
    let failed = ["失败", "无法", "错误", "拒绝", "不足", "过旧", "不能", "失效"]
        .iter()
        .any(|word| status.contains(word));
    let succeeded = status.contains("成功") || status.contains("完成");
    Some(if failed {
        callout("", status, tone::RED_WELL, tone::RED)
    } else if succeeded {
        callout("", status, tone::GREEN_WELL, tone::GREEN)
    } else {
        callout("", status, tone::WELL, tone::MUTED)
    })
}

fn transfer_visible(state: &UiState) -> bool {
    state.active || state.total > 0
}

fn transfer(state: &UiState) -> Option<View> {
    if !transfer_visible(state) {
        return None;
    }
    let percent = state
        .sent
        .saturating_mul(100)
        .checked_div(state.total)
        .unwrap_or(0)
        .min(100);
    let done = !state.active && state.total > 0 && state.sent >= state.total;
    let (label, color) = if state.active {
        ("正在导入到手表", "blue")
    } else if done {
        ("已导入到手表", "green")
    } else {
        ("导入没有完成", "red")
    };
    let ink = match color {
        "green" => tone::GREEN,
        "red" => tone::RED,
        _ => tone::ACCENT,
    };
    let song = if state.import_title.is_empty() {
        "歌曲"
    } else {
        state.import_title.as_str()
    };
    let mut detail = format!(
        "{} / {}",
        size_text(state.sent),
        size_text(state.total)
    );
    if state.active && state.speed_bytes_per_second > 0 {
        detail.push_str(&format!(" · {}/s", size_text(state.speed_bytes_per_second)));
        if let Some(left) = remaining_text(
            state.total.saturating_sub(state.sent),
            state.speed_bytes_per_second,
        ) {
            detail.push_str(&format!(" · {left}"));
        }
    }
    let message = if state.active || done || state.status.is_empty() {
        None
    } else {
        Some(text(&state.status, 13, tone::RED))
    };
    let action = if state.active {
        button("取消", EVENT_CANCEL, "soft", "red", "1")
    } else {
        button("知道了", EVENT_DISMISS, "soft", "gray", "1")
    };
    // A batch shows two bars: the whole list and the file on the wire.
    let batch = (state.local_batch_total > 1).then(|| {
        let done = state.local_batch_done.min(state.local_batch_total);
        let batch_percent = done
            .saturating_mul(100)
            .checked_div(state.local_batch_total)
            .unwrap_or(0);
        stack(4)
            .child(
                row()
                    .child(
                        line(
                            &format!("总进度 {done} / {}", state.local_batch_total),
                            12,
                            tone::MUTED,
                        )
                        .grow(),
                    )
                    .child(badge(&format!("{batch_percent}%"), "gray")),
            )
            .child(
                View::new(Kind::Progress, None)
                    .prop("value", &batch_percent.to_string())
                    .prop("max", "100")
                    .prop("size", "2")
                    .prop("color", "gray"),
            )
    });
    let mut body = card();
    if let Some(batch) = batch {
        body = body.child(batch);
    }
    Some(
        body.child(
                row()
                    .child(
                        stack(2)
                            .grow()
                            .child(title(song, 15))
                            .child(line(label, 12, ink)),
                    )
                    .child(badge(&format!("{percent}%"), color)),
            )
            .child(
                View::new(Kind::Progress, None)
                    .prop("value", &percent.to_string())
                    .prop("max", "100")
                    .prop("size", "2")
                    .prop("color", color),
            )
            .maybe(message)
            .child(
                row()
                    .child(line(&detail, 12, tone::MUTED).grow())
                    .child(action),
            ),
    )
}

fn tabs(state: &UiState) -> View {
    let current = match state.tab {
        Tab::Cloud => "cloud",
        Tab::Local => "local",
        Tab::Library => "library",
    };
    let library_label = if state.device_library.is_empty() {
        "手表曲库".to_string()
    } else {
        format!("手表曲库 · {}", state.device_library.len())
    };
    let trigger = |value: &str, label: &str| {
        View::new(Kind::TabsTrigger, Some(label))
            .prop("value", value)
            .on(On::Click, &format!("{EVENT_TAB_PREFIX}{value}"))
    };
    let content = |value: &str, body: View| {
        View::new(Kind::TabsContent, None)
            .prop("value", value)
            .child(body.margin_top(16))
    };
    let body = match state.tab {
        Tab::Cloud => cloud_tab(state),
        Tab::Local => local_tab(state),
        Tab::Library => library_tab(state),
    };
    View::new(Kind::TabsRoot, None)
        .prop("value", current)
        .child(
            View::new(Kind::TabsList, None)
                .prop("size", "2")
                .child(trigger("cloud", "网易云音乐"))
                .child(trigger("local", "本地文件"))
                .child(trigger("library", &library_label)),
        )
        .child(content(current, body))
}

/// Why importing is not possible right now, if it is not.
fn import_blocked(state: &UiState) -> bool {
    state.active || state.selected_addr.is_empty()
}

// --- NetEase ---------------------------------------------------------------------------------

fn cloud_tab(state: &UiState) -> View {
    if state.netease_cookie.is_empty() {
        return cloud_login(state);
    }
    let bitrate = netease::normalized_audio_bitrate(state.netease_audio_bitrate);
    let search = row()
        .gap(8)
        .child(input("搜索歌曲、歌手或专辑", &state.netease_query, EVENT_QUERY).grow())
        .child(button("搜索", EVENT_SEARCH_CLOUD, "solid", "red", "3"));
    let toolbar = row()
        .gap(8)
        .child(button("我的歌单", EVENT_LOAD_PLAYLISTS, "soft", "gray", "2"))
        .child(quality_select(bitrate))
        .child(spacer())
        .child(button("退出", EVENT_LOGOUT, "ghost", "gray", "2"));
    let hint = (bitrate > netease::AUDIO_BITRATE_LOW).then(|| {
        callout("",
            "音质越高，下载和传到手表越慢，播放也更容易卡顿。一般选 128 kbps 就够了。",
            tone::WELL,
            tone::MUTED,
        )
    });
    let results = match state.netease_view {
        NeteaseView::SearchResults => song_section(
            "搜索结果",
            &format!("{} 首", state.netease_results.len()),
            &state.netease_results,
            EVENT_SEARCH_RESULT_PREFIX,
            0,
            state,
            None,
        ),
        NeteaseView::Playlists => cloud_playlists(state),
        NeteaseView::PlaylistTracks => cloud_playlist_tracks(state),
        NeteaseView::Home => empty_state("找一首歌",
            "在上面搜索，或者打开“我的歌单”，点歌曲旁的“导入”就能传到手表。",
            None,
        ),
    };
    stack(14).child(search).child(toolbar).maybe(hint)
        .maybe((!state.cloud_error.is_empty()).then(|| callout("", &state.cloud_error, tone::WELL, tone::RED)))
        .maybe((!state.cloud_warnings.is_empty()).then(|| callout("", &state.cloud_warnings.join("\n"), tone::WELL, tone::MUTED)))
        .child(results)
}

fn cloud_login(state: &UiState) -> View {
    let mut panel = card()
        .align_center()
        .padding(28)
        .child(heading("登录网易云音乐", 18))
        .child(
            text(
                "登录后可以搜索歌曲、浏览你的歌单，一键导入到手表。登录信息只保存在本机。",
                13,
                tone::MUTED,
            )
            .class("rt-r-ta-center")
            .max_width(340),
        );
    if state.qr_url.is_empty() {
        panel = panel.child(button("扫码登录", EVENT_QR_BEGIN, "solid", "red", "3"));
    } else {
        panel = panel
            .child(
                View::new(Kind::Div, None)
                    .padding(12)
                    .radius(16)
                    .bg("#ffffff")
                    .child(
                        View::new(Kind::Image, Some(&qr_image_url(&state.qr_url)))
                            .width(196)
                            .height(196),
                    ),
            )
            .child(text("用网易云音乐 App 扫一扫，并在手机上确认", 13, tone::MUTED))
            .child(
                row()
                    .gap(8)
                    .child(button("我已确认", EVENT_QR_POLL, "solid", "red", "3"))
                    .child(button("换一张", EVENT_QR_BEGIN, "soft", "gray", "3")),
            );
    }
    panel
}

fn quality_select(bitrate: u32) -> View {
    let option = |label: &str, value: u32| {
        View::new(Kind::Option, Some(label)).prop("value", &value.to_string())
    };
    View::new(Kind::Select, None)
        .prop("size", "2")
        .prop("default-value", &bitrate.to_string())
        .prop("key", EVENT_AUDIO_QUALITY)
        .on(On::Change, EVENT_AUDIO_QUALITY)
        .child(option("128 kbps · 推荐", netease::AUDIO_BITRATE_LOW))
        .child(option("192 kbps", netease::AUDIO_BITRATE_MEDIUM))
        .child(option("320 kbps", netease::AUDIO_BITRATE_HIGH))
}

/// A small cover from NetEase's image service; the well behind it shows while it loads.
fn cover(url: &str) -> Option<View> {
    if url.is_empty() {
        return None;
    }
    let url = url.replacen("http://", "https://", 1);
    let separator = if url.contains('?') { '&' } else { '?' };
    Some(
        View::new(Kind::Image, Some(&format!("{url}{separator}param=96y96")))
            .square(44)
            .radius(8)
            .bg(tone::WELL),
    )
}

fn song_row(song: &state::CloudSong, event: &str, state: &UiState) -> View {
    let artists = if song.artists.is_empty() {
        "未知歌手".to_string()
    } else {
        song.artists.join(" / ")
    };
    let meta = if song.album.is_empty() {
        format!("{artists} · {}", duration_text(song.duration_ms))
    } else {
        format!("{artists} · {} · {}", song.album, duration_text(song.duration_ms))
    };
    row()
        .maybe(cover(&song.cover_url))
        .child(stack(2).grow().child(title(&song.name, 14)).child(line(&meta, 12, tone::MUTED)))
        .child(button(
            if state.cloud_downloading.contains(&song.id) { "下载中" }
            else if state.cloud_current == Some(song.id) { "导入中" }
            else if state.cloud_song_pending(song.id) { "等待导入" }
            else { "导入" },
            event, "soft", "red", "2",
        ).disabled_if(state.selected_addr.is_empty() || state.cloud_song_pending(song.id)))
}

fn song_section(
    label: &str,
    detail: &str,
    songs: &[state::CloudSong],
    prefix: &str,
    start: usize,
    state: &UiState,
    action: Option<View>,
) -> View {
    if songs.is_empty() {
        return empty_state("没有找到歌曲", "换个关键词试试。", None);
    }
    let rows = songs
        .iter()
        .enumerate()
        .skip(start)
        .take(PLAYLIST_PAGE_SIZE)
        .map(|(index, song)| song_row(song, &format!("{prefix}{index}"), state))
        .collect();
    stack(10).child(section_header(label, detail, action)).child(list(rows))
}

fn cloud_playlists(state: &UiState) -> View {
    if state.netease_playlists.is_empty() {
        return empty_state("没有歌单", "这个账号还没有创建或收藏歌单。", None);
    }
    let rows = state
        .netease_playlists
        .iter()
        .take(60)
        .map(|playlist| {
            let creator = if playlist.creator.is_empty() {
                String::new()
            } else {
                format!(" · {}", playlist.creator)
            };
            row()
                .on(On::Click, &format!("{EVENT_PLAYLIST_PREFIX}{}", playlist.id))
                .child(
                    stack(2)
                        .grow()
                        .child(title(&playlist.name, 14))
                        .child(line(
                            &format!("{} 首{creator}", playlist.track_count),
                            12,
                            tone::MUTED,
                        )),
                )
                .child(svg(icon::CHEVRON_RIGHT, 18, tone::FAINT))
        })
        .collect();
    stack(10)
        .child(section_header(
            "我的歌单",
            &format!("{} 个 · 点开后选择要导入的歌曲", state.netease_playlists.len()),
            None,
        ))
        .child(list(rows))
}

fn cloud_playlist_tracks(state: &UiState) -> View {
    let pages = state
        .netease_playlist_tracks
        .len()
        .div_ceil(PLAYLIST_PAGE_SIZE)
        .max(1);
    let page = state.netease_playlist_page.min(pages - 1);
    let back = button("返回我的歌单", EVENT_CLOSE_PLAYLIST, "ghost", "gray", "2");
    let mut body = stack(10).child(row().child(back)).child(song_section(
        &state.netease_playlist_name,
        &format!("{} 首", state.netease_playlist_tracks.len()),
        &state.netease_playlist_tracks,
        EVENT_PLAYLIST_TRACK_PREFIX,
        page * PLAYLIST_PAGE_SIZE,
        state,
        None,
    ));
    if pages > 1 {
        body = body.child(
            row()
                .justify_center()
                .child(
                    button("上一页", EVENT_PLAYLIST_PAGE_PREVIOUS, "soft", "gray", "2")
                        .disabled_if(page == 0),
                )
                .child(text(&format!("{} / {}", page + 1, pages), 13, tone::MUTED))
                .child(
                    button("下一页", EVENT_PLAYLIST_PAGE_NEXT, "soft", "gray", "2")
                        .disabled_if(page + 1 >= pages),
                ),
        );
    }
    body
}

// --- Local files -----------------------------------------------------------------------------

fn local_tab(state: &UiState) -> View {
    // Transfer first, so an upward swipe lands on the progress right away.
    let mut layout = stack(14).maybe(transfer(state));
    layout = layout.child(local_queue_card(state)).child(local_editor(state));
    layout
}

fn local_editor(state: &UiState) -> View {
    // Nothing imported yet: the page only offers the import entry.
    if state.audio.is_none() && state.zip_tracks.is_empty() {
        return card()
            .align_center()
            .padding(28)
            .child(heading("导入", 18))
            .child(
                text("选择一首 MP3，或选择一个 ZIP 批量导入", 13, tone::MUTED)
                    .class("rt-r-ta-center"),
            )
            .child(
                row()
                    .gap(10)
                    .justify_center()
                    .child(button("选择 MP3", EVENT_PICK_AUDIO, "solid", "blue", "3"))
                    .child(button("选择 ZIP", EVENT_PICK_ZIP, "soft", "gray", "3")),
            );
    }
    let picker = card()
        .child(heading("编辑", 15))
        .child(line(
            "修改歌曲信息、封面、歌词和音质后，添加到上传列表。",
            12,
            tone::MUTED,
        ))
        .child(
            row()
                .gap(10)
                .child(button("更换 MP3", EVENT_PICK_AUDIO, "soft", "gray", "2"))
                .child(button("更换 ZIP", EVENT_PICK_ZIP, "soft", "gray", "2")),
        );
    let selection = zip_picker(state);
    // The first entry of the ZIP dropdown edits the whole batch at once.
    if !state.zip_tracks.is_empty() && state.zip_index.is_none() {
        return stack(14)
            .child(picker)
            .maybe(selection)
            .child(zip_all_quality(state));
    }
    let audio = match &state.audio {
        Some(file) => {
            let mut meta = size_text(file.size);
            if file.duration_ms != 0 {
                meta.push_str(&format!(" · {}", duration_text(file.duration_ms)));
            }
            card().child(
                row()
                    .child(stack(2).grow().child(title(&file.name, 14)).child(line(&meta, 12, tone::MUTED)))
                    .child(button("更换", EVENT_PICK_AUDIO, "soft", "gray", "2")),
            )
        }
        None => return stack(14).child(picker).maybe(selection),
    };
    let details = card()
        .child(heading("歌曲信息", 15))
        .child(field("歌名", input("歌名", &state.track_name, EVENT_NAME)))
        .child(
            row()
                .gap(12)
                .align_start()
                .child(field("歌手", input("可不填", &state.artist, EVENT_ARTIST)))
                .child(field("专辑", input("可不填", &state.album, EVENT_ALBUM))),
        );
    let extra =
        |label: &str, file: Option<&state::SelectedFile>, empty: &str, event: &str, embedded: bool| {
            let (detail, action) = match file {
                Some(file) => (
                    if embedded {
                        format!("已从音频提取 · {}", file.name)
                    } else {
                        file.name.clone()
                    },
                    "更换",
                ),
                None => (empty.to_string(), "选择"),
            };
            row()
                .child(stack(2).grow().child(title(label, 14)).child(line(&detail, 12, tone::MUTED)))
                .child(button(action, event, "soft", "gray", "2"))
        };
    let extras = card()
        .child(heading("封面和歌词", 15))
        .child(extra(
            "封面",
            state.cover.as_ref(),
            "未找到内嵌封面，可手动选择 JPG 或 PNG 图片",
            EVENT_PICK_COVER,
            state.cover_embedded,
        ))
        .child(View::new(Kind::Separator, None).prop("size", "4"))
        .child(extra(
            "歌词",
            state.lyrics.as_ref(),
            "未找到内嵌歌词，可手动选择 LRC、JSON 或 TXT 文件",
            EVENT_PICK_LYRICS,
            state.lyrics_embedded,
        ));
    let quality = card()
        .child(heading("音质压缩", 15))
        .child(local_quality_select(state.editor_bitrate))
        .child(line(&compressed_size_text(state), 12, tone::MUTED));
    let label = if state.editing_local.is_some() {
        "保存修改"
    } else {
        "添加到队列"
    };
    let add = View::new(Kind::Button, None)
        .prop("variant", "solid")
        .prop("color", "blue")
        .prop("size", "3")
        .width_full()
        .on(On::Click, EVENT_LOCAL_ADD)
        .disabled_if(state.track_name.trim().is_empty())
        .child(View::new(Kind::Span, Some(label)));
    let mut layout = stack(14)
        .child(picker)
        .maybe(selection)
        .child(audio)
        .child(details)
        .child(quality)
        .child(extras)
        .child(add);
    if state.editing_local.is_some() {
        layout = layout.child(
            button("取消修改", EVENT_CANCEL_EDIT, "soft", "gray", "2").width_full(),
        );
    }
    layout
}

/// Quality card of the "for all songs" entry: one bitrate for the whole ZIP.
fn zip_all_quality(state: &UiState) -> View {
    let count = state.zip_tracks.len();
    let mixed = zip_bitrate_mixed(state);
    // A ZIP whose songs differ has no single bitrate to show, so the picker reports the
    // mixture instead. That entry exists only to carry the label and cannot be chosen.
    let select = if mixed {
        local_quality_select_value(MIXED_BITRATE).child(
            View::new(Kind::Option, Some("多种压缩程度"))
                .prop("value", MIXED_BITRATE)
                .disabled(),
        )
    } else {
        local_quality_select(state.local_audio_bitrate)
    };
    let hint = if mixed {
        "各首音质不同，从列表中选择一项即可统一全部歌曲。"
    } else {
        "对 ZIP 中全部歌曲生效；也可以在下拉菜单里单独修改某一首。"
    };
    card()
        .child(heading("音质压缩", 15))
        .child(select)
        .child(line(&format!("{hint}共 {count} 首。"), 12, tone::MUTED))
        .child(line(&zip_total_size_text(state), 12, tone::MUTED))
        .child(
            View::new(Kind::Button, None)
                .prop("variant", "solid")
                .prop("color", "blue")
                .prop("size", "3")
                .width_full()
                .on(On::Click, EVENT_LOCAL_ADD_ALL)
                .child(View::new(Kind::Span, Some(&format!("全部添加到队列（{count} 首）")))),
        )
}

/// Whether the songs of the ZIP carry more than one compression level.
fn zip_bitrate_mixed(state: &UiState) -> bool {
    let mut bitrates = state.zip_tracks.iter().map(|track| track.bitrate);
    let Some(first) = bitrates.next() else {
        return false;
    };
    bitrates.any(|bitrate| bitrate != first)
}

/// What all songs of the ZIP will weigh with their own compression levels.
fn zip_total_size_text(state: &UiState) -> String {
    let bytes: u64 = state
        .zip_tracks
        .iter()
        .map(|track| {
            if track.bitrate != audio::ORIGINAL && track.duration_ms > 0 {
                // duration (ms) × bitrate (kbps) ÷ 8 = bytes.
                u64::from(track.duration_ms) * u64::from(track.bitrate) / 8
            } else {
                track.size
            }
        })
        .sum();
    if state
        .zip_tracks
        .iter()
        .all(|track| track.bitrate == audio::ORIGINAL)
    {
        format!("保持原始音质，总体积约 {}", size_text(bytes))
    } else {
        format!("压缩后总体积约 {}", size_text(bytes))
    }
}

/// The songs read from the ZIP, with "for all songs" as the first entry.
fn zip_picker(state: &UiState) -> Option<View> {
    if state.zip_tracks.is_empty() {
        return None;
    }
    let selected = match state.zip_index {
        Some(index) => index.to_string(),
        None => "all".to_string(),
    };
    let mut select = View::new(Kind::Select, None)
        .prop("size", "2")
        .prop("default-value", &selected)
        .prop("key", EVENT_ZIP_SELECT)
        .on(On::Change, EVENT_ZIP_SELECT)
        .child(
            View::new(Kind::Option, Some(&format!("对于所有（{} 首）", state.zip_tracks.len())))
                .prop("value", "all"),
        );
    for (index, track) in state.zip_tracks.iter().enumerate() {
        select = select.child(
            View::new(Kind::Option, Some(&format!("{}. {}", index + 1, track.name)))
                .prop("value", &index.to_string()),
        );
    }
    Some(
        card()
            .child(heading("ZIP 歌曲", 15))
            .child(select)
            .child(line(
                "第一个选项统一设置所有歌曲的音质，其余选项逐首编辑。",
                12,
                tone::MUTED,
            )),
    )
}

/// The upload list sits above the transfer card; the button starts it when it waits.
fn local_queue_card(state: &UiState) -> View {
    let waiting = state.local_queue.len();
    let mut view = card()
        .child(
            row()
                .align_start()
                .child(
                    stack(2)
                        .grow()
                        .child(heading("上传列表", 15))
                        .child(line(&format!("{waiting} 首等待上传"), 12, tone::MUTED)),
                )
                .child(
                    button("开始上传", EVENT_START_QUEUE, "solid", "blue", "2")
                        .disabled_if(import_blocked(state) || state.local_queue.is_empty()),
                ),
        );
    if state.local_queue.is_empty() {
        view = view.child(line("队列为空，添加文件后会自动开始上传。", 12, tone::MUTED));
    }
    for item in &state.local_queue {
        view = view.child(
            row()
                .child(
                    stack(2)
                        .grow()
                        .child(title(&item.name, 14))
                        .child(line(
                            &format!("等待上传 · {}", bitrate_text(item.bitrate)),
                            12,
                            tone::MUTED,
                        )),
                )
                .child(button(
                    "编辑",
                    &format!("{EVENT_LOCAL_EDIT_PREFIX}{}", item.id),
                    "soft",
                    "gray",
                    "2",
                ))
                .child(button(
                    "取消",
                    &format!("{EVENT_LOCAL_QUEUE_CANCEL_PREFIX}{}", item.id),
                    "soft",
                    "gray",
                    "2",
                )),
        );
    }
    view
}

fn bitrate_text(bitrate: u32) -> String {
    if bitrate == audio::ORIGINAL {
        "不压缩".to_string()
    } else {
        format!("{bitrate} kbps")
    }
}

fn local_quality_select(bitrate: u32) -> View {
    local_quality_select_value(&bitrate.to_string())
}

fn local_quality_select_value(value: &str) -> View {
    let option = |label: &str, value: u32| {
        View::new(Kind::Option, Some(label)).prop("value", &value.to_string())
    };
    View::new(Kind::Select, None)
        .prop("size", "2")
        .prop("default-value", value)
        .prop("key", EVENT_LOCAL_QUALITY)
        .on(On::Change, EVENT_LOCAL_QUALITY)
        .child(option("不压缩音质 · 默认", audio::ORIGINAL))
        .child(option("128 kbps · 高音质", audio::HIGH))
        .child(option("96 kbps · 中音质", audio::STANDARD))
        .child(option("64 kbps · 低音质", audio::SMALL))
        .child(option("32 kbps · 极低音质", audio::TINY))
}

/// What the file will weigh after the selected compression.
fn compressed_size_text(state: &UiState) -> String {
    let Some(audio) = &state.audio else {
        return String::new();
    };
    if state.editor_bitrate == audio::ORIGINAL {
        return format!("文件压缩后的体积：保持原始大小（{}）", size_text(audio.size));
    }
    if audio.duration_ms == 0 {
        return "文件压缩后的体积：无法估算".to_string();
    }
    // duration (ms) × bitrate (kbps) ÷ 8 = bytes.
    let bytes = u64::from(audio.duration_ms) * u64::from(state.editor_bitrate) / 8;
    format!("文件压缩后的体积约 {}", size_text(bytes))
}

// --- The watch's library ---------------------------------------------------------------------

fn library_tab(state: &UiState) -> View {
    if state.selected_addr.is_empty() {
        return empty_state("没有连接手表", "连接手表后，这里会列出手表上的歌曲和歌单。", None);
    }
    let loaded = !state.library_revision.is_empty();
    if !loaded {
        return empty_state(if state.library_busy { "正在读取手表曲库…" } else { "读取手表曲库" },
            "查看手表上的歌曲，调整播放顺序、删除歌曲或整理歌单。",
            Some(
                button("读取", EVENT_LIBRARY_REFRESH, "solid", "blue", "3")
                    .disabled_if(state.library_busy || state.active),
            ),
        );
    }
    let refresh = button("刷新", EVENT_LIBRARY_REFRESH, "soft", "gray", "2")
        .disabled_if(state.library_busy || state.active);
    let playlists_ok = state.device_version >= library::PLAYLIST_VERSION;
    let summary = if playlists_ok {
        format!(
            "{} 首歌曲 · {} 个歌单 · 顺序就是手表上的播放顺序",
            state.device_library.len(),
            state.device_playlists.len()
        )
    } else {
        format!("{} 首歌曲 · 顺序就是手表上的播放顺序", state.device_library.len())
    };
    let mut body = stack(12).child(section_header("歌曲", &summary, Some(refresh)));
    if state.device_library.is_empty() {
        body = body.child(empty_state("手表上还没有歌曲",
            "从网易云音乐或本地文件导入一首吧。",
            Some(button("去导入", &format!("{EVENT_TAB_PREFIX}cloud"), "soft", "blue", "2")),
        ));
    } else {
        body = body.child(list(library_rows(state, playlists_ok)));
    }
    if state.device_version != 0 && !playlists_ok {
        body = body.child(callout("",
            "手表上的 Lyra Player 版本较旧，更新后才能使用歌单。",
            tone::WELL,
            tone::MUTED,
        ));
    } else if playlists_ok {
        body = body.child(playlists_section(state));
    }
    body
}

fn library_rows(state: &UiState, playlists_ok: bool) -> Vec<View> {
    let busy = state.library_busy || state.active;
    let last = state.device_library.len().saturating_sub(1);
    state
        .device_library
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let artists = if track.artists.is_empty() {
                "未知歌手".to_string()
            } else {
                track.artists.join(" / ")
            };
            let mut items = vec![
                menu_item("上移", &format!("{EVENT_LIBRARY_MOVE_UP_PREFIX}{}", track.id), None, index == 0),
                menu_item("下移", &format!("{EVENT_LIBRARY_MOVE_DOWN_PREFIX}{}", track.id), None, index == last),
            ];
            if playlists_ok && !state.device_playlists.is_empty() {
                items.push(View::new(Kind::MenuSeparator, None));
                for list in &state.device_playlists {
                    let member = list.tracks.contains(&track.id);
                    items.push(if member {
                        menu_item(
                            &format!("从《{}》移出", list.name),
                            &format!("{EVENT_PL_REMOVE_PREFIX}{}.{}", list.id, track.id),
                            None,
                            false,
                        )
                    } else {
                        menu_item(
                            &format!("加入《{}》", list.name),
                            &format!("{EVENT_PL_ADD_PREFIX}{}.{}", list.id, track.id),
                            None,
                            false,
                        )
                    });
                }
            }
            items.push(View::new(Kind::MenuSeparator, None));
            items.push(menu_item(
                "从手表删除",
                &format!("{EVENT_LIBRARY_DELETE_PREFIX}{}", track.id),
                Some("red"),
                false,
            ));
            let working = state.library_target == Some(track.id);
            row()
                .child(
                    text(&(index + 1).to_string(), 13, tone::FAINT)
                        .width(22)
                        .class("rt-r-ta-center"),
                )
                .child(
                    stack(2)
                        .grow()
                        .child(title(&track.name, 14))
                        .child(line(
                            &if track.album.is_empty() {
                                format!("{artists} · {}", duration_text(track.duration_ms))
                            } else {
                                format!("{artists} · {} · {}", track.album, duration_text(track.duration_ms))
                            },
                            12,
                            tone::MUTED,
                        )),
                )
                .maybe(working.then(|| badge("处理中", "blue")))
                .child(menu(items, busy))
        })
        .collect()
}

fn playlists_section(state: &UiState) -> View {
    let busy = state.library_busy || state.active;
    let mut header = stack(12).child(section_header("歌单", "同一首歌可以放进多个歌单", None));
    header = header.child(if let Some(editor) = &state.playlist_editor {
        let creating = editor.id.is_none();
        card()
            .child(heading(
                if creating {
                    "新建歌单"
                } else {
                    "重命名歌单"
                },
                15,
            ))
            .child(
                input("歌单名称", &editor.name, EVENT_PL_NAME)
                    .prop("key", &format!("playlist-name-{:?}", editor.id))
                    .disabled_if(busy),
            )
            .child(
                row()
                    .child(button("取消", EVENT_PL_CANCEL, "soft", "gray", "3").disabled_if(busy))
                    .child(
                        button(
                            if creating {
                                "新建歌单"
                            } else {
                                "保存名称"
                            },
                            EVENT_PL_SAVE,
                            "solid",
                            "blue",
                            "3",
                        )
                        .grow()
                        .disabled_if(busy),
                    ),
            )
    } else {
        button("新建歌单", EVENT_PL_CREATE, "soft", "blue", "3")
            .width_full()
            .disabled_if(busy)
    });
    if state.device_playlists.is_empty() {
        return stack(12).child(header).child(empty_state("还没有歌单",
            "新建一个歌单，然后在歌曲的“⋯”菜单里把歌加进来。",
            None,
        ));
    }
    let rows = state
        .device_playlists
        .iter()
        .map(|list| {
            let open = state.expanded_playlist == Some(list.id);
            let mut item = stack(8).child(
                row()
                    .child(
                        stack(2)
                            .grow()
                            .child(title(&list.name, 14))
                            .child(line(&format!("{} 首", list.tracks.len()), 12, tone::MUTED)),
                    )
                    .child(
                        View::new(Kind::Button, None)
                            .prop("variant", "ghost")
                            .prop("color", "gray")
                            .prop("size", "1")
                            .on(On::Click, &format!("{EVENT_PL_TOGGLE_PREFIX}{}", list.id))
                            .disabled_if(list.tracks.is_empty())
                            .child(svg(if open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, 18, "currentColor")),
                    )
                    .child(menu(
                        vec![
                            menu_item("重命名", &format!("{EVENT_PL_RENAME_PREFIX}{}", list.id), None, false),
                            View::new(Kind::MenuSeparator, None),
                            menu_item("删除歌单", &format!("{EVENT_PL_DELETE_PREFIX}{}", list.id), Some("red"), false),
                        ],
                        busy,
                    )),
            );
            if open {
                let songs = list.tracks.iter().map(|song| {
                    let name = state
                        .device_library
                        .iter()
                        .find(|track| track.id == *song)
                        .map_or("（手表上已不存在的歌曲）", |track| track.name.as_str());
                    row()
                        .gap(8)
                        .padding(8)
                        .radius(8)
                        .bg(tone::WELL)
                        .child(line(name, 13, tone::TEXT).grow())
                        .child(
                            View::new(Kind::Button, None)
                                .prop("variant", "ghost")
                                .prop("color", "gray")
                                .prop("size", "1")
                                .on(On::Click, &format!("{EVENT_PL_REMOVE_PREFIX}{}.{song}", list.id))
                                .disabled_if(busy)
                                .child(svg(icon::X, 14, "currentColor")),
                        )
                });
                item = item.child(stack(6).children(songs));
            }
            item
        })
        .collect();
    stack(12).child(header).child(list(rows))
}

// --- Formatting ------------------------------------------------------------------------------

/// The time left at the measured speed, e.g. `剩余约 3 分 20 秒`.
fn remaining_text(left: u64, speed: u64) -> Option<String> {
    if left == 0 || speed == 0 {
        return None;
    }
    let seconds = left.div_ceil(speed);
    Some(if seconds >= 60 {
        format!("剩余约 {} 分 {} 秒", seconds / 60, seconds % 60)
    } else {
        format!("剩余约 {seconds} 秒")
    })
}

fn size_text(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

fn duration_text(duration_ms: u32) -> String {
    if duration_ms == 0 {
        return "--:--".to_string();
    }
    format!("{}:{:02}", duration_ms / 60_000, duration_ms / 1_000 % 60)
}

static LOCAL_TRACK_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn local_track_id() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    // Files queued together share the same millisecond; the counter keeps them apart.
    let sequence = LOCAL_TRACK_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    millis.saturating_mul(1000).saturating_add(sequence % 1000)
}

fn qr_image_url(value: &str) -> String {
    let Ok(code) = QrCode::new(value.as_bytes()) else {
        return String::new();
    };
    let image = code
        .render::<svg::Color>()
        .min_dimensions(260, 260)
        .quiet_zone(false)
        .build();
    format!("data:image/svg+xml;base64,{}", BASE64.encode(image))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{CloudPlaylist, CloudSong, DeviceInfo, DeviceLibraryTrack, DevicePlaylist, SelectedFile};

    #[test]
    fn cloud_rows_only_block_pending_songs() {
        let mut state = UiState::default();
        state.selected_addr = "watch".into();
        state.active = true;
        state.cloud_current = Some(1);
        state.cloud_queue.push(import::ImportRequest {
            addr: "watch".into(), track_id: 2, name: "second".into(),
            artists: vec![], album: String::new(), duration_ms: 0,
            palette: artwork::Palette::default(), assets: vec![], temp_directory: None, extra_dirs: vec![],
        });
        let first = song(1, "first", "", "", 1);
        let second = song(2, "second", "", "", 1);
        let third = song(3, "third", "", "", 1);
        let current = song_row(&first, "first", &state).to_json(&mut 0).to_string();
        let queued = song_row(&second, "second", &state).to_json(&mut 0).to_string();
        let available = song_row(&third, "third", &state).to_json(&mut 0).to_string();
        assert!(current.contains("导入中") && current.contains("disabled"));
        assert!(queued.contains("等待导入") && queued.contains("disabled"));
        assert!(!available.contains("disabled"));
        state.cloud_downloading.extend([3, 4]);
        assert!(state.cloud_song_pending(3));
        state.cloud_downloading.retain(|id| *id != 3);
        assert!(state.cloud_song_pending(4));
        state.cloud_current = None;
        state.cloud_queue.clear();
        state.cloud_downloading.clear();
        assert!(!state.cloud_song_pending(1));
        assert!(!state.cloud_song_pending(2));
        state.netease_cookie = "cookie".into();
        state.cloud_warnings.push("封面下载失败".into());
        let tree = cloud_tab(&state).to_json(&mut 0).to_string();
        assert!(tree.contains("封面下载失败"));
    }

    #[test]
    fn remaining_time_rounds_up_and_needs_a_speed() {
        assert_eq!(remaining_text(0, 10_000), None);
        assert_eq!(remaining_text(10_000, 0), None);
        assert_eq!(remaining_text(10_001, 10_000).as_deref(), Some("剩余约 2 秒"));
        assert_eq!(remaining_text(5 * 1_048_576, 12_000).as_deref(), Some("剩余约 7 分 17 秒"));
    }

    #[test]
    fn qr_login_image_is_embedded_data_uri() {
        let uri = qr_image_url("https://music.163.com/login?codekey=test");
        assert!(uri.starts_with("data:image/svg+xml;base64,"));
        let encoded = uri.split_once(',').unwrap().1;
        let svg = BASE64.decode(encoded).unwrap();
        assert!(svg.starts_with(b"<?xml"));
    }

    #[test]
    fn event_ids_carry_their_numbers() {
        assert_eq!(ids("action:playlist.add.7.42", EVENT_PL_ADD_PREFIX), Some((7, 42)));
        assert_eq!(ids("action:playlist.add.7", EVENT_PL_ADD_PREFIX), None);
        assert_eq!(
            id("action:library.delete.9", EVENT_LIBRARY_DELETE_PREFIX),
            Some(9)
        );
    }

    #[test]
    fn playlist_editor_opens_accepts_text_and_cancels_without_a_host_dialog() {
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Poll, Waker},
        };
        let event = |id: &str, payload: &str| {
            let mut future = pin!(on_event(id, payload));
            assert!(matches!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(())
            ));
        };
        state::with_state(|state| *state = UiState::default());
        event(EVENT_PL_CREATE, "{}");
        assert!(state::snapshot().playlist_editor.unwrap().id.is_none());
        event(EVENT_PL_NAME, r#"{"value":"通勤歌单"}"#);
        let snapshot = state::snapshot();
        assert_eq!(snapshot.playlist_editor.as_ref().unwrap().name, "通勤歌单");
        // A refresh/rerender keeps the typed draft in the visible input.
        let tree = playlists_section(&snapshot).to_json(&mut 0).to_string();
        assert!(tree.contains("通勤歌单") && tree.contains(EVENT_PL_SAVE));
        event(EVENT_PL_CANCEL, "{}");
        assert!(state::snapshot().playlist_editor.is_none());
        state::with_state(|state| {
            state.device_playlists.push(DevicePlaylist {
                id: 7,
                name: "夜跑".into(),
                ..DevicePlaylist::default()
            })
        });
        event("action:playlist.rename.7", "{}");
        let editor = state::snapshot().playlist_editor.unwrap();
        assert_eq!(editor.id, Some(7));
        assert_eq!(editor.name, "夜跑");
        state::with_state(|state| *state = UiState::default());
    }

    fn song(id: u64, name: &str, artist: &str, album: &str, seconds: u32) -> CloudSong {
        CloudSong {
            id,
            name: name.into(),
            artists: vec![artist.into()],
            album: album.into(),
            duration_ms: seconds * 1000,
            cover_url: String::new(),
        }
    }

    fn connected() -> UiState {
        UiState {
            devices: vec![DeviceInfo {
                addr: "AA".into(),
                name: "Xiaomi Smart Band 10 Pro 8FE4".into(),
            }],
            selected_addr: "AA".into(),
            ..UiState::default()
        }
    }

    /// The page for a few typical states, for previews.
    fn scenes() -> Vec<(&'static str, UiState)> {
        let songs = vec![
            song(1, "晴天", "周杰伦", "叶惠美", 269),
            song(2, "夜空中最亮的星", "逃跑计划", "世界", 252),
            song(3, "Shape of You", "Ed Sheeran", "÷ (Deluxe)", 233),
            song(4, "起风了", "买辣椒也用券", "起风了", 325),
        ];
        let mut scenes = Vec::new();

        scenes.push(("cloud-login", connected()));

        let mut search = connected();
        search.netease_cookie = "x".into();
        search.netease_query = "周杰伦".into();
        search.netease_view = NeteaseView::SearchResults;
        search.netease_results = songs.clone();
        search.netease_audio_bitrate = netease::AUDIO_BITRATE_LOW;
        scenes.push(("cloud-search", search.clone()));

        let mut importing = search.clone();
        importing.active = true;
        importing.import_title = "晴天".into();
        importing.sent = 2_300_000;
        importing.total = 4_300_000;
        importing.speed_bytes_per_second = 72_000;
        importing.status = "正在传输到手表…".into();
        scenes.push(("cloud-importing", importing));

        let mut playlists = search.clone();
        playlists.netease_view = NeteaseView::Playlists;
        playlists.netease_playlists = vec![
            CloudPlaylist { id: 1, name: "我喜欢的音乐".into(), creator: "Lyra".into(), track_count: 328 },
            CloudPlaylist { id: 2, name: "通勤路上".into(), creator: "Lyra".into(), track_count: 46 },
            CloudPlaylist { id: 3, name: "跑步 BPM 170".into(), creator: "跑者".into(), track_count: 21 },
        ];
        scenes.push(("cloud-playlists", playlists));

        let mut local = connected();
        local.tab = Tab::Local;
        scenes.push(("local-empty", local.clone()));
        local.audio = Some(SelectedFile {
            name: "Jay Chou - 晴天.mp3".into(),
            size: 4_300_000,
            duration_ms: 269_000,
            ..SelectedFile::default()
        });
        local.track_name = "晴天".into();
        local.artist = "周杰伦".into();
        local.album = "叶惠美".into();
        local.cover = Some(SelectedFile { name: "cover.jpg".into(), ..SelectedFile::default() });
        scenes.push(("local-ready", local));

        let mut library = connected();
        library.tab = Tab::Library;
        library.library_revision = "r1".into();
        library.device_version = library::PLAYLIST_VERSION;
        library.device_library = songs
            .iter()
            .map(|song| DeviceLibraryTrack {
                id: song.id,
                name: song.name.clone(),
                artists: song.artists.clone(),
                album: song.album.clone(),
                duration_ms: song.duration_ms,
            })
            .collect();
        library.device_playlists = vec![
            DevicePlaylist { id: 10, name: "跑步".into(), tracks: vec![2, 4] },
            DevicePlaylist { id: 11, name: "睡前".into(), tracks: vec![] },
        ];
        library.expanded_playlist = Some(10);
        scenes.push(("library", library));

        let mut done = connected();
        done.tab = Tab::Library;
        done.import_title = "夜空中最亮的星".into();
        done.sent = 3_900_000;
        done.total = 3_900_000;
        done.status = "导入完成，歌曲已出现在手表的 Lyra Player 中。".into();
        scenes.push(("done-library-unread", done));

        scenes.push(("offline", UiState::default()));
        scenes
    }

    #[test]
    fn every_scene_builds() {
        for (_, state) in scenes() {
            let mut id = 0;
            assert!(page(&state).to_json(&mut id)["children"].is_array());
        }
    }

    /// `LYRA_UI_PREVIEW_DIR=dir cargo test preview` writes each scene's tree as JSON.
    #[test]
    fn preview() {
        let Ok(dir) = std::env::var("LYRA_UI_PREVIEW_DIR") else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        for (name, state) in scenes() {
            let mut id = 0;
            let json = page(&state).to_json(&mut id);
            std::fs::write(format!("{dir}/{name}.json"), json.to_string()).unwrap();
        }
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8], bool)]) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes, directory) in entries {
            if *directory {
                zip.add_directory(*name, options).unwrap();
            } else {
                use std::io::Write;
                zip.start_file(*name, options).unwrap();
                zip.write_all(bytes).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    fn sample_mp3() -> Vec<u8> {
        use rusty_mp3::{Mp3Encoder, Mp3EncoderConfig};
        let pcm = vec![0.0f32; 2 * 8_000];
        let mut encoder = Mp3Encoder::new(Mp3EncoderConfig {
            bitrate_kbps: 64,
            vbr_quality: None,
        });
        encoder.push_pcm_f32(&pcm, 2, 8_000).unwrap();
        encoder.finish();
        let mut bytes = Vec::new();
        while let Ok(packet) = encoder.next_packet() {
            bytes.extend_from_slice(&packet);
        }
        bytes
    }

    #[test]
    fn zip_import_accepts_a_flat_archive_of_mp3s() {
        let directory = artwork::unique_output_directory("zip-test");
        std::fs::create_dir_all(&directory).unwrap();
        let audio = sample_mp3();
        let archive = directory.join("batch.zip");
        write_zip(&archive, &[("one.mp3", &audio, false), ("two.mp3", &audio, false)]);
        let tracks = queue_zip(&archive).unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].name, "one");
        assert!(tracks.iter().all(|track| track.cover_path.is_none()));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn zip_import_rejects_folders_and_non_audio() {
        let directory = artwork::unique_output_directory("zip-reject-test");
        std::fs::create_dir_all(&directory).unwrap();
        let audio = sample_mp3();
        let with_folder = directory.join("folder.zip");
        write_zip(&with_folder, &[("music/one.mp3", &audio, false)]);
        assert!(queue_zip(&with_folder).unwrap_err().contains("不规范"));
        let with_text = directory.join("text.zip");
        write_zip(&with_text, &[("one.mp3", &audio, false), ("readme.txt", b"hi", false)]);
        assert!(queue_zip(&with_text).unwrap_err().contains("不规范"));
        let with_dir = directory.join("dir.zip");
        write_zip(&with_dir, &[("album/", b"", true)]);
        assert!(queue_zip(&with_dir).unwrap_err().contains("不规范"));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn zip_import_skips_archive_noise() {
        let directory = artwork::unique_output_directory("zip-noise-test");
        std::fs::create_dir_all(&directory).unwrap();
        let audio = sample_mp3();
        let archive = directory.join("noise.zip");
        write_zip(
            &archive,
            &[
                (".DS_Store", b"junk", false),
                ("__MACOSX/._one.mp3", b"junk", false),
                ("one.mp3", &audio, false),
                ("two.mp3", &audio, false),
            ],
        );
        let tracks = queue_zip(&archive).unwrap();
        assert_eq!(tracks.len(), 2);
        assert!(tracks.iter().all(|track| track.size > 0));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn mixed_zip_quality_shows_a_summary_entry_that_cannot_be_chosen() {
        let track = |id: u64, bitrate: u32| crate::state::LocalQueuedTrack {
            id,
            name: format!("song{id}"),
            artists: Vec::new(),
            album: String::new(),
            duration_ms: 0,
            audio_path: "/nonexistent/song.mp3".into(),
            size: 0,
            cover_path: None,
            lyrics_path: None,
            lyrics_format: "none",
            bitrate,
            source_dirs: Vec::new(),
            prepared: false,
            prepared_audio: None,
            prepared_dir: None,
        };
        let mut ui = UiState::default();
        ui.zip_tracks = vec![track(1, audio::HIGH), track(2, audio::SMALL)];
        assert!(zip_bitrate_mixed(&ui));
        let mut id = 0;
        let json = zip_all_quality(&ui).to_json(&mut id).to_string();
        assert!(json.contains("多种压缩程度"));
        // Once every song shares a level the summary entry goes away.
        ui.zip_tracks[1].bitrate = audio::HIGH;
        assert!(!zip_bitrate_mixed(&ui));
        let mut id = 0;
        let json = zip_all_quality(&ui).to_json(&mut id).to_string();
        assert!(!json.contains("多种压缩程度"));
    }
}
