//! Images (authenticated, disk cached), file downloads and uploads with progress.

use super::*;
use mm_api::{ApiError, ApiResult, Client};
use rustymatter_store::Change;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_EXTERNAL_IMAGE: u64 = 25 * 1024 * 1024;

impl Session {
    pub(super) fn avatar_path(&self, user_id: &str) -> Option<PathBuf> {
        let u = self.state.user(user_id)?;
        Some(self.rt.cache_dir.join("avatar").join(format!("{}-{}", cache::safe_name(user_id), u.last_picture_update)))
    }

    /// Disk location of an image (None when its version is not known yet).
    fn image_path(&self, key: &ImageKey) -> Option<PathBuf> {
        let dir = &self.rt.cache_dir;
        if let Some(id) = file_key_id(key) {
            if self.encrypted_file(id).is_some() {
                // Thumb, preview and file are all the decrypted original.
                return Some(dir.join(E2EE_DIR).join(cache::safe_name(id)));
            }
        }
        Some(match key {
            ImageKey::Avatar(id) => return self.avatar_path(id),
            ImageKey::TeamIcon(id) => {
                let t = self.state.team(id)?;
                if t.last_team_icon_update == 0 {
                    return None;
                }
                dir.join("team").join(format!("{}-{}", cache::safe_name(id), t.last_team_icon_update))
            }
            ImageKey::FileThumb(id) => dir.join("thumb").join(cache::safe_name(id)),
            ImageKey::FilePreview(id) => dir.join("preview").join(cache::safe_name(id)),
            ImageKey::File(id) => dir.join("file").join(cache::safe_name(id)),
            ImageKey::CustomEmoji(id) => dir.join("emoji").join(cache::safe_name(id)),
            ImageKey::External(url) => dir.join("ext").join(format!("{:016x}", cache::fnv64(url))),
            ImageKey::Direct(url) => dir.join("ext").join(format!("d{:016x}", cache::fnv64(url))),
        })
    }

