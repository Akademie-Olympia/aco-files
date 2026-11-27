//! One folder view (a tab): the folder model, filter, sorting, the grid and
//! list views, history, recursive search and drag and drop.
//!
//! `gtk::DirectoryList` reads the folder asynchronously and keeps watching it,
//! so large folders appear piece by piece and changes from elsewhere show up
//! by themselves. Filter (hidden files, quick filter) and sorting are list
//! models on top; the views only show what is visible on screen.

mod menu;
mod search;
mod sort;
mod views;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::item;
use crate::settings::{Config, Shared, View};
use search::{matches, Search};
use sort::{compare, Order};
use views::{add_columns, drag_action, grid_factory, name_factory, on_item, scrolled};

/// What changed, for the window (title, path bar, status bar).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Change {
    Location,
    Contents,
    Selection,
}

type Listener = Box<dyn Fn(&Pane, Change)>;

pub struct Pane {
    pub root: gtk::Box,
    settings: Shared,
    location: RefCell<gio::File>,
    back: RefCell<Vec<gio::File>>,
    forward: RefCell<Vec<gio::File>>,
    dir: gtk::DirectoryList,
    results: gio::ListStore,
    filter: gtk::CustomFilter,
    filtered: gtk::FilterListModel,
    sorter: gtk::CustomSorter,
    order: Rc<Cell<Order>>,
    pub selection: gtk::MultiSelection,
    stack: gtk::Stack,
    grid: gtk::GridView,
    list: gtk::ColumnView,
    status: adw::StatusPage,
    query: Rc<RefCell<String>>,
    show_hidden: Rc<Cell<bool>>,
    searching: Rc<Cell<bool>>,
    search: RefCell<Option<Search>>,
    reveal: RefCell<Option<String>>,
    menu: gtk::PopoverMenu,
    listeners: RefCell<Vec<Listener>>,
    update_pending: Cell<bool>,
    zoom: Cell<u32>,
    me: Weak<Pane>,
}

impl Pane {
    pub fn new(settings: &Shared, location: gio::File) -> Rc<Self> {
        let config = settings.get();
        let dir = gtk::DirectoryList::new(Some(item::ATTRIBUTES), None::<&gio::File>);
        dir.set_monitored(true);
        let results = gio::ListStore::new::<gio::FileInfo>();

        let query: Rc<RefCell<String>> = Rc::default();
        let show_hidden = Rc::new(Cell::new(config.show_hidden));
        let searching: Rc<Cell<bool>> = Rc::default();
        let filter = gtk::CustomFilter::new({
            let (query, show_hidden, searching) = (query.clone(), show_hidden.clone(), searching.clone());
            move |object| {
                let Some(info) = object.downcast_ref::<gio::FileInfo>() else {
                    return false;
                };
                if !show_hidden.get() && item::is_hidden(info) {
                    return false;
                }
                let query = query.borrow();
                // The recursive search filters by itself.
                searching.get() || query.is_empty() || matches(&item::name(info), &query)
            }
        });
        let filtered = gtk::FilterListModel::new(Some(dir.clone()), Some(filter.clone()));

        let order = Rc::new(Cell::new(Order {
            key: config.sort,
            descending: config.descending,
            folders_first: config.folders_first,
        }));
        let sorter = gtk::CustomSorter::new({
            let order = order.clone();
            move |a, b| {
                let (Some(a), Some(b)) = (
                    a.downcast_ref::<gio::FileInfo>(),
                    b.downcast_ref::<gio::FileInfo>(),
                ) else {
                    return gtk::Ordering::Equal;
                };
                compare(a, b, order.get()).into()
            }
        });
        let sorted = gtk::SortListModel::new(Some(filtered.clone()), Some(sorter.clone()));
        let selection = gtk::MultiSelection::new(Some(sorted));

        let pane = Rc::new_cyclic(|weak: &Weak<Pane>| {
            let grid = gtk::GridView::builder()
                .model(&selection)
                .factory(&grid_factory(weak.clone(), settings.clone()))
                .enable_rubberband(true)
                .max_columns(64)
                .min_columns(1)
                .build();
            grid.add_css_class("aco-grid");
            let list = gtk::ColumnView::builder()
                .model(&selection)
                .enable_rubberband(true)
                .show_row_separators(false)
                .reorderable(false)
                .build();
            list.add_css_class("data-table");
            add_columns(&list, weak, settings);

            let status = adw::StatusPage::new();
            status.add_css_class("compact");
            let stack = gtk::Stack::builder()
                .transition_type(gtk::StackTransitionType::Crossfade)
                .vexpand(true)
                .hexpand(true)
                .build();
            stack.add_named(&scrolled(&grid), Some("grid"));
            stack.add_named(&scrolled(&list), Some("list"));
            stack.add_named(&status, Some("status"));

            let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
            root.append(&stack);
            let menu = gtk::PopoverMenu::from_model(None::<&gio::MenuModel>);
            menu.set_has_arrow(false);
            menu.set_halign(gtk::Align::Start);
            menu.set_parent(&root);

            Pane {
                root,
                settings: settings.clone(),
                location: RefCell::new(location.clone()),
                back: RefCell::default(),
                forward: RefCell::default(),
                dir,
                results,
                filter,
                filtered,
                sorter,
                order,
                selection,
                stack,
                grid,
                list,
                status,
                query,
                show_hidden,
                searching,
                search: RefCell::default(),
                reveal: RefCell::default(),
                menu,
                listeners: RefCell::default(),
                update_pending: Cell::new(false),
                zoom: Cell::new(config.zoom),
                me: weak.clone(),
            }
        });
        pane.connect_models();
        pane.connect_input();
        pane.apply(&config);
        pane.load(&location);
        settings.connect({
            let weak = Rc::downgrade(&pane);
            move |config| match weak.upgrade() {
                Some(pane) => {
                    pane.apply(config);
                    true
                }
                None => false,
            }
        });
        pane
    }

