//! Window Manager workspace, monitor, focus, and tiling management.

use super::WindowManager;
use crate::bar::Statusbar;
use crate::ewmh::{update_net_active_window, update_net_client_list, update_net_current_desktop};
use crate::floating::{calculate_default_floating_geometry, clamp_floating_geometry};
use crate::focus::{Direction, find_neighbor, set_window_border_color};
use crate::fullscreen::fullscreen_configure_aux;
use crate::icccm::WmState;
use crate::layout::{
    LayoutType, Rect, apply_layout_with_border, calculate_master_stack, calculate_monocle,
};
use crate::monitor::{MonitorId, query_monitors};
use crate::workspace::WorkspaceId;
use crate::x11::X11Error;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt, InputFocus, StackMode, Window};
use x11rb::wrapper::ConnectionExt as _;

impl WindowManager {
    /// Updates the root window's `_NET_ACTIVE_WINDOW` property.
    pub fn update_ewmh_active_window(&self) -> Result<(), X11Error> {
        let focused = self.focused_window();
        update_net_active_window(
            &self.context.connection,
            self.context.root_window,
            focused,
            &self.ewmh_atoms,
        )
    }

    /// Updates the root window's `_NET_CLIENT_LIST` property.
    pub fn update_ewmh_client_list(&self) -> Result<(), X11Error> {
        let clients = self.client_state.all_clients();
        update_net_client_list(
            &self.context.connection,
            self.context.root_window,
            clients,
            &self.ewmh_atoms,
        )
    }

    /// Updates the root window's `_NET_CURRENT_DESKTOP` property (0-indexed).
    pub fn update_ewmh_current_desktop(&self) -> Result<(), X11Error> {
        let desktop_idx =
            crate::workspace::workspace_to_tag(self.current_workspace).saturating_sub(1);
        update_net_current_desktop(
            &self.context.connection,
            self.context.root_window,
            desktop_idx,
            &self.ewmh_atoms,
        )
    }

    /// Executes configured autostart commands in the background without blocking.
    /// Computes the bounding rectangles for visible tiled windows on a workspace using its active layout.
    pub fn get_workspace_window_geometries(
        &mut self,
        ws_id: WorkspaceId,
        usable_rect: &Rect,
    ) -> Vec<(Window, Rect)> {
        let visible_tiled = self.client_state.visible_tiled_clients_on_workspace(ws_id);
        if visible_tiled.is_empty() {
            return Vec::new();
        }

        if let Some(ws) = self.workspace_manager.get_mut(ws_id) {
            match ws.layout {
                LayoutType::Monocle | LayoutType::Tabbed | LayoutType::Stacked => {
                    let rects = calculate_monocle(&visible_tiled, usable_rect, &self.layout_config);
                    visible_tiled.into_iter().zip(rects).collect()
                }
                layout => {
                    let focused = self.workspace_focus.focused_window_on(ws_id);
                    ws.bsp_tree.sync_clients_with_layout(
                        layout,
                        &visible_tiled,
                        focused,
                        usable_rect,
                        self.layout_config.inner_gap,
                        self.layout_config.master_ratio,
                    );
                    ws.bsp_tree
                        .calculate_rects(usable_rect, &self.layout_config)
                }
            }
        } else {
            let rects = calculate_master_stack(&visible_tiled, usable_rect, &self.layout_config);
            visible_tiled.into_iter().zip(rects).collect()
        }
    }

    /// Returns lightweight tab metadata for all managed tiled windows on the specified workspace.
    pub fn get_workspace_tabs(&self, ws_id: WorkspaceId) -> Vec<crate::bar::tabs::TabInfo> {
        let ws = match self.workspace_manager.get(ws_id) {
            Some(ws) => ws,
            None => return Vec::new(),
        };

        let focused = self.workspace_focus.focused_window_on(ws_id);
        let mut tabs = Vec::new();
        let mut idx = 1;

        for &w in &ws.clients {
            if let Some(c) = self.client_state.get_client(w) {
                if c.is_floating() {
                    continue;
                }
                let title = self.get_window_title(w);
                let is_focused = Some(w) == focused;
                tabs.push(crate::bar::tabs::TabInfo::new(
                    w, title, idx, is_focused, c.urgent,
                ));
                idx += 1;
            }
        }

        tabs
    }

    /// Focuses the next tab in the active workspace tab list (with wrap-around).
    pub fn focus_next_tab(&mut self) -> Result<(), X11Error> {
        let current_ws = self.current_workspace;
        let tabs = self.get_workspace_tabs(current_ws);
        if tabs.len() < 2 {
            return Ok(());
        }
        let current_idx = tabs.iter().position(|t| t.focused).unwrap_or(0);
        let next_idx = (current_idx + 1) % tabs.len();
        self.focus_client(tabs[next_idx].window)?;
        Ok(())
    }

    /// Focuses the previous tab in the active workspace tab list (with wrap-around).
    pub fn focus_prev_tab(&mut self) -> Result<(), X11Error> {
        let current_ws = self.current_workspace;
        let tabs = self.get_workspace_tabs(current_ws);
        if tabs.len() < 2 {
            return Ok(());
        }
        let current_idx = tabs.iter().position(|t| t.focused).unwrap_or(0);
        let prev_idx = if current_idx == 0 {
            tabs.len() - 1
        } else {
            current_idx - 1
        };
        self.focus_client(tabs[prev_idx].window)?;
        Ok(())
    }

