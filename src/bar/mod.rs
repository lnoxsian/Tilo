//! Built-in X11 Statusbar and module system.
//!
//! Implements Phase 17 of Plan.md:
//! - Creation of an `override_redirect` statusbar window positioned at the screen edge.
//! - Setting EWMH `_NET_WM_WINDOW_TYPE` to `_NET_WM_WINDOW_TYPE_DOCK`.
//! - Setting `_NET_WM_STRUT` and `_NET_WM_STRUT_PARTIAL` to reserve workarea space so tiled windows do not overlap.
//! - Modular statusbar architecture with independent polling intervals:
//!   - Workspace module (active and occupied workspaces)
//!   - Layout module (active layout indicator e.g. `[]=`, `><>`)
//!   - Window title module (active client title)
//!   - RAM module (reads `/proc/meminfo`)
//!   - CPU module (reads `/proc/stat`)
//!   - Clock module (system time)
pub mod modules;
pub mod tabs;
pub mod tags;

pub use modules::*;
pub use tabs::*;
pub use tags::*;

use crate::layout::Rect;
use crate::x11::X11Error;
use std::time::Instant;
use thiserror::Error;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, CreateWindowAux, EventMask, PropMode, Screen, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

/// Errors that can occur within the statusbar system.
#[derive(Debug, Error)]
pub enum StatusbarError {
    /// X11 protocol or connection error.
    #[error("X11 error in statusbar: {0}")]
    X11(#[from] X11Error),

    /// System I/O error (e.g. reading /proc files).
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// Failed to load font.
    #[error("Failed to load font: {0}")]
    FontLoadError(String),

    /// Graphics rendering or surface error.
    #[error("Render error: {0}")]
    RenderError(String),

    /// Process spawn error.
    #[error("Spawn error: {0}")]
    SpawnError(String),
}

impl From<x11rb::errors::ConnectionError> for StatusbarError {
    fn from(e: x11rb::errors::ConnectionError) -> Self {
        StatusbarError::X11(X11Error::Connection(e))
    }
}

impl From<x11rb::errors::ReplyError> for StatusbarError {
    fn from(e: x11rb::errors::ReplyError) -> Self {
        StatusbarError::X11(X11Error::Reply(e))
    }
}

impl From<x11rb::errors::ReplyOrIdError> for StatusbarError {
    fn from(e: x11rb::errors::ReplyOrIdError) -> Self {
        StatusbarError::X11(X11Error::ReplyOrId(e))
    }
}

/// Type alias for statusbar errors matching Plan.md specifications.
pub type TiloError = StatusbarError;

/// Active foreground and background colors for the statusbar and launcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorScheme {
    /// Statusbar/window background color (0xRRGGBB).
    pub bg: u32,
    /// Default text foreground color (0xRRGGBB).
    pub fg: u32,
    /// Background color for the currently active workspace / selected item.
    pub active_bg: u32,
    /// Foreground text color for the currently active workspace / selected item.
    pub active_fg: u32,
    /// Urgent workspace background.
    pub urgent_bg: u32,
    /// Urgent workspace foreground.
    pub urgent_fg: u32,
    /// Inactive / dimmed text color.
    pub inactive_fg: u32,
    /// Window border or separator line color.
    pub border: u32,
}

impl Default for ColorScheme {
    fn default() -> Self {
        Self {
            bg: 0x1a1b26,
            fg: 0xc0caf5,
            active_bg: 0x7aa2f7,
            active_fg: 0x15161e,
            urgent_bg: 0xf7768e,
            urgent_fg: 0x15161e,
            inactive_fg: 0x555566,
            border: 0x333344,
        }
    }
}

/// Screen edge where the built-in statusbar is docked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BarPosition {
    /// Docked along the top edge of each monitor (default).
    #[default]
    Top,
    /// Docked along the bottom edge of each monitor.
    Bottom,
}

impl BarPosition {
    /// Parses a case-insensitive position name (`top` or `bottom`).
    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("top") {
            Some(Self::Top)
        } else if trimmed.eq_ignore_ascii_case("bottom") {
            Some(Self::Bottom)
        } else {
            None
        }
    }

    /// Computes the statusbar rectangle for a monitor/screen bounding box and bar height.
    pub fn rect_for_bounds(
        self,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        thickness: u32,
    ) -> Rect {
        let h = thickness.clamp(1, height.max(1));
        match self {
            Self::Top => Rect::new(x, y, width.max(1), h),
            Self::Bottom => {
                let bar_y = y + height as i32 - h as i32;
                Rect::new(x, bar_y, width.max(1), h)
            }
        }
    }
}

