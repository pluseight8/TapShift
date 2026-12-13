//! Small Wayland policy for a private Waydroid connection. Unknown interfaces
//! and all rendering requests travel unchanged. No pixel or keymap access.
mod cursor;
use super::pad::{Gamepads, Sample};
use crate::controls::waydroid::{Contact, F8, LEFT, Mapper, Pad};
use cursor::Cursor;
use eframe::egui::{Vec2, vec2};
use rustix::time::{ClockId, clock_gettime};
use std::collections::{HashMap, HashSet};
use std::io;
use std::time::{Duration, Instant};

const TOUCH_CAPABILITY: u32 = 4;
const MAX_OBJECTS: usize = 4096;
const MAX_EDGE: u32 = 32768;
const CONTACT_BASE: u32 = 0x5400;
const LEFT_SUPER: u32 = 125;
const RIGHT_SUPER: u32 = 126;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Object {
    Callback,
    Presentation,
    Registry,
    Desktop,
    Subcompositor,
    Subsurface(u32),
    RelativeManager,
    RelativePointer,
    Seat,
    Keyboard,
    Pointer,
    // A seat without physical touch gets a local, software-only wl_touch
    // endpoint. It never requests an unsupported object from the host.
    Touch { local: bool },
    XdgSurface(u32),
    Toplevel(u32),
}

#[derive(Default)]
struct Window {
    game: bool,
    width: u32,
    height: u32,
}

#[derive(Default)]
pub(super) struct Policy {
    objects: HashMap<u32, Object>,
    windows: HashMap<u32, Window>,
    layers: HashMap<u32, (u32, Vec2)>,
    seat: Option<u32>,
    native_touch: bool,
    touch: Option<u32>,
    pending_sync: HashSet<u32>,
    physical_contacts: HashSet<u32>,
    keyboard_focus: Option<u32>,
    pointer_focus: Option<u32>,
    cursor: Option<Vec2>,
    desktop_cursor: Cursor,
    mapped: Option<Mapper>,
    swallowed_keys: HashSet<u32>,
    swallowed_buttons: HashSet<u32>,
    pads: Option<Gamepads>,
    pad_neutral: bool,
    block_menu_press: bool,
    pad_samples: Vec<Sample>,
    changes: Vec<Contact>,
}

fn word(bytes: &[u8], index: usize) -> u32 {
    bytes
        .get(4 * index..4 * index + 4)
        .map_or(0, |v| u32::from_ne_bytes(v.try_into().unwrap()))
}

fn string(bytes: &[u8], index: usize) -> Option<&[u8]> {
    let len = word(bytes, index) as usize;
    let start = (index + 1) * 4;
    bytes
        .get(start..start.checked_add(len)?)?
        .strip_suffix(&[0])
}

fn pointer(bytes: &[u8]) -> Vec2 {
    vec2(word(bytes, 0) as i32 as f32, word(bytes, 1) as i32 as f32) / 256.0
}

fn message(out: &mut Vec<u8>, id: u32, op: u32, args: &[u32]) {
    out.extend_from_slice(&id.to_ne_bytes());
    out.extend_from_slice(&((((args.len() + 2) as u32 * 4) << 16) | op).to_ne_bytes());
    for x in args {
        out.extend_from_slice(&x.to_ne_bytes());
    }
}

impl Policy {
    fn insert(&mut self, id: u32, what: Object) -> io::Result<()> {
        if id <= 1 || self.objects.len() >= MAX_OBJECTS || self.objects.insert(id, what).is_some() {
            return Err(io::Error::other("invalid Wayland object"));
        }
        Ok(())
    }

    fn target(&self) -> Option<(u32, u32, u32)> {
        let surface = self.keyboard_focus?;
        let w = self.windows.get(&surface)?;
        (w.game
            && self.touch.is_some()
            && self.physical_contacts.is_empty()
            && (32..=MAX_EDGE).contains(&w.width)
            && (32..=MAX_EDGE).contains(&w.height))
        .then_some((surface, w.width, w.height))
    }

    // Waydroid gives keyboard focus to the xdg_toplevel and ordinarily
    // receives pointer events on one of its content subsurfaces. Translate
    // only layers belonging to that same focused window.
    fn pointer_offset(&self) -> Option<Vec2> {
        let surface = self.pointer_focus?;
        let focused = self.keyboard_focus?;
        if surface == focused {
            return Some(Vec2::ZERO);
        }
        let &(parent, offset) = self.layers.get(&surface)?;
        (parent == focused).then_some(offset)
    }

    fn mapped_pointer(&self) -> bool {
        self.mapped.is_some() && self.pointer_offset().is_some()
    }

    pub fn cursor_timeout(&self) -> Option<Duration> {
        self.mapped.as_ref()?.cursor_timeout(Instant::now())
    }