    /// First call starts the download; emits `Image(key)` when done.
    pub fn image(&mut self, key: ImageKey, cx: &mut Cx) -> ImageState {
        if let Some(s) = self.rt.images.get(&key) {
            return s.clone();
        }
        if let ImageKey::Avatar(id) = &key {
            if !self.state.users.contains_key(id) {
                self.queue_users(std::slice::from_ref(id), cx);
                return ImageState::Loading;
            }
        }
        let encrypted = file_key_id(&key).and_then(|id| self.encrypted_file(id));
        let cipher = match encrypted {
            None => None,
            Some(EncryptedFile::Waiting) => return ImageState::Loading, // asked again once revealed
            Some(EncryptedFile::Unreadable) => {
                self.rt.images.insert(key, ImageState::Failed);
                return ImageState::Failed;
            }
            Some(EncryptedFile::Ready(c)) => Some(c),
        };
        let Some(path) = self.image_path(&key) else {
            if matches!(key, ImageKey::TeamIcon(_)) {
                self.rt.images.insert(key, ImageState::Failed);
                return ImageState::Failed;
            }
            return ImageState::Loading;
        };
        if path.exists() {
            let state = ImageState::Ready(Arc::from(path.as_path()));
            self.rt.images.insert(key, state.clone());
            return state;
        }
        if self.rt.offline {
            self.rt.images.insert(key, ImageState::Failed);
            return ImageState::Failed;
        }
        self.rt.images.insert(key.clone(), ImageState::Loading);
        let lpu = match &key {
            ImageKey::Avatar(id) => self.state.user(id).map(|u| u.last_picture_update).unwrap_or(0),
            ImageKey::TeamIcon(id) => self.state.team(id).map(|t| t.last_team_icon_update).unwrap_or(0),
            _ => 0,
        };
        let proxy = self.state.server.config.has_image_proxy();
        let k = key.clone();
        let dest = path.clone();
        // A plain `File` still goes through the cipher (it decides what it can open); thumbnails
        // and previews of encrypted files are made from the decrypted original.
        let opener = cipher.or_else(|| matches!(key, ImageKey::File(_)).then(|| self.cipher.clone()).flatten());
        let task = self.bg(cx, move |c| {
            match (&k, opener) {
                (ImageKey::File(id) | ImageKey::FileThumb(id) | ImageKey::FilePreview(id), Some(cipher)) => {
                    let bytes = c.file_bytes(id)?;
                    let bytes = open_with(cipher.as_ref(), id, bytes)?;
                    if bytes.is_empty() {
                        return Err(ApiError::Decode("empty image".into()));
                    }
                    cache::write_atomic(&dest, &bytes).map_err(|e| ApiError::Io(e.to_string()))?
                }
                _ => fetch_image(c, &k, lpu, proxy, &dest)?,
            }
            // Decompression bombs: a small file that declares a huge canvas is never decoded.
            if let Err(e) = check_image_size(&dest) {
                let _ = std::fs::remove_file(&dest);
                return Err(e);
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                let state = match r {
                    Ok(()) => ImageState::Ready(Arc::from(path.as_path())),
                    Err(e) => {
                        // External URLs may carry tokens in their query: log the host only.
                        match &key {
                            ImageKey::External(url) | ImageKey::Direct(url) => log::debug!("external image {}: {e}", url.split(['?', '#']).next().unwrap_or("").rsplit_once('/').map_or("", |(base, _)| base)),
                            _ => log::debug!("image {key:?}: {e}"),
                        }
                        ImageState::Failed
                    }
                };
                s.rt.images.insert(key.clone(), state);
                cx.emit(SessionEvent::Image(key));
            });
        })
        .detach();
        ImageState::Loading
    }

    /// Makes a local file (an attachment that isn't sent yet) available as `key` to image views
    /// such as the lightbox; `None` forgets it again.
    pub fn set_local_image(&mut self, key: ImageKey, path: Option<&Path>) {
        match path {
            Some(p) => {
                self.rt.images.insert(key, ImageState::Ready(Arc::from(p)));
            }
            None => {
                self.rt.images.remove(&key);
            }
        }
    }

    /// Non-mutating lookup (no download is started).
    pub fn image_cached(&self, key: &ImageKey) -> ImageState {
        if let Some(s) = self.rt.images.get(key) {
            return s.clone();
        }
        match self.image_path(key) {
            Some(p) if p.exists() => ImageState::Ready(Arc::from(p.as_path())),
            _ => ImageState::Loading,
        }
    }

    /// Downloads a file attachment to `to` (None = ~/Downloads, name made unique).
    pub fn download_file(&mut self, file_id: &str, to: Option<PathBuf>, cx: &mut Cx) -> Task<Result<PathBuf>> {
        let known = self
            .state
            .posts
            .values()
            .flat_map(|e| e.files().iter())
            .find(|f| f.id == file_id)
            .map(|f| f.name.clone());
        let cipher = match self.encrypted_file(file_id) {
            None => None,
            Some(EncryptedFile::Ready(c)) => Some(c),
            Some(EncryptedFile::Waiting | EncryptedFile::Unreadable) => {
                return Task::ready(Err(anyhow!("This file is encrypted and can't be opened (yet).")));
            }
        };
        let id = file_id.to_string();
        self.request(
            cx,
            move |c| {
                let name = match known {
                    Some(n) if !n.is_empty() => n,
                    _ => c.file_info(&id)?.name,
                };
                let dest = match to {
                    Some(p) => p,
                    None => unique_download_path(&name),
                };
                match cipher {
                    // Encrypted attachments are saved decrypted.
                    Some(cipher) => save_opened(cipher.as_ref(), &id, c.file_bytes(&id)?, &dest)?,
                    None => {
                        let cancel = AtomicBool::new(false);
                        c.download_file(&id, &dest, &cancel, &mut |_, _| {})?;
                    }
                }
                // Like a browser download: macOS checks it before it can run.
                crate::ui::safety::quarantine(&dest);
                Ok(dest)
            },
            |_, p, _| p,
        )
    }

    /// Starts uploading a file for a draft; returns its client id. Progress is reported through
    /// `Upload { draft, client_id }` events (read `state.drafts[draft].files`).
    pub fn upload(&mut self, draft: DraftKey, source: UploadSource, cx: &mut Cx) -> String {
        self.rt.upload_seq += 1;
        let client_id = format!("up{}{}", now_ms(), self.rt.upload_seq);
        let (name, size, mime, path) = match &source {
            UploadSource::Path(p) => {
                let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
                let size = std::fs::metadata(p).map(|m| m.len() as i64).unwrap_or(0);
                (name.clone(), size, mime_for(&name).to_string(), Some(p.clone()))
            }
            UploadSource::Bytes { name, mime, data } => {
                let mime = if mime.is_empty() { mime_for(name).to_string() } else { mime.clone() };
                (name.clone(), data.len() as i64, mime, None)
            }
        };
        let max = self.state.server.config.max_file_size();
        let pending = PendingFile {
            client_id: client_id.clone(),
            name: name.clone(),
            size,
            mime_type: mime.clone(),
            path,
            state: if max > 0 && size > max {
                UploadState::Failed(format!("Files can be at most {} MB", max / (1024 * 1024)))
            } else {
                UploadState::Queued
            },
        };
        let too_big = matches!(pending.state, UploadState::Failed(_));
        let d = self.state.drafts.entry(draft.clone()).or_default();
        let created = d.is_empty();
        d.files.push(pending);
        d.updated_at = now_ms();
        cx.emit(SessionEvent::Upload { draft: draft.clone(), client_id: client_id.clone() });
        if created {
            cx.emit(SessionEvent::Drafts);
        }
        if too_big {
            return client_id;
        }
        if self.rt.offline {
            let info = FileInfo { id: format!("local-{client_id}"), name, size, mime_type: mime, ..Default::default() };
            self.set_upload_state(&draft, &client_id, UploadState::Done(info), cx);
            return client_id;
        }
        self.start_upload(draft, client_id.clone(), source, cx);
        client_id
    }

    /// Uploads a failed draft file again from `source`, keeping its client id and its place in
    /// the draft.
    pub fn retry_upload(&mut self, draft: &DraftKey, client_id: &str, source: UploadSource, cx: &mut Cx) {
        let Some(f) = self.state.drafts.get(draft).and_then(|d| d.files.iter().find(|f| f.client_id == client_id)) else {
            return;
        };
        if !matches!(f.state, UploadState::Failed(_)) {
            return;
        }
        let max = self.state.server.config.max_file_size();
        if max > 0 && f.size > max {
            return;
        }
        if self.rt.offline {
            let info = FileInfo { id: format!("local-{client_id}"), name: f.name.clone(), size: f.size, mime_type: f.mime_type.clone(), ..Default::default() };
            self.set_upload_state(draft, client_id, UploadState::Done(info), cx);
            return;
        }
        self.set_upload_state(draft, client_id, UploadState::Queued, cx);
        self.start_upload(draft.clone(), client_id.to_string(), source, cx);
    }

    fn start_upload(&mut self, draft: DraftKey, client_id: String, source: UploadSource, cx: &mut Cx) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.rt.uploads.insert(client_id.clone(), engine::Upload { draft: draft.clone(), cancel: cancel.clone() });
        let (tx, rx) = async_channel::bounded::<(u64, u64)>(1);
        let channel_id = draft.channel_id.clone();
        let cid = client_id.clone();
        let mime = self
            .state
            .drafts
            .get(&draft)
            .and_then(|d| d.files.iter().find(|f| f.client_id == client_id))
            .map(|f| f.mime_type.clone())
            .unwrap_or_default();
        let client = self.client.clone();
        let task = cx.background_spawn(async move {
            let mut last = 0u64;
            let mut progress = |sent: u64, total: u64| {
                // At most ~50 updates per upload.
                if total == 0 || sent == total || sent.saturating_sub(last) * 50 >= total {
                    last = sent;
                    let _ = tx.try_send((sent, total));
                }
            };
            let result: ApiResult<FileInfo> = (|| {
                let (name, mut reader, size): (String, Box<dyn std::io::Read>, u64) = match &source {
                    UploadSource::Path(p) => {
                        let f = std::fs::File::open(p).map_err(|e| ApiError::Io(e.to_string()))?;
                        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
                        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
                        (name, Box::new(f), size)
                    }
                    UploadSource::Bytes { name, data, .. } => {
                        (name.clone(), Box::new(std::io::Cursor::new(data.as_ref().clone())), data.len() as u64)
                    }
                };
                let r = client.upload_file(&channel_id, &name, &mime, &mut *reader, size, &cid, &cancel, &mut progress)?;
                r.file_infos.into_iter().next().ok_or_else(|| ApiError::Decode("upload answer without a file".into()))
            })();
            drop(tx);
            result
        });
        cx.spawn(async move |this, cx| {
            while let Ok((sent, total)) = rx.recv().await {
                let ok = this.update(cx, |s, cx| {
                    s.set_upload_state(&draft, &client_id, UploadState::Uploading { sent, total }, cx);
                });
                if ok.is_err() {
                    return;
                }
            }
            let r = task.await;
            let _ = this.update(cx, |s, cx| {
                s.rt.uploads.remove(&client_id);
                let state = match r {
                    Ok(info) => UploadState::Done(info),
                    Err(ApiError::Cancelled) => return,
                    Err(e) => {
                        s.check_auth(&e, cx);
                        UploadState::Failed(if e.is_network() { "Upload failed: you're offline".into() } else { e.to_string() })
                    }
                };
                s.set_upload_state(&draft, &client_id, state, cx);
                s.rt.dirty_drafts.insert(draft.clone());
                s.schedule_drafts(cx);
            });
        })
        .detach();
    }

    fn set_upload_state(&mut self, draft: &DraftKey, client_id: &str, state: UploadState, cx: &mut Cx) {
        let Some(f) = self.state.drafts.get_mut(draft).and_then(|d| d.files.iter_mut().find(|f| f.client_id == client_id)) else {
            return;
        };
        if f.state == state {
            return;
        }
        f.state = state;
        cx.emit(SessionEvent::Upload { draft: draft.clone(), client_id: client_id.to_string() });
    }

    /// Cancels a running upload and removes the file from its draft (also removes finished/failed ones).
    pub fn cancel_upload(&mut self, client_id: &str, cx: &mut Cx) {
        if let Some(u) = self.rt.uploads.remove(client_id) {
            u.cancel.store(true, Ordering::Relaxed);
        }
        let mut hit = None;
        for (k, d) in self.state.drafts.iter_mut() {
            let before = d.files.len();
            d.files.retain(|f| f.client_id != client_id);
            if d.files.len() != before {
                hit = Some(k.clone());
                break;
            }
        }
        if let Some(k) = hit {
            let empty = self.state.drafts.get(&k).is_some_and(|d| d.is_empty() && d.reply_to.is_none());
            if empty {
                self.state.drafts.remove(&k);
                cx.emit(SessionEvent::Drafts);
            }
            self.rt.dirty_drafts.insert(k.clone());
            self.schedule_drafts(cx);
            cx.emit(SessionEvent::Upload { draft: k, client_id: client_id.to_string() });
        }
        let _: Option<Change> = None;
    }
}