/// Core struct representing the built-in statusbar.
/// Clickable hit targets on the status bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusbarHitRects {
    /// Hit-test geometries for clickable tabs in tabbed layout: (client_window, tab_rect).
    pub tab_rects: Vec<(u32, Rect)>,
    /// Hit-test geometries for clickable workspace tags: (workspace_id, rect).
    pub workspace_rects: Vec<(u32, Rect)>,
}

#[derive(Debug)]
pub struct Statusbar {
    /// The X11 window ID for the statusbar window.
    pub window_id: u32,
    /// The geometric bounds of the statusbar.
    pub rect: Rect,
    /// The collection of active modules to display.
    pub modules: Vec<Box<dyn StatusModule>>,
    /// Active foreground and background colors.
    pub color_scheme: ColorScheme,
    /// Delimiter/separator between right-aligned status modules (default: " | ").
    pub separator: String,
    /// Configured display tags for workspaces 1 through 9.
    pub workspace_tags: Vec<String>,
    /// Optional graphical text and shape renderer.
    pub renderer: Option<crate::render::Renderer>,
    /// Hit-test geometries for clickable tabs in tabbed layout: (client_window, tab_rect).
    pub tab_rects: Vec<(u32, Rect)>,
    /// Hit-test geometries for clickable workspace tags: (workspace_id, rect).
    pub workspace_rects: Vec<(u32, Rect)>,
    /// Hash of last rendered frame state to eliminate redundant rendering passes and socket writes.
    pub last_render_sig: Option<u64>,
    /// X11 depth of the statusbar window and pixmap (24 or 32).
    pub depth: u8,
    /// Optional 32-bit ARGB colormap owned by the statusbar window.
    pub colormap: Option<u32>,
    /// Configured compositor opacity (`0.0..=1.0`).
    pub opacity: f32,
    /// Configured compositor transparency mode.
    pub transparency_mode: crate::config::TransparencyMode,
    /// Docked screen edge for this statusbar (`Top` or `Bottom`).
    pub position: BarPosition,
}

impl Statusbar {
    /// Creates a new `Statusbar` instance with custom modules and color scheme.
    pub fn new(
        window_id: u32,
        rect: Rect,
        modules: Vec<Box<dyn StatusModule>>,
        color_scheme: ColorScheme,
    ) -> Self {
        let mut workspace_rects = Vec::new();
        let mut cur_x = 8i32;
        for ws in 1..=9 {
            let pill_w = 20u32;
            workspace_rects.push((
                ws,
                Rect::new(cur_x, 3, pill_w, rect.height.saturating_sub(6)),
            ));
            cur_x += pill_w as i32 + 4;
        }

        Self {
            window_id,
            rect,
            modules,
            color_scheme,
            separator: " | ".to_string(),
            workspace_tags: (1..=9).map(|i| i.to_string()).collect(),
            renderer: None,
            tab_rects: Vec::new(),
            workspace_rects,
            last_render_sig: None,
            depth: 24,
            colormap: None,
            opacity: 1.0,
            transparency_mode: crate::config::TransparencyMode::Window,
            position: BarPosition::Top,
        }
    }

    /// Creates a default `Statusbar` equipped with standard modules:
    /// Workspace, Layout, Window Title, IP, RAM, CPU, Battery, Volume, and Clock.
    pub fn default_with_window(window_id: u32, rect: Rect) -> Self {
        let modules: Vec<Box<dyn StatusModule>> = vec![
            Box::new(WorkspaceModule::new()),
            Box::new(LayoutModule::new()),
            Box::new(TitleModule::new()),
            Box::new(IpModule::new()),
            Box::new(RamModule::new()),
            Box::new(CpuModule::new()),
            Box::new(BatteryModule::new()),
            Box::new(VolumeModule::new()),
            Box::new(ClockModule::new()),
        ];
        Self::new(window_id, rect, modules, ColorScheme::default())
    }

