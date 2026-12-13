use super::*;

fn mapper() -> Mapper {
    let mut m = Mapper::new(Settings::default(), Area::new(0, 0, 1000, 500).unwrap());
    m.toggle();
    m
}

fn read(m: &mut Mapper) -> Vec<Touch> {
    let mut events = Vec::new();
    m.flush(|event| events.push(event));
    events
}

#[test]
fn start_with_controls_held_waits_for_neutral_once() {
    let mut m = mapper();
    let mut pad = Pad {
        start: true,
        left: Point(0.9, 0.),
        ..Pad::default()
    };
    pad.buttons[Button::Rt as usize] = true;
    m.start_controller();
    for menu in [false, true, false] {
        pad.menu = menu;
        m.pad(pad);
        assert_eq!(m.pointer(), None);
        assert!(read(&mut m).is_empty());
        pad.start = false;
    }
    m.pad(Pad::default());
    assert!(read(&mut m).is_empty());
    m.pad(pad);
    assert!(matches!(read(&mut m).first(), Some(Touch::Down(0, _))));
    m.start_controller();
    m.pad(pad);
    assert_eq!(read(&mut m), [Touch::Up(0), Touch::Up(1)]);
}

#[test]
fn anchors_and_independent_contacts() {
    let mut m = mapper();
    m.set_mouse(Some(Point(900., 250.)));
    assert!(m.press(17, true));
    assert!(m.press(MOUSE + 1, true));
    assert_eq!(
        read(&mut m),
        [
            Touch::Down(0, Point(160., 380.)),
            Touch::Drag(0, Point(160., 330.)),
            Touch::Down(1, Point(860., 370.)),
            Touch::Drag(1, Point(910., 370.)),
        ]
    );
    m.press(17, true);
    assert!(read(&mut m).is_empty());
    m.press(MOUSE, true);
    assert_eq!(read(&mut m), [Touch::Down(5, Point(900., 250.))]);
    m.press(17, false);
    assert_eq!(read(&mut m), [Touch::Up(0)]);
    m.set_mouse(None);
    assert_eq!(read(&mut m), [Touch::Up(1), Touch::Up(5)]);
    assert!(!m.press(125, true));
    assert!(m.press(MOUSE + 7, true));
}

#[test]
fn directed_keys_never_turn_into_clicks_when_the_mouse_leaves() {
    let mut m = mapper();
    m.press(57, true);
    assert!(read(&mut m).is_empty());
    m.set_mouse(Some(Point(500., 50.)));
    assert!(read(&mut m).is_empty());
    m.press(57, false);
    m.press(57, true);
    m.press(2, true);
    assert!(matches!(
        read(&mut m).as_slice(),
        [Touch::Down(2, _), Touch::Drag(2, _), Touch::Down(3, _)]
    ));
    m.set_mouse(None);
    assert_eq!(read(&mut m), [Touch::Up(2)]);
    m.set_mouse(Some(Point(900., 200.)));
    assert!(read(&mut m).is_empty());
    m.press(2, false);
    assert_eq!(read(&mut m), [Touch::Up(3)]);
}

#[test]
fn same_window_resize_preserves_mode_but_never_replays_a_press() {
    let mut m = mapper();
    m.press(17, true);
    assert_eq!(read(&mut m).len(), 2);
    m.resize(Area::new(0, 0, 1000, 500).unwrap());
    assert!(read(&mut m).is_empty());
    m.resize(Area::new(0, 0, 1920, 1080).unwrap());
    assert_eq!(read(&mut m), [Touch::Up(0)]);
    assert!(m.enabled());
    m.press(17, false);
    assert!(read(&mut m).is_empty());
    m.press(17, true);
    assert_eq!(
        read(&mut m),
        [
            Touch::Down(0, Point(307.2, 820.8)),
            Touch::Drag(0, Point(307.2, 712.8))
        ]
    );
    m.toggle();
    m.resize(Area::new(0, 0, 800, 400).unwrap());
    assert!(!m.enabled());
    assert_eq!(read(&mut m), [Touch::Up(0)]);
}

#[test]
fn controller_resize_requires_neutral_only_if_a_control_was_active() {
    let mut m = mapper();
    let mut sample = Pad::default();
    sample.buttons[Button::A as usize] = true;
    m.resize(Area::new(0, 0, 1920, 1080).unwrap());
    m.pad(sample);
    assert!(matches!(read(&mut m).as_slice(), [Touch::Down(3, _)]));
    m.resize(Area::new(10, 30, 960, 600).unwrap());
    assert_eq!(read(&mut m), [Touch::Up(3)]);
    m.pad(sample);
    assert!(read(&mut m).is_empty());
    m.pad(Pad::default());
    m.pad(sample);
    assert_eq!(read(&mut m), [Touch::Down(3, Point(826., 576.))]);
}

