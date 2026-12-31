//! Independent native drag source for the private compositor regression.
//! Deletes only its synthetic canary if a receiver completes a Move.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{fs::File, io::Write, os::fd::AsFd, path::PathBuf};
    use wayland_client::{
        Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{
            wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
            wl_data_source, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
        },
    };
    use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

    type Action = wl_data_device_manager::DndAction;
    struct State {
        manager: wl_data_device_manager::WlDataDeviceManager,
        device: wl_data_device::WlDataDevice,
        surface: wl_surface::WlSurface,
        buffer: wl_buffer::WlBuffer,
        source: Option<wl_data_source::WlDataSource>,
        actions: Action,
        selected: Action,
        payload: Vec<u8>,
        canary: PathBuf,
        done: bool,
    }
    impl Dispatch<wl_pointer::WlPointer, ()> for State {
        fn event(
            s: &mut Self,
            _: &wl_pointer::WlPointer,
            e: wl_pointer::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_pointer::Event::Button {
                serial,
                button: 0x110,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } = e
            {
                if s.source.is_some() {
                    return;
                }
                let source = s.manager.create_data_source(qh, ());
                source.offer("text/plain;charset=utf-8".into());
                if source.version() >= 3 {
                    source.set_actions(s.actions);
                }
                s.selected = Action::empty();
                s.device.start_drag(Some(&source), &s.surface, None, serial);
                s.source = Some(source);
                println!("started {}", s.actions.bits());
            }
        }
    }
    impl Dispatch<wl_data_source::WlDataSource, ()> for State {
        fn event(
            s: &mut Self,
            source: &wl_data_source::WlDataSource,
            e: wl_data_source::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match e {
                wl_data_source::Event::Action {
                    dnd_action: WEnum::Value(action),
                } => {
                    s.selected = action;
                    println!("action {}", action.bits());
                }
                wl_data_source::Event::Send { fd, .. } => {
                    File::from(fd).write_all(&s.payload).unwrap();
                    println!("sent {}", s.payload.len());
                }
                wl_data_source::Event::DndDropPerformed => println!("dropped"),
                wl_data_source::Event::DndFinished => {
                    println!("finished {}", s.selected.bits());
                    if s.selected == Action::Move {
                        std::fs::remove_file(&s.canary).unwrap();
                        println!("deleted canary after Move");
                    }
                    source.destroy();
                    s.source = None;
                }
                wl_data_source::Event::Cancelled => {
                    println!("cancelled");
                    source.destroy();
                    s.source = None;
                }
                _ => {}
            }
        }
    }
    impl Dispatch<wl_data_device::WlDataDevice, ()> for State {
        event_created_child!(State, wl_data_device::WlDataDevice, [0 => (wl_data_offer::WlDataOffer, ())]);
        fn event(
            _: &mut Self,
            _: &wl_data_device::WlDataDevice,
            e: wl_data_device::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_data_device::Event::Enter {
                serial,
                id: Some(offer),
                ..
            } = e
            {
                // The source window is not itself a drop target.
                offer.accept(serial, None);
                if offer.version() >= 3 {
                    offer.set_actions(Action::empty(), Action::empty());
                }
            }
        }
    }
    impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
        fn event(
            _: &mut Self,
            base: &xdg_wm_base::XdgWmBase,
            e: xdg_wm_base::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_wm_base::Event::Ping { serial } = e {
                base.pong(serial);
            }
        }
    }
    impl Dispatch<xdg_surface::XdgSurface, ()> for State {
        fn event(
            s: &mut Self,
            surface: &xdg_surface::XdgSurface,
            e: xdg_surface::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_surface::Event::Configure { serial } = e {
                surface.ack_configure(serial);
                s.surface.attach(Some(&s.buffer), 0, 0);
                s.surface.damage_buffer(0, 0, 240, 140);
                s.surface.commit();
            }
        }
    }
    impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
        fn event(
            s: &mut Self,
            _: &xdg_toplevel::XdgToplevel,
            e: xdg_toplevel::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_toplevel::Event::Close = e {
                s.done = true;
            }
        }
    }
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    delegate_noop!(State: ignore wl_compositor::WlCompositor);
    delegate_noop!(State: ignore wl_surface::WlSurface);
    delegate_noop!(State: ignore wl_buffer::WlBuffer);
    delegate_noop!(State: ignore wl_shm::WlShm);
    delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
    delegate_noop!(State: ignore wl_seat::WlSeat);
    delegate_noop!(State: ignore wl_data_device_manager::WlDataDeviceManager);
    delegate_noop!(State: ignore wl_data_offer::WlDataOffer);

    let runtime = PathBuf::from(std::env::var("XDG_RUNTIME_DIR")?).canonicalize()?;
    if !runtime.to_string_lossy().starts_with("/tmp/pantry-hl-")
        && !runtime.to_string_lossy().starts_with("/tmp/pantry-native-")
    {
        return Err("Use a private Pantry test runtime".into());
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        return Err("Expected action-mask and private canary path".into());
    }
    let actions = Action::from_bits(args[0].parse()?).ok_or("Invalid action mask")?;
    let canary = PathBuf::from(&args[1]).canonicalize()?;
    if !canary.starts_with(&runtime) {
        return Err("Canary must belong to the private runtime".into());
    }
    let payload = std::fs::read(&canary)?;
    if payload.len() > 1024 {
        return Err("Fixture payload must fit in a pipe".into());
    }
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
    let qh = queue.handle();
    let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 4..=4, ())?;
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ())?;
    let wm: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=6, ())?;
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=8, ())?;
    let _pointer = seat.get_pointer(&qh, ());
    let manager: wl_data_device_manager::WlDataDeviceManager = globals.bind(&qh, 3..=3, ())?;
    let device = manager.get_data_device(&seat, &qh, ());
    let surface = compositor.create_surface(&qh, ());
    let shell = wm.get_xdg_surface(&surface, &qh, ());
    let top = shell.get_toplevel(&qh, ());
    top.set_app_id("pantry-dnd-source".into());
    top.set_title("Private Pantry action fixture".into());
    top.set_min_size(240, 140);
    top.set_max_size(240, 140);
    let mut pixels = tempfile_file(&runtime)?;
    pixels.write_all(&[0x45, 0x65, 0x85, 0xff].repeat(240 * 140))?;
    let pool = shm.create_pool(pixels.as_fd(), 240 * 140 * 4, &qh, ());
    let buffer = pool.create_buffer(0, 240, 140, 240 * 4, wl_shm::Format::Xrgb8888, &qh, ());
    surface.commit();
    let mut state = State {
        manager,
        device,
        surface,
        buffer,
        source: None,
        actions,
        selected: Action::empty(),
        payload,
        canary,
        done: false,
    };
    while !state.done {
        queue.blocking_dispatch(&mut state)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn tempfile_file(runtime: &std::path::Path) -> std::io::Result<std::fs::File> {
    let path = runtime.join(format!("dnd-probe-{}.shm", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(&path)?;
    std::fs::remove_file(path)?;
    Ok(file)
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("The native drag fixture requires Linux.");
}
