use super::{
    cursor::{Cursor, Graphics},
    gamepads::Event,
};
use crate::controls::{
    Area, Mapper, Point, Touch,
    settings::{F8, MOUSE, Settings},
};
use rustix::time::{ClockId, clock_gettime};
use std::{
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};
use wl_proxy::{
    fixed::Fixed,
    object::ObjectCoreApi,
    protocols::{
        cursor_shape_v1::wp_cursor_shape_device_v1::{
            WpCursorShapeDeviceV1, WpCursorShapeDeviceV1Shape,
        },
        wayland::{wl_surface::WlSurface, wl_touch::WlTouch},
        xdg_shell::xdg_toplevel::{XdgToplevel, XdgToplevelState},
    },
};

const GAME: &str = "waydroid.com.supercell.brawlstars";
const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 120);
const F11: u16 = 87;

#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub(super) enum App {
    #[default]
    Other,
    Play,
    Game,
}

impl App {
    fn from_id(id: &str) -> Self {
        match id {
            GAME => Self::Game,
            "waydroid.com.android.vending" => Self::Play,
            _ => Self::Other,
        }
    }
}

#[derive(Default)]
struct Window {
    app: App,
    geometry: Option<Area>,
    configured: Option<Area>,
    cursor: Option<Cursor>,
    surface: Weak<WlSurface>,
    top: Weak<XdgToplevel>,
    fullscreen: bool,
    requested_fullscreen: bool,
    activated: bool,
}

fn configured_as(states: &[u8], state: XdgToplevelState) -> bool {
    let (keys, tail) = states.as_chunks::<4>();
    tail.is_empty() && keys.iter().any(|k| u32::from_ne_bytes(*k) == state.0)
}

#[derive(Default)]
struct Child {
    parent: u64,
    pending: Option<Point>,
    offset: Point,
}

#[derive(Clone, Copy)]
struct Pointer {
    surface: u64,
    serial: u32,
    position: Point,
}

struct Active {
    root: u64,
    area: Area,
    surface: Rc<WlSurface>,
    channel: Rc<WlTouch>,
    map: Mapper,
    owner: Option<u64>,
    last_step: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Seat {
    windows: HashMap<u64, Window>,
    children: HashMap<u64, Child>,
    focus: Option<u64>,
    keyboard: bool,
    pub channel: Weak<WlTouch>,
    pub graphics: Graphics,
    active: Option<Active>,
    pub generation: u64,
    pub native: HashSet<i32>,
    // Only keys consumed while controlling a game. Unmapped keys, including
    // everything typed in Google Play, are forwarded without being retained.
    consumed: HashSet<u16>,
    pointer: Option<Pointer>,
    pub shape: Weak<WpCursorShapeDeviceV1>,
}

impl Seat {
    pub fn foreground(&self) -> Option<App> {
        self.windows.get(&self.focus?).map(|w| w.app)
    }

    pub fn toplevel(&mut self, surface: &Rc<WlSurface>) {
        let window = self.windows.entry(surface.unique_id()).or_default();
        window.surface = Rc::downgrade(surface);
    }

    pub fn app_id(&mut self, id: u64, app: &str) {
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        let next = App::from_id(app);
        if window.app != next {
            if window.requested_fullscreen
                && let Some(top) = window.top.upgrade()
            {
                top.send_unset_fullscreen();
                window.requested_fullscreen = false;
            }
            window.app = next;
            self.reconcile();
        }
    }

