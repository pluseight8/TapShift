//! Handlers for Waydroid HWC. wl-proxy owns the protocol versions, object
//! lifetimes, file descriptors, framing, and forwarding of all other events.
use super::seat::Seat;
use crate::controls::{Area, Point, settings::F8};
use std::{
    borrow::Cow,
    cell::RefCell,
    rc::{Rc, Weak},
};
use wl_proxy::{
    fixed::Fixed,
    object::{Object, ObjectCoreApi, ObjectRcUtils},
    protocols::{
        ObjectInterface,
        cursor_shape_v1::wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
        wayland::{
            wl_compositor::{WlCompositor, WlCompositorHandler},
            wl_display::{WlDisplay, WlDisplayHandler},
            wl_keyboard::{WlKeyboard, WlKeyboardHandler, WlKeyboardKeyState},
            wl_pointer::{WlPointer, WlPointerButtonState, WlPointerHandler},
            wl_registry::{WlRegistry, WlRegistryHandler},
            wl_seat::{WlSeat, WlSeatCapability as Caps, WlSeatHandler},
            wl_subcompositor::{WlSubcompositor, WlSubcompositorHandler},
            wl_subsurface::{WlSubsurface, WlSubsurfaceHandler},
            wl_surface::{WlSurface, WlSurfaceHandler},
            wl_touch::{WlTouch, WlTouchHandler},
        },
        xdg_shell::{
            xdg_surface::{XdgSurface, XdgSurfaceHandler},
            xdg_toplevel::{XdgToplevel, XdgToplevelHandler},
            xdg_wm_base::{XdgWmBase, XdgWmBaseHandler},
        },
    },
};

type Shared = Rc<RefCell<Seat>>;
pub(super) fn install(display: &Rc<WlDisplay>, seat: &Shared) {
    display.set_handler(Desktop(seat.clone()));
}

#[derive(Clone)]
struct Desktop(Shared);

impl WlDisplayHandler for Desktop {
    fn handle_get_registry(&mut self, this: &Rc<WlDisplay>, registry: &Rc<WlRegistry>) {
        this.send_get_registry(registry);
        registry.set_handler(self.clone());
    }
}

impl WlRegistryHandler for Desktop {
    fn handle_global(
        &mut self,
        reg: &Rc<WlRegistry>,
        name: u32,
        interface: ObjectInterface,
        version: u32,
    ) {
        self.0.borrow_mut().graphics.global(reg, name, interface);
        reg.send_global(name, interface, version);
    }

    fn handle_bind(&mut self, reg: &Rc<WlRegistry>, name: u32, id: Rc<dyn Object>) {
        if let Some(seat) = id.try_downcast::<WlSeat>() {
            seat.set_handler(Input {
                state: self.0.clone(),
                physical: false,
            });
        } else if let Some(shell) = id.try_downcast::<XdgWmBase>() {
            shell.set_handler(self.clone());
        } else if let Some(sub) = id.try_downcast::<WlSubcompositor>() {
            sub.set_handler(self.clone());
        } else if let Some(comp) = id.try_downcast::<WlCompositor>() {
            comp.set_handler(self.clone());
        }
        reg.send_bind(name, id);
    }
}

impl WlCompositorHandler for Desktop {
    fn handle_create_surface(&mut self, comp: &Rc<WlCompositor>, surface: &Rc<WlSurface>) {
        comp.send_create_surface(surface);
        surface.set_handler(self.clone());
    }
}

impl WlSurfaceHandler for Desktop {
    fn handle_commit(&mut self, surface: &Rc<WlSurface>) {
        self.0.borrow_mut().commit(surface);
        surface.send_commit();
    }

    fn handle_destroy(&mut self, surface: &Rc<WlSurface>) {
        self.0.borrow_mut().remove(surface.unique_id());
        surface.send_destroy();
    }
}

impl XdgWmBaseHandler for Desktop {
    fn handle_get_xdg_surface(
        &mut self,
        base: &Rc<XdgWmBase>,
        id: &Rc<XdgSurface>,
        surface: &Rc<WlSurface>,
    ) {
        base.send_get_xdg_surface(id, surface);
        self.0.borrow_mut().toplevel(surface);
        id.set_handler(Role {
            seat: self.0.clone(),
            surface: surface.unique_id(),
        });
    }
}

#[derive(Clone)]
struct Role {
    seat: Shared,
    surface: u64,
}

impl XdgSurfaceHandler for Role {
    fn handle_get_toplevel(&mut self, xdg: &Rc<XdgSurface>, id: &Rc<XdgToplevel>) {
        xdg.send_get_toplevel(id);
        id.set_handler(self.clone());
    }
    fn handle_set_window_geometry(
        &mut self,
        xdg: &Rc<XdgSurface>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) {
        self.seat
            .borrow_mut()
            .geometry(self.surface, Area::new(x, y, width, height));
        xdg.send_set_window_geometry(x, y, width, height);
    }
    fn handle_destroy(&mut self, xdg: &Rc<XdgSurface>) {
        self.seat.borrow_mut().remove(self.surface);
        xdg.send_destroy();
    }
}