    /// Creates a `Statusbar` with the specified right-aligned modules and color scheme.
    pub fn with_modules(
        window_id: u32,
        rect: Rect,
        bar_modules: &[BarModuleType],
        color_scheme: ColorScheme,
    ) -> Self {
        let mut modules: Vec<Box<dyn StatusModule>> = vec![
            Box::new(WorkspaceModule::new()),
            Box::new(LayoutModule::new()),
            Box::new(TitleModule::new()),
        ];
        for mod_type in bar_modules {
            modules.push(mod_type.instantiate());
        }
        Self::new(window_id, rect, modules, color_scheme)
    }

    /// Reconfigures and rearranges the right-aligned modules according to `new_modules`.
    ///
    /// Preserves internal modules (workspace, layout, title) at the front and reuses existing
    /// right-aligned module instances if present to retain cached values and poll timestamps.
    pub fn reconfigure_modules(&mut self, new_modules: &[BarModuleType]) {
        let mut left_modules = Vec::new();
        let mut existing_right: std::collections::HashMap<&'static str, Box<dyn StatusModule>> =
            std::collections::HashMap::new();

        for m in self.modules.drain(..) {
            match m.name() {
                "workspace" | "layout" | "title" => left_modules.push(m),
                other => {
                    existing_right.insert(other, m);
                }
            }
        }

        // Guarantee all 3 core left modules are present in order
        let mut has_ws = false;
        let mut has_layout = false;
        let mut has_title = false;
        for m in &left_modules {
            match m.name() {
                "workspace" => has_ws = true,
                "layout" => has_layout = true,
                "title" => has_title = true,
                _ => {}
            }
        }
        if !has_ws {
            left_modules.insert(0, Box::new(WorkspaceModule::new()));
        }
        if !has_layout {
            let pos = left_modules
                .iter()
                .position(|m| m.name() == "workspace")
                .map(|p| p + 1)
                .unwrap_or(0);
            left_modules.insert(pos, Box::new(LayoutModule::new()));
        }
        if !has_title {
            left_modules.push(Box::new(TitleModule::new()));
        }

        self.modules = left_modules;
        for mod_type in new_modules {
            if let Some(existing) = existing_right.remove(mod_type.as_str()) {
                self.modules.push(existing);
            } else {
                self.modules.push(mod_type.instantiate());
            }
        }

        self.last_render_sig = None;
    }

    /// Polls all statusbar modules whose update intervals have elapsed.
    ///
    /// # Returns
    /// `true` if any module updated its text or entered an error state.
    pub fn update_all(&mut self) -> bool {
        let now = Instant::now();
        let mut any_changed = false;
        for module in &mut self.modules {
            match module.name() {
                "workspace" | "layout" | "title" => continue,
                _ => {}
            }
            let interval_ms = module.update_interval();
            if let Some(last) = module.last_updated()
                && now.duration_since(last).as_millis() < interval_ms as u128
            {
                continue;
            }
            match module.update() {
                Ok(ModuleUpdate::Changed(_)) | Ok(ModuleUpdate::Error(_)) => {
                    any_changed = true;
                }
                _ => {}
            }
        }
        any_changed
    }

    /// Returns the duration until the next scheduled periodic module update is due.
    pub fn time_until_next_update(&self) -> std::time::Duration {
        let now = Instant::now();
        let mut min_remaining = std::time::Duration::from_millis(1000);
        for module in &self.modules {
            match module.name() {
                "workspace" | "layout" | "title" => continue,
                _ => {}
            }
            let interval_ms = module.update_interval();
            let interval = std::time::Duration::from_millis(interval_ms);
            if let Some(last) = module.last_updated() {
                let elapsed = now.duration_since(last);
                let remaining = interval.saturating_sub(elapsed);
                if remaining < min_remaining {
                    min_remaining = remaining;
                }
            } else {
                return std::time::Duration::ZERO;
            }
        }
        min_remaining
    }

    /// Returns the combined formatted status string across all modules.
    pub fn full_text(&self) -> String {
        self.modules
            .iter()
            .map(|m| m.current_text())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(&self.separator)
    }

    /// Updates the active and occupied workspaces in the workspace module if present.
    pub fn set_workspace(&mut self, current: u32, occupied: &[u32]) {
        for m in &mut self.modules {
            if let Some(ws_mod) = m
                .as_any_mut()
                .and_then(|a| a.downcast_mut::<WorkspaceModule>())
            {
                ws_mod.set_workspace(current, occupied);
            }
        }
    }