    /// Moves the active tab one position to the left in workspace tab ordering.
    pub fn move_tab_left(&mut self) -> Result<(), X11Error> {
        let current_ws = self.current_workspace;
        let focused = match self.focused_window() {
            Some(w) => w,
            None => return Ok(()),
        };
        if let Some(ws) = self.workspace_manager.get_mut(current_ws)
            && let Some(idx) = ws.clients.iter().position(|&w| w == focused)
            && idx > 0
        {
            ws.clients.swap(idx, idx - 1);
        }
        let _ = self.render_statusbar();
        Ok(())
    }

    /// Moves the active tab one position to the right in workspace tab ordering.
    pub fn move_tab_right(&mut self) -> Result<(), X11Error> {
        let current_ws = self.current_workspace;
        let focused = match self.focused_window() {
            Some(w) => w,
            None => return Ok(()),
        };
        if let Some(ws) = self.workspace_manager.get_mut(current_ws)
            && let Some(idx) = ws.clients.iter().position(|&w| w == focused)
            && idx + 1 < ws.clients.len()
        {
            ws.clients.swap(idx, idx + 1);
        }
        let _ = self.render_statusbar();
        Ok(())
    }

    /// Directly selects and focuses a tab by 1-based index (e.g. 1..9).
    pub fn select_tab(&mut self, index: usize) -> Result<(), X11Error> {
        let current_ws = self.current_workspace;
        let tabs = self.get_workspace_tabs(current_ws);
        if index >= 1 && index <= tabs.len() {
            self.focus_client(tabs[index - 1].window)?;
        }
        Ok(())
    }

    /// Returns the statusbar docked on the given monitor, if any.
    pub fn statusbar_for_monitor(&self, mon: &crate::monitor::Monitor) -> Option<&Statusbar> {
        let mon_rect = Rect::new(mon.x, mon.y, mon.width, mon.height);
        self.statusbar
            .as_ref()
            .filter(|b| b.rect.overlaps(&mon_rect))
            .or_else(|| {
                self.secondary_statusbars
                    .iter()
                    .find(|b| b.rect.overlaps(&mon_rect))
            })
    }

    /// Calculates the usable screen area on a given monitor after accounting for built-in
    /// statusbar and external EWMH dock reservations.
    pub fn usable_rect_for_monitor(&self, mon: &crate::monitor::Monitor) -> Rect {
        let bar_info = self.statusbar_for_monitor(mon).map(|b| (b.rect, b.position));
        crate::x11::dock::compute_monitor_usable_rect_with_position(
            mon,
            bar_info,
            self.dock_state.docks.values(),
            self.context.screen_width,
            self.context.screen_height,
        )
    }

    /// Recomputes per-monitor usable areas and root `_NET_WORKAREA`, updating X11 properties
    /// and retiling only affected monitors when effective reservations change.
    pub fn sync_workareas_and_retile(&mut self, force_retile: bool) -> Result<bool, X11Error> {
        let monitors = self.monitor_manager.monitors.clone();
        let monitor_workareas: Vec<(MonitorId, Rect)> = monitors
            .iter()
            .map(|m| (m.id, self.usable_rect_for_monitor(m)))
            .collect();
        let usable_rects: Vec<Rect> = monitor_workareas.iter().map(|&(_, r)| r).collect();
        let root_workarea = crate::x11::dock::compute_root_workarea(
            &usable_rects,
            self.context.screen_width,
            self.context.screen_height,
        );

        let workarea_changed = self.dock_state.last_published_workarea != Some(root_workarea);
        if workarea_changed {
            crate::ewmh::update_net_workarea(
                &self.context.connection,
                self.context.root_window,
                root_workarea,
                9,
                &self.ewmh_atoms,
            )?;
            self.dock_state.last_published_workarea = Some(root_workarea);
        }

        let prev_workareas = &self.dock_state.last_monitor_workareas;
        let monitor_areas_changed = *prev_workareas != monitor_workareas;

        if force_retile {
            self.dock_state.last_monitor_workareas = monitor_workareas;
            self.retile()?;
            return Ok(true);
        }

        if monitor_areas_changed {
            let affected_monitors: Vec<crate::monitor::Monitor> = monitors
                .into_iter()
                .filter(|m| {
                    let new_rect = monitor_workareas
                        .iter()
                        .find(|(id, _)| *id == m.id)
                        .map(|(_, r)| *r);
                    let old_rect = prev_workareas
                        .iter()
                        .find(|(id, _)| *id == m.id)
                        .map(|(_, r)| *r);
                    new_rect != old_rect
                })
                .collect();
            self.dock_state.last_monitor_workareas = monitor_workareas;
            for monitor in &affected_monitors {
                self.retile_monitor(monitor)?;
            }
            self.context.flush()?;
            return Ok(true);
        }

        Ok(workarea_changed)
    }

    /// Returns the occupied workspace tags (1..=9) belonging to the specified monitor.
    pub fn monitor_occupied_tags(&self, mon_id: MonitorId) -> Vec<u32> {
        let occupied = self.workspace_manager.occupied_workspaces();
        occupied
            .iter()
            .filter(|&&w| crate::workspace::workspace_to_monitor_id(w) == mon_id)
            .map(|&w| crate::workspace::workspace_to_tag(w))
            .collect()
    }

