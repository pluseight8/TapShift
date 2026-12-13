//! Small Wayland policy for a private Waydroid connection. Unknown interfaces
//! and all rendering requests travel unchanged. No pixel or keymap access.
use super::pad::{Gamepads, Sample};
use crate::controls::waydroid::{Contact, F8, Mapper, Pad};
use eframe::egui::{Vec2, vec2};
use rustix::time::{ClockId, clock_gettime};
use std::collections::{HashMap, HashSet};
use std::io;

const TOUCH_CAPABILITY: u32 = 4;
const MAX_OBJECTS: usize = 4096;
const MAX_EDGE: u32 = 32768;
const CONTACT_BASE: u32 = 0x5400;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Object {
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
    mapped: Option<Mapper>,
    swallowed_keys: HashSet<u32>,
    swallowed_buttons: HashSet<u32>,
    pads: Option<Gamepads>,
    pad_neutral: bool,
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
            Sample::State(pad) => {
                let Some(map) = self.mapped.as_mut() else {
                    return;
                };
                if !self.pad_neutral {
                    self.pad_neutral = pad.neutral(map.dead_zone());
                    return;
                }
                map.pad(pad);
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
        if let Some(Object::Subsurface(child)) = obj {
            if self.pointer_focus == Some(child) {
                self.leave_pointer(out);
            }
            self.layers.remove(&child);
        }
        if obj == Some(Object::Pointer) {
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
        if id == 1 && op == 1 {
            self.insert(word(args, 0), Object::Registry)?;
            return Ok(true);
        }
        let Some(object) = self.objects.get(&id).copied() else {
            return Ok(true);
        };
        match (object, op) {
            (Object::Registry, 0) if args.len() >= 16 => {
                let new_id = word(args, args.len() / 4 - 1);
                match string(args, 1) {
                    Some(b"xdg_wm_base") => self.insert(new_id, Object::Desktop)?,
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
                return true;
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
            self.retire(retired, out);
            return true;
        }
        if self.pending_sync.contains(&id) {
            return false;
        }
        let Some(obj) = self.objects.get(&id).copied() else {
            return true;
        };
        match (obj, op) {
            (Object::Seat, 0) => {
                let caps = word(args, 0);
                self.native_touch = caps & TOUCH_CAPABILITY != 0;
                if caps & 2 == 0 {
                    self.lose_focus(out);
                    self.keyboard_focus = None;
                }
                if caps & 1 == 0 {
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
            (Object::Keyboard, 3) if self.target().is_some() => {
                return self.key(word(args, 2), word(args, 3), out);
            }
            (Object::Pointer, 0) if args.len() >= 16 => {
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
                if !pressed && !self.swallowed_buttons.remove(&button) {
                    return true;
                }
                if let Some(map) = &mut self.mapped
                    && map.button(button, pressed)
                {
                    if pressed {
                        self.swallowed_buttons.insert(button);
                    }
                    self.emit(out);
                    return false;
                }
                if !pressed {
                    return false;
                }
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
    use crate::controls::waydroid::{LEFT, RIGHT};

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
