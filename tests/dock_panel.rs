use std::process::{Child, Command};
use tilo::config::Config;
use tilo::layout::{calculate_layout, LayoutConfig, LayoutType, Rect};
use tilo::monitor::Monitor;
use tilo::wm::WindowManager;
use tilo::x11::dock::{
    compute_monitor_usable_rect, compute_root_workarea, parse_strut_legacy, parse_strut_partial,
    DockStrut, DockWindow, StrutEdge,
};
use tilo::x11::X11Context;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt, CreateWindowAux, EventMask, MapState, PropMode,
    StackMode, Window, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

struct XephyrServer {
    child: Child,
    display: String,
}

impl XephyrServer {
    fn start(display_num: u32) -> Option<Self> {
        let display = format!(":{}", display_num);
        let child = Command::new("Xephyr")
            .arg(&display)
            .arg("-screen")
            .arg("1000x800")
            .arg("-ac")
            .arg("-br")
            .arg("-noreset")
            .spawn()
            .ok()?;

        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if X11Context::connect_to(Some(&display)).is_ok() {
                return Some(Self { child, display });
            }
        }

        let mut s = Self { child, display };
        s.kill();
        None
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for XephyrServer {
    fn drop(&mut self) {
        self.kill();
    }
}

fn has_xephyr() -> bool {
    Command::new("which")
        .arg("Xephyr")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn create_window(
    conn: &impl Connection,
    root: Window,
    x: i16,
    y: i16,
    w: u16,
    h: u16,
    override_redirect: bool,
) -> Window {
    let win = conn.generate_id().unwrap();
    let mut aux = CreateWindowAux::new()
        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE)
        .background_pixel(0x223344);
    if override_redirect {
        aux = aux.override_redirect(1);
    }
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        win,
        root,
        x,
        y,
        w,
        h,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &aux,
    )
    .unwrap();
    conn.sync().unwrap();
    win
}

fn set_window_types(conn: &impl Connection, win: Window, types: &[u32]) {
    let atom = conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    conn.change_property32(PropMode::REPLACE, win, atom, AtomEnum::ATOM, types)
        .unwrap();
    conn.sync().unwrap();
}

fn set_strut_partial(conn: &impl Connection, win: Window, values: &[u32; 12]) {
    let atom = conn
        .intern_atom(false, b"_NET_WM_STRUT_PARTIAL")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    conn.change_property32(PropMode::REPLACE, win, atom, AtomEnum::CARDINAL, values)
        .unwrap();
    conn.sync().unwrap();
}

fn set_strut_legacy(conn: &impl Connection, win: Window, values: &[u32; 4]) {
    let atom = conn
        .intern_atom(false, b"_NET_WM_STRUT")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    conn.change_property32(PropMode::REPLACE, win, atom, AtomEnum::CARDINAL, values)
        .unwrap();
    conn.sync().unwrap();
}

fn read_net_workarea_first(conn: &impl Connection, root: Window, wm: &WindowManager) -> Rect {
    let prop = conn
        .get_property(
            false,
            root,
            wm.ewmh_atoms.net_workarea,
            AtomEnum::CARDINAL,
            0,
            36,
        )
        .unwrap()
        .reply()
        .unwrap();
    let vals: Vec<u32> = prop.value32().unwrap().collect();
    assert_eq!(vals.len(), 36, "_NET_WORKAREA must contain 9 desktop rects");
    for chunk in vals.as_chunks::<4>().0 {
        assert_eq!(chunk, &vals[..4]);
    }
    Rect::new(vals[0] as i32, vals[1] as i32, vals[2], vals[3])
}

