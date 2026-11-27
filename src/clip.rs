//! Copy, cut and paste of files, compatible with other file managers
//! (GNOME's `x-special/gnome-copied-files`, KDE's cut marker, `text/uri-list`).

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const GNOME: &str = "x-special/gnome-copied-files";
const KDE_CUT: &str = "application/x-kde-cutselection";
const URI_LIST: &str = "text/uri-list";

/// Put `files` on the clipboard; `cut` moves them on paste.
pub fn put(widget: &impl IsA<gtk::Widget>, files: &[gio::File], cut: bool) {
    let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
    let text: Vec<String> = files.iter().map(|f| f.parse_name().to_string()).collect();
    let bytes = |s: String| glib::Bytes::from_owned(s.into_bytes());
    let mut providers = vec![
        gdk::ContentProvider::for_bytes(
            GNOME,
            &bytes(format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"))),
        ),
        gdk::ContentProvider::for_bytes(URI_LIST, &bytes(uris.join("\r\n") + "\r\n")),
        gdk::ContentProvider::for_bytes("text/plain;charset=utf-8", &bytes(text.join("\n"))),
    ];
    if cut {
        providers.push(gdk::ContentProvider::for_bytes(KDE_CUT, &bytes("1".into())));
    }
    let _ = widget
        .clipboard()
        .set_content(Some(&gdk::ContentProvider::new_union(&providers)));
}

/// Put plain text on the clipboard (e.g. a path).
pub fn put_text(widget: &impl IsA<gtk::Widget>, text: &str) {
    widget.clipboard().set_text(text);
}

/// Forget a cut after its files were moved.
pub fn clear(widget: &impl IsA<gtk::Widget>) {
    let _ = widget.clipboard().set_content(None::<&gdk::ContentProvider>);
}

async fn read(clipboard: &gdk::Clipboard, mime: &str) -> Option<String> {
    let (stream, _) = clipboard
        .read_future(&[mime], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let out = gio::MemoryOutputStream::new_resizable();
    out.splice_future(
        &stream,
        gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
        glib::Priority::DEFAULT,
    )
    .await
    .ok()?;
    Some(String::from_utf8_lossy(&out.steal_as_bytes()).into_owned())
}

/// Files on the clipboard and whether they were cut.
pub async fn take(widget: &impl IsA<gtk::Widget>) -> Option<(Vec<gio::File>, bool)> {
    let clipboard = widget.clipboard();
    let formats = clipboard.formats();
    let (mut cut, uris) = if formats.contain_mime_type(GNOME) {
        let text = read(&clipboard, GNOME).await?;
        let mut lines = text.lines();
        let cut = lines.next().map(str::trim) == Some("cut");
        (cut, lines.map(str::to_owned).collect::<Vec<_>>())
    } else if formats.contain_mime_type(URI_LIST) {
        let text = read(&clipboard, URI_LIST).await?;
        (false, text.lines().map(str::to_owned).collect())
    } else {
        return None;
    };
    if !cut && formats.contain_mime_type(KDE_CUT) {
        cut = read(&clipboard, KDE_CUT).await.as_deref().map(str::trim) == Some("1");
    }
    let files: Vec<gio::File> = uris
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(gio::File::for_uri)
        .collect();
    (!files.is_empty()).then_some((files, cut))
}
