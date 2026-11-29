//! One folder view (a tab): the folder model, filter, sorting, the grid and
//! list views, history, recursive search and drag and drop.
//!
//! `gtk::DirectoryList` reads the folder asynchronously and keeps watching it,
//! so large folders appear piece by piece and changes from elsewhere show up
//! by themselves. Filter (hidden files, quick filter) and sorting are list
//! models on top; the views only show what is visible on screen.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use aco_common::tr;
use adw::prelude::*;
use gtk::{gdk, gio, glib, graphene};

use crate::archive;
use crate::item;
use crate::settings::{Config, Shared, SortKey, View};
use crate::thumbs;

/// Results of one recursive search at most (keeps the view responsive).
const SEARCH_LIMIT: usize = 5000;
/// Pseudo file systems a search from "/" must not walk into.
const SKIP: [&str; 4] = ["/proc", "/sys", "/dev", "/run"];

/// What changed, for the window (title, path bar, status bar).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Change {
    Location,
    Contents,
    Selection,
}

#[derive(Clone, Copy)]
struct Order {
    key: SortKey,
    descending: bool,
    folders_first: bool,
}

struct Found {
    path: PathBuf,
    dir: bool,
    size: u64,
    mtime: i64,
}

struct Search {
    cancel: Arc<AtomicBool>,
    source: Option<glib::SourceId>,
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
            self.status.set_title(&if searching { tr!("No matches") } else { tr!("This folder is empty") });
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
        self.status.set_title(&tr!("The folder cannot be opened"));
        self.status.set_description(Some(error.message()));
        self.stack.set_visible_child_name("status");
        self.emit(Change::Contents);
    }

    /// Network locations: ask for credentials (GVfs), then load again.
    fn mount_and_reload(self: &Rc<Self>) {
        self.status.set_icon_name(Some("network-server-symbolic"));
        self.status.set_title(&tr!("Connecting …"));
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
                        pane.status.set_title(&tr!("The connection failed"));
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

    fn stop_search(&self) {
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

    // ---- menus and drag and drop -------------------------------------------

    /// The context menu at (x, y) of `widget`: for the selection, or for the
    /// folder itself when nothing is selected.
    pub fn popup(&self, widget: &gtk::Widget, x: f64, y: f64) {
        let point = widget
            .compute_point(&self.root, &graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| graphene::Point::new(x as f32, y as f32));
        self.menu.set_menu_model(Some(&self.context_menu()));
        self.menu
            .set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
        self.menu.popup();
    }

    /// The context menu from the keyboard (Menu key, Shift+F10).
    pub fn popup_at_selection(&self) {
        let width = self.root.width() as f64;
        self.popup(self.root.upcast_ref(), width / 3.0, 48.0);
    }

    fn context_menu(&self) -> gio::Menu {
        let menu = gio::Menu::new();
        let section = |items: &[(String, &str)]| {
            let part = gio::Menu::new();
            for (label, action) in items {
                part.append(Some(label), Some(action));
            }
            part
        };
        let selected = self.selected();
        if self.in_trash() {
            if selected.is_empty() {
                menu.append_section(None, &section(&[(tr!("Empty the trash"), "win.empty-trash")]));
            } else {
                menu.append_section(
                    None,
                    &section(&[(tr!("Restore"), "win.restore"), (tr!("Delete permanently"), "win.delete")]),
                );
                menu.append_section(None, &section(&[(tr!("Properties"), "win.properties")]));
            }
            return menu;
        }
        if selected.is_empty() {
            menu.append_section(None, &new_menu());
            menu.append_section(None, &section(&[(tr!("Paste"), "win.paste"), (tr!("Select all"), "win.select-all")]));
            menu.append_section(None, &view_menu());
            menu.append_section(
                None,
                &section(&[
                    (tr!("Add to bookmarks"), "win.bookmark"),
                    (tr!("Open a terminal here"), "win.terminal"),
                    (tr!("Reload"), "win.reload"),
                    (tr!("Properties"), "win.properties"),
                ]),
            );
            return menu;
        }

        let folder = selected.len() == 1 && item::is_folder(&selected[0]);
        let open = gio::Menu::new();
        open.append(Some(&tr!("Open")), Some("win.open"));
        if folder {
            open.append(Some(&tr!("Open in a new tab")), Some("win.open-tab"));
        }
        open.append_submenu(Some(&tr!("Open with")), &open_with_menu(&item::content_type(&selected[0])));
        menu.append_section(None, &open);

        let mut clipboard = vec![(tr!("Cut"), "win.cut"), (tr!("Copy"), "win.copy")];
        if folder {
            clipboard.push((tr!("Paste into this folder"), "win.paste-into"));
        }
        clipboard.push((tr!("Duplicate"), "win.duplicate"));
        clipboard.push((tr!("Move to …"), "win.move-to"));
        clipboard.push((tr!("Copy to …"), "win.copy-to"));
        menu.append_section(None, &section(&clipboard));

        let edit = section(&[(tr!("Rename …"), "win.rename")]);
        let compress = gio::Menu::new();
        for format in archive::FORMATS {
            compress.append(Some(&format.label()), Some(&format!("win.compress-as::{}", format.id())));
        }
        compress.append_section(None, &section(&[(tr!("Choose a name …"), "win.compress")]));
        edit.append_submenu(Some(&tr!("Compress")), &compress);
        if selected.iter().any(item::is_archive) {
            edit.append(Some(&tr!("Unpack here")), Some("win.extract"));
            edit.append(Some(&tr!("Unpack to …")), Some("win.extract-to"));
        }
        menu.append_section(None, &edit);

        menu.append_section(
            None,
            &section(&[(tr!("Move to the trash"), "win.trash"), (tr!("Delete permanently"), "win.delete")]),
        );
        let mut more = vec![(tr!("Copy path"), "win.copy-path")];
        if folder {
            more.push((tr!("Add to bookmarks"), "win.bookmark"));
            more.push((tr!("Open a terminal here"), "win.terminal"));
        }
        more.push((tr!("Properties"), "win.properties"));
        menu.append_section(None, &section(&more));
        menu
    }

    /// Files dropped into `dest`: hand them to the window's operations.
    fn dropped(&self, files: Vec<gio::File>, dest: gio::File, action: gdk::DragAction) -> bool {
        if files.is_empty() || files.iter().all(|f| f.parent().is_some_and(|p| p.equal(&dest))) {
            return false;
        }
        let action = if action == gdk::DragAction::MOVE {
            "win.drop-move"
        } else {
            "win.drop-copy"
        };
        let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
        let mut arguments = vec![dest.uri().to_string()];
        arguments.extend(uris);
        self.root
            .activate_action(action, Some(&arguments.to_variant()))
            .is_ok()
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.stop_search();
        self.menu.unparent();
    }
}

// ---- helpers ----------------------------------------------------------------

/// "Open with ▸": the default app first, then the other suitable apps, then
/// the full chooser (which can also make a choice the default).
fn open_with_menu(content_type: &str) -> gio::Menu {
    let menu = gio::Menu::new();
    let default = gio::AppInfo::default_for_type(content_type, false);
    let mut apps: Vec<gio::AppInfo> = default.iter().cloned().collect();
    for app in gio::AppInfo::recommended_for_type(content_type) {
        if !apps.iter().any(|a| a.equal(&app)) && app.should_show() {
            apps.push(app);
        }
    }
    let list = gio::Menu::new();
    for app in apps.iter().take(8) {
        let Some(id) = app.id() else { continue };
        let item = gio::MenuItem::new(Some(&app.display_name()), None);
        item.set_action_and_target_value(Some("win.open-with-app"), Some(&id.to_variant()));
        if let Some(icon) = app.icon() {
            item.set_icon(&icon);
        }
        list.append_item(&item);
    }
    menu.append_section(None, &list);
    let other = gio::Menu::new();
    other.append(Some(&tr!("Other application …")), Some("win.open-with"));
    menu.append_section(None, &other);
    menu
}

/// "New ▸": folder, empty file and the files in ~/Templates.
fn new_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let items = gio::Menu::new();
    items.append(Some(&tr!("Folder …")), Some("win.new-folder"));
    items.append(Some(&tr!("Empty file …")), Some("win.new-file"));
    // The XDG templates folder; ~/Templates when xdg-user-dirs is not set up.
    let templates = glib::user_special_dir(glib::UserDirectory::Templates)
        .filter(|dir| *dir != glib::home_dir())
        .or_else(|| Some(glib::home_dir().join("Templates")).filter(|d| d.is_dir()))
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .map(|entries| {
            let mut files: Vec<std::path::PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
                .collect();
            files.sort();
            files.truncate(20);
            files
        })
        .unwrap_or_default();
    if !templates.is_empty() {
        let section = gio::Menu::new();
        for path in templates {
            let label = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let item = gio::MenuItem::new(Some(&label), None);
            item.set_action_and_target_value(
                Some("win.new-from-template"),
                Some(&path.to_string_lossy().to_variant()),
            );
            section.append_item(&item);
        }
        items.append_section(None, &section);
    }
    menu.append_submenu(Some(&tr!("New")), &items);
    menu
}

