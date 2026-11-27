//! The properties dialog: type, location, size, dates and permissions.

use adw::prelude::*;
use gtk::{gio, glib};

use super::row;
use crate::item;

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
        .title("Eigenschaften")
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

    let size_row = row("Größe", "wird berechnet …");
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
                group.add(&row("Fehler", "Keine Informationen verfügbar"));
                return;
            };
            let icon = gtk::Image::from_gicon(&item::icon(&info));
            icon.set_pixel_size(64);
            top.add(&icon);
            group.set_title(&item::name(&info));
            group.set_description(Some(&item::type_text(&info)));
            group.add(&row(
                "Ort",
                &file.parent().map(|p| item::location_text(&p)).unwrap_or_default(),
            ));
            if info.is_symlink() {
                if let Some(target) = info.symlink_target() {
                    group.add(&row("Verknüpfung auf", &target.display().to_string()));
                }
            }
            group.add(&size_row);
            group.add(&row("Geändert", &item::date_text(info.modification_date_time())));
            if info.has_attribute("time::access") {
                let accessed = glib::DateTime::from_unix_local(info.attribute_uint64("time::access") as i64).ok();
                group.add(&row("Letzter Zugriff", &item::date_text(accessed)));
            }
            if info.has_attribute("unix::mode") {
                let mode = info.attribute_uint32("unix::mode");
                let owner = info.attribute_string("owner::user").unwrap_or_default();
                let owner_group = info.attribute_string("owner::group").unwrap_or_default();
                group.add(&row(
                    "Berechtigungen",
                    &format!("{} · {owner}:{owner_group}", permissions(mode)),
                ));
                if info.file_type() == gio::FileType::Regular
                    && info.boolean("access::can-write")
                {
                    let executable = adw::SwitchRow::builder()
                        .title("Als Programm ausführbar")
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
        group.set_title(&format!("{} Objekte", files.len()));
        group.add(&size_row);
    }

    let task = gio::spawn_blocking(move || crate::ops::measure(&files, &cancel));
    glib::spawn_future_local(async move {
        if let Ok((bytes, file_count, folder_count)) = task.await {
            let mut text = glib::format_size(bytes).to_string();
            if folder_count > 0 || file_count > 1 {
                text.push_str(&format!(" · {file_count} Dateien, {folder_count} Ordner"));
            }
            size_row.set_subtitle(&text);
        }
    });
    dialog.present(Some(parent));
}