#[test]
fn test_dock_detection_exclusion_and_geometry_preservation_in_xephyr() {
    if !has_xephyr() {
        return;
    }

    let Some(server) = XephyrServer::start(240) else {
        return;
    };
    let wm_ctx = X11Context::connect_to(Some(&server.display)).unwrap();
    assert!(wm_ctx.become_wm().is_ok());

    let cfg = Config {
        statusbar: false,
        ..Default::default()
    };
    let mut wm = WindowManager::new_with_config(wm_ctx, cfg).unwrap();
    let root = wm.context.root_window;

    let (client_conn, _) = x11rb::connect(Some(&server.display)).unwrap();
    let normal_type = client_conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE_NORMAL")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let dock_type = wm.ewmh_atoms.net_wm_window_type_dock;

    // Dock window declaring multiple types including _NET_WM_WINDOW_TYPE_DOCK
    let dock = create_window(&client_conn, root, 0, 0, 1000, 32, false);
    set_window_types(&client_conn, dock, &[normal_type, dock_type]);
    set_strut_partial(&client_conn, dock, &[0, 0, 32, 0, 0, 0, 0, 0, 0, 999, 0, 0]);
    client_conn.map_window(dock).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    assert!(wm.dock_state.contains(dock));
    assert!(!wm.client_state.contains(dock));
    assert!(wm.workspace_manager.find_workspace_for(dock).is_none());
    assert_eq!(
        tilo::ewmh::get_net_client_list(&client_conn, root, &wm.ewmh_atoms).unwrap(),
        Vec::<Window>::new()
    );
    assert_eq!(
        tilo::ewmh::get_net_active_window(&client_conn, root, &wm.ewmh_atoms).unwrap(),
        None
    );

    // Map a normal application window
    let app = create_window(&client_conn, root, 0, 0, 300, 300, false);
    client_conn.map_window(app).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    assert!(wm.client_state.contains(app));
    assert_eq!(wm.focused_window(), Some(app));
    assert_eq!(
        tilo::ewmh::get_net_client_list(&client_conn, root, &wm.ewmh_atoms).unwrap(),
        vec![app]
    );
    assert_eq!(
        tilo::ewmh::get_net_active_window(&client_conn, root, &wm.ewmh_atoms).unwrap(),
        Some(app)
    );

    // Verify dock kept its geometry and border_width == 0
    let dock_geom = client_conn.get_geometry(dock).unwrap().reply().unwrap();
    assert_eq!(
        (
            dock_geom.x,
            dock_geom.y,
            dock_geom.width,
            dock_geom.height,
            dock_geom.border_width
        ),
        (0, 0, 1000, 32, 0)
    );

    // Verify _NET_WORKAREA and tiled app geometry respect the 32px top dock
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 32, 1000, 768)
    );
    let app_geom = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert!(
        i32::from(app_geom.y) >= 32,
        "Tiled client y={} must be >= 32",
        app_geom.y
    );

    // Verify ConfigureRequest from dock preserves requested geometry and stacking
    client_conn
        .configure_window(
            dock,
            &ConfigureWindowAux::new()
                .x(100)
                .y(0)
                .width(800)
                .height(32)
                .stack_mode(StackMode::ABOVE),
        )
        .unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    let dock_geom_after = client_conn.get_geometry(dock).unwrap().reply().unwrap();
    assert_eq!(
        (
            dock_geom_after.x,
            dock_geom_after.y,
            dock_geom_after.width,
            dock_geom_after.height
        ),
        (100, 0, 800, 32)
    );
    let tree = client_conn.query_tree(root).unwrap().reply().unwrap();
    let dock_pos = tree.children.iter().position(|&w| w == dock).unwrap();
    let app_pos = tree.children.iter().position(|&w| w == app).unwrap();
    assert!(
        dock_pos > app_pos,
        "Dock StackMode::ABOVE must be preserved"
    );
}