    pub fn update_cursor(&mut self, out: &mut Vec<u8>, upstream: &mut Vec<u8>) {
        // HWC retains snapshots of old tasks. A subsequent launch can use
        // another surface long before the first wl_surface is destroyed.
        if let Some((surface, _, _)) = self.target() {
            self.desktop_cursor.prepare(surface, upstream);
        }
        self.desktop_cursor.mouse(upstream, self.mapped_pointer());
        if let Some(map) = self.mapped.as_mut()
            && map.advance_cursor(Instant::now())
        {
            self.emit(out);
        }
        let position = self.mapped.as_ref().and_then(Mapper::menu_position);
        self.desktop_cursor.draw(position, upstream);
    }

    fn emit(&mut self, out: &mut Vec<u8>) {
        let (Some(touch), Some(surface), Some(map)) =
            (self.touch, self.keyboard_focus, &mut self.mapped)
        else {
            return;
        };
        map.changes(&mut self.changes);
        if self.changes.is_empty() {
            return;
        }
        let now = clock_gettime(ClockId::Monotonic);
        let ms = (now.tv_sec * 1000 + now.tv_nsec / 1_000_000) as u32;
        // Waydroid consumes surface-local wl_fixed_t coordinates and allocates
        // its own Android tracking slots. No compositor serial is borrowed.
        for change in self.changes.drain(..) {
            match change {
                Contact::Down(id, x, y) => message(
                    out,
                    touch,
                    0,
                    &[
                        0,
                        ms,
                        surface,
                        CONTACT_BASE + id,
                        (x * 256) as u32,
                        (y * 256) as u32,
                    ],
                ),
                Contact::Motion(id, x, y) => message(
                    out,
                    touch,
                    2,
                    &[ms, CONTACT_BASE + id, (x * 256) as u32, (y * 256) as u32],
                ),
                Contact::Up(id) => message(out, touch, 1, &[0, ms, CONTACT_BASE + id]),
            }
        }
        message(out, touch, 3, &[]);
    }

    fn disarm(&mut self, out: &mut Vec<u8>) {
        if let Some(map) = self.mapped.as_mut() {
            map.clear();
            self.emit(out);
            self.mapped = None;
        }
    }

    fn lose_focus(&mut self, out: &mut Vec<u8>) {
        self.disarm(out);
        if let Some(pads) = &mut self.pads {
            pads.reset();
        }
        self.pad_neutral = false;
        self.swallowed_keys.clear();
        self.swallowed_buttons.clear();
    }

    fn toggle(&mut self, out: &mut Vec<u8>) {
        if self.mapped.is_some() {
            self.disarm(out);
        } else if let Some((_, width, height)) = self.target()
            && let Some(mut map) = Mapper::load(width, height)
        {
            if let Some(offset) = self.pointer_offset() {
                map.pointer(self.cursor.map(|p| p + offset));
            }
            self.pad_neutral = self
                .pads
                .as_ref()
                .is_none_or(|pads| pads.last().neutral(map.dead_zone()));
            self.mapped = Some(map);
        }
    }

    pub fn pad_signal(&self) -> Option<&std::os::fd::OwnedFd> {
        self.target()?;
        self.pads.as_ref()?.wake()
    }

    pub fn update_pads(&mut self, ready: bool, out: &mut Vec<u8>) {
        if self.target().is_none() {
            if let Some(pads) = &mut self.pads {
                pads.reset();
            }
            return;
        }
        let dead_zone = self.mapped.as_ref().map_or(0.15, Mapper::dead_zone);
        self.pads
            .get_or_insert_with(Gamepads::new)
            .read(dead_zone, ready, &mut self.pad_samples);
        for i in 0..self.pad_samples.len() {
            self.pad_event(self.pad_samples[i], out);
        }
        self.pad_samples.clear();
    }

    fn pad_event(&mut self, sample: Sample, out: &mut Vec<u8>) {
        match sample {
            Sample::Start { switch } => {
                if switch && let Some(map) = self.mapped.as_mut() {
                    // Transfer control without dropping keyboard or mouse holds.
                    map.pad(Pad::default());
                    self.emit(out);
                } else {
                    self.toggle(out);
                }
                self.pad_neutral = false;
            }
            Sample::State(mut pad) => {
                let can_steer = self
                    .keyboard_focus
                    .is_some_and(|s| self.desktop_cursor.can_steer(s));
                let Some(map) = self.mapped.as_mut() else {
                    return;
                };
                if !self.pad_neutral {
                    self.pad_neutral = pad.neutral(map.dead_zone());
                    return;
                }
                let menu = map.menu_position().is_some();
                if pad.menu && !can_steer || menu && !pad.menu {
                    // Never retarget an A hold from a button to the cursor
                    // or turn a menu drag into a movement on release.
                    map.pad(Pad::default());
                    self.pad_neutral = pad.neutral(map.dead_zone());
                } else {
                    // A held before the compositor acknowledges the first
                    // frame must never click later without a fresh press.
                    self.block_menu_press = pad.menu
                        && pad.south
                        && (!menu || !self.desktop_cursor.ready || self.block_menu_press);
                    pad.south &= !self.block_menu_press;
                    map.pad(pad);
                }
                self.emit(out);
            }
        }
    }