/// Cache subdirectory for decrypted attachments (removed at start when "keep decrypted
/// history" is off).
pub(super) const E2EE_DIR: &str = "e2ee";

/// What `image`/`download_file` can do with an attachment of an encrypted post.
pub(super) enum EncryptedFile {
    /// The post is not revealed yet: try again after `Posts{Updated}`.
    Waiting,
    /// No cipher, or the post could not be opened.
    Unreadable,
    Ready(Arc<dyn PostCipher>),
}

impl Session {
    /// `Some` when `file_id` is an attachment of an encrypted post (its bytes on the server are
    /// ciphertext, and the server has no thumbnail or preview for it).
    pub(super) fn encrypted_file(&self, file_id: &str) -> Option<EncryptedFile> {
        let entry = self.state.posts.values().find(|e| {
            e.post.is_encrypted() && (e.post.file_ids.iter().any(|f| f == file_id) || e.files().iter().any(|f| f.id == file_id))
        })?;
        Some(match (&self.cipher, &entry.revealed) {
            (None, _) | (_, Some(Revealed::Failed(_))) => EncryptedFile::Unreadable,
            (Some(_), None) => EncryptedFile::Waiting,
            (Some(c), Some(Revealed::Text { .. })) => EncryptedFile::Ready(c.clone()),
        })
    }
}

