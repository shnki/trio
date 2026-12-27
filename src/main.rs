#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agents;
mod lang;
mod render;
mod room;
mod store;

use room::{Cmd, Room};
use store::{Settings, Store};
use tauri::{Manager, State, WebviewWindow};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

struct Door(UnboundedSender<Cmd>);

impl Door {
    fn pass(&self, cmd: Cmd) {
        let _ = self.0.send(cmd);
    }
}

/// The page is ready to listen: show the window and tell it everything.
#[tauri::command]
fn hello(door: State<Door>, window: WebviewWindow, system: String) {
    let _ = window.show();
    door.pass(Cmd::Hello(system));
}

#[tauri::command]
fn send(door: State<Door>, text: String, target: String) {
    door.pass(Cmd::Send { text, target });
}

#[tauri::command]
fn keep_going(door: State<Door>) {
    door.pass(Cmd::Continue);
}

#[tauri::command]
fn stop(door: State<Door>) {
    door.pass(Cmd::Stop);
}

#[tauri::command]
fn new_chat(door: State<Door>) {
    door.pass(Cmd::New);
}

#[tauri::command]
fn open_chat(door: State<Door>, id: String) {
    door.pass(Cmd::Open(id));
}

#[tauri::command]
fn delete_chat(door: State<Door>, id: String) {
    door.pass(Cmd::Delete(id));
}

#[tauri::command]
fn save_settings(door: State<Door>, settings: Settings) {
    door.pass(Cmd::Settings(settings));
}

#[tauri::command]
fn retry(door: State<Door>) {
    door.pass(Cmd::Retry);
}

#[tauri::command]
fn open_link(url: String) {
    if render::is_web_link(&url) {
        let _ = open::that_detached(url);
    }
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let store = Store::open(app.path().app_data_dir()?);
            let (tx, rx) = unbounded_channel();
            app.manage(Door(tx));
            tauri::async_runtime::spawn(Room::new(app.handle().clone(), store).run(rx));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            hello, send, keep_going, stop, new_chat, open_chat, delete_chat, save_settings, retry, open_link
        ])
        .run(tauri::generate_context!())
        .expect("Trio could not start");
}
