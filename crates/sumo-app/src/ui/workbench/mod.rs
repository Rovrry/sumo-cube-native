//! 3-pane algorithm library workbench (`SidebarPane` | `StateGridPane` | `DetailPane`).

pub mod detail_pane;
pub mod sidebar;
pub mod state_grid;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use sumo_core::cube::color_scheme::CubeColorPalette;
use sumo_core::cube::stage_mask::CubeStageMask;
use sumo_core::CubeMode;

use crate::app_state::{AppState, StateEvent};
use crate::ui::dialogs::{jump_to_state_in_app, show_toast};
use crate::ui::workbench::detail_pane::DetailPane;
use crate::ui::workbench::sidebar::SidebarPane;
use crate::ui::workbench::state_grid::StateGridPane;

/// 3-pane algorithm library workbench view.
#[derive(Clone)]
pub struct WorkbenchView {
    root: gtk4::Box,
    inner: Rc<WorkbenchInner>,
}

type StateSelectedCallback = Rc<dyn Fn(Option<i64>)>;
type SelectionSnapshot = (CubeMode, Option<i64>, Option<i64>, Option<i64>);
type NotifiedSelection = (CubeMode, Option<i64>);

struct WorkbenchInner {
    state: AppState,
    toast_weak: glib::WeakRef<adw::ToastOverlay>,
    sidebar: SidebarPane,
    grid: StateGridPane,
    detail: DetailPane,
    on_state_selected: RefCell<Option<StateSelectedCallback>>,
    last_rendered_selection: Cell<Option<SelectionSnapshot>>,
    last_notified_selection: Cell<Option<NotifiedSelection>>,
}

impl WorkbenchView {
    /// Builds the 3-pane workbench wired to `state`, `window`, and `toast_overlay`.
    pub fn new(
        state: AppState,
        window: &adw::ApplicationWindow,
        toast_overlay: &adw::ToastOverlay,
    ) -> Self {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        root.set_hexpand(true);
        root.set_vexpand(true);

        let sidebar = SidebarPane::new(state.clone(), window, toast_overlay);
        let grid = StateGridPane::new(state.clone(), window, toast_overlay);
        let detail = DetailPane::new(state.clone(), window, toast_overlay);

        root.append(&sidebar.widget());

        let paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        paned.set_hexpand(true);
        paned.set_vexpand(true);
        paned.set_wide_handle(true);
        paned.set_start_child(Some(&grid.widget()));
        paned.set_end_child(Some(&detail.widget()));
        paned.set_resize_start_child(true);
        paned.set_shrink_start_child(false);
        paned.set_resize_end_child(false);
        paned.set_shrink_end_child(false);
        paned.set_position(660);

        root.append(&paned);

        let (init_snapshot, init_notified) = current_selection_keys(&state);
        let inner = Rc::new(WorkbenchInner {
            state: state.clone(),
            toast_weak: toast_overlay.downgrade(),
            sidebar,
            grid,
            detail,
            on_state_selected: RefCell::new(None),
            last_rendered_selection: Cell::new(Some(init_snapshot)),
            last_notified_selection: Cell::new(Some(init_notified)),
        });

        let sub_id = {
            let inner_weak = Rc::downgrade(&inner);
            state.subscribe(move |event| {
                let Some(inner_ref) = inner_weak.upgrade() else {
                    return;
                };
                match event {
                    StateEvent::ModeChanged
                    | StateEvent::LibraryMutated
                    | StateEvent::ConfigChanged => {
                        let (snapshot, _) = current_selection_keys(&inner_ref.state);
                        inner_ref.sidebar.refresh();
                        inner_ref.grid.refresh(true);
                        inner_ref.detail.refresh();
                        inner_ref.last_rendered_selection.set(Some(snapshot));
                    }
                    StateEvent::SelectionChanged => {
                        let (snapshot, notified_key) = current_selection_keys(&inner_ref.state);
                        if inner_ref.last_rendered_selection.get() != Some(snapshot) {
                            inner_ref.sidebar.refresh();
                            inner_ref.grid.refresh(false);
                            inner_ref.detail.refresh();
                            inner_ref.last_rendered_selection.set(Some(snapshot));
                        }
                        if inner_ref.last_notified_selection.get() != Some(notified_key) {
                            inner_ref.last_notified_selection.set(Some(notified_key));
                            let cb_opt = inner_ref.on_state_selected.borrow().clone();
                            if let Some(cb) = cb_opt {
                                cb(notified_key.1);
                            }
                        }
                    }
                    StateEvent::ThemeChanged | StateEvent::TimerMutated => {}
                }
            })
        };

        let sub_slot = Rc::new(Cell::new(Some(sub_id)));
        let keep = Rc::new(RefCell::new(Some(Rc::clone(&inner))));
        {
            let state_clone = state;
            root.connect_destroy(move |_| {
                if let Some(id) = sub_slot.take() {
                    state_clone.unsubscribe(id);
                }
                keep.borrow_mut().take();
            });
        }

        Self { root, inner }
    }

    /// Returns the root GTK4 widget for mounting inside `MainWindow`'s `ViewStack`.
    pub fn widget(&self) -> gtk4::Widget {
        self.root.clone().upcast()
    }

    /// Forces a full refresh across sidebar, virtualized state grid, and detail pane.
    pub fn refresh_all(&self) {
        let (snapshot, _) = current_selection_keys(&self.inner.state);
        self.inner.sidebar.refresh();
        self.inner.grid.refresh(true);
        self.inner.detail.refresh();
        self.inner.last_rendered_selection.set(Some(snapshot));
    }

    /// Switches puzzle mode, selects the owning module & set for `state_id`,
    /// highlights the card, and scrolls it into view (used by `Ctrl+K` global search).
    pub fn jump_to_state(&self, mode: CubeMode, state_id: i64) {
        if let Err(err) = jump_to_state_in_app(&self.inner.state, mode, state_id) {
            show_toast(&self.inner.toast_weak, &err);
            return;
        }
        self.inner.grid.reveal_and_scroll_to(state_id);
    }

    /// Mounts Task 5's OpenGL 3D MagLev widget into the right `DetailPane` slot.
    pub fn attach_cube3d_slot(&self, widget: &gtk4::Widget) {
        self.inner.detail.attach_cube3d_slot(widget);
    }

    /// Registers the callback invoked when the user clicks "编辑图例" / "Edit Legend" in `DetailPane`.
    pub fn set_on_open_legend_painter(&self, cb: Rc<dyn Fn(i64)>) {
        self.inner.detail.set_on_open_legend_painter(cb);
    }

    /// Registers a callback invoked when the user previews a formula or transform in `DetailPane`.
    pub fn set_on_preview_formula(
        &self,
        cb: Rc<dyn Fn(CubeMode, String, CubeColorPalette, CubeStageMask)>,
    ) {
        self.inner.detail.set_on_preview_formula(cb);
    }

    /// Registers an optional listener invoked whenever the active `selected_state_id` changes.
    pub fn set_on_state_selected(&self, cb: Rc<dyn Fn(Option<i64>)>) {
        *self.inner.on_state_selected.borrow_mut() = Some(cb);
    }
}

fn current_selection_keys(state: &AppState) -> (SelectionSnapshot, NotifiedSelection) {
    let guard = state.borrow();
    (
        (
            guard.current_mode,
            guard.selected_module_id,
            guard.selected_set_id,
            guard.selected_state_id,
        ),
        (guard.current_mode, guard.selected_state_id),
    )
}
