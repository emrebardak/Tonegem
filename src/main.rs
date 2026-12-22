// Hide the console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app;
mod auth;
mod config;
mod media;
mod cache;
mod soloist;
mod taskbar;
mod theme;
mod widgets;

/// Window/taskbar icon (the exe icon comes from build.rs).
fn icon() -> eframe::egui::IconData {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("icon.png").into_rgba8();
    let (width, height) = img.dimensions();
    eframe::egui::IconData { rgba: img.into_raw(), width, height }
}

/// True if Tonegem is already running; then its window is brought to the front.
fn already_running() -> bool {
    use windows_sys::{
        core::w,
        Win32::{
            Foundation::{GetLastError, ERROR_ALREADY_EXISTS},
            System::Threading::CreateMutexW,
            UI::WindowsAndMessaging::{FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE},
        },
    };
    // SAFETY: plain Win32 calls with valid arguments. The mutex handle is deliberately kept
    // open: Windows closes it when Tonegem exits, even after a crash.
    unsafe {
        // Debug builds have their own name, so `cargo run` works while Tonegem is open.
        let name = if cfg!(debug_assertions) { w!("Local\\Tonegem-debug") } else { w!("Local\\Tonegem-single-instance") };
        let mutex = CreateMutexW(std::ptr::null(), 0, name);
        if mutex.is_null() || GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        // "Window Class" is winit's class name: skips e.g. a folder window named "Tonegem".
        let window = FindWindowW(w!("Window Class"), w!("Tonegem"));
        if !window.is_null() {
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_RESTORE);
            }
            SetForegroundWindow(window);
        }
        true
    }
}

fn main() -> eframe::Result {
    env_logger::init();
    if already_running() {
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Tonegem")
            .with_inner_size([1000.0, 650.0])
            .with_min_inner_size([640.0, 400.0])
            .with_icon(icon()),
        // OpenGL: on a laptop with two GPUs, wgpu (DX12/Vulkan) loads both drivers and
        // costs ~3x the memory (measured: 437 MB vs ~150 MB private). See docs/ARCHITECTURE.md.
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Tonegem",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
