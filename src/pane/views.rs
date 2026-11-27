//! The item widgets of the grid and list views: icons and previews, labels,
//! columns, context menu clicks, drag source and drop target per item.

use std::rc::Weak;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use super::Pane;
use crate::item;
use crate::settings::Shared;
use crate::thumbs;

// ---- helpers ----------------------------------------------------------------

pub(super) fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(child)
        .vexpand(true)
        .build()
}

/// Shift moves, everything else copies (like other file managers).
pub(super) fn drag_action(target: &gtk::DropTarget) -> gdk::DragAction {
    if target
        .current_event_state()
        .contains(gdk::ModifierType::SHIFT_MASK)
    {
        gdk::DragAction::MOVE
    } else {
        gdk::DragAction::COPY
    }
}

/// Whether (x, y) of a view hits one of our item widgets.
pub(super) fn on_item(view: &gtk::Widget, x: f64, y: f64) -> bool {
    let mut widget = view.pick(x, y, gtk::PickFlags::DEFAULT);
    while let Some(current) = widget {
        if current.has_css_class("aco-item") {
            return true;
        }
        if &current == view {
            return false;
        }
        widget = current.parent();
    }
    false
}

// ---- item widgets -------------------------------------------------------------

/// "item" and "position" of a `gtk::ListItem` or `gtk::ColumnViewCell`.
fn cell_item(cell: &glib::Object) -> Option<gio::FileInfo> {
    cell.property::<Option<glib::Object>>("item")
        .and_downcast::<gio::FileInfo>()
}

/// Context menu, middle click, drag source and drop target of one item widget.
fn decorate(widget: &gtk::Widget, cell: &glib::Object, pane: Weak<Pane>) {
    widget.add_css_class("aco-item");
    let cell = cell.downgrade();

    let click = gtk::GestureClick::builder().button(0).build();
    {
        let (cell, pane) = (cell.clone(), pane.clone());
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(pane), Some(cell)) = (pane.upgrade(), cell.upgrade()) else {
                return;
            };
            let position: u32 = cell.property("position");
            match gesture.current_button() {
                gdk::BUTTON_SECONDARY => {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    if !pane.selection.is_selected(position) {
                        pane.selection.select_item(position, true);
                    }
                    let widget = gesture.widget().expect("gesture is attached");
                    pane.popup(&widget, x, y);
                }
                gdk::BUTTON_MIDDLE => {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    pane.selection.select_item(position, true);
                    let _ = pane.root.activate_action("win.open-tab", None);
                }
                _ => {}
            }
        });
    }
    widget.add_controller(click);

    let drag = gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY | gdk::DragAction::MOVE);
    {
        let (cell, pane) = (cell.clone(), pane.clone());
        drag.connect_prepare(move |_, _, _| {
            let (pane, cell) = (pane.upgrade()?, cell.upgrade()?);
            let position: u32 = cell.property("position");
            if !pane.selection.is_selected(position) {
                pane.selection.select_item(position, true);
            }
            let files = pane.selected_files();
            (!files.is_empty())
                .then(|| gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
        });
    }
    {
        let cell = cell.clone();
        drag.connect_drag_begin(move |source, _| {
            if let Some(info) = cell.upgrade().as_ref().and_then(cell_item) {
                let icon = gtk::IconTheme::for_display(&gdk::Display::default().expect("display"))
                    .lookup_by_gicon(&item::icon(&info), 48, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
                source.set_icon(Some(&icon), 16, 16);
            }
        });
    }
    widget.add_controller(drag);

    // Dropping onto a folder puts the files into that folder.
    let drop = gtk::DropTarget::new(
        gdk::FileList::static_type(),
        gdk::DragAction::COPY | gdk::DragAction::MOVE,
    );
    {
        let cell = cell.clone();
        drop.connect_accept(move |_, _| {
            cell.upgrade()
                .as_ref()
                .and_then(cell_item)
                .is_some_and(|info| info.file_type() == gio::FileType::Directory)
        });
    }
    drop.connect_enter(|target, _, _| drag_action(target));
    drop.connect_motion(|target, _, _| drag_action(target));
    drop.connect_drop(move |target, value, _, _| {
        let (Some(pane), Some(info), Ok(list)) = (
            pane.upgrade(),
            cell.upgrade().as_ref().and_then(cell_item),
            value.get::<gdk::FileList>(),
        ) else {
            return false;
        };
        let Some(dest) = item::file(&info) else { return false };
        if list.files().iter().any(|f| f.equal(&dest)) {
            return false;
        }
        pane.dropped(list.files(), dest, drag_action(target))
    });
    widget.add_controller(drop);
}

/// Icon or preview of `info` into `image`; a preview arriving later is only
/// shown if the widget still shows the same file.
fn set_icon(image: &gtk::Image, cell: &glib::Object, info: &gio::FileInfo, settings: &Shared) {
    image.set_from_gicon(&item::icon(info));
    let Some(file) = item::file(info) else { return };
    if !thumbs::wanted(info, &file, settings.get().thumbnails) {
        return;
    }
    let (weak_image, weak_cell, expected) = (image.downgrade(), cell.downgrade(), info.clone());
    let ready = move |texture: gdk::Texture| {
        let (Some(image), Some(cell)) = (weak_image.upgrade(), weak_cell.upgrade()) else {
            return;
        };
        if cell_item(&cell).as_ref() == Some(&expected) {
            image.set_paintable(Some(&texture));
        }
    };
    if let Some(texture) = thumbs::get(info, &file, ready) {
        image.set_paintable(Some(&texture));
    }
}

pub(super) fn grid_factory(pane: Weak<Pane>, settings: Shared) -> gtk::SignalListItemFactory {
    let size = settings.get().grid_icon_size();
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, cell| {
        let image = gtk::Image::builder().pixel_size(size).build();
        let label = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .justify(gtk::Justification::Center)
            .max_width_chars(if size > 64 { 18 } else { 13 })
            .width_chars(if size > 64 { 14 } else { 10 })
            .build();
        let child = gtk::Box::new(gtk::Orientation::Vertical, 6);
        child.add_css_class("grid-item");
        child.append(&image);
        child.append(&label);
        decorate(child.upcast_ref(), cell, pane.clone());
        cell.set_property("child", &child);
    });
    factory.connect_bind(move |_, cell| {
        let Some(info) = cell_item(cell) else { return };
        let Some(child) = cell.property::<Option<gtk::Widget>>("child") else { return };
        let image = child.first_child().and_downcast::<gtk::Image>().expect("image");
        let label = child.last_child().and_downcast::<gtk::Label>().expect("label");
        label.set_text(&item::name(&info));
        child.set_tooltip_text(Some(&item::name(&info)));
        child.set_opacity(if item::is_hidden(&info) { 0.6 } else { 1.0 });
        set_icon(&image, cell, &info, &settings);
    });
    factory
}