#[test]
fn test_dock_all_edges_partial_struts_and_legacy_fallback_in_xephyr() {
    if !has_xephyr() {
        return;
    }

    let Some(server) = XephyrServer::start(241) else {
        return;
    };
    let wm_ctx = X11Context::connect_to(Some(&server.display)).unwrap();
    assert!(wm_ctx.become_wm().is_ok());

    let cfg = Config {
        statusbar: false,
        outer_gap: 0,
        inner_gap: 0,
        border_width: 0,
        ..Default::default()
    };
    let mut wm = WindowManager::new_with_config(wm_ctx, cfg).unwrap();
    let root = wm.context.root_window;

    let (client_conn, _) = x11rb::connect(Some(&server.display)).unwrap();
    let dock_type = wm.ewmh_atoms.net_wm_window_type_dock;

    let app = create_window(&client_conn, root, 0, 0, 200, 200, false);
    client_conn.map_window(app).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    // Test each edge with partial strut
    let edge_cases: [(&str, [u32; 12], Rect); 4] = [
        (
            "left",
            [48, 0, 0, 0, 100, 699, 0, 0, 0, 0, 0, 0],
            Rect::new(48, 0, 952, 800),
        ),
        (
            "right",
            [0, 64, 0, 0, 0, 0, 50, 749, 0, 0, 0, 0],
            Rect::new(0, 0, 936, 800),
        ),
        (
            "top",
            [0, 0, 30, 0, 0, 0, 0, 0, 200, 799, 0, 0],
            Rect::new(0, 30, 1000, 770),
        ),
        (
            "bottom",
            [0, 0, 0, 44, 0, 0, 0, 0, 0, 0, 100, 899],
            Rect::new(0, 0, 1000, 756),
        ),
    ];

    for (name, strut, expected_rect) in edge_cases {
        let dock = create_window(&client_conn, root, 0, 0, 50, 50, false);
        set_window_types(&client_conn, dock, &[dock_type]);
        set_strut_partial(&client_conn, dock, &strut);
        client_conn.map_window(dock).unwrap();
        client_conn.sync().unwrap();
        wm.process_pending_events().unwrap();

        assert_eq!(
            read_net_workarea_first(&client_conn, root, &wm),
            expected_rect,
            "workarea mismatch for {name} edge"
        );
        let app_geom = client_conn.get_geometry(app).unwrap().reply().unwrap();
        assert_eq!(
            Rect::new(
                i32::from(app_geom.x),
                i32::from(app_geom.y),
                u32::from(app_geom.width),
                u32::from(app_geom.height)
            ),
            expected_rect,
            "tiled client geometry mismatch for {name} edge"
        );

        client_conn.destroy_window(dock).unwrap();
        client_conn.sync().unwrap();
        wm.process_pending_events().unwrap();
    }

    // Legacy _NET_WM_STRUT fallback when _NET_WM_STRUT_PARTIAL is missing
    let dock_legacy = create_window(&client_conn, root, 0, 0, 1000, 28, false);
    set_window_types(&client_conn, dock_legacy, &[dock_type]);
    set_strut_legacy(&client_conn, dock_legacy, &[0, 0, 28, 0]);
    client_conn.map_window(dock_legacy).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 28, 1000, 772)
    );

    // Malformed _NET_WM_STRUT_PARTIAL (wrong type ATOM + wrong length + inverted range) falls back to legacy
    client_conn
        .change_property32(
            PropMode::REPLACE,
            dock_legacy,
            wm.ewmh_atoms.net_wm_strut_partial,
            AtomEnum::ATOM,
            &[0, 0, 99, 0, 0, 0, 0, 0, 0, 999, 0, 0],
        )
        .unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 28, 1000, 772)
    );

    // Inverted range partial strut falls back to legacy
    set_strut_partial(
        &client_conn,
        dock_legacy,
        &[0, 0, 75, 0, 0, 0, 0, 0, 800, 100, 0, 0],
    );
    wm.process_pending_events().unwrap();
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 28, 1000, 772)
    );

    // Malformed legacy strut as well -> zero reservation without crashing or corrupting geometry
    client_conn
        .change_property32(
            PropMode::REPLACE,
            dock_legacy,
            wm.ewmh_atoms.net_wm_strut,
            AtomEnum::CARDINAL,
            &[0, 0, u32::MAX, 0],
        )
        .unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 0, 1000, 800)
    );
    let app_geom = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert_eq!(
        (app_geom.x, app_geom.y, app_geom.width, app_geom.height),
        (0, 0, 1000, 800)
    );
}

