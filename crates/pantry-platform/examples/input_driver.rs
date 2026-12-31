//! Controlled native-test input. Use only with Pantry's isolated compositor harnesses.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        io::{BufRead, Write},
        os::fd::AsFd,
    };
    use wayland_client::{
        Connection, Dispatch, QueueHandle, delegate_noop,
        globals::{GlobalListContents, registry_queue_init},
        protocol::{
            wl_keyboard,
            wl_pointer::{Axis, ButtonState},
            wl_registry, wl_seat,
        },
    };
    use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
        zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
        zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
    };
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
        zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    struct State;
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
    delegate_noop!(State: ignore ZwlrVirtualPointerManagerV1);
    delegate_noop!(State: ignore ZwlrVirtualPointerV1);
    delegate_noop!(State: ignore wl_seat::WlSeat);
    delegate_noop!(State: ignore ZwpVirtualKeyboardManagerV1);
    delegate_noop!(State: ignore ZwpVirtualKeyboardV1);

    // Refuse the normal desktop; the harness sets this explicit private-directory marker.
    let runtime = std::env::var("XDG_RUNTIME_DIR")?;
    if !runtime.starts_with("/tmp/pantry-native-") && !runtime.starts_with("/tmp/pantry-hl-") {
        return Err("Use the private native-test runtime directory".into());
    }
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
    let qh = queue.handle();
    let manager: ZwlrVirtualPointerManagerV1 = globals.bind(&qh, 1..=2, ())?;
    let pointer = manager.create_virtual_pointer(None, &qh, ());
    // Keep one standard keymap for the fixture. Transient wtype keymaps are
    // not propagated correctly through nested winit/KWin input backends.
    let keyboard = if let Ok(manager) =
        globals.bind::<ZwpVirtualKeyboardManagerV1, _, _>(&qh, 1..=1, ())
    {
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ())?;
        let keyboard = manager.create_virtual_keyboard(&seat, &qh, ());
        let keymap = b"xkb_keymap { xkb_keycodes { include \"evdev+aliases(qwerty)\" }; xkb_types { include \"complete\" }; xkb_compatibility { include \"complete\" }; xkb_symbols { include \"pc+us+inet(evdev)\" }; };\0";
        let mut file = std::fs::File::from(rustix::fs::memfd_create(
            "pantry-test-keymap",
            rustix::fs::MemfdFlags::CLOEXEC,
        )?);
        file.write_all(keymap)?;
        keyboard.keymap(
            wl_keyboard::KeymapFormat::XkbV1.into(),
            file.as_fd(),
            keymap.len() as u32,
        );
        Some(keyboard)
    } else {
        None
    };
    queue.roundtrip(&mut State)?;
    println!("ready");
    std::io::stdout().flush()?;
    let start = std::time::Instant::now();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let args: Vec<_> = line.split_whitespace().collect();
        let time = start.elapsed().as_millis() as u32;
        match args.as_slice() {
            ["move", x, y] => pointer.motion_absolute(time, x.parse()?, y.parse()?, 1920, 1000),
            ["move", x, y, width, height] => {
                let (width, height) = (width.parse()?, height.parse()?);
                if width == 0 || height == 0 {
                    return Err("Pointer coordinate extent must be nonzero".into());
                }
                pointer.motion_absolute(time, x.parse()?, y.parse()?, width, height);
            }
            ["press"] => pointer.button(time, 0x110, ButtonState::Pressed),
            ["release"] => pointer.button(time, 0x110, ButtonState::Released),
            ["right-press"] => pointer.button(time, 0x111, ButtonState::Pressed),
            ["right-release"] => pointer.button(time, 0x111, ButtonState::Released),
            ["wheel", amount] => pointer.axis(time, Axis::VerticalScroll, amount.parse()?),
            ["key", code, modifiers] => {
                let keyboard = keyboard.as_ref().ok_or("Virtual keyboard is unavailable")?;
                let modifiers: u32 = modifiers.parse()?;
                let keys = [(1, 42), (4, 29), (8, 56)];
                for (mask, key) in keys {
                    if modifiers & mask != 0 {
                        keyboard.key(time, key, wl_keyboard::KeyState::Pressed.into());
                    }
                }
                keyboard.modifiers(modifiers, 0, 0, 0);
                keyboard.key(time, code.parse()?, wl_keyboard::KeyState::Pressed.into());
                queue.roundtrip(&mut State)?;
                keyboard.key(
                    time.wrapping_add(1),
                    code.parse()?,
                    wl_keyboard::KeyState::Released.into(),
                );
                for (mask, key) in keys.into_iter().rev() {
                    if modifiers & mask != 0 {
                        keyboard.key(
                            time.wrapping_add(1),
                            key,
                            wl_keyboard::KeyState::Released.into(),
                        );
                    }
                }
                keyboard.modifiers(0, 0, 0, 0);
            }
            ["quit"] => break,
            _ => {
                return Err(
                    "Expected move x y [width height], press, release, right-press, right-release, wheel amount, key code modifiers, or quit"
                        .into(),
                );
            }
        }
        pointer.frame();
        queue.roundtrip(&mut State)?;
        println!("ok");
        std::io::stdout().flush()?;
    }
    pointer.destroy();
    connection.flush()?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("The native smoke-test input driver requires Linux.");
}
