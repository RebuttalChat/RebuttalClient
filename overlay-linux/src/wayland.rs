use crate::{
    render::{card_size, load_font_for_family, load_system_font, render_argb8888},
    state::{spawn_stdin_reader, OverlayPosition, OverlayState},
};

fn anchor_and_margin(pos: OverlayPosition) -> (Anchor, (i32, i32, i32, i32)) {
    match pos {
        OverlayPosition::TopLeft => (Anchor::TOP | Anchor::LEFT, (24, 0, 0, 24)),
        OverlayPosition::MidLeft => (Anchor::LEFT, (0, 0, 0, 24)),
        OverlayPosition::BottomLeft => (Anchor::BOTTOM | Anchor::LEFT, (0, 0, 24, 24)),
        OverlayPosition::TopRight => (Anchor::TOP | Anchor::RIGHT, (24, 24, 0, 0)),
        OverlayPosition::MidRight => (Anchor::RIGHT, (0, 24, 0, 0)),
        OverlayPosition::BottomRight => (Anchor::BOTTOM | Anchor::RIGHT, (0, 24, 24, 0)),
    }
}

use ab_glyph::FontRef;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{ping::make_ping, EventLoop},
        calloop_wayland_source::WaylandSource,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm, wl_surface},
    Connection, QueueHandle,
};

struct WaylandApp {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    width: u32,
    height: u32,
    scale: i32,
    position: OverlayPosition,
    loaded_font_family: Option<String>,
    configured: bool,
    state: Arc<Mutex<OverlayState>>,
    should_exit: Arc<AtomicBool>,
    font: Option<FontRef<'static>>,
}

impl WaylandApp {
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        if !self.configured {
            return;
        }
        let state = self.state.lock().unwrap().clone();

        if state.theme.font_family != self.loaded_font_family {
            self.loaded_font_family = state.theme.font_family.clone();
            self.font = load_font_for_family(self.loaded_font_family.as_deref());
        }

        let mut needs_configure = false;
        if state.config.position != self.position {
            self.position = state.config.position;
            let (anchor, (top, right, bottom, left)) = anchor_and_margin(self.position);
            self.layer.set_anchor(anchor);
            self.layer.set_margin(top, right, bottom, left);
            needs_configure = true;
        }

        let (needed_w, needed_h) = card_size(&state);
        if needed_w != self.width || needed_h != self.height {
            self.width = needed_w;
            self.height = needed_h;
            self.layer.set_size(self.width, self.height);
            needs_configure = true;
        }

        if needs_configure {
            self.layer.commit();
            return;
        }

        let scale = self.scale.max(1);
        let phys_w = self.width * (scale as u32);
        let phys_h = self.height * (scale as u32);
        let stride = (phys_w * 4) as i32;

        self.layer.wl_surface().set_buffer_scale(scale);

        let (buffer, canvas) = self
            .pool
            .create_buffer(
                phys_w as i32,
                phys_h as i32,
                stride,
                wl_shm::Format::Argb8888,
            )
            .expect("create shm buffer");

        render_argb8888(
            canvas,
            phys_w,
            phys_h,
            0.0,
            0.0,
            scale as f32,
            &state,
            self.font.as_ref(),
        );

        self.layer
            .wl_surface()
            .damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        buffer
            .attach_to(self.layer.wl_surface())
            .expect("buffer attach");
        self.layer
            .wl_surface()
            .frame(qh, self.layer.wl_surface().clone());
        self.layer.commit();
    }
}

impl CompositorHandler for WaylandApp {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        self.scale = new_factor.max(1);
        self.draw(qh);
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.draw(qh);
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WaylandApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for WaylandApp {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.should_exit.store(true, Ordering::SeqCst);
    }
    fn configure(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if configure.new_size.0 > 0 {
            self.width = configure.new_size.0;
        }
        if configure.new_size.1 > 0 {
            self.height = configure.new_size.1;
        }
        self.configured = true;
        self.draw(qh);
    }
}

impl ShmHandler for WaylandApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(WaylandApp);
delegate_output!(WaylandApp);
delegate_shm!(WaylandApp);
delegate_layer!(WaylandApp);
delegate_registry!(WaylandApp);

impl ProvidesRegistryState for WaylandApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

pub fn run() {
    let conn = Connection::connect_to_env().expect("Wayland connection failed");
    let (globals, event_queue) = registry_queue_init(&conn).expect("Registry init failed");
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor unavailable");
    let layer_shell = LayerShell::bind(&globals, &qh).expect("zwlr_layer_shell_v1 unavailable");
    let shm = Shm::bind(&globals, &qh).expect("wl_shm unavailable");

    let surface = compositor.create_surface(&qh);
    if let Ok(region) = Region::new(&compositor) {
        surface.set_input_region(Some(region.wl_region()));
    }

    let layer = layer_shell.create_layer_surface(
        &qh,
        surface,
        Layer::Overlay,
        Some("rebuttal-overlay"),
        None,
    );
    layer.set_anchor(Anchor::TOP | Anchor::LEFT);
    layer.set_margin(24, 0, 0, 24);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.set_exclusive_zone(-1);
    layer.set_size(260, 104);
    layer.commit();

    let pool = SlotPool::new((600 * 3 * 1200 * 3 * 4) as usize, &shm).expect("shm pool");
    let state = Arc::new(Mutex::new(OverlayState::default()));
    let should_exit = Arc::new(AtomicBool::new(false));

    let mut event_loop: EventLoop<WaylandApp> = EventLoop::try_new().expect("calloop init");
    let loop_handle = event_loop.handle();
    let (ping_sender, ping_source) = make_ping().expect("make ping");

    let qh_ping = qh.clone();
    loop_handle
        .insert_source(ping_source, move |_, _, app| {
            app.draw(&qh_ping);
        })
        .expect("insert ping source");

    WaylandSource::new(conn, event_queue)
        .insert(loop_handle)
        .expect("insert wayland source");

    spawn_stdin_reader(Arc::clone(&state), Arc::clone(&should_exit), move || {
        ping_sender.ping();
    });

    let mut app = WaylandApp {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        shm,
        pool,
        layer,
        width: 260,
        height: 104,
        scale: 1,
        position: OverlayPosition::TopLeft,
        loaded_font_family: None,
        configured: false,
        state,
        should_exit,
        font: load_system_font(),
    };

    loop {
        event_loop
            .dispatch(None, &mut app)
            .expect("event loop dispatch");
        if app.should_exit.load(Ordering::SeqCst) {
            break;
        }
    }
}