#[test]
fn test_multiple_panels_and_override_redirect_dock_in_xephyr() {
    if !has_xephyr() {
        return;
    }

    let Some(server) = XephyrServer::start(242) else {
        return;
    };
    let wm_ctx = X11Context::connect_to(Some(&server.display)).unwrap();
    assert!(wm_ctx.become_wm().is_ok());

    let cfg = Config {
        statusbar: false,
        outer_gap: 0,
        inner_gap: 0,
        border_width: 0,
        ..Default::default()
    };
    let mut wm = WindowManager::new_with_config(wm_ctx, cfg).unwrap();
    let root = wm.context.root_window;

    let (client_conn, _) = x11rb::connect(Some(&server.display)).unwrap();
    let dock_type = wm.ewmh_atoms.net_wm_window_type_dock;

    let top_dock = create_window(&client_conn, root, 0, 0, 1000, 32, false);
    set_window_types(&client_conn, top_dock, &[dock_type]);
    set_strut_partial(
        &client_conn,
        top_dock,
        &[0, 0, 32, 0, 0, 0, 0, 0, 0, 999, 0, 0],
    );
    client_conn.map_window(top_dock).unwrap();

    let bottom_dock = create_window(&client_conn, root, 0, 760, 1000, 40, false);
    set_window_types(&client_conn, bottom_dock, &[dock_type]);
    set_strut_partial(
        &client_conn,
        bottom_dock,
        &[0, 0, 0, 40, 0, 0, 0, 0, 0, 0, 0, 999],
    );
    client_conn.map_window(bottom_dock).unwrap();

    let left_dock = create_window(&client_conn, root, 0, 32, 48, 728, false);
    set_window_types(&client_conn, left_dock, &[dock_type]);
    set_strut_partial(
        &client_conn,
        left_dock,
        &[48, 0, 0, 0, 32, 759, 0, 0, 0, 0, 0, 0],
    );
    client_conn.map_window(left_dock).unwrap();

    // Also verify an external override_redirect dock on the right edge
    let right_or_dock = create_window(&client_conn, root, 972, 0, 28, 800, true);
    set_window_types(&client_conn, right_or_dock, &[dock_type]);
    set_strut_partial(
        &client_conn,
        right_or_dock,
        &[0, 28, 0, 0, 0, 0, 0, 799, 0, 0, 0, 0],
    );
    client_conn.map_window(right_or_dock).unwrap();

    let app = create_window(&client_conn, root, 0, 0, 200, 200, false);
    client_conn.map_window(app).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    let expected = Rect::new(48, 32, 924, 728);
    assert_eq!(read_net_workarea_first(&client_conn, root, &wm), expected);
    let app_geom = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert_eq!(
        Rect::new(
            i32::from(app_geom.x),
            i32::from(app_geom.y),
            u32::from(app_geom.width),
            u32::from(app_geom.height)
        ),
        expected
    );
}