    fn connect_models(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.filtered.connect_items_changed(move |_, _, _, _| {
            if let Some(pane) = weak.upgrade() {
                pane.contents_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.dir.connect_loading_notify(move |_| {
            if let Some(pane) = weak.upgrade() {
                pane.contents_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.dir.connect_error_notify(move |dir| {
            if let (Some(pane), Some(error)) = (weak.upgrade(), dir.error()) {
                pane.failed(&error);
            }
        });
        let weak = Rc::downgrade(self);
        self.selection.connect_selection_changed(move |_, _, _| {
            if let Some(pane) = weak.upgrade() {
                pane.emit(Change::Selection);
            }
        });
        let weak = Rc::downgrade(self);
        let activate = move |position: u32| {
            if let Some(pane) = weak.upgrade() {
                pane.activate(position);
            }
        };
        let open = activate.clone();
        self.grid.connect_activate(move |_, position| open(position));
        self.list.connect_activate(move |_, position| activate(position));
    }

    fn connect_input(self: &Rc<Self>) {
        // Clicks on empty space: deselect (left) or the folder menu (right).
        for view in [self.grid.upcast_ref::<gtk::Widget>(), self.list.upcast_ref()] {
            let click = gtk::GestureClick::builder().button(0).build();
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |gesture, _, x, y| {
                let Some(pane) = weak.upgrade() else { return };
                let widget = gesture.widget().expect("gesture is attached");
                if on_item(&widget, x, y) {
                    return;
                }
                match gesture.current_button() {
                    gdk::BUTTON_PRIMARY => {
                        pane.selection.unselect_all();
                    }
                    gdk::BUTTON_SECONDARY => {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                        pane.selection.unselect_all();
                        pane.popup(&widget, x, y);
                    }
                    _ => {}
                }
            });
            view.add_controller(click);
        }

        // Mouse back/forward buttons.
        let nav = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        nav.connect_pressed(move |gesture, _, _, _| {
            let Some(pane) = weak.upgrade() else { return };
            match gesture.current_button() {
                8 => pane.go_back(),
                9 => pane.go_forward(),
                _ => return,
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
        self.root.add_controller(nav);

        // Files dropped onto the folder (not onto a subfolder).
        let drop = gtk::DropTarget::new(
            gdk::FileList::static_type(),
            gdk::DragAction::COPY | gdk::DragAction::MOVE,
        );
        drop.connect_enter(|target, _, _| drag_action(target));
        drop.connect_motion(|target, _, _| drag_action(target));
        let weak = Rc::downgrade(self);
        drop.connect_drop(move |target, value, _, _| {
            let (Some(pane), Ok(list)) = (weak.upgrade(), value.get::<gdk::FileList>()) else {
                return false;
            };
            let dest = pane.location();
            pane.dropped(list.files(), dest, drag_action(target))
        });
        self.stack.add_controller(drop);

        // Back to the files after the menu, so the keyboard keeps working there.
        let weak = Rc::downgrade(self);
        self.menu.connect_closed(move |_| {
            if let Some(pane) = weak.upgrade() {
                pane.focus();
            }
        });
    }

    // ---- listeners --------------------------------------------------------

    pub fn connect_changed(&self, listener: impl Fn(&Pane, Change) + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }

    fn emit(&self, change: Change) {
        for listener in self.listeners.borrow().iter() {
            listener(self, change);
        }
    }

    /// Coalesce the many "items changed" signals of a loading folder.
    fn contents_changed(self: &Rc<Self>) {
        self.show_view();
        let pending = self.reveal.borrow().clone();
        if let Some(name) = pending {
            if self.select_name(&name) {
                self.reveal.replace(None);
            }
        }
        if self.update_pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(pane) = weak.upgrade() {
                pane.update_pending.set(false);
                pane.emit(Change::Contents);
            }
        });
    }

    // ---- settings ---------------------------------------------------------

    fn apply(&self, config: &Config) {
        let order = Order {
            key: config.sort,
            descending: config.descending,
            folders_first: config.folders_first,
        };
        let old = self.order.replace(order);
        if old.key != order.key
            || old.descending != order.descending
            || old.folders_first != order.folders_first
        {
            self.sorter.changed(gtk::SorterChange::Different);
        }
        if self.show_hidden.replace(config.show_hidden) != config.show_hidden {
            self.filter.changed(gtk::FilterChange::Different);
        }
        self.grid.set_single_click_activate(config.single_click);
        self.list.set_single_click_activate(config.single_click);
        // New factories rebuild the visible items with the new icon size.
        if self.zoom.replace(config.zoom) != config.zoom {
            self.grid
                .set_factory(Some(&grid_factory(self.weak(), self.settings.clone())));
            for column in self.list.columns().iter::<gtk::ColumnViewColumn>().flatten() {
                if column.id().as_deref() == Some("name") {
                    column.set_factory(Some(&name_factory(self.weak(), self.settings.clone())));
                }
            }
        }
        self.show_view();
    }

    fn weak(&self) -> Weak<Pane> {
        self.me.clone()
    }

    fn show_view(&self) {
        let empty = self.filtered.n_items() == 0;
        let loading = self.dir.is_loading() && !self.searching.get();
        if self.dir.error().is_some() && !self.searching.get() {
            self.stack.set_visible_child_name("status");
            return;
        }
        if empty && !loading {
            let searching = !self.query.borrow().is_empty();
            self.status.set_icon_name(Some(if searching {
                "system-search-symbolic"
            } else {
                "folder-symbolic"
            }));
            self.status.set_title(if searching {
                "Keine Treffer"
            } else {
                "Dieser Ordner ist leer"
            });
            self.status.set_description(None);
            self.stack.set_visible_child_name("status");
            return;
        }
        let view = match self.settings.get().view {
            View::Grid => "grid",
            View::List => "list",
        };
        if self.stack.visible_child_name().as_deref() != Some(view) {
            self.stack.set_visible_child_name(view);
        }
    }

    fn failed(self: &Rc<Self>, error: &glib::Error) {
        if error.matches(gio::IOErrorEnum::NotMounted) {
            self.mount_and_reload();
            return;
        }
        self.status.set_icon_name(Some("dialog-warning-symbolic"));
        self.status.set_title("Ordner kann nicht geöffnet werden");
        self.status.set_description(Some(error.message()));
        self.stack.set_visible_child_name("status");
        self.emit(Change::Contents);
    }

    /// Network locations: ask for credentials (GVfs), then load again.
    fn mount_and_reload(self: &Rc<Self>) {
        self.status.set_icon_name(Some("network-server-symbolic"));
        self.status.set_title("Verbindung wird hergestellt …");
        self.status.set_description(Some(&self.location().parse_name()));
        self.stack.set_visible_child_name("status");
        let window = self.root.root().and_downcast::<gtk::Window>();
        let operation = gtk::MountOperation::new(window.as_ref());
        let weak = Rc::downgrade(self);
        self.location().mount_enclosing_volume(
            gio::MountMountFlags::NONE,
            Some(&operation),
            gio::Cancellable::NONE,
            move |result| {
                let Some(pane) = weak.upgrade() else { return };
                match result {
                    Ok(()) => pane.reload(),
                    Err(err) if err.matches(gio::IOErrorEnum::AlreadyMounted) => pane.reload(),
                    Err(err) => {
                        pane.status.set_icon_name(Some("network-offline-symbolic"));
                        pane.status.set_title("Verbindung fehlgeschlagen");
                        pane.status.set_description(Some(err.message()));
                        pane.stack.set_visible_child_name("status");
                    }
                }
            },
        );
    }

    // ---- navigation -------------------------------------------------------

    pub fn location(&self) -> gio::File {
        self.location.borrow().clone()
    }

    fn load(&self, location: &gio::File) {
        self.stop_search();
        self.query.borrow_mut().clear();
        self.filtered.set_model(Some(&self.dir));
        self.filter.changed(gtk::FilterChange::LessStrict);
        self.dir.set_file(Some(location));
    }

    /// Show `location`; the current folder goes into the back history.
    pub fn open(&self, location: gio::File) {
        if location.equal(&self.location()) && self.dir.error().is_none() {
            return;
        }
        let previous = self.location.replace(location.clone());
        self.back.borrow_mut().push(previous);
        self.forward.borrow_mut().clear();
        self.load(&location);
        self.emit(Change::Location);
        self.focus();
    }

    /// Show `location` and select `name` in it once it is loaded.
    pub fn open_and_select(&self, location: gio::File, name: String) {
        self.reveal.replace(Some(name));
        self.open(location);
    }

    pub fn go_back(&self) {
        let Some(previous) = self.back.borrow_mut().pop() else { return };
        let current = self.location.replace(previous.clone());
        self.forward.borrow_mut().push(current.clone());
        self.reveal_child_of(&previous, &current);
        self.load(&previous);
        self.emit(Change::Location);
    }

    pub fn go_forward(&self) {
        let Some(next) = self.forward.borrow_mut().pop() else { return };
        let current = self.location.replace(next.clone());
        self.back.borrow_mut().push(current);
        self.load(&next);
        self.emit(Change::Location);
    }

    pub fn go_up(&self) {
        let current = self.location();
        if let Some(parent) = current.parent() {
            self.reveal_child_of(&parent, &current);
            self.open(parent);
        }
    }

    /// Going up or back selects the folder we came from.
    fn reveal_child_of(&self, parent: &gio::File, child: &gio::File) {
        if child.parent().is_some_and(|p| p.equal(parent)) {
            if let Some(name) = child.basename() {
                self.reveal.replace(Some(name.to_string_lossy().into_owned()));
            }
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.borrow().is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.borrow().is_empty()
    }

    pub fn reload(&self) {
        let location = self.location();
        self.dir.set_file(None::<&gio::File>);
        self.load(&location);
        self.emit(Change::Contents);
    }

    pub fn in_trash(&self) -> bool {
        self.location().uri_scheme().as_deref() == Some("trash")
    }

    /// Open the item at `position`: folders here, files with their app.
    fn activate(&self, position: u32) {
        let Some(info) = self.selection.item(position).and_downcast::<gio::FileInfo>() else {
            return;
        };
        if item::is_folder(&info) {
            if let Some(target) = item::target(&info) {
                self.open(target);
            }
            return;
        }
        let files: Vec<gio::File> = if self.selection.is_selected(position) {
            self.selected_files()
        } else {
            item::file(&info).into_iter().collect()
        };
        self.launch(&files);
    }

    /// Open files with their default apps. GIO never runs files directly:
    /// scripts and programs open in the app registered for their type.
    pub fn launch(&self, files: &[gio::File]) {
        let context = self.root.display().app_launch_context();
        for file in files {
            if let Err(err) = gio::AppInfo::launch_default_for_uri(&file.uri(), Some(&context)) {
                let name = file
                    .basename()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                aco_common::toast(&self.root, &format!("{name}: {}", err.message()));
            }
        }
    }

    // ---- selection --------------------------------------------------------

    pub fn selected(&self) -> Vec<gio::FileInfo> {
        let set = self.selection.selection();
        (0..set.size())
            .filter_map(|n| self.selection.item(set.nth(n as u32)))
            .filter_map(|object| object.downcast::<gio::FileInfo>().ok())
            .collect()
    }

    pub fn selected_files(&self) -> Vec<gio::File> {
        self.selected().iter().filter_map(item::file).collect()
    }

    pub fn select_all(&self) {
        self.selection.select_all();
    }

    /// Select the item called `name` and scroll to it; false if not there yet.
    pub fn select_name(&self, name: &str) -> bool {
        let n = self.selection.n_items();
        let found = (0..n).find(|&i| {
            self.selection
                .item(i)
                .and_downcast::<gio::FileInfo>()
                .is_some_and(|info| info.name().to_string_lossy() == name)
        });
        let Some(position) = found else { return false };
        let flags = gtk::ListScrollFlags::SELECT | gtk::ListScrollFlags::FOCUS;
        match self.settings.get().view {
            View::Grid => self.grid.scroll_to(position, flags, None),
            View::List => self.list.scroll_to(position, None, flags, None),
        }
        true
    }

    /// The item next to the selection (after it, else before it), to select
    /// once the selected files are gone.
    pub fn neighbour(&self) -> Option<String> {
        let set = self.selection.selection();
        if set.is_empty() {
            return None;
        }
        let (first, last) = (set.minimum(), set.maximum());
        let name_at = |i: u32| {
            self.selection
                .item(i)
                .and_downcast::<gio::FileInfo>()
                .map(|info| info.name().to_string_lossy().into_owned())
        };
        (last + 1..self.selection.n_items())
            .chain((0..first).rev())
            .find(|&i| !self.selection.is_selected(i))
            .and_then(name_at)
    }

    /// After creating a file: select it as soon as the folder shows it.
    pub fn reveal(self: &Rc<Self>, name: &str) {
        if !self.select_name(name) {
            self.reveal.replace(Some(name.to_owned()));
        }
    }

    pub fn focus(&self) {
        match self.settings.get().view {
            View::Grid => self.grid.grab_focus(),
            View::List => self.list.grab_focus(),
        };
    }

    /// Counts for the status bar: (folders, files, selected, selected bytes).
    pub fn counts(&self) -> (u32, u32, u32, u64) {
        let (mut folders, mut files) = (0, 0);
        for n in 0..self.filtered.n_items() {
            if let Some(info) = self.filtered.item(n).and_downcast::<gio::FileInfo>() {
                if item::is_folder(&info) {
                    folders += 1;
                } else {
                    files += 1;
                }
            }
        }
        let selected = self.selected();
        let bytes = selected
            .iter()
            .filter(|i| !item::is_folder(i))
            .map(|i| i.size().max(0) as u64)
            .sum();
        (folders, files, selected.len() as u32, bytes)
    }

    pub fn is_searching(&self) -> bool {
        self.searching.get()
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.stop_search();
        self.menu.unparent();
    }
}
