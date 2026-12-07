use std::rc::Rc;

use anyhow::Result;
use gtk4::{self as gtk, gdk, prelude::*};

use crate::actions::set_footer;
use crate::components::{hbox, label, pack, ui, vbox};
use crate::state::AppState;

pub(crate) fn prompt_secret_alias<F: Fn(&Rc<AppState>, String) -> Result<()> + 'static>(
    s: &Rc<AppState>,
    parent: &gtk::Window,
    title: &str,
    def: &str,
    on_accept: F,
) {
    let Some(root) = parent
        .child()
        .and_then(|c| c.downcast::<gtk::Overlay>().ok())
    else {
        return set_footer(s, "Secret prompt failed: overlay root is unavailable");
    };
    s.dismiss_dialog();
    let scrim = ui!(vbox(0, "inline-dialog-scrim") => set_hexpand(true), set_vexpand(true));
    let panel = ui!(vbox(8, "inline-dialog") => set_halign(gtk::Align::Center), set_valign(gtk::Align::Center), set_width_request(320));
    let alias = ui!(gtk::Entry::new() => add_css_class("inline-dialog-entry"), set_text(def));
    let actions = ui!(hbox(6, "inline-dialog-actions") => set_halign(gtk::Align::End));
    let cancel = gtk::Button::with_label("Cancel");
    let save = ui!(gtk::Button::with_label("Save") => add_css_class("primary-button"));
    pack!(actions; &cancel, &save);
    pack!(panel; &label(title, "inline-dialog-title", false), &alias, &actions);
    root.add_overlay(&scrim);
    root.add_overlay(&panel);
    s.r.prompt_active.set(true);
    *s.r.active_dialog.borrow_mut() = Some((root, panel, scrim));
    let close = |st: &Rc<AppState>| {
        st.dismiss_dialog();
        st.search_entry.grab_focus();
    };
    let (st, al, cb) = (Rc::clone(s), alias.clone(), Rc::new(on_accept));
    let submit = Rc::new(move || match cb(&st, al.text().to_string()) {
        Ok(()) => close(&st),
        Err(e) => set_footer(&st, &format!("Secret failed: {e:#}")),
    });
    let (sc, sk, s1, s2) = (Rc::clone(s), Rc::clone(s), Rc::clone(&submit), submit);
    cancel.connect_clicked(move |_| close(&sc));
    save.connect_clicked(move |_| s1());
    alias.connect_activate(move |_| s2());
    let ctrl = gtk::EventControllerKey::new();
    ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            close(&sk);
            gtk::glib::Propagation::Stop
        } else {
            gtk::glib::Propagation::Proceed
        }
    });
    alias.add_controller(ctrl);
    alias.grab_focus();
}