    /// Restores focus to the last-focused client on a workspace, or the first client,
    /// or clears focus if no valid client exists.
    pub fn restore_workspace_focus(&mut self, ws: WorkspaceId) -> Result<(), X11Error> {
        let target_focus = self
            .workspace_focus
            .focused_window_on(ws)
            .or_else(|| {
                self.workspace_manager
                    .get(ws)
                    .and_then(|w| w.focused_client)
            })
            .or_else(|| {
                self.workspace_manager
                    .get(ws)
                    .and_then(|w| w.clients.first().copied())
            });

        if let Some(w) = target_focus.filter(|w| self.client_state.contains(*w)) {
            self.focus_client(w)?;
        } else {
            self.clear_focus()?;
        }
        Ok(())
    }

    /// Activates a monitor, synchronizing WM workspace state, EWMH desktop property,
    /// restoring focused window, and re-rendering all statusbars.
    pub fn activate_monitor(&mut self, mon_id: MonitorId) -> Result<(), X11Error> {
        let Some(mon) = self.monitor_manager.get_monitor(mon_id).cloned() else {
            return Ok(());
        };

        let ws = mon.workspace;
        self.monitor_manager.active_monitor_id = mon_id;
        self.current_workspace = ws;
        self.workspace_manager.current_workspace_id = ws;
        let _ = self.update_ewmh_current_desktop();

        self.restore_workspace_focus(ws)?;
        let _ = self.render_statusbar();
        self.context.flush()?;
        Ok(())
    }

    /// Recalculates and applies the tiling layout for a single monitor's active workspace.
    pub fn retile_monitor(&mut self, monitor: &crate::monitor::Monitor) -> Result<(), X11Error> {
        let mon_ws = monitor.workspace;
        let usable_rect = self.usable_rect_for_monitor(monitor);

        let ws_layout = self
            .workspace_manager
            .get(mon_ws)
            .map(|ws| ws.layout)
            .unwrap_or_default();

        if ws_layout == LayoutType::Tabbed {
            let ws_clients = self
                .workspace_manager
                .get(mon_ws)
                .map(|ws| ws.clients.clone())
                .unwrap_or_default();
            let tiled_clients: Vec<Window> = ws_clients
                .into_iter()
                .filter(|&w| {
                    self.client_state
                        .get_client(w)
                        .map(|c| !c.is_floating() && !c.is_fullscreen())
                        .unwrap_or(false)
                })
                .collect();

            let active_tab = self
                .workspace_focus
                .focused_window_on(mon_ws)
                .filter(|w| tiled_clients.contains(w))
                .or_else(|| tiled_clients.first().copied());

            for &w in &tiled_clients {
                if Some(w) == active_tab {
                    if let Some(c) = self.client_state.get_client_mut(w) {
                        c.mapped = true;
                    }
                    let _ = self.context.connection.map_window(w);
                    let _ = self.set_wm_state(w, WmState::Normal);
                    let mut geom = usable_rect;
                    geom.width = geom
                        .width
                        .saturating_sub(2 * self.layout_config.border_width)
                        .max(1);
                    geom.height = geom
                        .height
                        .saturating_sub(2 * self.layout_config.border_width)
                        .max(1);
                    apply_layout_with_border(
                        &self.context.connection,
                        &[w],
                        &[geom],
                        self.layout_config.border_width,
                    )?;
                } else if let Some(c) = self.client_state.get_client_mut(w)
                    && c.mapped
                {
                    c.mapped = false;
                    let _ = self.context.connection.unmap_window(w);
                    let _ = self.set_wm_state(w, WmState::Iconic);
                }
            }
        } else {
            // Leaving or outside Tabbed layout: ensure all managed tiled windows on current workspace are mapped
            if mon_ws == self.current_workspace {
                let ws_clients = self
                    .workspace_manager
                    .get(mon_ws)
                    .map(|ws| ws.clients.clone())
                    .unwrap_or_default();
                for &w in &ws_clients {
                    if let Some(c) = self.client_state.get_client_mut(w)
                        && !c.mapped
                        && !c.is_floating()
                        && !c.is_fullscreen()
                    {
                        c.mapped = true;
                        let _ = self.context.connection.map_window(w);
                        let _ = self.set_wm_state(w, WmState::Normal);
                    }
                }
            }

            let visible_tiled = self.client_state.visible_tiled_clients_on_workspace(mon_ws);

            if !visible_tiled.is_empty() {
                let pairs = self.get_workspace_window_geometries(mon_ws, &usable_rect);

                for &(w, r) in &pairs {
                    if let Some(c) = self.client_state.get_client_mut(w) {
                        c.tiled_geometry = Some(r);
                    }
                }

                let windows: Vec<Window> = pairs.iter().map(|(w, _)| *w).collect();
                let geometries: Vec<Rect> = pairs.iter().map(|(_, r)| *r).collect();
                apply_layout_with_border(
                    &self.context.connection,
                    &windows,
                    &geometries,
                    self.layout_config.border_width,
                )?;

                // If Monocle layout, raise the focused window above other tiled windows
                if ws_layout == LayoutType::Monocle
                    && let Some(focused) = self.workspace_focus.focused_window_on(mon_ws)
                {
                    let _ = self.context.connection.configure_window(
                        focused,
                        &ConfigureWindowAux::default().stack_mode(StackMode::ABOVE),
                    );
                }
            }
        }

        // Keep all mapped floating windows on this monitor's workspace stacked above tiled windows
        for &w in &self.client_state.floating_clients_on_workspace(mon_ws) {
            let _ = self
                .context
                .connection
                .configure_window(w, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE));
        }