fn file_key_id(key: &ImageKey) -> Option<&str> {
    match key {
        ImageKey::File(id) | ImageKey::FileThumb(id) | ImageKey::FilePreview(id) => Some(id),
        _ => None,
    }
}

/// Runs downloaded bytes through the cipher (`None` = not an encrypted file: unchanged).
/// Writes an encrypted attachment to `dest` decrypted (Download, Save Image As…).
fn save_opened(cipher: &dyn PostCipher, file_id: &str, bytes: Vec<u8>, dest: &Path) -> ApiResult<()> {
    let bytes = open_with(cipher, file_id, bytes)?;
    cache::write_atomic(dest, &bytes).map_err(|e| ApiError::Io(e.to_string()))
}

fn open_with(cipher: &dyn PostCipher, file_id: &str, bytes: Vec<u8>) -> ApiResult<Vec<u8>> {
    match cipher.open_file(file_id, &bytes) {
        None => Ok(bytes),
        Some(Ok(plain)) => Ok(plain),
        Some(Err(e)) => Err(ApiError::Decode(format!("could not decrypt the file: {e}"))),
    }
}

/// Largest image side and area that is decoded (GPU textures top out at 16 384 px anyway).
const MAX_IMAGE_SIDE: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;

/// Refuses images whose header declares more than [`MAX_IMAGE_SIDE`] / [`MAX_IMAGE_PIXELS`]
/// (read from the header only), and proxied downloads over the external-image size cap.
/// Formats the `image` crate can't read the header of pass (the renderer decides).
fn check_image_size(path: &Path) -> ApiResult<()> {
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > MAX_EXTERNAL_IMAGE.max(64 << 20) {
        return Err(ApiError::Decode("image file too large".into()));
    }
    let Ok(mut reader) = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()) else { return Ok(()) };
    // Read the declared size only (the default limits would refuse a bomb with an error that
    // looks like any other decode problem).
    reader.no_limits();
    match reader.into_dimensions() {
        Ok((w, h)) if image_size_ok(w, h) => Ok(()),
        Ok((w, h)) => Err(ApiError::Decode(format!("image too large to show ({w}×{h})"))),
        Err(image::ImageError::Limits(_)) => Err(ApiError::Decode("image too large to show".into())),
        Err(_) => Ok(()),
    }
}