    fn resize(&mut self, id: u32, width: u32, height: u32, out: &mut Vec<u8>) {
        if width == 0 || height == 0 {
            return;
        }
        if let Some(w) = self.windows.get_mut(&id)
            && (w.width, w.height) != (width, height)
        {
            (w.width, w.height) = (width, height);
            if self.keyboard_focus == Some(id) {
                self.disarm(out);
            }
        }
    }

    fn retire(&mut self, id: u32, out: &mut Vec<u8>) {
        let obj = self.objects.remove(&id);
        if obj == Some(Object::Registry) {
            self.desktop_cursor.remove(id, None);
        }
        if let Some(Object::Subsurface(child)) = obj {
            if self.pointer_focus == Some(child) {
                self.leave_pointer(out);
            }
            self.layers.remove(&child);
        }
        if obj == Some(Object::Pointer) {
            self.desktop_cursor.pointer_removed();
            self.leave_pointer(out);
        }
        if let Some(Object::XdgSurface(surface) | Object::Toplevel(surface)) = obj {
            if self.keyboard_focus == Some(surface) {
                self.lose_focus(out);
                self.keyboard_focus = None;
            }
            self.windows.remove(&surface);
        }
        if self.touch == Some(id) {
            self.lose_focus(out);
            self.touch = None;
            self.physical_contacts.clear();
        }
        if self.seat == Some(id) {
            self.seat = None;
        }
    }

    /// Returns true to forward the original request unchanged.
    pub fn request(
        &mut self,
        frame: &[u8],
        out: &mut Vec<u8>,
        upstream: &mut Vec<u8>,
    ) -> io::Result<bool> {
        let id = word(frame, 0);
        let op = word(frame, 1) & 0xffff;
        let args = &frame[8..];
        if op == 0 {
            self.desktop_cursor.destroy(id, upstream);
        } else if op == 6
            && self.keyboard_focus == Some(id)
            && self.windows.get(&id).is_some_and(|w| w.game)
        {
            self.desktop_cursor.prepare(id, upstream);
        }
        if id == 1 && op == 0 && self.desktop_cursor.needs_ids() {
            self.insert(word(args, 0), Object::Callback)?;
            return Ok(true);
        }
        if id == 1 && op == 1 {
            self.insert(word(args, 0), Object::Registry)?;
            return Ok(true);
        }
        let Some(object) = self.objects.get(&id).copied() else {
            return Ok(true);
        };
        match (object, op) {
            (Object::Presentation, 1) if self.desktop_cursor.needs_ids() => {
                self.insert(word(args, 1), Object::Callback)?;
            }
            (Object::Pointer, 0)
                if self.pointer_offset().is_some()
                    && self.target().is_some()
                    && args.len() == 16 =>
            {
                return Ok(self
                    .desktop_cursor
                    .set_cursor(id, args, self.mapped.is_some()));
            }
            (Object::Registry, 0) if args.len() >= 16 => {
                let new_id = word(args, args.len() / 4 - 1);
                if let Some(interface) = string(args, 1) {
                    self.desktop_cursor.bound(interface, new_id);
                }
                match string(args, 1) {
                    Some(b"xdg_wm_base") => self.insert(new_id, Object::Desktop)?,
                    Some(b"wp_presentation") => self.insert(new_id, Object::Presentation)?,
                    Some(b"wl_subcompositor") => self.insert(new_id, Object::Subcompositor)?,
                    Some(b"zwp_relative_pointer_manager_v1") => {
                        self.insert(new_id, Object::RelativeManager)?
                    }
                    Some(b"wl_seat") if self.seat.is_none() => {
                        self.insert(new_id, Object::Seat)?;
                        self.seat = Some(new_id);
                    }
                    _ => {}
                }
            }
            (Object::Subcompositor, 1) => {
                let child = word(args, 1);
                self.insert(word(args, 0), Object::Subsurface(child))?;
                self.layers.insert(child, (word(args, 2), Vec2::ZERO));
            }
            (Object::Subsurface(child), 1) => {
                if let Some((_, offset)) = self.layers.get_mut(&child) {
                    *offset = vec2(word(args, 0) as i32 as f32, word(args, 1) as i32 as f32);
                }
            }
            (Object::RelativeManager, 1)
                if self.objects.get(&word(args, 1)) == Some(&Object::Pointer) =>
            {
                self.insert(word(args, 0), Object::RelativePointer)?;
            }
            (Object::Desktop, 2) => {
                let surface = word(args, 1);
                self.insert(word(args, 0), Object::XdgSurface(surface))?;
                self.windows.insert(surface, Window::default());
            }
            (Object::XdgSurface(surface), 1) => {
                self.insert(word(args, 0), Object::Toplevel(surface))?
            }
            (Object::XdgSurface(surface), 3) => {
                self.resize(surface, word(args, 2), word(args, 3), out)
            }
            (Object::Toplevel(surface), 3) => {
                let game = string(args, 0) == Some(super::GAME_WINDOW.as_bytes());
                if !game {
                    self.desktop_cursor.destroy(surface, upstream);
                }
                if !game && self.keyboard_focus == Some(surface) {
                    self.lose_focus(out);
                }
                if let Some(w) = self.windows.get_mut(&surface) {
                    w.game = game;
                }
            }
            (Object::Seat, 0) => self.insert(word(args, 0), Object::Pointer)?,
            (Object::Seat, 1) => self.insert(word(args, 0), Object::Keyboard)?,
            (Object::Seat, 2) => {
                let new_id = word(args, 0);
                let local = !self.native_touch;
                self.insert(new_id, Object::Touch { local })?;
                self.touch = Some(new_id);
                if local {
                    // Object IDs are allocated consecutively on both ends.
                    // Reserve this one upstream with a short-lived sync. Its
                    // delete_id becomes visible only after wl_touch.release.
                    self.pending_sync.insert(new_id);
                    message(upstream, 1, 0, &[new_id]);
                    return Ok(false);
                }
            }
            (Object::Touch { local: true }, 0) => {
                self.retire(id, out);
                if !self.pending_sync.contains(&id) {
                    message(out, 1, 1, &[id]);
                }
                return Ok(false);
            }
            (Object::Touch { local: true }, _) => {
                return Err(io::Error::other("invalid touch request"));
            }
            (
                Object::XdgSurface(_)
                | Object::Subsurface(_)
                | Object::Toplevel(_)
                | Object::Keyboard
                | Object::Touch { .. },
                0,
            )
            | (Object::Pointer, 1) => {
                if object == Object::Keyboard {
                    self.lose_focus(out);
                    self.keyboard_focus = None;
                }
                self.retire(id, out);
            }
            _ => {}
        }
        Ok(true)
    }