#[test]
fn test_dock_runtime_updates_unmap_destroy_and_noop_retile_in_xephyr() {
    if !has_xephyr() {
        return;
    }

    let Some(server) = XephyrServer::start(243) else {
        return;
    };
    let wm_ctx = X11Context::connect_to(Some(&server.display)).unwrap();
    assert!(wm_ctx.become_wm().is_ok());

    let cfg = Config {
        statusbar: false,
        outer_gap: 0,
        inner_gap: 0,
        border_width: 0,
        ..Default::default()
    };
    let mut wm = WindowManager::new_with_config(wm_ctx, cfg).unwrap();
    let root = wm.context.root_window;

    let (client_conn, _) = x11rb::connect(Some(&server.display)).unwrap();
    let dock_type = wm.ewmh_atoms.net_wm_window_type_dock;
    let normal_type = client_conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE_NORMAL")
        .unwrap()
        .reply()
        .unwrap()
        .atom;

    let dock = create_window(&client_conn, root, 0, 0, 1000, 24, false);
    set_window_types(&client_conn, dock, &[dock_type]);
    set_strut_partial(&client_conn, dock, &[0, 0, 24, 0, 0, 0, 0, 0, 0, 999, 0, 0]);
    client_conn.map_window(dock).unwrap();

    let app = create_window(&client_conn, root, 0, 0, 200, 200, false);
    client_conn.map_window(app).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 24, 1000, 776)
    );

    // 1. Runtime strut update via PropertyNotify
    set_strut_partial(&client_conn, dock, &[0, 0, 60, 0, 0, 0, 0, 0, 0, 999, 0, 0]);
    wm.process_pending_events().unwrap();
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 60, 1000, 740)
    );
    let g1 = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert_eq!((g1.y, g1.height), (60, 740));

    // 2. Identical reservation -> no-op (sync_workareas_and_retile returns false)
    assert!(!wm.sync_workareas_and_retile(false).unwrap());

    // 3. Unmap dock -> releases reservation
    client_conn.unmap_window(dock).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();
    assert!(!wm.dock_state.contains(dock));
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 0, 1000, 800)
    );
    let g2 = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert_eq!((g2.y, g2.height), (0, 800));

    // 4. Remap dock -> restores reservation
    client_conn.map_window(dock).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();
    assert!(wm.dock_state.contains(dock));
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 60, 1000, 740)
    );

    // 5. Dynamic _NET_WM_WINDOW_TYPE transition: dock -> normal -> dock
    set_window_types(&client_conn, dock, &[normal_type]);
    wm.process_pending_events().unwrap();
    assert!(!wm.dock_state.contains(dock));
    assert!(wm.client_state.contains(dock));
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 0, 1000, 800)
    );

    set_window_types(&client_conn, dock, &[dock_type]);
    wm.process_pending_events().unwrap();
    assert!(wm.dock_state.contains(dock));
    assert!(!wm.client_state.contains(dock));
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 60, 1000, 740)
    );

    // 6. Destroy dock -> releases reservation cleanly
    client_conn.destroy_window(dock).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();
    assert!(!wm.dock_state.contains(dock));
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 0, 1000, 800)
    );
    let g3 = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert_eq!((g3.y, g3.height), (0, 800));
}

#[test]
fn test_dock_interaction_with_statusbar_false_and_bar_toggling_in_xephyr() {
    if !has_xephyr() {
        return;
    }

    let Some(server) = XephyrServer::start(244) else {
        return;
    };
    let wm_ctx = X11Context::connect_to(Some(&server.display)).unwrap();
    assert!(wm_ctx.become_wm().is_ok());

    let mut cfg = Config {
        statusbar: false,
        outer_gap: 0,
        inner_gap: 0,
        border_width: 0,
        ..Default::default()
    };
    let mut wm = WindowManager::new_with_config(wm_ctx, cfg.clone()).unwrap();
    let root = wm.context.root_window;

    let (client_conn, _) = x11rb::connect(Some(&server.display)).unwrap();
    let dock_type = wm.ewmh_atoms.net_wm_window_type_dock;

    // External bottom dock active while statusbar=false
    let bottom_dock = create_window(&client_conn, root, 0, 760, 1000, 40, false);
    set_window_types(&client_conn, bottom_dock, &[dock_type]);
    set_strut_partial(
        &client_conn,
        bottom_dock,
        &[0, 0, 0, 40, 0, 0, 0, 0, 0, 0, 0, 999],
    );
    client_conn.map_window(bottom_dock).unwrap();

    let app = create_window(&client_conn, root, 0, 0, 200, 200, false);
    client_conn.map_window(app).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 0, 1000, 760)
    );
    let g1 = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert_eq!((g1.y, g1.height), (0, 760));

    // Enable built-in statusbar (24px top): composes cleanly with external bottom dock (40px)
    wm.enable_statusbar(24).unwrap();
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 24, 1000, 736)
    );
    let g2 = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert_eq!((g2.y, g2.height), (24, 736));

    // Add an overlapping external top dock (36px): must NOT double-count 24 + 36
    let top_dock = create_window(&client_conn, root, 0, 0, 1000, 36, false);
    set_window_types(&client_conn, top_dock, &[dock_type]);
    set_strut_partial(
        &client_conn,
        top_dock,
        &[0, 0, 36, 0, 0, 0, 0, 0, 0, 999, 0, 0],
    );
    client_conn.map_window(top_dock).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 36, 1000, 724)
    );

    // Disable built-in statusbar via config reload -> only built-in bar released, external docks remain!
    cfg.statusbar = false;
    wm.apply_config(cfg.clone()).unwrap();
    assert!(wm.statusbar.is_none());
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 36, 1000, 724)
    );

    // Destroy top dock -> bottom dock still reserves 40px
    client_conn.destroy_window(top_dock).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 0, 1000, 760)
    );

    // Re-enable built-in statusbar via config reload -> composes with bottom dock again
    cfg.statusbar = true;
    wm.apply_config(cfg).unwrap();
    assert!(wm.statusbar.is_some());
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 24, 1000, 736)
    );
    let g3 = client_conn.get_geometry(app).unwrap().reply().unwrap();
    assert_eq!((g3.y, g3.height), (24, 736));
}

