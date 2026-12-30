// SDL has one event pump per process. Run in a separate integration test.
use sdl3::gamepad::Button as SdlButton;
use sdl3::joystick::{JoystickType, VirtualJoystickDescription};
use zakuro::gamepad::{Button, Gamepads};
use zakuro::settings::PadButtons;

#[test]
fn controllers_can_join_and_rejoin_after_startup() {
    let mut pads = Gamepads::new(PadButtons::default());
    let sdl = sdl3::init().unwrap();
    let joysticks = sdl.joystick().unwrap();
    let events = sdl.event().unwrap();
    pads.poll();
    let initial = pads.faces();
    eprintln!("Physical controller at startup: {initial:?}");
    for _ in 0..2 {
        let desc = VirtualJoystickDescription::new()
            .joystick_type(JoystickType::Gamepad)
            .with_button(SdlButton::South);
        let connection = joysticks.attach_virtual_joystick(desc).unwrap();
        let pad = joysticks.open(connection.id()).unwrap();
        // Virtual pads enumerate even without an event pump. Check the
        // notification too, so polling only device snapshots fails here.
        let added = || events.peek_events::<Vec<_>>(128).iter()
            .any(|event| matches!(event, sdl3::event::Event::GamepadAdded { .. }));
        assert!(added());
        pads.poll();
        assert!(!added());
        pad.set_virtual_button(0, true).unwrap();
        assert!(pads.poll().contains(&(Button::South, true)));
        assert!(!pads.poll().contains(&(Button::South, true)));
        drop(pad);
        drop(connection);
        assert!(pads.poll().contains(&(Button::South, false)));
        assert!(pads.disconnected());
        assert_eq!(pads.faces(), initial);
    }
}