impl XdgToplevelHandler for Role {
    fn handle_set_app_id(&mut self, top: &Rc<XdgToplevel>, app_id: &str) {
        self.seat.borrow_mut().app_id(self.surface, app_id);
        top.send_set_app_id(app_id);
    }
    fn handle_configure(&mut self, top: &Rc<XdgToplevel>, width: i32, height: i32, states: &[u8]) {
        self.seat.borrow_mut().configured(
            self.surface,
            top,
            Area::new(0, 0, width, height),
            states,
        );
        top.send_configure(width, height, states);
    }
    fn handle_destroy(&mut self, top: &Rc<XdgToplevel>) {
        self.seat.borrow_mut().app_id(self.surface, "");
        top.send_destroy();
    }
}

impl WlSubcompositorHandler for Desktop {
    fn handle_get_subsurface(
        &mut self,
        sub: &Rc<WlSubcompositor>,
        id: &Rc<WlSubsurface>,
        surface: &Rc<WlSurface>,
        parent: &Rc<WlSurface>,
    ) {
        sub.send_get_subsurface(id, surface, parent);
        self.0.borrow_mut().child(surface, parent.unique_id());
        id.set_handler(Role {
            seat: self.0.clone(),
            surface: surface.unique_id(),
        });
    }
}

impl WlSubsurfaceHandler for Role {
    fn handle_set_position(&mut self, sub: &Rc<WlSubsurface>, x: i32, y: i32) {
        self.seat
            .borrow_mut()
            .position(self.surface, Point(x.into(), y.into()));
        sub.send_set_position(x, y);
    }
    fn handle_destroy(&mut self, sub: &Rc<WlSubsurface>) {
        self.seat.borrow_mut().remove_child(self.surface);
        sub.send_destroy();
    }
}

struct Input {
    state: Shared,
    physical: bool,
}

impl WlSeatHandler for Input {
    fn handle_capabilities(&mut self, seat: &Rc<WlSeat>, caps: Caps) {
        let mut state = self.state.borrow_mut();
        let physical = caps.contains(Caps::TOUCH);
        state.keyboard_available(caps.contains(Caps::KEYBOARD));
        if self.physical != physical {
            state.stop();
            if !state.native.is_empty()
                && let Some(touch) = state.channel.upgrade()
            {
                touch.send_cancel();
            }
            state.native.clear();
            self.physical = physical;
            if physical
                && let Some(touch) = state.channel.upgrade()
                && touch.server_id().is_none()
            {
                seat.send_get_touch(&touch);
            }
            state.reconcile();
        }
        // This private Wayland seat actually provides wl_touch via the
        // controls below. Android features and device properties are untouched.
        seat.send_capabilities(caps | Caps::TOUCH);
    }
    fn handle_get_keyboard(&mut self, seat: &Rc<WlSeat>, id: &Rc<WlKeyboard>) {
        seat.send_get_keyboard(id);
        id.set_handler(Desktop(self.state.clone()));
    }

    fn handle_get_touch(&mut self, seat: &Rc<WlSeat>, id: &Rc<WlTouch>) {
        if self.physical {
            seat.send_get_touch(id);
        }
        id.set_handler(Desktop(self.state.clone()));
        let mut state = self.state.borrow_mut();
        state.channel = Rc::downgrade(id);
        state.reconcile();
    }

    fn handle_get_pointer(&mut self, seat: &Rc<WlSeat>, id: &Rc<WlPointer>) {
        seat.send_get_pointer(id);
        let mut state = self.state.borrow_mut();
        let shape = state
            .graphics
            .shapes
            .as_ref()
            .map(|m| m.new_send_get_pointer(id));
        state.shape = shape.as_ref().map_or_else(Weak::new, Rc::downgrade);
        id.set_handler(Pointer {
            seat: self.state.clone(),
            shape,
        });
    }
}

fn reserved(key: u32) -> bool {
    matches!(key, 125 | 126)
}

fn held(keys: &[u8]) -> Cow<'_, [u8]> {
    let (codes, rest) = keys.as_chunks::<4>();
    let keep = |k: &[u8; 4]| !reserved(u32::from_ne_bytes(*k));
    if rest.is_empty() && codes.iter().all(keep) {
        return Cow::Borrowed(keys);
    }
    Cow::Owned(
        codes
            .iter()
            .filter(|key| keep(key))
            .flatten()
            .copied()
            .collect(),
    )
}