pub(super) fn name_factory(pane: Weak<Pane>, settings: Shared) -> gtk::SignalListItemFactory {
    let size = settings.get().list_icon_size();
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, cell| {
        let image = gtk::Image::builder().pixel_size(size).build();
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        let child = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        child.append(&image);
        child.append(&label);
        decorate(child.upcast_ref(), cell, pane.clone());
        cell.set_property("child", &child);
    });
    factory.connect_bind(move |_, cell| {
        let Some(info) = cell_item(cell) else { return };
        let Some(child) = cell.property::<Option<gtk::Widget>>("child") else { return };
        let image = child.first_child().and_downcast::<gtk::Image>().expect("image");
        let label = child.last_child().and_downcast::<gtk::Label>().expect("label");
        label.set_text(&item::name(&info));
        child.set_opacity(if item::is_hidden(&info) { 0.6 } else { 1.0 });
        set_icon(&image, cell, &info, &settings);
    });
    factory
}

fn text_factory(pane: Weak<Pane>, text: fn(&gio::FileInfo) -> String, end: bool) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, cell| {
        let label = gtk::Label::builder()
            .xalign(if end { 1.0 } else { 0.0 })
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        label.add_css_class("dim-label");
        if end {
            label.add_css_class("numeric");
        }
        decorate(label.upcast_ref(), cell, pane.clone());
        cell.set_property("child", &label);
    });
    factory.connect_bind(move |_, cell| {
        if let (Some(info), Some(label)) = (
            cell_item(cell),
            cell.property::<Option<gtk::Widget>>("child").and_downcast::<gtk::Label>(),
        ) {
            label.set_text(&text(&info));
        }
    });
    factory
}

pub(super) fn add_columns(list: &gtk::ColumnView, pane: &Weak<Pane>, settings: &Shared) {
    let name = gtk::ColumnViewColumn::new(Some("Name"), Some(name_factory(pane.clone(), settings.clone())));
    name.set_id(Some("name"));
    name.set_expand(true);
    name.set_resizable(true);
    list.append_column(&name);
    let columns: [(&str, fn(&gio::FileInfo) -> String, bool, i32); 3] = [
        ("Größe", item::size_text, true, 90),
        ("Typ", item::type_text, false, 150),
        ("Geändert", |info| item::date_text(item::modified(info)), false, 150),
    ];
    for (title, text, end, width) in columns {
        let column = gtk::ColumnViewColumn::new(Some(title), Some(text_factory(pane.clone(), text, end)));
        column.set_resizable(true);
        column.set_fixed_width(width);
        list.append_column(&column);
    }
}