/// "View ▸" and "Sort by ▸" for the menu of the folder background.
fn view_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let view = gio::Menu::new();
    view.append(Some(&tr!("Grid")), Some("win.view::grid"));
    view.append(Some(&tr!("List")), Some("win.view::list"));
    let hidden = gio::Menu::new();
    hidden.append(Some(&tr!("Show hidden files")), Some("win.show-hidden"));
    view.append_section(None, &hidden);
    menu.append_submenu(Some(&tr!("View")), &view);
    menu.append_submenu(Some(&tr!("Sort by")), &sort_menu());
    menu
}

/// Sort keys and order (also in the main menu).
pub fn sort_menu() -> gio::Menu {
    let sort = gio::Menu::new();
    for (label, key) in [(tr!("Name"), "name"), (tr!("Size"), "size"), (tr!("Type"), "type"), (tr!("Modified"), "modified")] {
        sort.append(Some(&label), Some(&format!("win.sort::{key}")));
    }
    let order = gio::Menu::new();
    order.append(Some(&tr!("Descending")), Some("win.sort-descending"));
    order.append(Some(&tr!("Folders first")), Some("win.folders-first"));
    sort.append_section(None, &order);
    sort
}

fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(child)
        .vexpand(true)
        .build()
}

/// All words of `query` (lower case) occur in `name`.
fn matches(name: &str, query: &str) -> bool {
    let name = name.to_lowercase();
    query.split_whitespace().all(|word| name.contains(word))
}

