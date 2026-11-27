//! The settings dialog; every change applies at once.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;

use super::row;
use crate::settings::{Shared, SortKey, Thumbnails, View, MAX_ZOOM};

/// The settings dialog; every change applies at once.
pub fn preferences(parent: &impl IsA<gtk::Widget>, settings: &Shared) {
    let config = settings.get();
    let dialog = adw::PreferencesDialog::new();
    dialog.set_title("Einstellungen");
    let page = adw::PreferencesPage::builder()
        .title("Allgemein")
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

    let view_group = adw::PreferencesGroup::builder().title("Ansicht").build();
    let view = combo("Standardansicht", &["Raster", "Liste"], (config.view == View::List) as u32);
    let sort_keys = [SortKey::Name, SortKey::Size, SortKey::Type, SortKey::Modified];
    let sort = combo(
        "Sortieren nach",
        &["Name", "Größe", "Typ", "Änderungsdatum"],
        sort_keys.iter().position(|k| *k == config.sort).unwrap_or(0) as u32,
    );
    let descending = switch("Absteigend sortieren", "", config.descending);
    let folders_first = switch("Ordner zuerst", "", config.folders_first);
    let hidden = switch("Versteckte Dateien anzeigen", "Strg+H", config.show_hidden);
    let zoom = combo("Symbolgröße", &["Klein", "Mittel", "Groß", "Sehr groß"], config.zoom.min(MAX_ZOOM));
    for row in [view.upcast_ref::<gtk::Widget>(), sort.upcast_ref(), descending.upcast_ref(), folders_first.upcast_ref(), hidden.upcast_ref(), zoom.upcast_ref()] {
        view_group.add(row);
    }
    page.add(&view_group);

    let behaviour = adw::PreferencesGroup::builder().title("Verhalten").build();
    let single = switch("Mit einem Klick öffnen", "Sonst mit Doppelklick", config.single_click);
    let confirm_trash = switch("Vor dem Papierkorb fragen", "Verschieben lässt sich auch rückgängig machen", config.confirm_trash);
    let thumbnails = combo(
        "Vorschaubilder",
        &["Nur lokale Dateien", "Alle Dateien (auch Netzwerk)", "Aus"],
        match config.thumbnails {
            Thumbnails::Local => 0,
            Thumbnails::All => 1,
            Thumbnails::Off => 2,
        },
    );
    let terminal = adw::EntryRow::builder()
        .title("Terminal (Befehl)")
        .text(&config.terminal)
        .show_apply_button(true)
        .build();
    let start = adw::EntryRow::builder()
        .title("Startordner (leer = persönlicher Ordner)")
        .text(&config.start_folder)
        .show_apply_button(true)
        .build();
    for row in [single.upcast_ref::<gtk::Widget>(), confirm_trash.upcast_ref(), thumbnails.upcast_ref(), terminal.upcast_ref(), start.upcast_ref()] {
        behaviour.add(row);
    }
    page.add(&behaviour);

    let network = adw::PreferencesGroup::builder()
        .title("Netzwerk")
        .description("Netzwerkfreigaben laufen über GVfs. Fehlende Protokolle kommen mit den Paketen gvfs-smb (Windows, Samba), gvfs-nfs, gvfs-afp, gvfs-mtp (Smartphones) und gvfs-dnssd (Netzwerk durchsuchen).")
        .build();
    let schemes = gio::Vfs::default().supported_uri_schemes();
    let mut names: Vec<String> = schemes.iter().map(|s| s.to_string()).collect();
    names.sort();
    network.add(&row("Verfügbare Protokolle", &names.join(", ")));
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