#[test]
fn test_dock_multi_monitor_reservations_and_graceful_shutdown_in_xephyr() {
    if !has_xephyr() {
        return;
    }

    let Some(server) = XephyrServer::start(245) else {
        return;
    };
    let wm_ctx = X11Context::connect_to(Some(&server.display)).unwrap();
    assert!(wm_ctx.become_wm().is_ok());

    let cfg = Config {
        statusbar: false,
        outer_gap: 0,
        inner_gap: 0,
        border_width: 0,
        ..Default::default()
    };
    let mut wm = WindowManager::new_with_config(wm_ctx, cfg).unwrap();
    let root = wm.context.root_window;

    // Simulate two side-by-side monitors inside the 1000x800 Xephyr screen
    let mon0 = Monitor::new(0, 0, 0, 500, 800, 1, true);
    let mon1 = Monitor::new(1, 500, 0, 500, 800, 10, false);
    wm.monitor_manager
        .reconcile_monitors(vec![mon0.clone(), mon1.clone()]);
    wm.workspace_manager.get_or_create(10);

    let (client_conn, _) = x11rb::connect(Some(&server.display)).unwrap();
    let dock_type = wm.ewmh_atoms.net_wm_window_type_dock;

    // Dock 0 on monitor 0 top (40px), Dock 1 on monitor 1 bottom (50px)
    let dock0 = create_window(&client_conn, root, 0, 0, 500, 40, false);
    set_window_types(&client_conn, dock0, &[dock_type]);
    set_strut_partial(
        &client_conn,
        dock0,
        &[0, 0, 40, 0, 0, 0, 0, 0, 0, 499, 0, 0],
    );
    client_conn.map_window(dock0).unwrap();

    let dock1 = create_window(&client_conn, root, 500, 750, 500, 50, false);
    set_window_types(&client_conn, dock1, &[dock_type]);
    set_strut_partial(
        &client_conn,
        dock1,
        &[0, 0, 0, 50, 0, 0, 0, 0, 0, 0, 500, 999],
    );
    client_conn.map_window(dock1).unwrap();

    let app0 = create_window(&client_conn, root, 0, 0, 200, 200, false);
    client_conn.map_window(app0).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    // Switch active monitor to monitor 1 and open app1 on workspace 10
    wm.activate_monitor(1).unwrap();
    let app1 = create_window(&client_conn, root, 500, 0, 200, 200, false);
    client_conn.map_window(app1).unwrap();
    client_conn.sync().unwrap();
    wm.process_pending_events().unwrap();

    let g0 = client_conn.get_geometry(app0).unwrap().reply().unwrap();
    let g1 = client_conn.get_geometry(app1).unwrap().reply().unwrap();
    assert_eq!((g0.x, g0.y, g0.width, g0.height), (0, 40, 500, 760));
    assert_eq!((g1.x, g1.y, g1.width, g1.height), (500, 0, 500, 750));

    // Graceful shutdown must NOT destroy or unmap external docks
    wm.perform_graceful_shutdown().unwrap();
    let d0_attrs = client_conn
        .get_window_attributes(dock0)
        .unwrap()
        .reply()
        .unwrap();
    let d1_attrs = client_conn
        .get_window_attributes(dock1)
        .unwrap()
        .reply()
        .unwrap();
    assert_ne!(d0_attrs.map_state, MapState::UNMAPPED);
    assert_ne!(d1_attrs.map_state, MapState::UNMAPPED);
}