    /// Sets the workspace display tags and updates the workspace module if present.
    pub fn set_workspace_tags(&mut self, tags: &[String]) {
        self.workspace_tags = tags.to_vec();
        for m in &mut self.modules {
            if let Some(ws_mod) = m
                .as_any_mut()
                .and_then(|a| a.downcast_mut::<WorkspaceModule>())
            {
                ws_mod.set_tags(tags);
            }
        }
        self.last_render_sig = None;
    }

    /// Updates the active layout indicator in the layout module if present.
    pub fn set_layout(&mut self, layout_name: &str) {
        for m in &mut self.modules {
            if let Some(layout_mod) = m
                .as_any_mut()
                .and_then(|a| a.downcast_mut::<LayoutModule>())
            {
                layout_mod.set_layout(layout_name);
            }
        }
    }

    /// Updates the active window title in the title module if present.
    pub fn set_title(&mut self, title: &str) {
        for m in &mut self.modules {
            if let Some(title_mod) = m.as_any_mut().and_then(|a| a.downcast_mut::<TitleModule>()) {
                title_mod.set_title(title);
            }
        }
    }

    /// Updates the volume module text and cache immediately if present.
    pub fn sync_volume(&mut self, state: Option<crate::audio::VolumeState>) {
        for m in &mut self.modules {
            if let Some(vol_mod) = m
                .as_any_mut()
                .and_then(|a| a.downcast_mut::<VolumeModule>())
            {
                vol_mod.set_state(state);
            }
        }
    }

    /// Returns the cached volume state from the volume module, if present.
    pub fn volume_state(&self) -> Option<crate::audio::VolumeState> {
        for m in &self.modules {
            if let Some(vol_mod) = m.as_any().and_then(|a| a.downcast_ref::<VolumeModule>()) {
                return vol_mod.state();
            }
        }
        None
    }

    /// Attaches an initialized [`crate::render::Renderer`] to this statusbar.
    pub fn attach_renderer(&mut self, renderer: crate::render::Renderer) {
        self.depth = renderer.depth;
        self.renderer = Some(renderer);
        self.last_render_sig = None;
    }

