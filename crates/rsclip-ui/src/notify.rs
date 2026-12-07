use std::{io::ErrorKind, os::fd::AsRawFd, os::unix::net::UnixDatagram, path::Path, rc::Rc};

use anyhow::{Context, Result};
use gtk4::{self as gtk, prelude::*};
use rsclip_core::notify::{CHANGE_EVENT, FAVICON_EVENT, SHOW_EVENT, TOGGLE_EVENT};

use crate::actions::refresh::{
    current_selected_index, refresh_entries, refresh_entries_at_index, rerender_link_rows,
};
use crate::actions::set_footer;
use crate::state::AppState;

pub(crate) fn install_change_listener(
    state: &Rc<AppState>,
    window: &gtk::ApplicationWindow,
    socket_path: &Path,
) -> Result<()> {
    if let Err(err) = std::fs::remove_file(socket_path)
        && err.kind() != ErrorKind::NotFound
    {
        return Err(err)
            .with_context(|| format!("removing stale socket {}", socket_path.display()));
    }
    let socket = UnixDatagram::bind(socket_path)
        .with_context(|| format!("binding notification socket {}", socket_path.display()))?;
    socket.set_nonblocking(true)?;
    let (fd, st, win) = (socket.as_raw_fd(), Rc::clone(state), window.clone());
    gtk::glib::source::unix_fd_add_local(fd, gtk::glib::IOCondition::IN, move |_, _| {
        let (mut buf, mut changed, mut favicons) = ([0u8; 64], false, false);
        loop {
            match socket.recv(&mut buf) {
                Ok(n) => match &buf[..n] {
                    e if e == CHANGE_EVENT => changed = true,
                    e if e == FAVICON_EVENT => favicons = true,
                    e if e == TOGGLE_EVENT => crate::window::toggle_overlay(&st, &win),
                    e if e == SHOW_EVENT => crate::window::show_overlay(&st, &win),
                    _ => {}
                },
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => {
                    set_footer(&st, &format!("Notification listener failed: {e}"));
                    return gtk::glib::ControlFlow::Break;
                }
            }
        }
        if changed {
            if win.is_visible() {
                let idx = current_selected_index(&st);
                crate::events::report(&st, "Refresh failed", refresh_entries_at_index(&st, idx));
            } else {
                let _ = refresh_entries(&st);
            }
        }
        if favicons {
            crate::components::list::clear_favicon_cache();
            rerender_link_rows(&st);
        }
        gtk::glib::ControlFlow::Continue
    });
    Ok(())
}