fn image_size_ok(w: u32, h: u32) -> bool {
    w <= MAX_IMAGE_SIDE && h <= MAX_IMAGE_SIDE && u64::from(w) * u64::from(h) <= MAX_IMAGE_PIXELS
}

fn fetch_image(c: &Client, key: &ImageKey, version: i64, proxy: bool, dest: &Path) -> ApiResult<()> {
    let io = |e: std::io::Error| ApiError::Io(e.to_string());
    let bytes = match key {
        ImageKey::Avatar(id) => c.profile_image(id, version)?,
        ImageKey::TeamIcon(id) => c.team_icon(id, version)?,
        // Small images have no generated thumbnail/preview: use the original.
        ImageKey::FileThumb(id) => match c.file_thumbnail(id) {
            Err(e) if e.is_not_found() || e.status() == Some(400) => c.file_bytes(id)?,
            r => r?,
        },
        ImageKey::FilePreview(id) => match c.file_preview(id) {
            Err(e) if e.is_not_found() || e.status() == Some(400) => c.file_bytes(id)?,
            r => r?,
        },
        ImageKey::File(id) => c.file_bytes(id)?,
        ImageKey::CustomEmoji(id) => c.custom_emoji_image(id)?,
        ImageKey::External(url) => {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err(ApiError::Io("unsupported image address".into()));
            }
            if proxy {
                let cancel = AtomicBool::new(false);
                let tmp = dest.with_extension("dl");
                c.download_path(&Client::image_proxy_path(url), &tmp, &cancel, &mut |_, _| {})?;
                std::fs::rename(&tmp, dest).map_err(io)?;
            } else {
                c.fetch_external(url, dest, MAX_EXTERNAL_IMAGE)?;
            }
            return Ok(());
        }
        ImageKey::Direct(url) => {
            if !url.starts_with("https://") {
                return Err(ApiError::Io("unsupported image address".into()));
            }
            c.fetch_external(url, dest, MAX_EXTERNAL_IMAGE)?;
            return Ok(());
        }
    };
    if bytes.is_empty() {
        return Err(ApiError::Decode("empty image".into()));
    }
    cache::write_atomic(dest, &bytes).map_err(io)
}

