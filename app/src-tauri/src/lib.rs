//! Tauri shell. Holds no logic of its own: every command forwards to
//! `linkcraft-core`.

use serde::Serialize;

#[derive(Serialize)]
struct CoreInfo {
    version: &'static str,
    protocol_version: u32,
}

#[tauri::command]
fn core_info() -> CoreInfo {
    CoreInfo {
        version: linkcraft_core::version(),
        protocol_version: linkcraft_core::PROTOCOL_VERSION,
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![core_info])
        .run(tauri::generate_context!())
        .expect("error while running LinkCraft");
}