    fn key(&mut self, key: u32, state: u32, out: &mut Vec<u8>) -> bool {
        if self.target().is_none() {
            return true;
        }
        if state > 1 {
            return !self.swallowed_keys.contains(&key);
        }
        let pressed = state == 1;
        if !pressed && !self.swallowed_keys.remove(&key) {
            return true;
        }
        if pressed && self.swallowed_keys.contains(&key) {
            return false;
        }
        if key == F8 {
            if pressed {
                self.toggle(out);
            }
        } else if let Some(map) = &mut self.mapped {
            if !map.key(key, pressed) {
                // A release belonging to the previous mapping stays local.
                return pressed;
            }
            self.emit(out);
        } else {
            return pressed;
        }
        if pressed {
            self.swallowed_keys.insert(key);
        }
        false
    }

    fn cursor(&mut self, position: Option<Vec2>, out: &mut Vec<u8>) {
        self.cursor = position;
        if let Some(offset) = self.pointer_offset()
            && let Some(map) = &mut self.mapped
        {
            map.pointer(position.map(|p| p + offset));
            self.emit(out);
        }
    }

    fn leave_pointer(&mut self, out: &mut Vec<u8>) {
        self.cursor(None, out);
        self.desktop_cursor.leave();
        self.pointer_focus = None;
        self.swallowed_buttons.clear();
    }