fn compare(a: &gio::FileInfo, b: &gio::FileInfo, order: Order) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    if order.folders_first {
        match (item::is_folder(a), item::is_folder(b)) {
            (true, false) => return Less,
            (false, true) => return Greater,
            _ => {}
        }
    }
    let by_name = || natural(&a.display_name(), &b.display_name());
    let result = match order.key {
        SortKey::Name => by_name(),
        SortKey::Size => a.size().cmp(&b.size()).then_with(by_name),
        SortKey::Type => item::type_text(a)
            .cmp(&item::type_text(b))
            .then_with(by_name),
        SortKey::Modified => {
            let time = |i: &gio::FileInfo| item::modified(i).map_or(0, |d| d.to_unix());
            time(a).cmp(&time(b)).then_with(by_name)
        }
    };
    if order.descending {
        result.reverse()
    } else {
        result
    }
}

/// Case-insensitive natural order: "Bild 2" before "Bild 10".
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(c) = chars.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(c);
                        chars.next();
                    }
                    digits
                };
                let (x, y) = (number(&mut a), number(&mut b));
                let (tx, ty) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                let order = tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty));
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Shift moves, everything else copies (like other file managers).
fn drag_action(target: &gtk::DropTarget) -> gdk::DragAction {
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
fn on_item(view: &gtk::Widget, x: f64, y: f64) -> bool {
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
    info.set_name(found.path.file_name().unwrap_or_default());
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

fn grid_factory(pane: Weak<Pane>, settings: Shared) -> gtk::SignalListItemFactory {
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

fn name_factory(pane: Weak<Pane>, settings: Shared) -> gtk::SignalListItemFactory {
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

fn add_columns(list: &gtk::ColumnView, pane: &Weak<Pane>, settings: &Shared) {
    let name = gtk::ColumnViewColumn::new(Some(&tr!("Name")), Some(name_factory(pane.clone(), settings.clone())));
    name.set_id(Some("name"));
    name.set_expand(true);
    name.set_resizable(true);
    list.append_column(&name);
    // Title, text of a cell, aligned to the end, width.
    type Column = (String, fn(&gio::FileInfo) -> String, bool, i32);
    let columns: [Column; 3] = [
        (tr!("Size"), item::size_text, true, 90),
        (tr!("Type"), item::type_text, false, 150),
        (tr!("Modified"), |info| item::date_text(item::modified(info)), false, 150),
    ];
    for (title, text, end, width) in columns {
        let column = gtk::ColumnViewColumn::new(Some(&title), Some(text_factory(pane.clone(), text, end)));
        column.set_resizable(true);
        column.set_fixed_width(width);
        list.append_column(&column);
    }
}