    pub fn configured(
        &mut self,
        id: u64,
        top: &Rc<XdgToplevel>,
        rect: Option<Area>,
        states: &[u8],
    ) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.top = Rc::downgrade(top);
            window.fullscreen = configured_as(states, XdgToplevelState::FULLSCREEN);
            window.activated = configured_as(states, XdgToplevelState::ACTIVATED);
            if rect.is_some() {
                window.configured = rect;
            }
            self.controller_focus();
            self.reconcile();
        }
    }

    pub fn geometry(&mut self, id: u64, rect: Option<Area>) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.geometry = rect;
            self.reconcile();
        }
    }

    fn toggle_fullscreen(&mut self) -> bool {
        let Some(window) = self.focus.and_then(|id| self.windows.get_mut(&id)) else {
            return false;
        };
        if window.app != App::Game {
            return false;
        }
        let Some(top) = window.top.upgrade() else {
            return false;
        };
        // The compositor alone chooses the output and the actual size.
        // Forward every configure unchanged to Android's HWC.
        if window.fullscreen || window.requested_fullscreen {
            top.send_unset_fullscreen();
            window.requested_fullscreen = false;
        } else {
            top.send_set_fullscreen(None);
            window.requested_fullscreen = true;
        }
        true
    }

    pub fn remove(&mut self, id: u64) {
        if self.focus == Some(id) {
            self.focus(None);
        }
        self.windows.remove(&id);
        self.remove_child(id);
        self.children.retain(|_, c| c.parent != id);
        self.controller_focus();
        self.reconcile();
    }

    pub fn child(&mut self, surface: &Rc<WlSurface>, parent: u64) {
        self.children.insert(
            surface.unique_id(),
            Child {
                parent,
                ..Child::default()
            },
        );
        if let Some(cursor) = self.windows.get(&parent).and_then(|w| w.cursor.as_ref()) {
            cursor.above(surface);
        }
    }

    pub fn position(&mut self, id: u64, delta: Point) {
        if let Some(child) = self.children.get_mut(&id) {
            child.pending = Some(delta);
        }
    }

    pub fn remove_child(&mut self, id: u64) {
        self.children.remove(&id);
        self.leave_pointer(id);
    }

    pub fn commit(&mut self, surface: &Rc<WlSurface>) {
        let id = surface.unique_id();
        let mut changed = false;
        for child in self
            .children
            .values_mut()
            .filter(|child| child.parent == id)
        {
            if let Some(delta) = child.pending.take() {
                changed |= child.offset != delta;
                child.offset = delta;
            }
        }
        if changed {
            self.locate_pointer();
        }
        // A new child must be stacked by the parent's real commit. Prepare a
        // transparent, initially unmapped branch before HWC's first buffer.
        if let Some(w) = self.windows.get_mut(&id)
            && w.cursor.is_none()
            && w.geometry.is_some()
        {
            w.cursor = self.graphics.cursor(surface);
        }
    }

    pub fn keyboard_available(&mut self, available: bool) {
        if self.keyboard != available {
            self.keyboard = available;
            self.focus(None);
            self.controller_focus();
        }
    }

    // A controller-only desktop has no wl_keyboard.enter events. Only
    // accept a single activated window there. Once a keyboard is present,
    // losing keyboard focus always disables controls, even in an overview.
    fn controller_focus(&mut self) {
        if self.keyboard {
            return;
        }
        let mut active = self.windows.iter().filter(|(_, win)| win.activated);
        let id = match (active.next(), active.next()) {
            (Some((&id, _)), None) => Some(id),
            _ => None,
        };
        self.focus(id);
    }

    pub fn focus(&mut self, id: Option<u64>) {
        if self.focus != id {
            self.stop();
            self.consumed.clear();
            self.focus = id;
            self.reconcile();
        }
    }

    pub fn reconcile(&mut self) {
        let candidate = self.focus.and_then(|id| {
            let win = self.windows.get(&id)?;
            if win.app != App::Game || !self.native.is_empty() {
                return None;
            }
            let surface = win.surface.upgrade()?;
            let touch = self.channel.upgrade()?;
            let area = win.geometry.or(win.configured)?;
            Some((id, surface, touch, area))
        });
        let Some((root, surface, channel, area)) = candidate else {
            self.stop();
            return;
        };
        if let Some(a) = &mut self.active
            && a.root == root
            && Rc::ptr_eq(&a.channel, &channel)
        {
            if a.area != area {
                a.area = area;
                a.map.resize(area);
                self.locate_pointer();
            }
            return;
        }
        self.stop();
        let Ok(settings) = Settings::load() else {
            eprintln!("TapShift — проверьте настройки управления.");
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        self.active = Some(Active {
            root,
            area,
            surface,
            channel,
            map: Mapper::new(settings, area),
            owner: None,
            last_step: None,
        });
        // Wayland pointer.enter often precedes keyboard focus or the final
        // xdg_toplevel.app_id. The first click must work without a wiggle.
        self.locate_pointer();
    }

    pub fn settings(&self) -> Option<&Settings> {
        self.active.as_ref().map(|a| &a.map.settings)
    }

    pub fn stop(&mut self) {
        if let Some(active) = &mut self.active {
            active.map.clear();
            self.flush();
            self.active = None;
        }
    }

    pub fn physical(&mut self, code: u16, down: bool) -> bool {
        if !down {
            if !self.consumed.remove(&code) {
                return false;
            }
            if let Some(active) = &mut self.active {
                active.map.press(code, false);
                self.flush();
            }
            return true;
        }
        if self.consumed.contains(&code) {
            return true;
        }
        if code == F11 && self.toggle_fullscreen() {
            self.consumed.insert(code);
            return true;
        }
        if code >= MOUSE && !self.pointer_is_here() {
            return false;
        }
        let Some(active) = &mut self.active else {
            return false;
        };
        if !active.map.press(code, true) {
            return false;
        }
        if code == F8 {
            active.owner = None;
        }
        self.consumed.insert(code);
        self.flush();
        true
    }

    pub fn pad(&mut self, event: Event) {
        let Some(active) = &mut self.active else {
            return;
        };
        match event {
            Event::Lost(id) if active.owner == Some(id) => {
                active.owner = None;
                active.map.clear();
            }
            Event::Start(id) => {
                if active.owner == Some(id) && active.map.enabled() {
                    active.map.clear();
                    active.owner = None;
                } else {
                    active.map.start_controller();
                    active.owner = Some(id);
                }
            }
            Event::Report(id, state) if active.owner == Some(id) => active.map.pad(state),
            _ => return,
        }
        self.flush();
    }

    fn local_position(&self, mut id: u64, mut point: Point) -> Option<Point> {
        let target = self.active.as_ref()?.root;
        for _ in 0..16 {
            if id == target {
                return Some(point);
            }
            let child = self.children.get(&id)?;
            point.0 += child.offset.0;
            point.1 += child.offset.1;
            id = child.parent;
        }
        None
    }

    fn pointer_is_here(&self) -> bool {
        self.pointer
            .and_then(|p| self.local_position(p.surface, p.position))
            .is_some()
    }

    pub fn enter_pointer(&mut self, id: u64, serial: u32, x: Fixed, y: Fixed) {
        self.pointer = Some(Pointer {
            surface: id,
            serial,
            position: Point(x.to_f64(), y.to_f64()),
        });
        self.locate_pointer();
    }

    pub fn leave_pointer(&mut self, id: u64) {
        if self.pointer.is_some_and(|p| id == p.surface) {
            self.pointer = None;
            if let Some(a) = &mut self.active {
                a.map.set_mouse(None);
                self.flush();
            }
            self.consumed.retain(|&key| key < MOUSE);
        }
    }

    pub fn motion(&mut self, x: Fixed, y: Fixed) -> bool {
        if let Some(pointer) = &mut self.pointer {
            pointer.position = Point(x.to_f64(), y.to_f64());
        }
        self.locate_pointer()
    }

    fn locate_pointer(&mut self) -> bool {
        let here = self
            .pointer
            .and_then(|p| self.local_position(p.surface, p.position));
        if let Some(a) = &mut self.active {
            a.map.set_mouse(here);
            let take = a.map.enabled() && here.is_some();
            self.flush();
            return take;
        }
        false
    }

    pub fn arrow(&self) -> bool {
        if let Some(a) = &self.active
            && a.map.enabled()
            && self.pointer_is_here()
            && let Some(Pointer { serial, .. }) = self.pointer
            && let Some(shape) = self.shape.upgrade()
        {
            shape.send_set_shape(serial, WpCursorShapeDeviceV1Shape::DEFAULT);
            return true;
        }
        false
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.active.as_ref()?.last_step.map(|t| t + FRAME)
    }

    pub fn after_dispatch(&mut self, now: Instant) {
        let Some(active) = &mut self.active else {
            return;
        };
        let mut changed = false;
        if let Some(cursor) = self
            .windows
            .get_mut(&active.root)
            .and_then(|w| w.cursor.as_mut())
            && cursor.presented()
        {
            active.map.acknowledge_cursor();
            changed = true;
        }
        if let Some(time) = active.last_step
            && now.saturating_duration_since(time) >= FRAME
        {
            active.map.advance(now.saturating_duration_since(time));
            active.last_step = Some(now);
            changed = true;
        }
        if changed {
            self.flush();
        }
    }

    fn flush(&mut self) {
        let Some(active) = &mut self.active else {
            return;
        };
        if let Some(cursor) = self
            .windows
            .get_mut(&active.root)
            .and_then(|w| w.cursor.as_mut())
        {
            cursor.show(active.map.pointer());
        }
        if active.map.is_moving_cursor() {
            active.last_step.get_or_insert_with(Instant::now);
        } else {
            active.last_step = None;
        }
        let touch = &active.channel;
        let mut timestamp = None;
        let fixed = Fixed::from_f64_lossy;
        active.map.flush(|event| {
            let time = *timestamp.get_or_insert_with(|| {
                let t = clock_gettime(ClockId::Monotonic);
                (t.tv_sec as u32)
                    .wrapping_mul(1000)
                    .wrapping_add((t.tv_nsec / 1_000_000) as u32)
            });
            // The serial is local to HWC. It is never sent as authorization
            // for a request to the desktop compositor.
            match event {
                Touch::Down(id, p) => {
                    touch.send_down(0, time, &active.surface, id, fixed(p.0), fixed(p.1))
                }
                Touch::Drag(id, p) => touch.send_motion(time, id, fixed(p.0), fixed(p.1)),
                Touch::Up(id) => touch.send_up(0, time, id),
            }
        });
        if timestamp.is_some() {
            touch.send_frame();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controller_only_requires_one_activated_window_and_no_keyboard() {
        let mut seat = Seat::default();
        let window = || Window {
            app: App::Game,
            activated: true,
            ..Window::default()
        };
        seat.windows.insert(1, window());
        seat.controller_focus();
        assert!(seat.foreground() == Some(App::Game));
        seat.windows.insert(2, window());
        seat.controller_focus();
        assert!(seat.foreground().is_none());
        seat.remove(2);
        assert!(seat.foreground() == Some(App::Game));
        seat.keyboard_available(true);
        seat.controller_focus();
        assert!(seat.foreground().is_none());
        seat.focus(Some(1));
        seat.focus(None);
        seat.controller_focus();
        assert!(seat.foreground().is_none());
        seat.keyboard_available(false);
        assert!(seat.foreground() == Some(App::Game));
        seat.windows.get_mut(&1).unwrap().activated = false;
        seat.controller_focus();
        assert!(seat.foreground().is_none());
    }

    #[test]
    fn compositor_fullscreen_state_is_a_native_u32_array() {
        let is_fullscreen = |states: &[u8]| configured_as(states, XdgToplevelState::FULLSCREEN);
        assert!(is_fullscreen(&[4u32, 2].map(u32::to_ne_bytes).concat()));
        for value in [
            vec![],
            vec![2],
            vec![2, 0, 0, 0, 1],
            3u32.to_ne_bytes().to_vec(),
        ] {
            assert!(!is_fullscreen(&value));
        }
        assert!(!Seat::default().physical(F11, true));
    }

    #[test]
    fn exact_package_only() {
        for value in [
            "Waydroid",
            "waydroid.com.android.vending",
            "waydroid.com.supercell.brawlstars.copy",
            "com.supercell.brawlstars",
            "",
        ] {
            assert!(App::from_id(value) != App::Game);
        }
        assert!(App::from_id(GAME) == App::Game);
    }
}
