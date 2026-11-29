//! Dialogs: names, conflicts, confirmations, "open with", properties,
//! "connect to server" and the settings.

use std::rc::Rc;

use aco_common::tr;
use adw::prelude::*;
use gtk::{gio, glib};

use crate::item;
use crate::ops::Conflict;
use crate::settings::{Shared, SortKey, Thumbnails, View, MAX_ZOOM};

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
    dialog.add_response("cancel", &tr!("Cancel"));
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
                Some(tr!("Not a valid name"))
            } else if current.as_deref() != Some(name)
                && dir.child(name).query_exists(gio::Cancellable::NONE)
            {
                Some(tr!("This name is already taken"))
            } else {
                None
            };
            hint.set_text(problem.as_deref().unwrap_or(""));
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
        tr!("“{}” already exists in the target folder.", names[0])
    } else {
        tr!("{} items already exist in the target folder.", names.len())
    };
    let dialog = adw::AlertDialog::new(Some(&tr!("Files already exist")), Some(&body));
    dialog.add_response("cancel", &tr!("Cancel"));
    dialog.add_response("skip", &tr!("Skip"));
    dialog.add_response("both", &tr!("Keep both"));
    dialog.add_response("replace", &tr!("Replace"));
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
    dialog.add_response("cancel", &tr!("Cancel"));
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
        Some(&tr!("Connect to server")),
        Some(&tr!("Address of a server or a share. Credentials are asked for when connecting.")),
    );
    dialog.add_response("cancel", &tr!("Cancel"));
    dialog.add_response("connect", &tr!("Connect"));
    dialog.set_response_appearance("connect", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("connect"));
    dialog.set_close_response("cancel");
    let entry = gtk::Entry::builder()
        .placeholder_text("smb://server/share")
        .activates_default(true)
        .input_purpose(gtk::InputPurpose::Url)
        .build();
    let schemes = gio::Vfs::default().supported_uri_schemes();
    let available: Vec<&str> = ["smb", "sftp", "ftp", "ftps", "dav", "davs", "nfs", "afp"]
        .into_iter()
        .filter(|s| schemes.iter().any(|x| x == s))
        .collect();
    let hint = gtk::Label::builder()
        .label(tr!(
            "Supported: {}. More protocols come with gvfs-smb, gvfs-nfs, gvfs-afp and gvfs-mtp.",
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
        .title(tr!("Open with"))
        .content_width(420)
        .content_height(560)
        .build();
    let page = adw::PreferencesPage::new();
    let remember = adw::SwitchRow::builder()
        .title(tr!("Always use for “{}”", description))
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
    add_group(&tr!("Recommended"), &apps);
    add_group(&tr!("All applications"), &others);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    dialog.set_child(Some(&view));
    dialog.present(Some(parent));
}

fn row(title: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(value)
        .subtitle_selectable(true)
        .build();
    row.add_css_class("property");
    row
}

fn permissions(mode: u32) -> String {
    let bits = ['r', 'w', 'x'];
    (0..9)
        .map(|i| {
            if mode & (0o400 >> i) != 0 {
                bits[i % 3]
            } else {
                '-'
            }
        })
        .collect()
}

/// Properties of one file or folder, or a summary of several.
pub fn properties(parent: &impl IsA<gtk::Widget>, files: Vec<gio::File>) {
    let dialog = adw::Dialog::builder()
        .title(tr!("Properties"))
        .content_width(460)
        .content_height(if files.len() == 1 { 620 } else { 260 })
        .build();
    let page = adw::PreferencesPage::new();
    let top = adw::PreferencesGroup::new();
    let group = adw::PreferencesGroup::new();
    page.add(&top);
    page.add(&group);
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    dialog.set_child(Some(&view));

    let size_row = row(&tr!("Size"), &tr!("being calculated …"));
    let cancel = gio::Cancellable::new();
    dialog.connect_closed({
        let cancel = cancel.clone();
        move |_| cancel.cancel()
    });

    if files.len() == 1 {
        let file = files[0].clone();
        let (top, group) = (top.clone(), group.clone());
        let size_row = size_row.clone();
        glib::spawn_future_local(async move {
            let Ok(info) = file
                .query_info_future(
                    "standard::*,time::*,unix::mode,owner::user,owner::group,access::can-write",
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    glib::Priority::DEFAULT,
                )
                .await
            else {
                group.add(&row(&tr!("Error"), &tr!("No information available")));
                return;
            };
            let icon = gtk::Image::from_gicon(&item::icon(&info));
            icon.set_pixel_size(64);
            top.add(&icon);
            group.set_title(&item::name(&info));
            group.set_description(Some(&item::type_text(&info)));
            group.add(&row(
                &tr!("Location"),
                &file.parent().map(|p| item::location_text(&p)).unwrap_or_default(),
            ));
            if info.is_symlink() {
                if let Some(target) = info.symlink_target() {
                    group.add(&row(&tr!("Link to"), &target.display().to_string()));
                }
            }
            group.add(&size_row);
            group.add(&row(&tr!("Modified"), &item::date_text(info.modification_date_time())));
            if info.has_attribute("time::access") {
                let accessed = glib::DateTime::from_unix_local(info.attribute_uint64("time::access") as i64).ok();
                group.add(&row(&tr!("Last opened"), &item::date_text(accessed)));
            }
            if info.has_attribute("unix::mode") {
                let mode = info.attribute_uint32("unix::mode");
                let owner = info.attribute_string("owner::user").unwrap_or_default();
                let owner_group = info.attribute_string("owner::group").unwrap_or_default();
                group.add(&row(
                    &tr!("Permissions"),
                    &format!("{} · {owner}:{owner_group}", permissions(mode)),
                ));
                if info.file_type() == gio::FileType::Regular
                    && info.boolean("access::can-write")
                {
                    let executable = adw::SwitchRow::builder()
                        .title(tr!("Executable as a program"))
                        .active(mode & 0o111 != 0)
                        .build();
                    let file = file.clone();
                    executable.connect_active_notify(move |switch| {
                        // Execute bits only where reading is allowed.
                        let new = if switch.is_active() {
                            mode | ((mode & 0o444) >> 2)
                        } else {
                            mode & !0o111
                        };
                        if let Err(err) = file.set_attribute_uint32(
                            "unix::mode",
                            new,
                            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                            gio::Cancellable::NONE,
                        ) {
                            aco_common::toast(switch, err.message());
                        }
                    });
                    group.add(&executable);
                }
            }
        });
    } else {
        group.set_title(&tr!("{} items", files.len()));
        group.add(&size_row);
    }

    let task = gio::spawn_blocking(move || crate::ops::measure(&files, &cancel));
    glib::spawn_future_local(async move {
        if let Ok((bytes, file_count, folder_count)) = task.await {
            let mut text = glib::format_size(bytes).to_string();
            if folder_count > 0 || file_count > 1 {
                text.push_str(&tr!(" · {} files, {} folders", file_count, folder_count));
            }
            size_row.set_subtitle(&text);
        }
    });
    dialog.present(Some(parent));
}

/// The settings dialog; every change applies at once.
pub fn preferences(parent: &impl IsA<gtk::Widget>, settings: &Shared) {
    let config = settings.get();
    let dialog = adw::PreferencesDialog::new();
    dialog.set_title(&tr!("Preferences"));
    let page = adw::PreferencesPage::builder()
        .title(tr!("General"))
        .icon_name("preferences-system-symbolic")
        .build();

    let combo = |title: &str, items: &[&str], selected: u32| {
        adw::ComboRow::builder()
            .title(title)
            .model(&gtk::StringList::new(items))
            .selected(selected)
            .build()
    };
    let switch = |title: &str, subtitle: &str, active: bool| {
        adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .active(active)
            .build()
    };

    let view_group = adw::PreferencesGroup::builder().title(tr!("View")).build();
    let view = combo(&tr!("Default view"), &[&tr!("Grid"), &tr!("List")], (config.view == View::List) as u32);
    let sort_keys = [SortKey::Name, SortKey::Size, SortKey::Type, SortKey::Modified];
    let sort = combo(
        &tr!("Sort by"),
        &[&tr!("Name"), &tr!("Size"), &tr!("Type"), &tr!("Modified")],
        sort_keys.iter().position(|k| *k == config.sort).unwrap_or(0) as u32,
    );
    let descending = switch(&tr!("Sort descending"), "", config.descending);
    let folders_first = switch(&tr!("Folders first"), "", config.folders_first);
    let hidden = switch(&tr!("Show hidden files"), &tr!("Ctrl+H"), config.show_hidden);
    let zoom = combo(&tr!("Icon size"), &[&tr!("Small"), &tr!("Medium"), &tr!("Large"), &tr!("Very large")], config.zoom.min(MAX_ZOOM));
    for row in [view.upcast_ref::<gtk::Widget>(), sort.upcast_ref(), descending.upcast_ref(), folders_first.upcast_ref(), hidden.upcast_ref(), zoom.upcast_ref()] {
        view_group.add(row);
    }
    page.add(&view_group);

    let behaviour = adw::PreferencesGroup::builder().title(tr!("Behaviour")).build();
    let single = switch(&tr!("Open with a single click"), &tr!("Otherwise with a double click"), config.single_click);
    let confirm_trash = switch(&tr!("Ask before moving to the trash"), &tr!("Moving to the trash can also be undone"), config.confirm_trash);
    let thumbnails = combo(
        &tr!("Thumbnails"),
        &[&tr!("Only local files"), &tr!("All files (also network)"), &tr!("Off")],
        match config.thumbnails {
            Thumbnails::Local => 0,
            Thumbnails::All => 1,
            Thumbnails::Off => 2,
        },
    );
    let terminal = adw::EntryRow::builder()
        .title(tr!("Terminal (command)"))
        .text(&config.terminal)
        .show_apply_button(true)
        .build();
    let start = adw::EntryRow::builder()
        .title(tr!("Start folder (empty = home)"))
        .text(&config.start_folder)
        .show_apply_button(true)
        .build();
    for row in [single.upcast_ref::<gtk::Widget>(), confirm_trash.upcast_ref(), thumbnails.upcast_ref(), terminal.upcast_ref(), start.upcast_ref()] {
        behaviour.add(row);
    }
    page.add(&behaviour);

    let network = adw::PreferencesGroup::builder()
        .title(tr!("Network"))
        .description(tr!("Network shares work through GVfs. Missing protocols come with the packages gvfs-smb (Windows, Samba), gvfs-nfs, gvfs-afp, gvfs-mtp (phones) and gvfs-dnssd (browse the network)."))
        .build();
    let schemes = gio::Vfs::default().supported_uri_schemes();
    let mut names: Vec<String> = schemes.iter().map(|s| s.to_string()).collect();
    names.sort();
    network.add(&row(&tr!("Available protocols"), &names.join(", ")));
    page.add(&network);
    dialog.add(&page);
    crate::APPEARANCE.with(|a| {
        if let Some(appearance) = a.get() {
            dialog.add(&appearance.page());
        }
    });

    let s = settings.clone();
    view.connect_selected_notify(move |row| {
        let value = if row.selected() == 1 { View::List } else { View::Grid };
        s.update(|c| c.view = value);
    });
    let s = settings.clone();
    sort.connect_selected_notify(move |row| {
        let key = sort_keys[row.selected().min(3) as usize];
        s.update(|c| c.sort = key);
    });
    let s = settings.clone();
    descending.connect_active_notify(move |row| s.update(|c| c.descending = row.is_active()));
    let s = settings.clone();
    folders_first.connect_active_notify(move |row| s.update(|c| c.folders_first = row.is_active()));
    let s = settings.clone();
    hidden.connect_active_notify(move |row| s.update(|c| c.show_hidden = row.is_active()));
    let s = settings.clone();
    zoom.connect_selected_notify(move |row| s.update(|c| c.zoom = row.selected().min(MAX_ZOOM)));
    let s = settings.clone();
    single.connect_active_notify(move |row| s.update(|c| c.single_click = row.is_active()));
    let s = settings.clone();
    confirm_trash.connect_active_notify(move |row| s.update(|c| c.confirm_trash = row.is_active()));
    let s = settings.clone();
    thumbnails.connect_selected_notify(move |row| {
        let mode = match row.selected() {
            1 => Thumbnails::All,
            2 => Thumbnails::Off,
            _ => Thumbnails::Local,
        };
        s.update(|c| c.thumbnails = mode);
    });
    let s = settings.clone();
    terminal.connect_apply(move |row| {
        let text = row.text().trim().to_owned();
        if !text.is_empty() {
            s.update(|c| c.terminal = text);
        }
    });
    let s: Rc<_> = settings.clone();
    start.connect_apply(move |row| {
        let text = row.text().trim().to_owned();
        s.update(|c| c.start_folder = text);
    });
    dialog.present(Some(parent));
}
