use crate::{
    render::{card_size, load_font_for_family, load_system_font, render_argb8888},
    state::{spawn_stdin_reader, OverlayPosition, OverlayState},
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};
use xcb::x;

fn compute_card_origin(
    pos: OverlayPosition,
    screen_w: u16,
    screen_h: u16,
    card_w: u16,
    card_h: u16,
) -> (i32, i32) {
    let margin = 24i32;
    let sw = screen_w as i32;
    let sh = screen_h as i32;
    let cw = card_w as i32;
    let ch = card_h as i32;

    let x = match pos {
        OverlayPosition::TopLeft | OverlayPosition::MidLeft | OverlayPosition::BottomLeft => margin,
        OverlayPosition::TopRight | OverlayPosition::MidRight | OverlayPosition::BottomRight => {
            (sw - cw - margin).max(0)
        }
    };

    let y = match pos {
        OverlayPosition::TopLeft | OverlayPosition::TopRight => margin,
        OverlayPosition::MidLeft | OverlayPosition::MidRight => ((sh - ch) / 2).max(0),
        OverlayPosition::BottomLeft | OverlayPosition::BottomRight => (sh - ch - margin).max(0),
    };

    (x, y)
}

fn find_transparent_visual(screen: &x::Screen) -> Option<x::Visualtype> {
    for depth in screen.allowed_depths() {
        if depth.depth() == 32 {
            for visual in depth.visuals() {
                if visual.class() == x::VisualClass::TrueColor {
                    return Some(*visual);
                }
            }
        }
    }
    None
}

fn set_gamescope_overlay(conn: &xcb::Connection, win: x::Window, atom: x::Atom, enabled: bool) {
    let val: u32 = if enabled { 1 } else { 0 };
    conn.send_request(&x::ChangeProperty {
        mode: x::PropMode::Replace,
        window: win,
        property: atom,
        r#type: x::ATOM_CARDINAL,
        data: &[val],
    });
    let _ = conn.flush();
}

