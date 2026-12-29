#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use simple_window_manager_rs::Configuration;

#[cfg(feature = "heap-profile")]
#[global_allocator]
static ALLOCATOR: dhat::Alloc = dhat::Alloc;

#[cfg(not(feature = "heap-profile"))]
fn main() {
    run();
}

#[cfg(feature = "heap-profile")]
fn main() {
    // Written when this drops: what was allocated where, at the peak and at the end.
    let profiler = dhat::Profiler::builder()
        .file_name(std::env::temp_dir().join("swm-dhat-heap.json"))
        .trim_backtraces(Some(32))
        .build();
    run();
    drop(profiler);
    // Other threads are still running, and allocating behind dhat's spinning
    // lock. A normal exit kills them where they stand, perhaps holding it, and
    // then frees thread-local data through dhat, spinning forever. With the
    // profile written, end here, before anything else can allocate.
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), 0);
    }
}

fn run() {
    // SWM runs elevated: whatever is loaded by name while it runs, as wgpu does with the
    // graphics libraries, comes from System32 only, as build.rs has it for the linked ones.
    let libraries = simple_window_manager_rs::platform_error::check_bool(
        unsafe {
            use windows_sys::Win32::System::LibraryLoader::*;
            SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)
        },
        "SetDefaultDllDirectories",
    );
    simple_window_manager_rs::error_log::initialize();
    if let Err(error) = libraries {
        error.report();
    }
    let startup = tracing::info_span!("startup", stage = tracing::field::Empty);
    let _startup = startup.enter();
    // The C entry point becomes DPI-aware before reading any monitor or window
    // geometry. Doing this later mixes virtualized and physical coordinates.
    startup.record("stage", "dpi_setup");
    if let Err(error) = simple_window_manager_rs::platform_error::check_bool(
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetProcessDPIAware() },
        "SetProcessDPIAware",
    ) {
        error.report();
    }
    startup.record("stage", "single_instance");
    let instance_mutex = match simple_window_manager_rs::platform::acquire_single_instance() {
        Ok(Some(handle)) => handle,
        Ok(None) => return,
        Err(error) => {
            error.report();
            return;
        }
    };
    startup.record("stage", "configuration");
    let mut configuration = Configuration::default();
    simple_window_manager_rs::user_config::configure(&mut configuration);
    startup.record("stage", "desktop_discovery");
    let snapshot =
        match simple_window_manager_rs::snapshot::capture(configuration.float_uwp_windows) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                error.report();
                return;
            }
        };
    startup.record("stage", "runtime_initialization");
    let runtime = simple_window_manager_rs::runtime::Runtime::initialize(configuration, snapshot);
    startup.record("stage", "run");
    if let Err(error) = simple_window_manager_rs::platform::run(runtime, instance_mutex) {
        error.report();
    }
}