    /// Renders the complete statusbar UI using the attached [`crate::render::Renderer`].
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        conn: &impl Connection,
        current_ws: u32,
        occupied_ws: &[u32],
        layout_symbol: &str,
        active_title: &str,
        tabs: Option<&[crate::bar::tabs::TabInfo]>,
        tab_config: &crate::bar::tabs::TabbedConfig,
    ) -> Result<(), StatusbarError> {
        if let Some(ref r) = self.renderer {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            current_ws.hash(&mut hasher);
            occupied_ws.hash(&mut hasher);
            for tag in &self.workspace_tags {
                tag.hash(&mut hasher);
            }
            layout_symbol.hash(&mut hasher);
            active_title.hash(&mut hasher);
            tab_config.show_index.hash(&mut hasher);
            tab_config.max_width.hash(&mut hasher);
            if let Some(tab_list) = tabs {
                tab_list.len().hash(&mut hasher);
                for t in tab_list {
                    t.window.hash(&mut hasher);
                    t.title.hash(&mut hasher);
                    t.focused.hash(&mut hasher);
                    t.urgent.hash(&mut hasher);
                }
            }
            for m in &self.modules {
                m.current_text().hash(&mut hasher);
            }
            self.color_scheme.bg.hash(&mut hasher);
            self.color_scheme.fg.hash(&mut hasher);
            self.color_scheme.active_bg.hash(&mut hasher);
            self.color_scheme.active_fg.hash(&mut hasher);
            self.color_scheme.urgent_bg.hash(&mut hasher);
            self.color_scheme.urgent_fg.hash(&mut hasher);
            self.color_scheme.inactive_fg.hash(&mut hasher);
            self.separator.hash(&mut hasher);
            self.opacity.to_bits().hash(&mut hasher);
            self.transparency_mode.hash(&mut hasher);
            self.position.hash(&mut hasher);
            r.bg_alpha.hash(&mut hasher);
            let sig = hasher.finish();

            if self.last_render_sig == Some(sig) {
                // Contents are identical: re-blit the existing pixmap to the window (e.g. on Expose)
                r.copy_pixmap_to_window(conn, self.window_id)?;
                return Ok(());
            }

            let hit_rects = r.render_statusbar(
                conn,
                self.window_id,
                current_ws,
                occupied_ws,
                &self.workspace_tags,
                layout_symbol,
                active_title,
                tabs,
                tab_config,
                &self.modules,
                &self.color_scheme,
                &self.separator,
            )?;
            self.tab_rects = hit_rects.tab_rects;
            self.workspace_rects = hit_rects.workspace_rects;
            self.last_render_sig = Some(sig);
        } else {
            let mut wss = Vec::new();
            let mut cur_x = 8i32;
            for ws in 1..=9 {
                let pill_w = 20u32;
                wss.push((
                    ws,
                    Rect::new(cur_x, 3, pill_w, self.rect.height.saturating_sub(6)),
                ));
                cur_x += pill_w as i32 + 4;
            }
            self.workspace_rects = wss;
        }
        Ok(())
    }

    /// Resizes the statusbar window, updates _NET_WM_STRUT properties, and resizes the off-screen pixmap.
    pub fn resize(
        &mut self,
        conn: &impl Connection,
        new_rect: Rect,
        root_depth: u8,
    ) -> Result<(), StatusbarError> {
        self.rect = new_rect;
        self.last_render_sig = None;

        // 1. Configure the X11 statusbar window geometry
        let aux = x11rb::protocol::xproto::ConfigureWindowAux::new()
            .x(new_rect.x)
            .y(new_rect.y)
            .width(new_rect.width)
            .height(new_rect.height);
        conn.configure_window(self.window_id, &aux)?;

        // 2. Update EWMH strut reservation for the new geometry
        let screen_setup = &conn.setup().roots[0];
        let _ = set_statusbar_struts_for_position(
            conn,
            self.window_id,
            new_rect,
            self.position,
            screen_setup.width_in_pixels,
            screen_setup.height_in_pixels,
        );

        // 3. Resize the off-screen pixmap in the renderer (preserving 32-bit depth if ARGB)
        let target_depth = if self.depth > 0 { self.depth } else { root_depth };
        if let Some(ref mut renderer) = self.renderer {
            renderer.resize(
                conn,
                self.window_id,
                new_rect.width as u16,
                new_rect.height as u16,
                target_depth,
            )?;
        }

        conn.flush()?;
        Ok(())
    }

    /// Unmaps and destroys the statusbar window on the X server.
    pub fn destroy<C: Connection>(&self, conn: &C) -> Result<(), X11Error> {
        conn.unmap_window(self.window_id)?;
        conn.destroy_window(self.window_id)?;
        if let Some(cmap) = self.colormap {
            let _ = conn.free_colormap(cmap);
        }
        conn.flush()?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Window Creation with override_redirect, _NET_WM_WINDOW_TYPE, and struts
// ---------------------------------------------------------------------------

/// Sets the EWMH strut properties on the statusbar window to reserve screen space
/// along the top edge.
pub fn set_statusbar_struts(
    conn: &impl Connection,
    window_id: u32,
    rect: Rect,
) -> Result<(), StatusbarError> {
    let screen = &conn.setup().roots[0];
    set_statusbar_struts_for_position(
        conn,
        window_id,
        rect,
        BarPosition::Top,
        screen.width_in_pixels,
        screen.height_in_pixels,
    )
}

/// Sets the EWMH strut properties on the statusbar window for a specific docked edge.
pub fn set_statusbar_struts_for_position(
    conn: &impl Connection,
    window_id: u32,
    rect: Rect,
    position: BarPosition,
    _screen_width: u16,
    screen_height: u16,
) -> Result<(), StatusbarError> {
    let (mut top, mut bottom) = (0u32, 0u32);
    let mut strut_partial = [0u32; 12];

    let x_start = rect.x.max(0) as u32;
    let x_end = if rect.width > 0 {
        (rect.x + rect.width as i32 - 1).max(rect.x).max(0) as u32
    } else {
        0
    };

    match position {
        BarPosition::Top => {
            top = (rect.y + rect.height as i32).max(0) as u32;
            strut_partial[8] = x_start;
            strut_partial[9] = x_end;
        }
        BarPosition::Bottom => {
            bottom = (screen_height as i32 - rect.y).max(0) as u32;
            strut_partial[10] = x_start;
            strut_partial[11] = x_end;
        }
    }

    strut_partial[2] = top;
    strut_partial[3] = bottom;

    let strut_cookie = conn.intern_atom(false, b"_NET_WM_STRUT")?;
    let partial_cookie = conn.intern_atom(false, b"_NET_WM_STRUT_PARTIAL")?;
    let net_wm_strut = strut_cookie.reply()?.atom;
    let net_wm_strut_partial = partial_cookie.reply()?.atom;

    conn.change_property32(
        PropMode::REPLACE,
        window_id,
        net_wm_strut,
        AtomEnum::CARDINAL,
        &[0, 0, top, bottom],
    )?;

    conn.change_property32(
        PropMode::REPLACE,
        window_id,
        net_wm_strut_partial,
        AtomEnum::CARDINAL,
        &strut_partial,
    )?;
    Ok(())
}

/// Creates and maps the statusbar window using the X11 `override_redirect` attribute.
///
/// Sets `_NET_WM_WINDOW_TYPE` to `_NET_WM_WINDOW_TYPE_DOCK` and reserves screen space
/// using `_NET_WM_STRUT` and `_NET_WM_STRUT_PARTIAL`.
///
/// # Arguments
/// * `conn` - The X11 connection handle.
/// * `screen` - The root screen information.
/// * `rect` - The target geometry of the statusbar.
///
/// # Returns
/// The newly created window ID, or a [`StatusbarError`].
pub fn create_statusbar_window(
    conn: &impl Connection,
    screen: &Screen,
    rect: Rect,
) -> Result<u32, StatusbarError> {
    create_statusbar_window_with_color(conn, screen, rect, ColorScheme::default().bg)
}

/// Creates and maps the statusbar window with a specific background color.
pub fn create_statusbar_window_with_color(
    conn: &impl Connection,
    screen: &Screen,
    rect: Rect,
    _background_color: u32,
) -> Result<u32, StatusbarError> {
    let surface = crate::x11::WindowTransparencySurface {
        depth: screen.root_depth,
        visual_id: screen.root_visual,
        colormap: None,
        use_window_opacity: false,
        bg_alpha: 255,
    };
    create_statusbar_window_with_surface(conn, screen, rect, &surface, 1.0)
}

/// Creates and maps the statusbar window using the resolved visual and opacity settings.
pub fn create_statusbar_window_with_surface(
    conn: &impl Connection,
    screen: &Screen,
    rect: Rect,
    surface: &crate::x11::WindowTransparencySurface,
    opacity: f32,
) -> Result<u32, StatusbarError> {
    create_statusbar_window_with_surface_and_position(
        conn,
        screen,
        rect,
        surface,
        opacity,
        BarPosition::Top,
    )
}

/// Creates and maps the statusbar window using the resolved visual, opacity, and docked edge.
pub fn create_statusbar_window_with_surface_and_position(
    conn: &impl Connection,
    screen: &Screen,
    rect: Rect,
    surface: &crate::x11::WindowTransparencySurface,
    opacity: f32,
    position: BarPosition,
) -> Result<u32, StatusbarError> {
    let window_id = conn.generate_id()?;

    let mut aux = CreateWindowAux::new()
        .override_redirect(1) // Avoid WM window management interception
        .background_pixmap(x11rb::NONE)
        .event_mask(
            EventMask::EXPOSURE
                | EventMask::STRUCTURE_NOTIFY
                | EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE,
        );
    if let Some(cmap) = surface.colormap {
        aux = aux.border_pixel(0).colormap(cmap);
    }

    conn.create_window(
        surface.depth,
        window_id,
        screen.root,
        rect.x as i16,
        rect.y as i16,
        rect.width as u16,
        rect.height as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        surface.visual_id,
        &aux,
    )?;

    // 1. Set _NET_WM_WINDOW_TYPE = _NET_WM_WINDOW_TYPE_DOCK
    let net_wm_window_type = conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE")?
        .reply()?
        .atom;
    let net_wm_window_type_dock = conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE_DOCK")?
        .reply()?
        .atom;
    conn.change_property32(
        PropMode::REPLACE,
        window_id,
        net_wm_window_type,
        AtomEnum::ATOM,
        &[net_wm_window_type_dock],
    )?;

    // 2. Set _NET_WM_STRUT and _NET_WM_STRUT_PARTIAL
    set_statusbar_struts_for_position(
        conn,
        window_id,
        rect,
        position,
        screen.width_in_pixels,
        screen.height_in_pixels,
    )?;

    // 3. Apply compositor window opacity if configured for Window mode
    if surface.use_window_opacity {
        crate::x11::set_window_opacity(conn, window_id, opacity)?;
    }

    // 4. Map window
    conn.map_window(window_id)?;
    conn.flush()?;

    Ok(window_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ram_module_parsing() {
        let sample = "\
MemTotal:       16384000 kB
MemFree:         4096000 kB
MemAvailable:    8192000 kB
Buffers:          500000 kB
Cached:          2000000 kB
";
        let percent = RamModule::parse_meminfo(sample).unwrap();
        // (16384000 - 8192000) / 16384000 = 0.50 -> 50%
        assert_eq!(percent, 50);

        let invalid = "Invalid meminfo line\n";
        assert_eq!(RamModule::parse_meminfo(invalid), None);
    }

    #[test]
    fn test_cpu_module_parsing_and_delta() {
        let stat1 = "cpu  100 0 100 800 0 0 0 0 0 0\n";
        let (total1, idle1) = CpuModule::parse_cpu_times(stat1).unwrap();
        assert_eq!(total1, 1000);
        assert_eq!(idle1, 800);

        let stat2 = "cpu  150 0 150 900 0 0 0 0 0 0\n";
        let (total2, idle2) = CpuModule::parse_cpu_times(stat2).unwrap();
        assert_eq!(total2, 1200);
        assert_eq!(idle2, 900);

        let delta_total = total2 - total1; // 200
        let delta_idle = idle2 - idle1; // 100
        let usage = 100.0 * (delta_total - delta_idle) as f64 / delta_total as f64;
        assert_eq!(usage.round() as u32, 50);
    }

    #[test]
    fn test_workspace_and_layout_module_updates() {
        let mut ws = WorkspaceModule::new();
        assert!(ws.current_text().contains("[1]"));

        ws.set_workspace(3, &[1, 3]);
        assert!(ws.current_text().contains("[3]"));
        assert!(ws.current_text().contains("1:*"));

        let mut layout = LayoutModule::new();
        assert_eq!(layout.current_text(), "[]=");
        layout.set_layout("floating");
        assert_eq!(layout.current_text(), "><>");
        layout.set_layout("tabbed");
        assert_eq!(layout.current_text(), "[T]");
        layout.set_layout("grid");
        assert_eq!(layout.current_text(), "[G]");
        layout.set_layout("columns");
        assert_eq!(layout.current_text(), "|||");
        layout.set_layout("rows");
        assert_eq!(layout.current_text(), "===");
        layout.set_layout("[|||]");
        assert_eq!(layout.current_text(), "|||");
        layout.set_layout("[===]");
        assert_eq!(layout.current_text(), "===");
        layout.set_layout("M");
        assert_eq!(layout.current_text(), "[M]");
    }

    #[test]
    fn test_title_module_truncation() {
        let mut title = TitleModule::new();
        title.set_title("Short");
        assert_eq!(title.current_text(), "Short");

        let long = "A very long window title that exceeds the maximum statusbar length allowed in configuration";
        title.set_title(long);
        assert!(title.current_text().ends_with("..."));
        assert!(title.current_text().len() <= 50);
    }

    #[test]
    fn test_clock_module_format() {
        let mut clock = ClockModule::new();
        let _ = clock.update();
        let text = clock.current_text();
        // Format is DAY:DATE:TIME, e.g. "Tue:2026-09-29:04:18"
        let parts: Vec<&str> = text.split(':').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0].len(), 3); // 3-letter day
        assert_eq!(parts[1].len(), 10); // YYYY-MM-DD
    }

    #[test]
    fn test_ip_module() {
        let mut ip = IpModule::with_ip(Some("192.168.1.10".to_string()));
        assert_eq!(ip.name(), "ip");
        assert_eq!(ip.update_interval(), 3000);
        assert_eq!(ip.current_text(), "IP 192.168.1.10");

        ip.set_ip(None);
        // When custom_ip is None, update queries system or falls back
        let _ = ip.update();
        assert!(ip.current_text().starts_with("IP "));

        let ip_offline = IpModule::with_ip(Some("".to_string()));
        assert_eq!(ip_offline.current_text(), "IP Offline");
    }

    #[test]
    fn test_battery_module() {
        let temp_dir = std::env::temp_dir().join(format!("tilo_bat_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        let _ = std::fs::create_dir_all(&temp_dir);

        // When no path is provided
        let bat_na = BatteryModule::with_path(None);
        assert_eq!(bat_na.name(), "battery");
        assert_eq!(bat_na.update_interval(), 5000);
        assert_eq!(bat_na.current_text(), "BAT N/A");

        // Write fake capacity and status (Discharging)
        std::fs::write(temp_dir.join("capacity"), "75\n").unwrap();
        std::fs::write(temp_dir.join("status"), "Discharging\n").unwrap();
        let mut bat = BatteryModule::with_path(Some(temp_dir.clone()));
        assert_eq!(bat.current_text(), "BAT 75%");

        // Write fake capacity and status (Charging)
        std::fs::write(temp_dir.join("capacity"), "76\n").unwrap();
        std::fs::write(temp_dir.join("status"), "Charging\n").unwrap();
        let update_res = bat.update().unwrap();
        assert_eq!(update_res, ModuleUpdate::Changed("BAT 76% (+)".to_string()));
        assert_eq!(bat.current_text(), "BAT 76% (+)");

        // Invalid capacity
        std::fs::write(temp_dir.join("capacity"), "invalid\n").unwrap();
        let update_err = bat.update().unwrap();
        assert!(matches!(update_err, ModuleUpdate::Error(_)));
        assert_eq!(bat.current_text(), "BAT: ERR");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_statusbar_full_text() {
        let mut bar = Statusbar::default_with_window(12345, Rect::new(0, 0, 1920, 24));
        bar.set_title("Terminal");
        let full = bar.full_text();
        println!("Full statusbar text: {}", full);
        assert!(full.contains("[1]"));
        assert!(full.contains("[]="));
        assert!(full.contains("Terminal"));
        assert!(full.contains("IP"));
        assert!(full.contains("RAM"));
        assert!(full.contains("CPU"));
        assert!(full.contains("BAT"));
        assert!(full.contains(" | "));
        assert!(!full.contains("  |  "));

        bar.separator = " • ".to_string();
        let custom = bar.full_text();
        assert!(custom.contains(" • "));
    }

    #[test]
    fn test_volume_module_lifecycle_and_caching() {
        let mut vol = VolumeModule::new();
        assert_eq!(vol.name(), "volume");
        assert_eq!(vol.update_interval(), 2000);

        // Test explicit state updates
        let change1 = vol.set_state(Some(crate::audio::VolumeState::new(75, false)));
        assert_eq!(change1, ModuleUpdate::Changed("VOL 75%".to_string()));
        assert_eq!(vol.current_text(), "VOL 75%");

        // Unchanged state should return ModuleUpdate::Unchanged
        let change_same = vol.set_state(Some(crate::audio::VolumeState::new(75, false)));
        assert_eq!(change_same, ModuleUpdate::Unchanged);
        assert_eq!(vol.current_text(), "VOL 75%");

        // Muted state with volume > 0
        let change_mute = vol.set_state(Some(crate::audio::VolumeState::new(75, true)));
        assert_eq!(
            change_mute,
            ModuleUpdate::Changed("VOL 75% [MUTE]".to_string())
        );
        assert_eq!(vol.current_text(), "VOL 75% [MUTE]");

        // Muted state with volume == 0
        let change_mute_zero = vol.set_state(Some(crate::audio::VolumeState::new(0, true)));
        assert_eq!(
            change_mute_zero,
            ModuleUpdate::Changed("VOL MUTE".to_string())
        );
        assert_eq!(vol.current_text(), "VOL MUTE");

        // None state (audio offline/unavailable)
        let change_none = vol.set_state(None);
        assert_eq!(change_none, ModuleUpdate::Changed("VOL N/A".to_string()));
        assert_eq!(vol.current_text(), "VOL N/A");
    }

    #[test]
    fn test_bar_position_parse_and_rect_for_bounds() {
        assert_eq!(BarPosition::parse("top"), Some(BarPosition::Top));
        assert_eq!(BarPosition::parse("BOTTOM"), Some(BarPosition::Bottom));
        assert_eq!(BarPosition::parse(" Top "), Some(BarPosition::Top));
        assert_eq!(BarPosition::parse("left"), None);
        assert_eq!(BarPosition::parse("right"), None);
        assert_eq!(BarPosition::parse("center"), None);

        assert_eq!(
            BarPosition::Top.rect_for_bounds(1920, 100, 1920, 1080, 24),
            Rect::new(1920, 100, 1920, 24)
        );
        assert_eq!(
            BarPosition::Bottom.rect_for_bounds(1920, 100, 1920, 1080, 28),
            Rect::new(1920, 1152, 1920, 28)
        );
    }
}
