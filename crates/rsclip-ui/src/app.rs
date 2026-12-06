use std::{cell::RefCell, rc::Rc};

use anyhow::Result;
use gio::prelude::*;
use gtk4::{self as gtk, prelude::*};

use crate::cli::UiCommand;

pub(crate) fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match crate::cli::parse_args(&args)? {
        UiCommand::List(a) => return crate::cli::cmd_list(&a),
        UiCommand::Help => {
            crate::cli::print_help();
            return Ok(());
        }
        cmd @ (UiCommand::Show | UiCommand::Toggle) => {
            let ev = if cmd == UiCommand::Toggle {
                rsclip_core::notify::TOGGLE_EVENT
            } else {
                rsclip_core::notify::SHOW_EVENT
            };
            if rsclip_core::RsclipPaths::discover()
                .is_ok_and(|p| rsclip_core::notify::send_ui_command(&p, ev))
            {
                return Ok(());
            }
        }
        UiCommand::Preload | UiCommand::QuitUi => {}
    }
    anyhow::ensure!(
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        "rsclip overlay requires Wayland"
    );
    let app = gtk::Application::new(
        Some("io.github.radhey.rsclip"),
        gio::ApplicationFlags::HANDLES_COMMAND_LINE,
    );
    let rt = Rc::new(RefCell::new(None::<crate::window::UiRuntime>));
    app.connect_command_line(move |app, cli| {
        let a: Vec<_> = cli
            .arguments()
            .into_iter()
            .skip(1)
            .map(|x| x.to_string_lossy().into_owned())
            .collect();
        match handle_command(app, &rt, &a) {
            Ok(()) => gtk::glib::ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("rsclip: {err:#}");
                gtk::glib::ExitCode::FAILURE
            }
        }
    });
    let st = app.run();
    anyhow::ensure!(
        st == gtk::glib::ExitCode::SUCCESS,
        "rsclip exited with status {}",
        st.get()
    );
    Ok(())
}

fn handle_command(
    app: &gtk::Application,
    rt: &Rc<RefCell<Option<crate::window::UiRuntime>>>,
    args: &[String],
) -> Result<()> {
    match crate::cli::parse_args(args)? {
        UiCommand::QuitUi => app.quit(),
        UiCommand::List(a) => crate::cli::cmd_list(&a)?,
        UiCommand::Help => crate::cli::print_help(),
        cmd @ (UiCommand::Show | UiCommand::Toggle | UiCommand::Preload) => {
            if rt.borrow().is_none() {
                match crate::window::build_ui(app) {
                    Ok(ui) => *rt.borrow_mut() = Some(ui),
                    Err(err) => {
                        app.quit();
                        return Err(err);
                    }
                }
            }
            if let Some(ui) = rt.borrow().as_ref() {
                match cmd {
                    UiCommand::Show => ui.show_reset()?,
                    UiCommand::Toggle => crate::window::toggle_overlay(&ui.state, &ui.window),
                    UiCommand::Preload => {
                        WidgetExt::realize(&ui.window);
                        crate::window::sync_topbar_from_state(&ui.state);
                        crate::actions::update_mode_controls(&ui.state);
                        crate::actions::refresh::refresh_entries(&ui.state)?;
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