#[test]
fn no_repeats_and_no_actions_when_disabled() {
    let mut m = mapper();
    let mut pad = Pad {
        left: Point(-1., 0.),
        right: Point(0., 1.),
        ..Pad::default()
    };
    pad.buttons[Button::Rt as usize] = true;
    m.pad(pad);
    let events = read(&mut m);
    assert_eq!(events[1], Touch::Drag(0, Point(110., 380.)));
    assert_eq!(events[3], Touch::Drag(1, Point(860., 420.)));
    for _ in 0..300 {
        m.pad(pad);
        assert!(read(&mut m).is_empty());
    }
    m.press(F8, true);
    assert_eq!(read(&mut m), [Touch::Up(0), Touch::Up(1)]);
    assert!(!m.press(17, true));
    m.pad(pad);
    assert!(read(&mut m).is_empty());
    m.press(F8, true);
    assert!(read(&mut m).is_empty());
}

#[test]
fn no_blind_click_or_transfer_on_menu_switch() {
    let mut m = mapper();
    let mut pad = Pad::default();
    pad.buttons[Button::A as usize] = true;
    m.pad(pad);
    assert!(matches!(read(&mut m).as_slice(), [Touch::Down(3, _)]));
    pad.menu = true;
    m.pad(pad);
    assert_eq!(read(&mut m), [Touch::Up(3)]);
    m.acknowledge_cursor();
    m.pad(pad);
    assert!(read(&mut m).is_empty());
    pad.buttons[Button::A as usize] = false;
    m.pad(pad);
    pad.buttons[Button::A as usize] = true;
    pad.left = Point(1., 0.);
    m.pad(pad);
    assert_eq!(read(&mut m), [Touch::Down(6, Point(500., 250.))]);
    assert!(m.is_moving_cursor());
    m.advance(Duration::from_millis(8));
    assert_eq!(read(&mut m), [Touch::Drag(6, Point(505., 250.))]);
    m.advance(Duration::from_secs(60));
    assert_eq!(read(&mut m), [Touch::Drag(6, Point(530., 250.))]);
    pad.menu = false;
    m.pad(pad);
    assert_eq!(read(&mut m), [Touch::Up(6)]);
    pad.left = Point::default();
    m.pad(pad);
    assert!(read(&mut m).is_empty());
    m.pad(Pad::default());
    m.pad(pad);
    assert!(matches!(read(&mut m).as_slice(), [Touch::Down(3, _)]));
}

#[test]
fn held_sticks_are_bounded_and_dead_zone_is_radial() {
    let s = Settings::default();
    assert_eq!(Point(0.1, 0.1).analog(&s), Point::default());
    assert_eq!(Point(f64::NAN, 0.).analog(&s), Point::default());
    assert!(Point(1., 1.).analog(&s).magnitude() <= 1.);
    let mut m = mapper();
    m.press(17, true);
    m.press(32, true);
    let events = read(&mut m);
    let Touch::Drag(0, Point(x, y)) = events[1] else {
        panic!()
    };
    assert!(((x - 160.).hypot(y - 380.) - 50.).abs() < 1e-10);
    assert!(Area::new(i32::MAX, 0, 100, 100).is_none());
    assert!(Area::new(0, 0, 0, 0).is_none());
}

#[test]
fn mixed_inputs_never_move_or_release_a_missing_contact() {
    let mut m = mapper();
    let mut alive = [false; CONTACTS];
    let mut value = 71u32;
    for _ in 0..100_000 {
        value = value.wrapping_mul(1664525).wrapping_add(1013904223);
        let mut pad = Pad::default();
        for (i, key) in pad.buttons.iter_mut().enumerate() {
            *key = value & (1 << i) != 0;
        }
        pad.left = Point(
            (value as i16) as f64 / 32768.,
            (value >> 16) as f64 / 65536.,
        );
        pad.right = pad.left;
        pad.menu = value & 1024 != 0;
        m.pad(pad);
        m.set_mouse(Some(Point(
            f64::from(value % 2000) - 300.,
            f64::from(value % 1150) - 400.,
        )));
        m.press(
            [17, 32, 31, 30, MOUSE, MOUSE + 1, 2, 3, 57, F8][(value % 10) as usize],
            value & 16 != 0,
        );
        if value % 7 == 2 {
            m.acknowledge_cursor();
        }
        m.flush(|ev| {
            let (id, point) = match ev {
                Touch::Down(id, p) => {
                    assert!(!alive[id as usize]);
                    alive[id as usize] = true;
                    (id, p)
                }
                Touch::Drag(id, p) => (id, p),
                Touch::Up(id) => {
                    assert!(alive[id as usize]);
                    alive[id as usize] = false;
                    return;
                }
            };
            assert!(alive[id as usize]);
            assert!((0.0..1000.).contains(&point.0) && (0.0..500.).contains(&point.1));
        });
        assert!(read(&mut m).is_empty());
    }
    m.clear();
    for ev in read(&mut m) {
        let Touch::Up(id) = ev else { panic!() };
        alive[id as usize] = false;
    }
    assert_eq!(alive, [false; CONTACTS]);
}
