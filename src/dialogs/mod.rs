//! Dialogs: names, conflicts, confirmations, "open with", "connect to
//! server"; properties and settings in their own modules.

mod preferences;
mod properties;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::item;
use crate::ops::Conflict;

pub use preferences::preferences;
pub use properties::properties;

/// Ask for a file name in `dir`. `current` is the name being renamed (allowed
/// to stay); the part before the extension is preselected.
pub fn ask_name(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    button: &str,
    initial: &str,
    dir: gio::File,
    current: Option<String>,
    done: impl Fn(String) + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), None);
    dialog.add_response("cancel", "Abbrechen");
    dialog.add_response("ok", button);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("cancel");
    let entry = gtk::Entry::builder().text(initial).activates_default(true).build();
    let hint = gtk::Label::builder().xalign(0.0).wrap(true).build();
    hint.add_css_class("caption");
    hint.add_css_class("error");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    content.append(&entry);
    content.append(&hint);
    dialog.set_extra_child(Some(&content));

    let validate = {
        let (dialog, hint) = (dialog.clone(), hint.clone());
        move |text: &str| {
            let name = text.trim();
            let problem = if !item::valid_name(name) {
                Some("Ungültiger Name")
            } else if current.as_deref() != Some(name)
                && dir.child(name).query_exists(gio::Cancellable::NONE)
            {
                Some("Dieser Name ist schon vergeben")
            } else {
                None
            };
            hint.set_text(problem.unwrap_or(""));
            hint.set_visible(problem.is_some() && !name.is_empty());
            dialog.set_response_enabled("ok", problem.is_none());
        }
    };
    validate(initial);
    entry.connect_changed(move |entry| validate(&entry.text()));
    dialog.connect_response(None, {
        let entry = entry.clone();
        move |_, response| {
            if response == "ok" {
                done(entry.text().trim().to_owned());
            }
        }
    });
    dialog.present(Some(parent));
    // Select the name without its extension, like other file managers.
    let stem = initial
        .find(".tar.")
        .or_else(|| initial.rfind('.').filter(|&i| i > 0))
        .unwrap_or(initial.len());
    let stem = initial[..stem].chars().count() as i32;
    // After the dialog has focused (and fully selected) the entry itself.
    glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
        entry.grab_focus();
        entry.select_region(0, stem);
    });
}

/// What to do with existing names when copying or moving.
pub fn ask_conflict(parent: &impl IsA<gtk::Widget>, names: &[String], done: impl Fn(Conflict) + 'static) {
    let body = if names.len() == 1 {
        format!("„{}“ gibt es im Zielordner schon.", names[0])
    } else {
        format!("{} Objekte gibt es im Zielordner schon.", names.len())
    };
    let dialog = adw::AlertDialog::new(Some("Dateien bereits vorhanden"), Some(&body));
    dialog.add_response("cancel", "Abbrechen");
    dialog.add_response("skip", "Überspringen");
    dialog.add_response("both", "Beide behalten");
    dialog.add_response("replace", "Ersetzen");
    dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("both"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| match response {
        "skip" => done(Conflict::Skip),
        "both" => done(Conflict::KeepBoth),
        "replace" => done(Conflict::Replace),
        _ => {}
    });
    dialog.present(Some(parent));
}

pub fn confirm(
    parent: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    button: &str,
    done: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("cancel", "Abbrechen");
    dialog.add_response("ok", button);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |_, response| {
        if response == "ok" {
            done();
        }
    });
    dialog.present(Some(parent));
}

/// Ask for a server address and hand back the location to open.
pub fn connect_server(parent: &impl IsA<gtk::Widget>, done: impl Fn(gio::File) + 'static) {
    let dialog = adw::AlertDialog::new(
        Some("Mit Server verbinden"),
        Some("Adresse eines Servers oder einer Freigabe. Zugangsdaten werden beim Verbinden abgefragt."),
    );
    dialog.add_response("cancel", "Abbrechen");
    dialog.add_response("connect", "Verbinden");
    dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("connect"));
    dialog.set_close_response("cancel");
    let entry = gtk::Entry::builder()
        .placeholder_text("smb://server/freigabe")
        .activates_default(true)
        .input_purpose(gtk::InputPurpose::Url)
        .build();
    let schemes = gio::Vfs::default().supported_uri_schemes();
    let available: Vec<&str> = ["smb", "sftp", "ftp", "ftps", "dav", "davs", "nfs", "afp"]
        .into_iter()
        .filter(|s| schemes.iter().any(|x| x == s))
        .collect();
    let hint = gtk::Label::builder()
        .label(format!(
            "Unterstützt: {}. Weitere Protokolle bringen gvfs-smb, gvfs-nfs, gvfs-afp und gvfs-mtp mit.",
            available.join(", ")
        ))
        .wrap(true)
        .xalign(0.0)
        .build();
    hint.add_css_class("caption");
    hint.add_css_class("dim-label");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(&entry);
    content.append(&hint);
    dialog.set_extra_child(Some(&content));
    dialog.set_response_enabled("connect", false);
    entry.connect_changed({
        let dialog = dialog.clone();
        move |entry| dialog.set_response_enabled("connect", entry.text().contains("://"))
    });
    dialog.connect_response(None, move |_, response| {
        if response == "connect" {
            done(gio::File::for_uri(entry.text().trim()));
        }
    });
    dialog.present(Some(parent));
}

/// Choose an app for `files` (all of `content_type`), optionally as default.
pub fn open_with(parent: &impl IsA<gtk::Widget>, files: Vec<gio::File>, content_type: String) {
    let description = gio::content_type_get_description(&content_type);
    let mut apps = gio::AppInfo::recommended_for_type(&content_type);
    let mut others: Vec<gio::AppInfo> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show() && !apps.iter().any(|a| a.equal(app)))
        .collect();
    others.sort_by_key(|app| app.display_name().to_lowercase());

    let dialog = adw::Dialog::builder()
        .title("Öffnen mit")
        .content_width(420)
        .content_height(560)
        .build();
    let page = adw::PreferencesPage::new();
    let remember = adw::SwitchRow::builder()
        .title(format!("Immer für „{description}“ verwenden"))
        .build();
    let options = adw::PreferencesGroup::new();
    options.add(&remember);
    page.add(&options);

    let add_group = |title: &str, list: &[gio::AppInfo]| {
        if list.is_empty() {
            return;
        }
        let group = adw::PreferencesGroup::builder().title(title).build();
        for app in list {
            let row = adw::ActionRow::builder()
                .title(app.display_name())
                .activatable(true)
                .build();
            if let Some(icon) = app.icon() {
                let image = gtk::Image::from_gicon(&icon);
                image.set_pixel_size(32);
                row.add_prefix(&image);
            }
            let (app, files, remember, content_type, dialog) = (
                app.clone(),
                files.clone(),
                remember.clone(),
                content_type.clone(),
                dialog.clone(),
            );
            row.connect_activated(move |row| {
                if remember.is_active() {
                    let _ = app.set_as_default_for_type(&content_type);
                }
                let context = row.display().app_launch_context();
                if let Err(err) = app.launch(&files, Some(&context)) {
                    aco_common::toast(row, err.message());
                }
                dialog.close();
            });
            group.add(&row);
        }
        page.add(&group);
    };
    apps.truncate(32);
    add_group("Empfohlen", &apps);
    add_group("Alle Anwendungen", &others);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    dialog.set_child(Some(&view));
    dialog.present(Some(parent));
}

pub(crate) fn row(title: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(value)
        .subtitle_selectable(true)
        .build();
    row.add_css_class("property");
    row
}
