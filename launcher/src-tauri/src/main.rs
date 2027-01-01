//! The launcher: the user's games, drives, console files and settings in a
//! web view. The console is in this program too: started with [`console::ARGUMENT`]
//! it is the console's window instead.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod console;
mod drives;
mod library;
mod settings;
mod setup;
mod updates;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The folder with the user's settings and their console's files.
pub struct Home(PathBuf);

/// What is in there stays usable after a command that broke down.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn main() {
    if std::env::args_os().nth(1).is_some_and(|a| a == console::ARGUMENT) {
        return xe_view::run(std::env::args().skip(2));
    }
    let mut args = std::env::args_os().skip(1);
    let user = args.next().filter(|a| a == "--user").and_then(|_| args.next());
    let home = user.map_or_else(xe_boot::settings::home, PathBuf::from);
    // The browser would take it from its own program's folder otherwise.
    let home = std::path::absolute(&home).unwrap_or(home);
    let browser = home.join("browser");
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(settings::Trouble::look(&home))
        .manage(Home(home))
        .manage(console::Console::default())
        .manage(drives::Drives::default())
        .manage(library::Pictures::default())
        .manage(setup::Files::default())
        .manage(setup::Known::default())
        .manage(updates::Download::default())
        .register_uri_scheme_protocol("picture", |ctx, request| library::serve(ctx.app_handle(), &request))
        .invoke_handler(tauri::generate_handler![
            console::order,
            console::play,
            console::running,
            drives::add_drives,
            drives::connect_drive,
            drives::copy_out,
            drives::disconnect_drive,
            drives::drives,
            drives::format_drive,
            drives::grow_drive,
            drives::install,
            drives::make_drive,
            drives::new_drive_name,
            drives::pick_drive_folder,
            drives::unlink_drive,
            library::library,
            library::look_inside,
            library::reveal,
            library::set_cover,
            settings::add_folder,
            settings::bind_button,
            settings::bind_key,
            settings::change_console_options,
            settings::change_settings,
            settings::clear_cache,
            settings::console_options,
            settings::controls,
            settings::open_game_bar_settings,
            settings::open_home,
            settings::open_licenses,
            settings::preferences,
            settings::remove_folder,
            settings::reset_controls,
            setup::add_files,
            setup::about_console,
            setup::console_files,
            setup::new_console,
            setup::own_consoles,
            setup::pick_files,
            setup::rename_console,
            setup::reset_console,
            setup::type_key,
            setup::unlink_console,
            setup::use_console,
            updates::add_update,
            updates::delete_update,
            updates::download_update,
            updates::is_update,
            updates::pick_update,
            updates::stop_download,
            updates::update_warnings,
            updates::updates,
            updates::use_update,
        ])
        // Here rather than from the configuration, to keep what the browser stores with
        // everything else of the user's.
        .setup(move |app| {
            let window = &app.config().app.windows[0];
            tauri::WebviewWindowBuilder::from_config(app, window)?.data_directory(browser).build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("the launcher's window could not be opened");
}
