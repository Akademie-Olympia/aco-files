//! Preview images for picture files.
//!
//! Thumbnails follow the freedesktop thumbnail specification: they live in
//! ~/.cache/thumbnails/large/<md5 of the URI>.png with the source's URI and
//! modification time inside, so other apps share them. Reading, scaling and
//! writing happen on worker threads; the UI only receives the pixels.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf::Pixbuf, gio, glib};

use crate::item;
use crate::settings::Thumbnails;

/// Edge length of "large" thumbnails in the specification.
const SIZE: i32 = 256;
/// Pictures above this size are not previewed (decoding would take too long).
const MAX_BYTES: i64 = 64 * 1024 * 1024;
/// Textures kept in memory, so scrolling back does not decode again.
const CACHE: usize = 600;

struct Pixels {
    bytes: glib::Bytes,
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
}

type Ready = Box<dyn FnOnce(gdk::Texture)>;

#[derive(Default)]
struct State {
    textures: HashMap<String, gdk::Texture>,
    order: Vec<String>,
    /// Previews being made, with everyone waiting for them (a widget can be
    /// rebound while its preview is still loading).
    pending: HashMap<String, Vec<Ready>>,
    failed: HashSet<String>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Whether `info` gets a preview with the chosen setting.
pub fn wanted(info: &gio::FileInfo, file: &gio::File, mode: Thumbnails) -> bool {
    let local = file.path().is_some();
    match mode {
        Thumbnails::Off => false,
        Thumbnails::Local if !local => false,
        _ => {
            item::content_type(info).starts_with("image/")
                && info.size() > 0
                && info.size() < MAX_BYTES
        }
    }
}

fn key(file: &gio::File, mtime: i64) -> String {
    format!("{}#{mtime}", file.uri())
}

/// A preview from memory, or `None` and a request in the background that
/// calls `ready` with the texture once it exists.
pub fn get(
    info: &gio::FileInfo,
    file: &gio::File,
    ready: impl FnOnce(gdk::Texture) + 'static,
) -> Option<gdk::Texture> {
    let mtime = item::modified(info).map_or(0, |d| d.to_unix());
    let key = key(file, mtime);
    let ready: Ready = Box::new(ready);
    let start = STATE.with_borrow_mut(|state| {
        if let Some(texture) = state.textures.get(&key) {
            return Err(Some(texture.clone()));
        }
        if state.failed.contains(&key) {
            return Err(None);
        }
        if let Some(waiting) = state.pending.get_mut(&key) {
            waiting.push(ready);
            return Err(None);
        }
        state.pending.insert(key.clone(), vec![ready]);
        Ok(())
    });
    if let Err(found) = start {
        return found;
    }
    let (file, uri) = (file.clone(), file.uri().to_string());
    let task = gio::spawn_blocking(move || load(&file, &uri, mtime));
    glib::spawn_future_local(async move {
        let pixels = task.await.ok().flatten();
        let texture: Option<gdk::Texture> = pixels.map(|p| {
            let format = if p.alpha {
                gdk::MemoryFormat::R8g8b8a8
            } else {
                gdk::MemoryFormat::R8g8b8
            };
            gdk::MemoryTexture::new(p.width, p.height, format, &p.bytes, p.stride).upcast()
        });
        let waiting = STATE.with_borrow_mut(|state| {
            let waiting = state.pending.remove(&key).unwrap_or_default();
            match &texture {
                Some(texture) => {
                    state.textures.insert(key.clone(), texture.clone());
                    state.order.push(key);
                    if state.order.len() > CACHE {
                        let old = state.order.remove(0);
                        state.textures.remove(&old);
                    }
                }
                None => {
                    state.failed.insert(key);
                }
            }
            waiting
        });
        if let Some(texture) = texture {
            for ready in waiting {
                ready(texture.clone());
            }
        }
    });
    None
}

/// Worker thread: a valid cached thumbnail, or a new one written to the cache.
fn load(file: &gio::File, uri: &str, mtime: i64) -> Option<Pixels> {
    let name = format!(
        "{}.png",
        glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri)?
    );
    let dir = glib::user_cache_dir().join("thumbnails").join("large");
    let cached = dir.join(&name);
    let pixbuf = Pixbuf::from_file(&cached)
        .ok()
        .filter(|p| {
            p.option("tEXt::Thumb::MTime").as_deref() == Some(mtime.to_string().as_str())
        })
        .or_else(|| create(file, uri, mtime, &dir, &name))?;
    Some(Pixels {
        bytes: pixbuf.read_pixel_bytes(),
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: pixbuf.rowstride() as usize,
        alpha: pixbuf.has_alpha(),
    })
}

fn create(file: &gio::File, uri: &str, mtime: i64, dir: &Path, name: &str) -> Option<Pixbuf> {
    let pixbuf = match file.path() {
        Some(path) => Pixbuf::from_file_at_scale(&path, SIZE, SIZE, true).ok()?,
        None => {
            let stream = file.read(gio::Cancellable::NONE).ok()?;
            Pixbuf::from_stream_at_scale(&stream, SIZE, SIZE, true, gio::Cancellable::NONE).ok()?
        }
    };
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    // Only local files are cached on disk; remote previews stay in memory.
    if file.path().is_some() {
        save(&pixbuf, uri, mtime, dir, name);
    }
    Some(pixbuf)
}

fn save(pixbuf: &Pixbuf, uri: &str, mtime: i64, dir: &Path, name: &str) {
    use std::os::unix::fs::DirBuilderExt;
    if std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .is_err()
    {
        return;
    }
    let temporary: PathBuf = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let mtime = mtime.to_string();
    let options = [("tEXt::Thumb::URI", uri), ("tEXt::Thumb::MTime", mtime.as_str())];
    if pixbuf.savev(&temporary, "png", &options).is_ok() {
        // The specification asks for private thumbnails: they show file contents.
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600));
        let _ = std::fs::rename(&temporary, dir.join(name));
    } else {
        let _ = std::fs::remove_file(&temporary);
    }
}