fn unique_download_path(name: &str) -> PathBuf {
    let dir = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
    // The name comes from the sender (or the server): one safe path component on every platform.
    let safe = crate::ui::safety::safe_file_name(name);
    let candidate = dir.join(&safe);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match safe.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (safe.clone(), String::new()),
    };
    for i in 1..1000 {
        let p = dir.join(format!("{stem} ({i}){ext}"));
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{stem}-{}{ext}", now_ms()))
}

/// MIME type from a file name (common types only; the server sniffs the rest).
pub fn mime_for(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "json" => "application/json",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod save_tests {
    use super::{PostCipher, save_opened};
    use crate::session::{Post, Revealed};

    /// "Encrypts" by flipping every bit; knows one file id.
    struct Flip;
    impl PostCipher for Flip {
        fn reveal(&self, _: &Post) -> Option<Revealed> {
            None
        }
        fn open_file(&self, file_id: &str, bytes: &[u8]) -> Option<anyhow::Result<Vec<u8>>> {
            match file_id {
                "enc" => Some(Ok(bytes.iter().map(|b| !b).collect())),
                "broken" => Some(Err(anyhow::anyhow!("bad key"))),
                _ => None,
            }
        }
    }

    #[test]
    fn encrypted_attachments_are_saved_decrypted() {
        let dir = std::env::temp_dir().join(format!("rustymatter-save-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let plain = b"\x89PNG fake image bytes".to_vec();
        let sealed: Vec<u8> = plain.iter().map(|b| !b).collect();

        let target = dir.join("picked by the save panel.png");
        save_opened(&Flip, "enc", sealed.clone(), &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), plain);

        // Not an encrypted file: the bytes are saved as they are.
        let other = dir.join("plain.png");
        save_opened(&Flip, "plain", plain.clone(), &other).unwrap();
        assert_eq!(std::fs::read(&other).unwrap(), plain);

        // A file that can't be decrypted is not written.
        let broken = dir.join("broken.png");
        assert!(save_opened(&Flip, "broken", sealed, &broken).is_err());
        assert!(!broken.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod size_tests {
    use super::{check_image_size, image_size_ok};

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for b in bytes {
            crc ^= u32::from(*b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    /// A PNG signature and IHDR that declare `w`×`h`, with no pixel data.
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 6, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |data: &[u8]| {
            out.extend(((data.len() - 4) as u32).to_be_bytes());
            out.extend(data);
            out.extend(crc32(data).to_be_bytes());
        };
        chunk(&ihdr);
        // A token of (bogus) image data, as a real file has: the size is read before it.
        chunk(b"IDAT\x78\x9c\x03\x00\x00\x00\x00\x01");
        chunk(b"IEND");
        out
    }

    #[test]
    fn huge_declared_images_are_refused() {
        assert!(image_size_ok(4000, 3000));
        assert!(!image_size_ok(30_000, 30_000));
        assert!(!image_size_ok(16_385, 10));
        assert!(!image_size_ok(10_000, 10_000));
        let dir = std::env::temp_dir().join(format!("rm-img-size-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bomb = dir.join("bomb.png");
        std::fs::write(&bomb, png_header(30_000, 30_000)).unwrap();
        assert!(check_image_size(&bomb).is_err());
        let fine = dir.join("fine.png");
        std::fs::write(&fine, png_header(800, 600)).unwrap();
        assert!(check_image_size(&fine).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