impl WlKeyboardHandler for Desktop {
    fn handle_enter(
        &mut self,
        kb: &Rc<WlKeyboard>,
        serial: u32,
        surface: &Rc<WlSurface>,
        keys: &[u8],
    ) {
        self.0.borrow_mut().focus(Some(surface.unique_id()));
        kb.send_enter(serial, surface, &held(keys));
    }

    fn handle_leave(&mut self, kb: &Rc<WlKeyboard>, serial: u32, surface: &Rc<WlSurface>) {
        self.0.borrow_mut().focus(None);
        kb.send_leave(serial, surface);
    }
    fn handle_key(
        &mut self,
        kb: &Rc<WlKeyboard>,
        serial: u32,
        time: u32,
        key: u32,
        state: WlKeyboardKeyState,
    ) {
        if reserved(key) {
            return;
        }
        let mut seat = self.0.borrow_mut();
        if key < 256 && seat.physical(key as u16, state != WlKeyboardKeyState::RELEASED) {
            if key == u32::from(F8) {
                seat.arrow();
            }
            return;
        }
        kb.send_key(serial, time, key, state);
    }
    fn handle_release(&mut self, kb: &Rc<WlKeyboard>) {
        self.0.borrow_mut().focus(None);
        kb.send_release();
    }
}

struct Pointer {
    seat: Shared,
    shape: Option<Rc<WpCursorShapeDeviceV1>>,
}

impl WlPointerHandler for Pointer {
    fn handle_enter(
        &mut self,
        ptr: &Rc<WlPointer>,
        serial: u32,
        surface: &Rc<WlSurface>,
        x: Fixed,
        y: Fixed,
    ) {
        let mut seat = self.seat.borrow_mut();
        seat.enter_pointer(surface.unique_id(), serial, x, y);
        ptr.send_enter(serial, surface, x, y);
        seat.arrow();
    }
    fn handle_leave(&mut self, ptr: &Rc<WlPointer>, serial: u32, surface: &Rc<WlSurface>) {
        self.seat.borrow_mut().leave_pointer(surface.unique_id());
        ptr.send_leave(serial, surface);
    }
    fn handle_set_cursor(
        &mut self,
        ptr: &Rc<WlPointer>,
        serial: u32,
        surface: Option<&Rc<WlSurface>>,
        x: i32,
        y: i32,
    ) {
        if !self.seat.borrow().arrow() {
            ptr.send_set_cursor(serial, surface, x, y);
        }
    }
    fn handle_motion(&mut self, ptr: &Rc<WlPointer>, time: u32, x: Fixed, y: Fixed) {
        if !self.seat.borrow_mut().motion(x, y) {
            ptr.send_motion(time, x, y);
        }
    }
    fn handle_button(
        &mut self,
        ptr: &Rc<WlPointer>,
        serial: u32,
        time: u32,
        button: u32,
        state: WlPointerButtonState,
    ) {
        if (0x110..=0x117).contains(&button)
            && self
                .seat
                .borrow_mut()
                .physical(button as u16, state == WlPointerButtonState::PRESSED)
        {
            return;
        }
        ptr.send_button(serial, time, button, state);
    }
    fn handle_release(&mut self, ptr: &Rc<WlPointer>) {
        if let Some(shape) = self.shape.take() {
            shape.send_destroy();
        }
        ptr.send_release();
    }
}

impl WlTouchHandler for Desktop {
    fn handle_down(
        &mut self,
        touch: &Rc<WlTouch>,
        serial: u32,
        time: u32,
        surface: &Rc<WlSurface>,
        id: i32,
        x: Fixed,
        y: Fixed,
    ) {
        let mut seat = self.0.borrow_mut();
        seat.stop();
        seat.native.insert(id);
        touch.send_down(serial, time, surface, id, x, y);
    }
    fn handle_up(&mut self, touch: &Rc<WlTouch>, serial: u32, time: u32, id: i32) {
        let mut seat = self.0.borrow_mut();
        seat.native.remove(&id);
        touch.send_up(serial, time, id);
        seat.reconcile();
    }
    fn handle_cancel(&mut self, touch: &Rc<WlTouch>) {
        let mut seat = self.0.borrow_mut();
        seat.stop();
        seat.native.clear();
        touch.send_cancel();
        seat.reconcile();
    }
    fn handle_release(&mut self, touch: &Rc<WlTouch>) {
        let mut seat = self.0.borrow_mut();
        if seat.channel.ptr_eq(&Rc::downgrade(touch)) {
            seat.stop();
            seat.channel = Weak::new();
        }
        if touch.server_id().is_some() {
            touch.send_release();
        } else {
            touch.delete_id();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_super_keys_remain_desktop_shortcuts() {
        let keys = [125_u32, 17, 126, 56].map(u32::to_ne_bytes).concat();
        assert_eq!(&*held(&keys), &[17_u32, 56].map(u32::to_ne_bytes).concat());
        assert_eq!(&*held(&[1, 2, 3]), &[] as &[u8]);
    }
}