pub fn run(is_gamescope: bool) {
    let extensions: &[xcb::Extension] = if is_gamescope {
        &[xcb::Extension::RandR]
    } else {
        &[xcb::Extension::Shape]
    };

    let (conn, screen_num) = xcb::Connection::connect_with_extensions(None, extensions, &[])
        .expect("X11 connection failed");

    let setup = conn.get_setup();
    let screen = setup.roots().nth(screen_num as usize).unwrap();
    let visual = find_transparent_visual(screen).expect("No 32-bit TrueColor visual");
    let visual_id = visual.visual_id();

    let colormap = conn.generate_id();
    conn.check_request(conn.send_request_checked(&x::CreateColormap {
        alloc: x::ColormapAlloc::None,
        mid: colormap,
        window: screen.root(),
        visual: visual_id,
    }))
    .expect("CreateColormap failed");

    let screen_w = screen.width_in_pixels();
    let screen_h = screen.height_in_pixels();
    let mut win_w: u16 = 260;
    let mut win_h: u16 = 104;
    let (win_x, win_y) = if is_gamescope {
        (0i16, 0i16)
    } else {
        (24i16, 24i16)
    };

    if is_gamescope {
        if let Ok(reply) = conn.wait_for_reply(conn.send_request(&xcb::randr::GetScreenResources {
            window: screen.root(),
        })) {
            for &crtc in reply.crtcs() {
                if let Ok(info) = conn.wait_for_reply(conn.send_request(&xcb::randr::GetCrtcInfo {
                    crtc,
                    config_timestamp: 0,
                })) {
                    win_w = win_w.max(info.width());
                    win_h = win_h.max(info.height());
                }
            }
        }
    }
    let win: x::Window = conn.generate_id();
    conn.check_request(conn.send_request_checked(&x::CreateWindow {
        depth: 32,
        wid: win,
        parent: screen.root(),
        x: win_x,
        y: win_y,
        width: win_w,
        height: win_h,
        border_width: 0,
        class: x::WindowClass::InputOutput,
        visual: visual_id,
        value_list: &[
            x::Cw::BackPixel(0),
            x::Cw::BorderPixel(0),
            x::Cw::OverrideRedirect(!is_gamescope),
            x::Cw::EventMask(x::EventMask::EXPOSURE | x::EventMask::STRUCTURE_NOTIFY),
            x::Cw::Colormap(colormap),
        ],
    }))
    .expect("CreateWindow failed");

    if !is_gamescope {
        conn.send_request(&xcb::shape::Rectangles {
            operation: xcb::shape::So::Set,
            destination_kind: xcb::shape::Sk::Input,
            ordering: x::ClipOrdering::Unsorted,
            destination_window: win,
            x_offset: 0,
            y_offset: 0,
            rectangles: &[],
        });
    }

    let gc: x::Gcontext = conn.generate_id();
    conn.check_request(conn.send_request_checked(&x::CreateGc {
        cid: gc,
        drawable: x::Drawable::Window(win),
        value_list: &[],
    }))
    .expect("CreateGc failed");

    let atom_overlay = if is_gamescope {
        conn.wait_for_reply(conn.send_request(&x::InternAtom {
            only_if_exists: false,
            name: b"GAMESCOPE_EXTERNAL_OVERLAY",
        }))
        .ok()
        .map(|r| r.atom())
    } else {
        None
    };

    conn.send_request(&x::MapWindow { window: win });
    let _ = conn.flush();
    let state = Arc::new(Mutex::new(OverlayState::default()));
    let should_exit = Arc::new(AtomicBool::new(false));
    let dirty = Arc::new(AtomicBool::new(true));

    let dirty_clone = Arc::clone(&dirty);
    spawn_stdin_reader(Arc::clone(&state), Arc::clone(&should_exit), move || {
        dirty_clone.store(true, Ordering::SeqCst);
    });

    let mut loaded_font_family: Option<String> = None;
    let mut font = load_system_font();
    let mut last_peer_count = usize::MAX;
    let mut last_card_size = (0u16, 0u16);
    let mut last_position = OverlayPosition::TopLeft;

    loop {
        if should_exit.load(Ordering::SeqCst) {
            break;
        }

        while let Ok(Some(ev)) = conn.poll_for_event() {
            match ev {
                xcb::Event::X(x::Event::Expose(_)) => {
                    dirty.store(true, Ordering::SeqCst);
                }
                xcb::Event::X(x::Event::ConfigureNotify(cfg)) => {
                    if is_gamescope && (cfg.width() != win_w || cfg.height() != win_h) {
                        win_w = cfg.width();
                        win_h = cfg.height();
                        dirty.store(true, Ordering::SeqCst);
                    }
                }
                _ => {}
            }
        }

        let current_state = state.lock().unwrap().clone();

        if current_state.theme.font_family != loaded_font_family {
            loaded_font_family = current_state.theme.font_family.clone();
            font = load_font_for_family(loaded_font_family.as_deref());
            dirty.store(true, Ordering::SeqCst);
        }

        if current_state.peers.len() != last_peer_count {
            last_peer_count = current_state.peers.len();
            dirty.store(true, Ordering::SeqCst);

            if let Some(atom) = atom_overlay {
                set_gamescope_overlay(&conn, win, atom, !current_state.peers.is_empty());
            }
        }

        let (cw_u32, ch_u32) = card_size(&current_state);
        let cw = cw_u32 as u16;
        let ch = ch_u32 as u16;
        let pos = current_state.config.position;

        if (cw, ch) != last_card_size || pos != last_position {
            last_card_size = (cw, ch);
            last_position = pos;
            dirty.store(true, Ordering::SeqCst);

            if !is_gamescope {
                win_w = cw;
                win_h = ch;
                let (nx, ny) = compute_card_origin(pos, screen_w, screen_h, cw, ch);
                conn.send_request(&x::ConfigureWindow {
                    window: win,
                    value_list: &[
                        x::ConfigWindow::X(nx),
                        x::ConfigWindow::Y(ny),
                        x::ConfigWindow::Width(win_w as u32),
                        x::ConfigWindow::Height(win_h as u32),
                    ],
                });
            }
        }

        if dirty.swap(false, Ordering::SeqCst) {
            let mut pixels = vec![0u8; (win_w as usize) * (win_h as usize) * 4];
            let (ox, oy) = if is_gamescope {
                let (gx, gy) = compute_card_origin(pos, win_w, win_h, cw, ch);
                (gx as f32, gy as f32)
            } else {
                (0.0, 0.0)
            };
            render_argb8888(
                &mut pixels,
                win_w as u32,
                win_h as u32,
                ox,
                oy,
                1.0,
                &current_state,
                font.as_ref(),
            );
            conn.send_request(&x::PutImage {
                format: x::ImageFormat::ZPixmap,
                drawable: x::Drawable::Window(win),
                gc,
                width: win_w,
                height: win_h,
                dst_x: 0,
                dst_y: 0,
                left_pad: 0,
                depth: 32,
                data: &pixels,
            });
            let _ = conn.flush();
        }

        thread::sleep(Duration::from_millis(33));
    }
}
