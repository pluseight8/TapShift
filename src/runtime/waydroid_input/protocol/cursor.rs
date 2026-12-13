//! Two independent cursors. The native mouse uses the compositor's arrow.
//! A pad moves a visible indicator local to the game window. It never warps
//! the system pointer and needs no mouse, global shortcuts or desktop grabs.
use super::{message, word};
use eframe::egui::Vec2;

const SHAPE: &[u8] = b"wp_cursor_shape_manager_v1\0";
const PIXEL: &[u8] = b"wp_single_pixel_buffer_manager_v1\0";
const DEFAULT: u32 = 1;

#[derive(Clone, Copy)]
struct Global {
    registry: u32,
    name: u32,
}

impl Global {
    fn bind(self, out: &mut Vec<u8>, interface: &[u8], id: u32) {
        let mut args = vec![self.name, interface.len() as u32];
        for chunk in interface.chunks(4) {
            let mut field = [0; 4];
            field[..chunk.len()].copy_from_slice(chunk);
            args.push(u32::from_ne_bytes(field));
        }
        args.extend([1, id]);
        message(out, self.registry, 0, &args);
    }
}

// No object IDs are invented. The client cannot reuse an ID until it
// receives wl_display.delete_id. Keep a bounded number of these replies
// from completed sync and presentation callbacks, after forwarding their
// results unchanged. The compositor has already freed those IDs.
const ANCHOR: usize = 7;
const FRAME: usize = 15;
const COUNT: usize = FRAME + 1;

#[derive(Default, PartialEq, Eq)]
enum Frame {
    #[default]
    Idle,
    Requested,
    Cancelled,
}

#[derive(Default)]
pub(super) struct Cursor {
    shape: Option<Global>,
    pixel: Option<Global>,
    ids: [u32; COUNT],
    shape_bound: bool,
    device: Option<u32>,
    retiring: bool,
    entered: Option<(u32, u32)>,
    shown: bool,
    native_surface: Option<u32>,
    compositor: u32,
    subsurfaces: u32,
    viewporter: u32,
    resources: bool,
    parent: Option<u32>,
    pending: u16,
    position: Option<(u32, u32)>,
    frame: Frame,
    pub ready: bool,
}

impl Cursor {
    pub fn global(&mut self, registry: u32, name: u32, interface: &[u8]) {
        let global = Some(Global { registry, name });
        if interface == &SHAPE[..SHAPE.len() - 1] {
            self.shape = global;
        } else if interface == &PIXEL[..PIXEL.len() - 1] {
            self.pixel = global;
        }
    }

    pub fn bound(&mut self, interface: &[u8], id: u32) {
        match interface {
            b"wl_compositor" => self.compositor = id,
            b"wl_subcompositor" => self.subsurfaces = id,
            b"wp_viewporter" => self.viewporter = id,
            _ => {}
        }
    }

    pub fn remove(&mut self, registry: u32, name: Option<u32>) {
        for global in [&mut self.shape, &mut self.pixel] {
            if global.is_some_and(|g| g.registry == registry && name.is_none_or(|n| n == g.name)) {
                *global = None;
            }
        }
    }

    pub fn needs_ids(&self) -> bool {
        self.ids[FRAME] == 0
    }

    pub fn deleted(&mut self, id: u32, callback: bool) -> bool {
        if self.native_surface == Some(id) {
            self.native_surface = None;
        }
        if let Some(index) = self.ids.iter().position(|&i| i == id) {
            match index {
                1 => self.retiring = false,
                FRAME => self.frame = Frame::Idle,
                _ => self.pending &= !(1 << index),
            }
            return true;
        }
        if callback
            && (self.shape.is_some() || self.pixel.is_some())
            && let Some(slot) = self.ids.iter_mut().find(|i| **i == 0)
        {
            *slot = id;
            return true;
        }
        false
    }

    // Surface enter/leave, buffer release and frame events belong to the
    // private cursor, never to Waydroid's original callback objects.
    pub fn owns_event(&mut self, id: u32, op: u32) -> bool {
        if id == self.ids[FRAME] && op == 0 && self.frame == Frame::Requested {
            self.ready = true;
        }
        self.ids.contains(&id)
    }

    pub fn enter(&mut self, pointer: u32, serial: u32) {
        self.leave();
        self.entered = Some((pointer, serial));
    }

    pub fn leave(&mut self) {
        self.entered = None;
        self.shown = false;
        self.native_surface = None;
    }

    pub fn pointer_removed(&mut self) {
        // The device becomes inert when the seat loses pointer capability.
        // The replacement wl_pointer may reuse the same numeric ID.
        if self.device.is_some() {
            self.device = Some(0);
        }
    }

    // HWC hides its native cursor when Android receives a touch. Keep the
    // desktop cursor visible over this mapped window alone. Pass through
    // non-null surfaces so the compositor can assign them their normal role.
    pub fn set_cursor(&mut self, id: u32, args: &[u8], mapped: bool) -> bool {
        if self.entered == Some((id, word(args, 0))) {
            let surface = word(args, 1);
            // Without the shape protocol, retain Android's own visible
            // cursor. Never reuse a surface after a leave or a delete_id.
            if mapped && surface == 0 && (self.shown || self.native_surface.is_some()) {
                return false;
            }
            if mapped && self.shown && self.native_surface == Some(surface) {
                return false;
            }
            self.native_surface = (surface != 0).then_some(surface);
            self.shown = false;
        }
        true
    }

