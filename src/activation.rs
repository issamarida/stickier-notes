//! Coming forward on Wayland. There no program can raise its own window; it needs a token from
//! the program the person used just now. Launchers hand one to what they start, and the board
//! gets one for the note it opens.

use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

/// Where launchers put the token.
pub const VARIABLE: &str = "XDG_ACTIVATION_TOKEN";

/// The token this program was started with.
pub fn from_launch() -> Option<String> {
    std::env::var(VARIABLE).ok()
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod wayland {
    use super::*;
    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_registry, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
    use winit::platform::startup_notify::WindowAttributesExtStartupNotify;
    use winit::platform::wayland::ActiveEventLoopExtWayland;
    use winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };
    use winit::window::ActivationToken;

    struct Nobody;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Nobody {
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
    delegate_noop!(Nobody: XdgActivationV1);

    /// Lets the new window come forward with `token`.
    pub fn with_token(
        attributes: WindowAttributes,
        event_loop: &ActiveEventLoop,
        token: String,
    ) -> WindowAttributes {
        if event_loop.is_wayland() {
            attributes.with_activation_token(ActivationToken::from_raw(token))
        } else {
            attributes
        }
    }

    /// Brings an open window forward with `token`. False if this isn't Wayland, or the desktop
    /// has no such thing.
    pub fn activate(window: &Window, token: &str) -> bool {
        let (Ok(display), Ok(surface)) = (window.display_handle(), window.window_handle()) else {
            return false;
        };
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(surface)) =
            (display.as_raw(), surface.as_raw())
        else {
            return false;
        };
        // SAFETY: both pointers come from the window, which outlives this function, and so does
        // its connection.
        let (connection, surface) = unsafe {
            let backend = Backend::from_foreign_display(display.display.as_ptr().cast());
            let id = ObjectId::from_ptr(WlSurface::interface(), surface.surface.as_ptr().cast());
            (Connection::from_backend(backend), id)
        };
        let Ok(surface) = surface.and_then(|id| WlSurface::from_id(&connection, id)) else {
            return false;
        };
        let Ok((globals, queue)) = registry_queue_init::<Nobody>(&connection) else {
            return false;
        };
        let Ok(activation) = globals.bind::<XdgActivationV1, _, _>(&queue.handle(), 1..=1, ())
        else {
            return false;
        };
        activation.activate(token.to_string(), &surface);
        activation.destroy();
        connection.flush().is_ok()
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use wayland::{activate, with_token};

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn with_token(
    attributes: WindowAttributes,
    _event_loop: &ActiveEventLoop,
    _token: String,
) -> WindowAttributes {
    attributes
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn activate(_window: &Window, _token: &str) -> bool {
    false
}
