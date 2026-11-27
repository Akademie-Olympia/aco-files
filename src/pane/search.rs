//! Filter and recursive search of a folder view. The search walks the tree on
//! a worker thread and streams results into the pane's result store.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

use super::{Change, Pane};

/// Results of one recursive search at most (keeps the view responsive).
const SEARCH_LIMIT: usize = 5000;
/// Pseudo file systems a search from "/" must not walk into.
const SKIP: [&str; 4] = ["/proc", "/sys", "/dev", "/run"];

struct Found {
    path: PathBuf,
    dir: bool,
    size: u64,
    mtime: i64,
}

pub(super) struct Search {
    cancel: Arc<AtomicBool>,
    source: Option<glib::SourceId>,
}

impl Pane {
    // ---- filter and search ------------------------------------------------

    /// Filter the folder by `text`; `recursive` searches all subfolders.
    pub fn set_query(self: &Rc<Self>, text: &str, recursive: bool) {
        let text = text.trim().to_lowercase();
        let local = self.location().path();
        if recursive && !text.is_empty() && local.is_some() {
            *self.query.borrow_mut() = text.clone();
            self.start_search(local.unwrap_or_default(), text);
            return;
        }
        self.stop_search();
        self.filtered.set_model(Some(&self.dir));
        *self.query.borrow_mut() = text;
        self.filter.changed(gtk::FilterChange::Different);
        self.show_view();
        self.emit(Change::Contents);
    }

    pub(super) fn stop_search(&self) {
        if let Some(search) = self.search.borrow_mut().take() {
            search.cancel.store(true, Ordering::Relaxed);
            if let Some(source) = search.source {
                source.remove();
            }
        }
        self.searching.set(false);
    }

    fn start_search(self: &Rc<Self>, root: PathBuf, text: String) {
        self.stop_search();
        self.results.remove_all();
        self.searching.set(true);
        self.filtered.set_model(Some(&self.results));
        self.filter.changed(gtk::FilterChange::Different);

        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel::<Vec<Found>>();
        let hidden = self.settings.get().show_hidden;
        {
            let cancel = cancel.clone();
            std::thread::spawn(move || walk(root, &text, hidden, &cancel, &sender));
        }
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local(Duration::from_millis(120), move || {
            let Some(pane) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            loop {
                match receiver.try_recv() {
                    Ok(batch) => {
                        let infos: Vec<gio::FileInfo> = batch.iter().map(found_info).collect();
                        pane.results.extend_from_slice(&infos);
                    }
                    Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        if let Some(search) = pane.search.borrow_mut().as_mut() {
                            search.source = None;
                        }
                        pane.show_view();
                        pane.emit(Change::Contents);
                        return glib::ControlFlow::Break;
                    }
                }
            }
        });
        self.search.replace(Some(Search {
            cancel,
            source: Some(source),
        }));
        self.show_view();
    }
}

/// All words of `query` (lower case) occur in `name`.
pub(super) fn matches(name: &str, query: &str) -> bool {
    let name = name.to_lowercase();
    query.split_whitespace().all(|word| name.contains(word))
}

/// Recursive search on a worker thread: breadth first (near results first),
/// symlinks are not followed, results are sent in small batches.
fn walk(root: PathBuf, query: &str, hidden: bool, cancel: &AtomicBool, sender: &mpsc::Sender<Vec<Found>>) {
    let mut queue = VecDeque::from([root]);
    let mut batch = Vec::new();
    let mut count = 0;
    let mut sent = Instant::now();
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !hidden && name.starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() && !SKIP.iter().any(|s| path.as_os_str() == *s) {
                queue.push_back(path.clone());
            }
            if matches(&name, query) {
                let meta = entry.metadata().ok();
                batch.push(Found {
                    path,
                    dir: kind.is_dir(),
                    size: meta.as_ref().map_or(0, |m| m.len()),
                    mtime: meta
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_secs() as i64),
                });
                count += 1;
                if count >= SEARCH_LIMIT {
                    let _ = sender.send(batch);
                    return;
                }
            }
        }
        if !batch.is_empty() && (batch.len() >= 200 || sent.elapsed() > Duration::from_millis(100)) {
            if sender.send(std::mem::take(&mut batch)).is_err() {
                return;
            }
            sent = Instant::now();
        }
    }
    let _ = sender.send(batch);
}

fn found_info(found: &Found) -> gio::FileInfo {
    let info = gio::FileInfo::new();
    let file = gio::File::for_path(&found.path);
    let name = found
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let content_type = if found.dir {
        glib::GString::from("inode/directory")
    } else {
        gio::content_type_guess(Some(&found.path), None).0
    };
    info.set_name(&found.path.file_name().unwrap_or_default());
    info.set_display_name(&name);
    info.set_file_type(if found.dir {
        gio::FileType::Directory
    } else {
        gio::FileType::Regular
    });
    info.set_size(found.size as i64);
    info.set_content_type(&content_type);
    info.set_icon(&gio::content_type_get_icon(&content_type));
    info.set_is_hidden(name.starts_with('.'));
    if let Ok(date) = glib::DateTime::from_unix_local(found.mtime) {
        info.set_modification_date_time(&date);
    }
    info.set_attribute_object("standard::file", &file);
    info
}