#[test]
fn test_pre_existing_dock_adopted_by_manage_existing_windows_in_xephyr() {
    if !has_xephyr() {
        return;
    }

    let Some(server) = XephyrServer::start(246) else {
        return;
    };
    let (client_conn, screen_num) = x11rb::connect(Some(&server.display)).unwrap();
    let root = client_conn.setup().roots[screen_num].root;
    let dock_type = client_conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE_DOCK")
        .unwrap()
        .reply()
        .unwrap()
        .atom;

    let pre_dock = create_window(&client_conn, root, 0, 0, 1000, 34, false);
    set_window_types(&client_conn, pre_dock, &[dock_type]);
    set_strut_partial(
        &client_conn,
        pre_dock,
        &[0, 0, 34, 0, 0, 0, 0, 0, 0, 999, 0, 0],
    );
    client_conn.map_window(pre_dock).unwrap();

    let pre_app = create_window(&client_conn, root, 0, 0, 400, 400, false);
    client_conn.map_window(pre_app).unwrap();
    client_conn.sync().unwrap();

    let wm_ctx = X11Context::connect_to(Some(&server.display)).unwrap();
    assert!(wm_ctx.become_wm().is_ok());

    let cfg = Config {
        statusbar: false,
        outer_gap: 0,
        inner_gap: 0,
        border_width: 0,
        ..Default::default()
    };
    let mut wm = WindowManager::new_with_config(wm_ctx, cfg).unwrap();

    wm.manage_existing_windows().unwrap();

    assert!(wm.dock_state.contains(pre_dock));
    assert!(!wm.client_state.contains(pre_dock));
    assert!(wm.client_state.contains(pre_app));
    assert_eq!(
        read_net_workarea_first(&client_conn, root, &wm),
        Rect::new(0, 34, 1000, 766)
    );
    let app_geom = client_conn.get_geometry(pre_app).unwrap().reply().unwrap();
    assert_eq!(
        (app_geom.x, app_geom.y, app_geom.width, app_geom.height),
        (0, 34, 1000, 766)
    );
}