        // Keep all mapped fullscreen windows on this monitor's workspace filling this monitor and above
        for &w in &self.client_state.fullscreen_clients_on_workspace(mon_ws) {
            let aux = fullscreen_configure_aux(monitor);
            let _ = self.context.connection.configure_window(w, &aux);
        }

        Ok(())
    }

    /// Recalculates and applies the tiling layout to all visible managed clients on each monitor's active workspace.
    pub fn retile(&mut self) -> Result<(), X11Error> {
        let monitors = self.monitor_manager.monitors.clone();
        for monitor in &monitors {
            self.retile_monitor(monitor)?;
        }

        self.context.flush()?;
        Ok(())
    }

    /// Sets input focus to a specific client window, raises it, and updates border colors.
    pub fn focus_client(&mut self, window: Window) -> Result<(), X11Error> {
        if !self.client_state.contains(window) {
            return Ok(());
        }

        // 1. Reset all other windows' borders to normal color and configure passive click-to-focus grabs
        let other_windows: Vec<Window> = self
            .client_state
            .clients
            .keys()
            .copied()
            .filter(|&w| w != window)
            .collect();

        for w in other_windows {
            let _ = set_window_border_color(
                &self.context.connection,
                w,
                self.border_config.normal_color,
            );
            if let Some(c) = self.client_state.get_client_mut(w) {
                c.border_color = Some(self.border_config.normal_color);
            }
            let _ = crate::mouse::update_client_button_grabs(
                &self.context.connection,
                w,
                &self.mouse_bindings,
                self.input_manager.num_lock_mask,
                false,
            );
        }

        // 2. Set new window's border to active focused color
        let _ = set_window_border_color(
            &self.context.connection,
            window,
            self.border_config.focused_color,
        );
        if let Some(c) = self.client_state.get_client_mut(window) {
            c.border_color = Some(self.border_config.focused_color);
        }

        // 3. Update internal focus tracking first so retile() knows the new active window
        self.client_state.focus(window);
        let ws = self
            .client_state
            .get_client(window)
            .map(|c| c.workspace)
            .unwrap_or(self.current_workspace);
        self.workspace_focus.focus(ws, window);

        // Synchronize current workspace and active monitor when focusing a client on another workspace/monitor
        let mon_id = crate::workspace::workspace_to_monitor_id(ws);
        if self.monitor_manager.get_monitor(mon_id).is_some() {
            self.monitor_manager.active_monitor_id = mon_id;
        } else if let Some(mon) = self.monitor_manager.monitor_for_workspace(ws) {
            self.monitor_manager.active_monitor_id = mon.id;
        }

        if ws != self.current_workspace {
            self.current_workspace = ws;
            self.workspace_manager.current_workspace_id = ws;
            let _ = self.update_ewmh_current_desktop();
        }

        // In Tabbed layout, retile immediately to map the new tab and unmap inactive tabs
        if self.workspace_manager.get(ws).map(|w| w.layout) == Some(LayoutType::Tabbed) {
            let _ = self.retile();
        }

        // 4. Set X11 input focus
        let hints = crate::icccm::get_wm_hints(&self.context.connection, window)
            .ok()
            .flatten()
            .unwrap_or_default();

        if hints.input {
            let _ = self.context.connection.set_input_focus(
                InputFocus::POINTER_ROOT,
                window,
                x11rb::CURRENT_TIME,
            );
        }

        // 5. Raise window in stacking order
        let aux = ConfigureWindowAux::default().stack_mode(StackMode::ABOVE);
        let _ = self.context.connection.configure_window(window, &aux);

        // 6. Send WM_TAKE_FOCUS if supported by client (ICCCM)
        let _ = self.send_take_focus_if_supported(window);

        // 7. Update EWMH _NET_ACTIVE_WINDOW
        let _ = self.update_ewmh_active_window();

        // 8. Update statusbar window title if active
        let title = self.get_window_title(window);
        if let Some(c) = self.client_state.get_client_mut(window) {
            c.title = Some(title.clone());
        }
        if let Some(ref mut bar) = self.statusbar {
            bar.set_title(&title);
        }
        let _ = self.render_statusbar();

        // 9. Update mouse button grabs for focused window (transparent clicks)
        let _ = crate::mouse::update_client_button_grabs(
            &self.context.connection,
            window,
            &self.mouse_bindings,
            self.input_manager.num_lock_mask,
            true,
        );

        self.context.flush()?;
        Ok(())
    }

    /// Returns the currently focused window on the active workspace, if any.
    pub fn focused_window(&self) -> Option<Window> {
        self.client_state
            .clients
            .iter()
            .find(|(_, c)| c.focused && c.workspace == self.current_workspace && c.mapped)
            .map(|(&w, _)| w)
    }

    /// Clears input focus from all clients on the active screen, reverting to root window
    /// and clearing the statusbar title.
    pub fn clear_focus(&mut self) -> Result<(), X11Error> {
        // Reset all clients' focused flag and borders to normal
        for (&w, client) in self.client_state.clients.iter_mut() {
            if client.focused {
                client.focused = false;
                client.border_color = Some(self.border_config.normal_color);
                let _ = set_window_border_color(
                    &self.context.connection,
                    w,
                    self.border_config.normal_color,
                );
                let _ = crate::mouse::update_client_button_grabs(
                    &self.context.connection,
                    w,
                    &self.mouse_bindings,
                    self.input_manager.num_lock_mask,
                    false,
                );
            }
        }

        self.client_state.unfocus_all();
        self.workspace_focus.unfocus(self.current_workspace);

        // Revert X11 input focus to root
        let _ = self.context.connection.set_input_focus(
            InputFocus::POINTER_ROOT,
            self.context.root_window,
            x11rb::CURRENT_TIME,
        );

        // Update EWMH _NET_ACTIVE_WINDOW
        let _ = self.update_ewmh_active_window();

        // Clear statusbar window title
        if let Some(ref mut bar) = self.statusbar {
            bar.set_title("");
        }
        let _ = self.render_statusbar();

        self.context.flush()?;
        Ok(())
    }

    /// Queries the window title from X11 (`_NET_WM_NAME` or `WM_NAME`).
    pub fn get_window_title(&self, window: Window) -> String {
        if let Ok((_, _, Some(title))) =
            crate::rules::query_window_properties(&self.context.connection, &self.atoms, window)
        {
            title
        } else {
            String::new()
        }
    }

    /// Focuses the adjacent window in the given spatial direction on the active workspace.
    ///
    /// If `wrap` is true, wraps around to the opposite edge when no adjacent window exists.
    /// Focuses the adjacent window in the given spatial direction on the active workspace.
    ///
    /// If `wrap` is true, wraps around to the opposite edge when no adjacent window exists.
    pub fn focus_in_direction(
        &mut self,
        direction: Direction,
        wrap: bool,
    ) -> Result<Option<Window>, X11Error> {
        let current_ws = self.current_workspace;
        if self.workspace_manager.get(current_ws).map(|ws| ws.layout) == Some(LayoutType::Tabbed) {
            match direction {
                Direction::Right | Direction::Down => self.focus_next_tab()?,
                Direction::Left | Direction::Up => self.focus_prev_tab()?,
            }
            return Ok(self.focused_window());
        }
        let current = self.focused_window();
        let visible_tiled = self
            .client_state
            .visible_tiled_clients_on_workspace(current_ws);
        if visible_tiled.is_empty() {
            return Ok(None);
        }

        let mon = self
            .monitor_manager
            .monitor_for_workspace(current_ws)
            .cloned()
            .unwrap_or_else(|| self.monitor_manager.active_monitor().clone());
        let usable_rect = self.usable_rect_for_monitor(&mon);
        let pairs = self.get_workspace_window_geometries(current_ws, &usable_rect);

        if let Some(target) = find_neighbor(direction, current, &pairs, wrap) {
            self.focus_client(target)?;
            Ok(Some(target))
        } else {
            Ok(None)
        }
    }

    /// Switches the currently active workspace to the specified target.
    ///
    /// Follows the Phase 8 switching algorithm:
    /// 1. Unmaps (hides) all windows on the current workspace.
    /// 2. Maps (shows) all windows on the target workspace.
    /// 3. Updates active workspace state.
    /// 4. Retiles the target workspace.
    /// 5. Restores previous focus where possible or reverts to root.
    pub fn switch_workspace(&mut self, target_id: WorkspaceId) -> Result<(), X11Error> {
        let target_mon_id = if self
            .monitor_manager
            .get_monitor(crate::workspace::workspace_to_monitor_id(target_id))
            .is_some()
        {
            crate::workspace::workspace_to_monitor_id(target_id)
        } else {
            self.monitor_manager.active_monitor_id
        };

        let current_mon_ws = self
            .monitor_manager
            .get_monitor(target_mon_id)
            .map(|m| m.workspace)
            .unwrap_or(self.current_workspace);

        if target_id == current_mon_ws {
            // Already showing target_id on target monitor.
            // If the active monitor was not target_mon_id, switch focus to it.
            if target_mon_id != self.monitor_manager.active_monitor_id {
                self.activate_monitor(target_mon_id)?;
            }
            return Ok(());
        }

        // Target monitor needs to switch from current_mon_ws to target_id.
        let current_windows = self
            .workspace_manager
            .get(current_mon_ws)
            .map(|ws| ws.clients.clone())
            .unwrap_or_default();

        for &win in &current_windows {
            if let Some(client) = self.client_state.get_client_mut(win) {
                client.mapped = false;
            }
            let _ = self.context.connection.unmap_window(win);
            let _ = self.set_wm_state(win, WmState::Iconic);
        }

        self.workspace_manager.get_or_create(target_id);
        let target_windows = self
            .workspace_manager
            .get(target_id)
            .map(|ws| ws.clients.clone())
            .unwrap_or_default();

        for &win in &target_windows {
            if let Some(client) = self.client_state.get_client_mut(win) {
                client.mapped = true;
                client.workspace = target_id;
                client.monitor = target_mon_id;
            }
            let _ = self.context.connection.map_window(win);
            let _ = self.set_wm_state(win, WmState::Normal);
        }

        // If scratchpad is currently visible, ensure it remains visible on target workspace
        if let Some(scratch_win) = self.scratchpad.client
            && self.scratchpad.is_visible
        {
            self.workspace_manager.move_client(scratch_win, target_id);
            if let Some(c) = self.client_state.get_client_mut(scratch_win) {
                c.workspace = target_id;
                c.mapped = true;
            }
            let _ = self.context.connection.map_window(scratch_win);
            let aux = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
            let _ = self.context.connection.configure_window(scratch_win, &aux);
            let _ = self.set_wm_state(scratch_win, WmState::Normal);
        }

        if let Some(mon) = self
            .monitor_manager
            .monitors
            .iter_mut()
            .find(|m| m.id == target_mon_id)
        {
            mon.workspace = target_id;
        }
        self.monitor_manager.active_monitor_id = target_mon_id;
        self.workspace_manager.current_workspace_id = target_id;
        self.current_workspace = target_id;
        let _ = self.update_ewmh_current_desktop();

        self.retile()?;

        self.restore_workspace_focus(target_id)?;

        let _ = self.render_statusbar();

        self.context.flush()?;
        Ok(())
    }

    /// Moves a client window to a target workspace, hiding it from the screen
    /// if the target workspace is inactive, or displaying it if active on another monitor.
    pub fn move_to_workspace(
        &mut self,
        window: Window,
        target_id: WorkspaceId,
    ) -> Result<(), X11Error> {
        let current_id = self
            .client_state
            .get_client(window)
            .map(|c| c.workspace)
            .or_else(|| self.workspace_manager.find_workspace_for(window))
            .unwrap_or(self.current_workspace);
        if current_id == target_id {
            return Ok(());
        }

        if self.scratchpad.is_scratchpad(window) {
            self.scratchpad.clear_client();
        }

        self.workspace_manager.move_client(window, target_id);

        let target_mon = self
            .monitor_manager
            .monitor_for_workspace(target_id)
            .cloned();
        let target_is_visible = target_mon.is_some();

        if let Some(client) = self.client_state.get_client_mut(window) {
            client.workspace = target_id;
            if let Some(ref m) = target_mon {
                client.monitor = m.id;
            }
            client.mapped = target_is_visible;
        }

        if target_is_visible {
            let _ = self.context.connection.map_window(window);
            let _ = self.set_wm_state(window, WmState::Normal);
        } else {
            let _ = self.context.connection.unmap_window(window);
            let _ = self.set_wm_state(window, WmState::Iconic);
        }

        // Restore focus on current workspace
        let next_focus = self
            .workspace_focus
            .remove_window(current_id, window)
            .or_else(|| {
                self.workspace_manager
                    .get(current_id)
                    .and_then(|ws| ws.clients.first().copied())
            })
            .filter(|&w| self.client_state.contains(w));

        if let Some(next_win) = next_focus {
            let _ = self.focus_client(next_win);
        } else {
            let _ = self.clear_focus();
        }

        let _ = self.render_statusbar();

        // Retile all workspaces
        self.sync_workareas_and_retile(true)?;
        self.context.flush()?;
        Ok(())
    }

    /// Switches the active workspace, restoring the previously focused client on that workspace.
    pub fn set_current_workspace(&mut self, workspace_id: u32) -> Result<(), X11Error> {
        self.switch_workspace(workspace_id)
    }

    /// Checks if a workspace with the given ID exists.
    pub fn workspace_exists(&self, id: WorkspaceId) -> bool {
        self.workspace_manager.workspace_exists(id)
    }

    /// Returns the ID of the currently active workspace.
    pub fn current_workspace_id(&self) -> WorkspaceId {
        self.workspace_manager.current_id()
    }

    /// Focuses the monitor visually to the left of the active monitor.
    pub fn focus_monitor_left(&mut self) -> Result<(), X11Error> {
        if let Some(target_id) = self.monitor_manager.focus_monitor_left() {
            self.activate_monitor(target_id)?;
        }
        Ok(())
    }

    /// Focuses the monitor visually to the right of the active monitor.
    pub fn focus_monitor_right(&mut self) -> Result<(), X11Error> {
        if let Some(target_id) = self.monitor_manager.focus_monitor_right() {
            self.activate_monitor(target_id)?;
        }
        Ok(())
    }

    /// Moves the currently focused client to the specified monitor.
    pub fn move_to_monitor(&mut self, target_monitor_id: MonitorId) -> Result<(), X11Error> {
        let win = match self.focused_window() {
            Some(w) => w,
            None => return Ok(()),
        };

        let target_ws = match self.monitor_manager.get_monitor(target_monitor_id) {
            Some(m) => m.workspace,
            None => return Ok(()),
        };

        let current_ws = self.current_workspace;
        if current_ws == target_ws {
            return Ok(());
        }

        self.workspace_manager.move_client(win, target_ws);

        if let Some(client) = self.client_state.get_client_mut(win) {
            client.workspace = target_ws;
            client.monitor = target_monitor_id;
            client.mapped = true;
        }

        if let Some(client) = self.client_state.get_client(win)
            && client.is_floating()
            && let Some(target_mon) = self.monitor_manager.get_monitor(target_monitor_id)
        {
            let mut geom = client.floating_geometry.unwrap_or_else(|| {
                calculate_default_floating_geometry(
                    target_mon.width as u16,
                    target_mon.height as u16,
                )
            });
            geom.x = target_mon.x + ((target_mon.width as i32 - geom.width as i32) / 2).max(0);
            geom.y = target_mon.y + ((target_mon.height as i32 - geom.height as i32) / 2).max(0);
            let aux = ConfigureWindowAux::new().x(geom.x).y(geom.y);
            let _ = self.context.connection.configure_window(win, &aux);
            if let Some(c_mut) = self.client_state.get_client_mut(win) {
                c_mut.set_floating(geom);
            }
        }

        let next_focus = self
            .workspace_focus
            .remove_window(current_ws, win)
            .or_else(|| {
                self.workspace_manager
                    .get(current_ws)
                    .and_then(|ws| ws.clients.first().copied())
            })
            .filter(|&w| self.client_state.contains(w));
        if let Some(next_win) = next_focus {
            let _ = self.focus_client(next_win);
        } else {
            let _ = self.clear_focus();
        }

        self.sync_workareas_and_retile(true)?;
        self.context.flush()?;
        Ok(())
    }

    /// Refreshes monitor geometry by querying XRandR and reconciles state.
    pub fn refresh_monitors(&mut self) -> Result<(), X11Error> {
        // 1. Query the live root window geometry to get the actual current resolution
        if let Ok(reply) = self
            .context
            .connection
            .get_geometry(self.context.root_window)
            && let Ok(geom) = reply.reply()
        {
            self.context.screen_width = geom.width;
            self.context.screen_height = geom.height;
        }

        // 2. Query updated monitors from XRandR (using the updated screen dimensions as fallback)
        let new_monitors = match query_monitors(
            &self.context.connection,
            self.context.root_window,
            self.context.screen_width as u32,
            self.context.screen_height as u32,
        ) {
            Ok(monitors) => monitors,
            Err(err) => {
                eprintln!(
                    "[WARN  tilo::wm] Failed to query monitors from RandR: {:?}; using screen dimensions fallback",
                    err
                );
                vec![crate::monitor::Monitor::new_primary(
                    1,
                    0,
                    0,
                    self.context.screen_width as u32,
                    self.context.screen_height as u32,
                )]
            }
        };

        let disconnected = self.monitor_manager.reconcile_monitors(new_monitors);

        // For disconnected monitors, migrate their clients to the primary monitor (Monitor 0)
        let primary_ws = self.monitor_manager.active_monitor().workspace;
        for (disc_id, _old_ws) in disconnected {
            for tag in 1..=9 {
                let sec_ws = crate::workspace::monitor_workspace_id(disc_id, tag);
                let target_ws = crate::workspace::monitor_workspace_id(0, tag);
                let clients = self
                    .workspace_manager
                    .get(sec_ws)
                    .map(|ws| ws.clients.clone())
                    .unwrap_or_default();
                for win in clients {
                    self.workspace_manager.move_client(win, target_ws);
                    let is_active = target_ws == primary_ws;
                    if let Some(client) = self.client_state.get_client_mut(win) {
                        client.workspace = target_ws;
                        client.monitor = 0;
                        client.mapped = is_active;
                    }
                    if is_active {
                        let _ = self.context.connection.map_window(win);
                        let _ = self.set_wm_state(win, WmState::Normal);
                    } else {
                        let _ = self.context.connection.unmap_window(win);
                        let _ = self.set_wm_state(win, WmState::Iconic);
                    }
                }
            }
        }

        // 3. Update EWMH _NET_DESKTOP_GEOMETRY
        let desktop_geom = [
            self.context.screen_width as u32,
            self.context.screen_height as u32,
        ];
        let _ = self.context.connection.change_property32(
            x11rb::protocol::xproto::PropMode::REPLACE,
            self.context.root_window,
            self.ewmh_atoms.net_desktop_geometry,
            x11rb::protocol::xproto::AtomEnum::CARDINAL,
            &desktop_geom,
        );

        // 4. Update the Statusbars to match the updated monitors
        let bar_pos = self.config.bar_position;
        let bar_thickness = self.config.bar_thickness();
        if let Some(ref mut bar) = self.statusbar {
            bar.position = bar_pos;
            let primary_mon = self
                .monitor_manager
                .monitors
                .iter()
                .find(|m| m.is_primary)
                .or_else(|| self.monitor_manager.monitors.first());
            let (mon_x, mon_y, mon_w, mon_h, prim_id) = if let Some(m) = primary_mon {
                (m.x, m.y, m.width, m.height, Some(m.id))
            } else {
                (
                    0,
                    0,
                    self.context.screen_width as u32,
                    self.context.screen_height as u32,
                    None,
                )
            };
            let new_bar_rect = bar_pos.rect_for_bounds(mon_x, mon_y, mon_w, mon_h, bar_thickness);
            let screen = &self.context.connection.setup().roots[self.context.screen_num];
            let root_depth = screen.root_depth;
            let bar_depth = if bar.depth > 0 { bar.depth } else { root_depth };
            let _ = bar.resize(&self.context.connection, new_bar_rect, bar_depth);

            let sec_monitors: Vec<_> = self
                .monitor_manager
                .monitors
                .iter()
                .filter(|m| Some(m.id) != prim_id)
                .cloned()
                .collect();

            if self.secondary_statusbars.len() == sec_monitors.len() {
                for (sec_bar, mon) in self
                    .secondary_statusbars
                    .iter_mut()
                    .zip(sec_monitors.iter())
                {
                    sec_bar.position = bar_pos;
                    let sec_rect =
                        bar_pos.rect_for_bounds(mon.x, mon.y, mon.width, mon.height, bar_thickness);
                    let sec_depth = if sec_bar.depth > 0 {
                        sec_bar.depth
                    } else {
                        root_depth
                    };
                    let _ = sec_bar.resize(&self.context.connection, sec_rect, sec_depth);
                }
            } else {
                for old_sec in self.secondary_statusbars.drain(..) {
                    let _ = old_sec.destroy(&self.context.connection);
                }
                for m in &sec_monitors {
                    if let Ok(sec_bar) = self.create_secondary_statusbar(m, bar_thickness) {
                        self.secondary_statusbars.push(sec_bar);
                    }
                }
            }
            let _ = self.render_statusbar();
        }

        // 5. If the application launcher is open, re-center it on the active monitor
        if let Some(ref mut launcher) = self.launcher
            && launcher.visible
        {
            let active_mon = self.monitor_manager.active_monitor().clone();
            let width = launcher.rect.width as u16;
            let height = launcher.rect.height as u16;
            let x = (active_mon.x + (active_mon.width as i32 - width as i32) / 2).max(active_mon.x)
                as i16;
            let y = (active_mon.y + (active_mon.height as i32 - height as i32) / 3)
                .max(active_mon.y) as i16;
            launcher.rect.x = x as i32;
            launcher.rect.y = y as i32;
            let _ = self.context.connection.configure_window(
                launcher.window_id,
                &x11rb::protocol::xproto::ConfigureWindowAux::new()
                    .x(x as i32)
                    .y(y as i32),
            );
            let _ = launcher.render(&self.context.connection);
        }

        // 6. Clamp floating windows to new screen dimensions
        for client in self.client_state.clients.values_mut() {
            if client.floating
                && let Some(geom) = client.floating_geometry
            {
                let clamped = clamp_floating_geometry(
                    geom,
                    self.context.screen_width,
                    self.context.screen_height,
                );
                client.floating_geometry = Some(clamped);
                if client.mapped {
                    let aux = ConfigureWindowAux::new()
                        .x(clamped.x)
                        .y(clamped.y)
                        .width(clamped.width)
                        .height(clamped.height);
                    let _ = self
                        .context
                        .connection
                        .configure_window(client.window, &aux);
                }
            }
        }

        self.sync_workareas_and_retile(true)?;
        self.context.flush()?;
        Ok(())
    }

    /// Swaps the currently focused window with its spatial neighbor in the given direction.
    pub fn swap_in_direction(&mut self, direction: Direction) -> Result<Option<Window>, X11Error> {
        let current_ws = self.current_workspace;
        if self.workspace_manager.get(current_ws).map(|ws| ws.layout) == Some(LayoutType::Tabbed) {
            match direction {
                Direction::Right | Direction::Down => self.move_tab_right()?,
                Direction::Left | Direction::Up => self.move_tab_left()?,
            }
            return Ok(self.focused_window());
        }
        let current = match self.focused_window() {
            Some(w) => w,
            None => return Ok(None),
        };
        let visible_tiled = self
            .client_state
            .visible_tiled_clients_on_workspace(current_ws);
        if visible_tiled.len() < 2 {
            return Ok(None);
        }

        let mon = self
            .monitor_manager
            .monitor_for_workspace(current_ws)
            .cloned()
            .unwrap_or_else(|| self.monitor_manager.active_monitor().clone());
        let usable_rect = self.usable_rect_for_monitor(&mon);
        let pairs = self.get_workspace_window_geometries(current_ws, &usable_rect);

        let neighbor = find_neighbor(direction, Some(current), &pairs, false)
            .or_else(|| find_neighbor(direction, Some(current), &pairs, true));

        if let Some(target) = neighbor {
            if let Some(ws) = self.workspace_manager.get_mut(current_ws) {
                ws.bsp_tree.swap_windows(current, target);
                let ws_idx_a = ws.clients.iter().position(|&w| w == current);
                let ws_idx_b = ws.clients.iter().position(|&w| w == target);
                if let (Some(wa), Some(wb)) = (ws_idx_a, ws_idx_b) {
                    ws.clients.swap(wa, wb);
                }
            }
            let idx_a = self
                .client_state
                .client_order
                .iter()
                .position(|&w| w == current);
            let idx_b = self
                .client_state
                .client_order
                .iter()
                .position(|&w| w == target);
            if let (Some(a), Some(b)) = (idx_a, idx_b) {
                self.client_state.client_order.swap(a, b);
            }
            self.retile()?;
            self.focus_client(current)?;
            return Ok(Some(target));
        }
        Ok(None)
    }
}