    pub fn mouse(&mut self, out: &mut Vec<u8>, mapped: bool) {
        if !mapped {
            self.shown = false;
            return;
        }
        let (Some((pointer, serial)), Some(shape)) = (self.entered, self.shape) else {
            return;
        };
        let [manager, device, ..] = self.ids;
        if device == 0 || self.retiring {
            return;
        }
        if self.device.is_some_and(|p| p != pointer) {
            message(out, device, 0, &[]);
            self.retiring = true;
            self.device = None;
            self.shown = false;
            return;
        }
        if !self.shape_bound {
            shape.bind(out, SHAPE, manager);
            self.shape_bound = true;
        }
        if self.device.is_none() {
            message(out, manager, 1, &[device, pointer]);
            self.device = Some(pointer);
        }
        if !self.shown {
            message(out, device, 1, &[serial, DEFAULT]);
            self.shown = true;
        }
    }

    // Create an initially unmapped, input-transparent branch just before
    // Waydroid's own commit. The desynchronized anchor lets the pad move its
    // two-tone cursor even over a static menu. Never commit the app surface.
    pub fn prepare(&mut self, parent: u32, out: &mut Vec<u8>) {
        if let Some(old) = self.parent
            && old != parent
        {
            self.destroy(old, out);
        }
        let Some(pixel) = self.pixel else { return };
        if self.parent.is_some()
            || self.pending != 0
            || self.needs_ids()
            || self.compositor == 0
            || self.subsurfaces == 0
            || self.viewporter == 0
        {
            return;
        }
        let [_, _, manager, empty, clear, black, white, ..] = self.ids;
        let [
            ..,
            anchor,
            base,
            rim,
            rim_sub,
            rim_view,
            core,
            core_sub,
            core_view,
            _,
        ] = self.ids;
        if !self.resources {
            pixel.bind(out, PIXEL, manager);
            message(out, self.compositor, 1, &[empty]); // create_region
            for (id, value, alpha) in [
                (clear, 0, 0),
                (black, 0, u32::MAX),
                (white, u32::MAX, u32::MAX),
            ] {
                message(out, manager, 1, &[id, value, value, value, alpha]);
            }
            self.resources = true;
        }
        for (surface, sub, owner) in [
            (anchor, base, parent),
            (rim, rim_sub, anchor),
            (core, core_sub, rim),
        ] {
            message(out, self.compositor, 0, &[surface]);
            message(out, self.subsurfaces, 1, &[sub, surface, owner]);
            message(out, surface, 5, &[empty]); // set_input_region
        }
        message(out, base, 5, &[]); // wl_subsurface.set_desync
        message(out, core_sub, 1, &[3, 3]);
        for (surface, view, color, size) in
            [(core, core_view, white, 11), (rim, rim_view, black, 17)]
        {
            message(out, self.viewporter, 1, &[view, surface]);
            message(out, view, 2, &[size, size]);
            attach(out, surface, color, size);
        }
        self.parent = Some(parent);
    }

    pub fn can_steer(&self, parent: u32) -> bool {
        self.parent == Some(parent)
    }

    pub fn draw(&mut self, position: Option<Vec2>, out: &mut Vec<u8>) {
        let point = position.map(|p| (p.x.round() as u32, p.y.round() as u32));
        let request_frame = point.is_some() && !self.ready && self.frame == Frame::Idle;
        if self.parent.is_none() || point == self.position && !request_frame {
            return;
        }
        let [_, _, _, _, clear, _, _, anchor, _, _, rim_sub, ..] = self.ids;
        if let Some((x, y)) = point {
            message(out, rim_sub, 1, &[x.saturating_sub(8), y.saturating_sub(8)]);
            if request_frame {
                message(out, anchor, 3, &[self.ids[FRAME]]);
                self.frame = Frame::Requested;
            }
            if self.position.is_none() {
                attach(out, anchor, clear, 1);
            } else {
                message(out, anchor, 6, &[]);
            }
        } else {
            attach(out, anchor, 0, 1);
            self.cancel_frame();
        }
        self.position = point;
    }

    fn cancel_frame(&mut self) {
        self.ready = false;
        if self.frame == Frame::Requested {
            self.frame = Frame::Cancelled;
        }
    }

    pub fn destroy(&mut self, id: u32, out: &mut Vec<u8>) {
        for binding in [&mut self.subsurfaces, &mut self.viewporter] {
            if *binding == id {
                *binding = 0;
            }
        }
        if self.parent != Some(id) {
            return;
        }
        // Destroy viewports and roles before their wl_surfaces, child first.
        for index in (ANCHOR..FRAME).rev() {
            message(out, self.ids[index], 0, &[]);
            self.pending |= 1 << index;
        }
        self.parent = None;
        self.position = None;
        self.cancel_frame();
    }
}

fn attach(out: &mut Vec<u8>, surface: u32, buffer: u32, size: u32) {
    message(out, surface, 1, &[buffer, 0, 0]);
    message(out, surface, 2, &[0, 0, size, size]);
    message(out, surface, 6, &[]);
}