    /// Returns true to forward the original compositor event.
    pub fn event(&mut self, frame: &[u8], out: &mut Vec<u8>) -> bool {
        let id = word(frame, 0);
        let op = word(frame, 1) & 0xffff;
        let args = &frame[8..];
        if id == 1 && op == 1 {
            let retired = word(args, 0);
            if self.pending_sync.remove(&retired) {
                return !self.objects.contains_key(&retired);
            }
            let sync = self.objects.get(&retired) == Some(&Object::Callback);
            self.retire(retired, out);
            return !self.desktop_cursor.deleted(retired, sync);
        }
        if self.pending_sync.contains(&id) || self.desktop_cursor.owns_event(id, op) {
            return false;
        }
        let Some(obj) = self.objects.get(&id).copied() else {
            return true;
        };
        match (obj, op) {
            (Object::Registry, 0) if args.len() >= 16 => {
                if let Some(interface) = string(args, 1) {
                    self.desktop_cursor.global(id, word(args, 0), interface);
                }
            }
            (Object::Registry, 1) => self.desktop_cursor.remove(id, Some(word(args, 0))),
            (Object::Seat, 0) => {
                let caps = word(args, 0);
                self.native_touch = caps & TOUCH_CAPABILITY != 0;
                if caps & 2 == 0 {
                    self.lose_focus(out);
                    self.keyboard_focus = None;
                }
                if caps & 1 == 0 {
                    self.desktop_cursor.pointer_removed();
                    self.leave_pointer(out);
                }
                // Support real touch where available and provide a software
                // input endpoint for the private session on other displays.
                // No Android hardware feature or system property is changed.
                message(out, id, 0, &[caps | TOUCH_CAPABILITY]);
                return false;
            }
            (Object::Toplevel(surface), 0) => {
                self.resize(surface, word(args, 0), word(args, 1), out)
            }
            (Object::Toplevel(surface), 1) if self.keyboard_focus == Some(surface) => {
                self.lose_focus(out);
                self.keyboard_focus = None;
            }
            (Object::Keyboard, 1) => {
                self.lose_focus(out);
                self.keyboard_focus = Some(word(args, 1));
            }
            (Object::Keyboard, 2) => {
                self.lose_focus(out);
                self.keyboard_focus = None;
            }
            // Mutter may consume the release for its own shortcut. The
            // private Waydroid profile cannot use the stock keyboard layout
            // override. Never send either half of Super to Android.
            (Object::Keyboard, 3) if matches!(word(args, 2), LEFT_SUPER | RIGHT_SUPER) => {
                return false;
            }
            (Object::Keyboard, 3) if self.target().is_some() => {
                return self.key(word(args, 2), word(args, 3), out);
            }
            (Object::Pointer, 0) if args.len() >= 16 => {
                self.desktop_cursor.enter(id, word(args, 0));
                self.pointer_focus = Some(word(args, 1));
                self.cursor(Some(pointer(&args[8..])), out);
            }
            (Object::Pointer, 1) => self.leave_pointer(out),
            (Object::Pointer, 2) if args.len() >= 12 => {
                self.cursor(Some(pointer(&args[4..])), out);
                // Android cancels existing touch gestures when its mouse
                // reports motion. A mapped pointer must use only one source.
                return !self.mapped_pointer();
            }
            (Object::Pointer, 3) if self.pointer_offset().is_some() && self.target().is_some() => {
                let button = word(args, 2);
                let pressed = word(args, 3) == 1;
                if pressed {
                    if self.mapped.is_none() || !(LEFT..=0x117).contains(&button) {
                        return true;
                    }
                    // Even an unused native mouse button cancels Android's
                    // active touches. Keep BTN_LEFT..BTN_TASK local while
                    // mapping and pair each release with its original press.
                    if !self.swallowed_buttons.insert(button) {
                        return false;
                    }
                } else if !self.swallowed_buttons.remove(&button) {
                    return true;
                }
                if let Some(map) = &mut self.mapped
                    && map.button(button, pressed)
                {
                    self.emit(out);
                }
                return false;
            }
            (Object::RelativePointer, 0) | (Object::Pointer, 4..=10) if self.mapped_pointer() => {
                return false;
            }
            (Object::Touch { local: false }, 0) => {
                self.lose_focus(out);
                if self.physical_contacts.len() < 32 {
                    self.physical_contacts.insert(word(args, 3));
                }
            }
            (Object::Touch { local: false }, 1) => {
                self.physical_contacts.remove(&word(args, 2));
            }
            (Object::Touch { local: false }, 4) => {
                self.physical_contacts.clear();
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::waydroid::RIGHT;

    fn frame(id: u32, op: u32, args: &[u32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        message(&mut bytes, id, op, args);
        bytes
    }

    fn text(name: &str) -> Vec<u32> {
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        let mut values = vec![bytes.len() as u32];
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        values.extend(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_ne_bytes),
        );
        values
    }

    fn request(p: &mut Policy, id: u32, op: u32, args: &[u32]) {
        assert!(
            p.request(&frame(id, op, args), &mut Vec::new(), &mut Vec::new())
                .unwrap()
        );
    }

    fn bind(p: &mut Policy, id: u32, iface: &str) {
        let mut args = vec![40];
        args.extend(text(iface));
        args.extend([1, id]);
        request(p, 2, 0, &args);
    }

    fn setup(app: &str) -> Policy {
        let mut p = Policy::default();
        request(&mut p, 1, 1, &[2]);
        bind(&mut p, 3, "wl_seat");
        bind(&mut p, 4, "xdg_wm_base");
        bind(&mut p, 5, "wl_subcompositor");
        request(&mut p, 3, 1, &[6]);
        request(&mut p, 3, 0, &[7]);
        request(&mut p, 4, 2, &[8, 20]);
        request(&mut p, 8, 1, &[9]);
        request(&mut p, 8, 3, &[0, 0, 1000, 500]);
        request(&mut p, 9, 3, &text(app));
        request(&mut p, 5, 1, &[10, 23, 20]);
        request(&mut p, 10, 1, &[40, 50]);
        let mut out = Vec::new();
        assert!(p.event(&frame(6, 1, &[101, 20, 0]), &mut out));
        assert!(p.event(&frame(7, 0, &[102, 23, 0, 0]), &mut out));
        assert!(out.is_empty());
        p
    }

    fn active() -> Policy {
        let mut p = setup(super::super::GAME_WINDOW);
        let mut out = Vec::new();
        assert!(!p.event(&frame(3, 0, &[7]), &mut out));
        request(&mut p, 3, 2, &[11]);
        assert_eq!(p.target(), Some((20, 1000, 500)));
        p.mapped = Some(Mapper::for_test(1000, 500));
        p
    }

    fn cursor_session() -> Policy {
        let mut p = active();
        let mut out = Vec::new();
        for (name, interface) in [
            (30, "wp_cursor_shape_manager_v1"),
            (31, "wp_single_pixel_buffer_manager_v1"),
        ] {
            let mut args = vec![name];
            args.extend(text(interface));
            args.push(1);
            assert!(p.event(&frame(2, 0, &args), &mut out));
        }
        bind(&mut p, 12, "wl_compositor");
        bind(&mut p, 13, "wp_viewporter");
        bind(&mut p, 14, "wp_presentation");
        for id in 40..=56 {
            if id < 43 {
                request(&mut p, 1, 0, &[id]);
            } else {
                request(&mut p, 14, 1, &[20, id]);
            }
            assert!(p.event(&frame(id, 0, &[123]), &mut out));
            assert_eq!(p.event(&frame(1, 1, &[id]), &mut out), id == 56);
        }
        let mut upstream = Vec::new();
        p.update_cursor(&mut out, &mut upstream);
        assert!(out.is_empty() && !upstream.is_empty());
        assert!(p.desktop_cursor.can_steer(20));
        p.pad_neutral = true;
        p
    }

    #[test]
    fn menu_is_independent_of_mouse_and_never_retargets_held_buttons() {
        let mut p = cursor_session();
        let mut out = Vec::new();
        let mut upstream = Vec::new();
        p.leave_pointer(&mut out);
        let mut pad = Pad {
            menu: true,
            ..Pad::default()
        };
        p.pad_event(Sample::State(pad), &mut out);
        p.update_cursor(&mut out, &mut upstream);
        assert!(!upstream.is_empty() && out.is_empty());
        pad.south = true;
        p.pad_event(Sample::State(pad), &mut out);
        assert!(!p.event(&frame(55, 0, &[999]), &mut out));
        assert!(!p.event(&frame(1, 1, &[55]), &mut out));
        assert!(p.desktop_cursor.ready);
        p.pad_event(Sample::State(pad), &mut out);
        pad.south = false;
        p.pad_event(Sample::State(pad), &mut out);
        assert!(out.is_empty());
        pad.south = true;
        p.pad_event(Sample::State(pad), &mut out);
        assert_eq!(word(&out, 5), CONTACT_BASE + 6);
        assert_eq!((word(&out, 6), word(&out, 7)), (500 * 256, 250 * 256));
        out.clear();
        pad.menu = false;
        pad.movement = Vec2::X;
        p.pad_event(Sample::State(pad), &mut out);
        assert_eq!(word(&out, 4), CONTACT_BASE + 6);
        out.clear();
        p.pad_event(Sample::State(pad), &mut out);
        assert!(out.is_empty());
        p.pad_event(Sample::State(Pad::default()), &mut out);
        p.pad_event(Sample::State(pad), &mut out);
        assert_eq!(word(&out, 5), CONTACT_BASE);
    }

    #[test]
    fn stale_frame_cannot_arm_a_reopened_menu_or_another_window() {
        let mut p = cursor_session();
        let mut out = Vec::new();
        let c = &mut p.desktop_cursor;
        let pos = Some(vec2(300.0, 170.0));
        c.draw(pos, &mut out);
        c.draw(None, &mut out);
        c.draw(pos, &mut out);
        assert!(c.owns_event(55, 0));
        assert!(!c.ready && c.deleted(55, false));
        out.clear();
        c.draw(pos, &mut out);
        assert!(!out.is_empty() && c.owns_event(55, 0) && c.ready);
        assert!(c.deleted(55, false));
        out.clear();
        c.prepare(80, &mut out);
        assert_eq!(out.len(), 8 * 8);
        assert!(!c.ready && !c.can_steer(20) && !c.can_steer(80));
        for id in 47..=54 {
            assert!(c.deleted(id, false));
        }
        c.prepare(80, &mut out);
        assert!(c.can_steer(80) && !c.ready);
    }

    #[test]
    fn no_shape_protocol_retains_only_the_current_android_mouse_surface() {
        let mut p = active();
        let mut upstream = Vec::new();
        let mut out = Vec::new();
        let hide = frame(7, 0, &[102, 0, 0, 0]);
        assert!(p.request(&hide, &mut out, &mut upstream).unwrap());
        request(&mut p, 7, 0, &[102, 53, 2, 1]);
        assert!(!p.request(&hide, &mut out, &mut upstream).unwrap());
        assert!(p.event(&frame(1, 1, &[53]), &mut out));
        assert!(p.request(&hide, &mut out, &mut upstream).unwrap());
        assert!(upstream.is_empty() && out.is_empty());
    }

    #[test]
    fn native_cursor_and_marker_are_confined_to_the_mapped_window() {
        let mut p = cursor_session();
        let mut upstream = Vec::new();
        let mut out = Vec::new();
        let hide = frame(7, 0, &[102, 0, 0, 0]);
        assert!(!p.request(&hide, &mut out, &mut upstream).unwrap());
        assert!(
            p.request(&frame(7, 0, &[101, 0, 0, 0]), &mut out, &mut upstream)
                .unwrap()
        );
        p.pad_event(
            Sample::State(Pad {
                menu: true,
                movement: Vec2::Y,
                ..Pad::default()
            }),
            &mut out,
        );
        p.update_cursor(&mut out, &mut upstream);
        assert!(p.cursor_timeout().is_some() && out.is_empty());
        assert!(p.event(&frame(6, 2, &[1, 20]), &mut out));
        upstream.clear();
        p.update_cursor(&mut out, &mut upstream);
        assert!(!upstream.is_empty() && p.cursor_timeout().is_none());
        assert!(p.request(&hide, &mut out, &mut upstream).unwrap());
        upstream.clear();
        p.update_cursor(&mut out, &mut upstream);
        assert!(upstream.is_empty() && out.is_empty());
    }

    #[test]
    fn local_touch_reserves_one_id_and_releases_it_once_in_either_order() {
        for early in [true, false] {
            let mut p = setup("waydroid.com.android.vending");
            let mut out = Vec::new();
            let mut upstream = Vec::new();
            assert!(!p.event(&frame(3, 0, &[3]), &mut out));
            assert_eq!(out, frame(3, 0, &[7]));
            out.clear();
            assert!(
                !p.request(&frame(3, 2, &[11]), &mut out, &mut upstream)
                    .unwrap()
            );
            assert_eq!(upstream, frame(1, 0, &[11]));
            let del = frame(1, 1, &[11]);
            if early {
                assert!(
                    !p.request(&frame(11, 0, &[]), &mut out, &mut upstream)
                        .unwrap()
                );
            }
            assert!(!p.event(&frame(11, 0, &[10001]), &mut out));
            assert_eq!(p.event(&del, &mut out), early);
            assert!(out.is_empty());
            if !early {
                assert!(
                    !p.request(&frame(11, 0, &[]), &mut out, &mut upstream)
                        .unwrap()
                );
                assert_eq!(out, del);
            }
            assert!(p.pending_sync.is_empty());
            assert!(!p.objects.contains_key(&11));
            request(&mut p, 3, 1, &[11]);
        }
    }

    #[test]
    fn both_super_keys_stay_on_the_host_even_when_mapping_is_off() {
        for mut p in [active(), setup("waydroid.com.android.vending")] {
            let mut out = Vec::new();
            for key in [LEFT_SUPER, RIGHT_SUPER] {
                for state in [1, 2, 0] {
                    assert!(!p.event(&frame(6, 3, &[5, 6, key, state]), &mut out));
                    assert!(p.event(&frame(91, 3, &[5, 6, key, state]), &mut out));
                }
            }
            assert!(p.event(&frame(6, 3, &[5, 6, 20, 1]), &mut out));
            assert!(p.event(&frame(6, 3, &[5, 6, 20, 0]), &mut out));
            assert!(out.is_empty());
        }
    }

    #[test]
    fn play_unknown_windows_and_lookalikes_keep_normal_input() {
        for id in [
            "waydroid.com.android.vending",
            "Waydroid",
            "waydroid.com.supercell.brawlstars.extra",
            "com.supercell.brawlstars",
        ] {
            let mut p = setup(id);
            let mut out = Vec::new();
            p.event(&frame(3, 0, &[7]), &mut out);
            request(&mut p, 3, 2, &[11]);
            out.clear();
            for frame in [
                frame(6, 3, &[1, 2, F8, 1]),
                frame(6, 3, &[1, 2, 17, 1]),
                frame(7, 2, &[1, 2, 3]),
                frame(7, 3, &[1, 2, LEFT, 1]),
                frame(111, 1, &[1, 2, 3]),
            ] {
                assert!(p.event(&frame, &mut out));
            }
            p.update_pads(false, &mut out);
            assert!(p.pads.is_none() && p.mapped.is_none());
            assert!(p.pad_signal().is_none());
            assert!(out.is_empty());
        }
    }

    #[test]
    fn mapped_input_tracks_waydroid_layer_offsets_and_never_sends_duplicate_motion() {
        let mut p = active();
        let mut out = Vec::new();
        let key = frame(6, 3, &[100, 200, 17, 1]);
        assert!(!p.event(&key, &mut out));
        assert_eq!(word(&out, 0), 11);
        assert_eq!(word(&out, 4), 20);
        assert_eq!(word(&out, 5), CONTACT_BASE);
        out.clear();
        assert!(!p.event(&key, &mut out));
        assert!(!p.event(&frame(6, 3, &[100, 201, 17, 2]), &mut out));
        assert!(!p.event(&frame(7, 2, &[100, 300 * 256, 150 * 256]), &mut out));
        assert!(out.is_empty());
        assert!(!p.event(&frame(7, 3, &[1, 2, LEFT, 1]), &mut out));
        assert_eq!(word(&out, 5), CONTACT_BASE + 5);
        assert_eq!((word(&out, 6), word(&out, 7)), (340 * 256, 200 * 256));
        out.clear();
        assert!(p.event(&frame(7, 1, &[100, 23]), &mut out));
        assert_eq!(word(&out, 4), CONTACT_BASE + 5);
        out.clear();
        assert!(p.event(&frame(7, 0, &[100, 27, 0, 0]), &mut out));
        assert!(p.event(&frame(7, 2, &[100, 120 * 256, 130 * 256]), &mut out));
        assert!(out.is_empty());
        assert!(p.event(&frame(6, 2, &[1, 20]), &mut out));
        assert_eq!(word(&out, 4), CONTACT_BASE);
        assert!(p.mapped.is_none() && p.target().is_none());
    }

    #[test]
    fn unused_mouse_buttons_cannot_cancel_held_touches_or_leak_releases() {
        let mut p = active();
        let mut out = Vec::new();
        assert!(!p.key(17, 1, &mut out));
        out.clear();
        for button in 0x112..=0x117 {
            assert!(!p.event(&frame(7, 3, &[1, 2, button, 1]), &mut out));
        }
        assert!(out.is_empty());
        p.disarm(&mut out);
        assert_eq!(word(&out, 4), CONTACT_BASE);
        out.clear();
        for button in 0x112..=0x117 {
            assert!(!p.event(&frame(7, 3, &[1, 2, button, 0]), &mut out));
            assert!(p.event(&frame(7, 3, &[1, 2, button, 1]), &mut out));
            assert!(p.event(&frame(7, 3, &[1, 2, button, 0]), &mut out));
        }
        assert!(out.is_empty());
    }

    #[test]
    fn switching_pads_drops_the_old_stick_and_waits_for_neutral_without_lifting_keys() {
        let mut p = active();
        let mut out = Vec::new();
        let stick = Pad {
            movement: Vec2::X,
            ..Pad::default()
        };
        p.pad_neutral = true;
        p.pad_event(Sample::State(stick), &mut out);
        assert_eq!(word(&out, 5), CONTACT_BASE);
        assert!(!p.key(2, 1, &mut out));
        out.clear();
        p.pad_event(Sample::Start { switch: true }, &mut out);
        assert_eq!(word(&out, 4), CONTACT_BASE);
        assert_eq!(out.len(), 20 + 8);
        out.clear();
        p.pad_event(Sample::State(stick), &mut out);
        p.pad_event(Sample::State(Pad::default()), &mut out);
        assert!(out.is_empty());
        p.pad_event(Sample::State(stick), &mut out);
        assert_eq!(word(&out, 5), CONTACT_BASE);
        out.clear();
        assert!(!p.key(2, 0, &mut out));
        assert_eq!(word(&out, 4), CONTACT_BASE + 3);
    }

    #[test]
    fn resize_close_id_change_and_native_touch_release_manual_hold() {
        for cause in 0..5 {
            let mut p = active();
            let mut out = Vec::new();
            assert!(!p.event(&frame(7, 3, &[1, 2, RIGHT, 1]), &mut out));
            out.clear();
            match cause {
                0 => assert!(p.event(&frame(9, 0, &[1280, 720, 0]), &mut out)),
                1 => assert!(p.event(&frame(9, 1, &[]), &mut out)),
                2 => assert!(
                    p.request(
                        &frame(9, 3, &text("waydroid.com.android.vending")),
                        &mut out,
                        &mut Vec::new()
                    )
                    .unwrap()
                ),
                3 => {
                    assert!(p.event(&frame(11, 0, &[1, 2, 20, 7, 0, 0]), &mut out));
                    assert!(p.target().is_none());
                }
                _ => assert!(!p.event(&frame(6, 3, &[1, 2, F8, 1]), &mut out)),
            }
            assert_eq!(word(&out, 0), 11);
            assert_eq!(word(&out, 1) & 0xffff, 1);
            assert_eq!(word(&out, 4), CONTACT_BASE + 1);
            assert!(p.mapped.is_none());
        }
    }
}