#[test]
fn test_dock_workarea_and_tiling_geometry_headless() {
    let cardinal: u32 = AtomEnum::CARDINAL.into();
    let layout_cfg = LayoutConfig {
        master_ratio: 0.5,
        inner_gap: 0,
        outer_gap: 0,
        border_width: 0,
    };

    // 1. All four edges with partial struts + tiled client geometries across layouts
    let mon = Monitor::new_primary(0, 0, 0, 1920, 1080);
    let top = DockWindow {
        window: 1,
        rect: Rect::new(0, 0, 1920, 32),
        strut: parse_strut_partial(cardinal, 32, 0, &[0, 0, 32, 0, 0, 0, 0, 0, 0, 1919, 0, 0])
            .unwrap(),
        override_redirect: false,
    };
    let bottom = DockWindow {
        window: 2,
        rect: Rect::new(200, 1040, 1520, 40),
        strut: parse_strut_partial(cardinal, 32, 0, &[0, 0, 0, 40, 0, 0, 0, 0, 0, 0, 200, 1719])
            .unwrap(),
        override_redirect: false,
    };
    let left = DockWindow {
        window: 3,
        rect: Rect::new(0, 32, 48, 1008),
        strut: parse_strut_partial(cardinal, 32, 0, &[48, 0, 0, 0, 32, 1039, 0, 0, 0, 0, 0, 0])
            .unwrap(),
        override_redirect: false,
    };
    let right = DockWindow {
        window: 4,
        rect: Rect::new(1860, 0, 60, 1080),
        strut: parse_strut_legacy(cardinal, 32, 0, &[0, 60, 0, 0]).unwrap(),
        override_redirect: false,
    };

    let docks = [top.clone(), bottom.clone(), left.clone(), right.clone()];
    let usable = compute_monitor_usable_rect(&mon, None, docks.iter(), 1920, 1080);
    assert_eq!(usable, Rect::new(48, 32, 1812, 1008));
    assert_eq!(compute_root_workarea(&[usable], 1920, 1080), usable);

    let tiled_ms = calculate_layout(LayoutType::MasterStack, &[101, 102], &usable, &layout_cfg);
    assert_eq!(tiled_ms[0], Rect::new(48, 32, 906, 1008));
    assert_eq!(tiled_ms[1], Rect::new(954, 32, 906, 1008));

    let tiled_bsp = calculate_layout(LayoutType::Bsp, &[101, 102], &usable, &layout_cfg);
    for r in &tiled_bsp {
        assert!(r.x >= 48 && r.y >= 32);
        assert!(r.x + r.width as i32 <= 1860);
        assert!(r.y + r.height as i32 <= 1040);
    }

    // 2. Built-in statusbar composition: no double counting + disabling bar preserves external docks
    let bar_rect = Some(Rect::new(0, 0, 1920, 24));
    let composed_overlapping = compute_monitor_usable_rect(
        &mon,
        bar_rect,
        [top.clone(), bottom.clone()].iter(),
        1920,
        1080,
    );
    assert_eq!(composed_overlapping, Rect::new(0, 32, 1920, 1008));

    let composed_bar_and_bottom =
        compute_monitor_usable_rect(&mon, bar_rect, [bottom.clone()].iter(), 1920, 1080);
    assert_eq!(composed_bar_and_bottom, Rect::new(0, 24, 1920, 1016));

    let released_bar_kept_bottom =
        compute_monitor_usable_rect(&mon, None, [bottom.clone()].iter(), 1920, 1080);
    assert_eq!(released_bar_kept_bottom, Rect::new(0, 0, 1920, 1040));

    // 3. Multi-monitor isolation and clamping
    let m0 = Monitor::new(0, 0, 0, 1920, 1080, 1, true);
    let m1 = Monitor::new(1, 1920, 0, 1920, 1080, 10, false);
    let m1_dock = DockWindow {
        window: 5,
        rect: Rect::new(1920, 1040, 1920, 40),
        strut: DockStrut {
            bottom: StrutEdge {
                thickness: 40,
                range: Some((1920, 3839)),
            },
            ..Default::default()
        },
        override_redirect: false,
    };
    let u0 =
        compute_monitor_usable_rect(&m0, None, [top.clone(), m1_dock.clone()].iter(), 3840, 1080);
    let u1 = compute_monitor_usable_rect(&m1, None, [top, m1_dock].iter(), 3840, 1080);
    assert_eq!(u0, Rect::new(0, 32, 1920, 1048));
    assert_eq!(u1, Rect::new(1920, 0, 1920, 1040));

    // 4. Malformed partial/legacy properties produce None
    assert!(parse_strut_partial(AtomEnum::WINDOW.into(), 32, 0, &[0; 12]).is_none());
    assert!(parse_strut_partial(cardinal, 32, 0, &[0, 0, 30, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_none());
    assert!(parse_strut_legacy(cardinal, 16, 0, &[0, 0, 30, 0]).is_none());
}
