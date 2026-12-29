mod render;
mod state;
mod wayland;
mod xcb_backend;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let backend = args
        .windows(2)
        .find(|w| w[0] == "--backend")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| {
            if std::env::var("GAMESCOPE_WAYLAND_DISPLAY").is_ok() {
                "gamescope".to_string()
            } else if std::env::var("WAYLAND_DISPLAY").is_ok() {
                "wayland".to_string()
            } else {
                "x11".to_string()
            }
        });

    match backend.as_str() {
        "gamescope" => xcb_backend::run(true),
        "x11" => xcb_backend::run(false),
        _ => wayland::run(),
    }
}
