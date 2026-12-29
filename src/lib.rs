extern crate self as simple_window_manager_rs;

mod prompt_page;
pub mod bar;
mod bar_renderer;
pub mod border;
pub mod builtin_pickers;
pub mod cloak;
pub mod commands;
pub mod config;
pub mod document_picker;
mod drawing;
pub mod drop_target;
mod egui_command_menu;
mod egui_d3d11;
mod egui_data_menu;
mod egui_file_menu;
mod egui_native;
mod egui_process_menu;
mod egui_switcher_menu;
pub mod egui_window_menu;
pub mod error_log;
pub mod extensions;
pub mod file_preview;
mod gpu;
mod input;
pub mod layout;
pub mod list_windows;
pub mod mailbox;
mod mailbox_picker;
pub mod markdown_document;
pub mod model;
pub mod palette;
pub mod picker;
pub mod platform;
pub mod platform_error;
pub mod process;
pub mod restore;
pub mod runtime;
pub mod screenshot;
pub mod snapshot;
pub mod status;
pub mod ui;
pub mod worker;

pub mod user_config {
    include!(env!("SWM_CONFIG_RS_RESOLVED"));
}

pub use config::Configuration;
pub use layout::Layout;
pub use model::{
    Client, ClientData, ClientId, Monitor, MonitorId, Rect, WindowManagerState, Workspace,
    WorkspaceId,
};
