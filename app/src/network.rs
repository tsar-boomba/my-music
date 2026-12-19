//! Whether the device has a network, from the OS, which is surer than the
//! webview's navigator.onLine. Each platform tells `changed`, where there's
//! no way yet the page's events are all there is

use tauri::AppHandle;

/// Watches the device's network for as long as the app runs
pub fn watch(app: &AppHandle) {
    #[cfg(target_vendor = "apple")]
    apple::watch(app.clone());
    // Android: ConnectivityManager.NetworkCallback would go here
    #[cfg(not(target_vendor = "apple"))]
    let _ = app;
}

/// The device's network came or went
#[cfg_attr(not(target_vendor = "apple"), allow(dead_code))]
fn changed(app: &AppHandle, up: bool) {
    tracing::debug!("network {}", if up { "up" } else { "down" });
    if let Some(remote) = crate::local::remote(app) {
        remote.reach.set_network(up);
    }
}

/// The Network framework's path monitor
#[cfg(target_vendor = "apple")]
mod apple {
    use std::ffi::{c_char, c_int, c_void};

    use block2::RcBlock;
    use tauri::AppHandle;

    /// nw_path_status_t
    const SATISFIED: c_int = 1;
    const UNSATISFIED: c_int = 2;
    const SATISFIABLE: c_int = 3;

    #[link(name = "Network", kind = "framework")]
    unsafe extern "C" {
        fn nw_path_monitor_create() -> *mut c_void;
        fn nw_path_monitor_set_update_handler(
            monitor: *mut c_void,
            handler: &block2::Block<dyn Fn(*mut c_void)>,
        );
        fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *mut c_void);
        fn nw_path_monitor_start(monitor: *mut c_void);
        fn nw_path_get_status(path: *mut c_void) -> c_int;
    }

    // libdispatch, part of libSystem
    unsafe extern "C" {
        fn dispatch_queue_create(label: *const c_char, attr: *mut c_void) -> *mut c_void;
    }

    pub fn watch(app: AppHandle) {
        let handler = RcBlock::new(move |path: *mut c_void| {
            // Safety: the path is valid for the handler's call
            let up = match unsafe { nw_path_get_status(path) } {
                SATISFIED | SATISFIABLE => true,
                UNSATISFIED => false,
                _ => return,
            };
            super::changed(&app, up);
        });
        // Safety: plain calls into the Network framework, the monitor and
        // queue are never released so they live as long as the app. The
        // handler block is copied by the monitor
        unsafe {
            let monitor = nw_path_monitor_create();
            let queue = dispatch_queue_create(c"network".as_ptr(), std::ptr::null_mut());
            nw_path_monitor_set_update_handler(monitor, &handler);
            nw_path_monitor_set_queue(monitor, queue);
            nw_path_monitor_start(monitor);
        }
    }
}
