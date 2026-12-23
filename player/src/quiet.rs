//! A thread for decoding, on the efficiency cores while there's plenty
//! queued. The same work costs a fraction there, and nobody's waiting for it

use std::{cell::Cell, sync::OnceLock};

use tokio::runtime::{Builder, Handle};

/// Runs what's spawned on it one at a time, for as long as the app does
pub fn handle() -> &'static Handle {
    static HANDLE: OnceLock<Handle> = OnceLock::new();
    HANDLE.get_or_init(|| {
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let handle = runtime.handle().clone();
        std::thread::Builder::new()
            .name("decode".into())
            .spawn(move || runtime.block_on(std::future::pending::<()>()))
            .expect("a thread");
        handle
    })
}

/// Says whether someone's waiting for what this thread does, like a song to start
pub fn hurry(on: bool) {
    thread_local!(static HURRIED: Cell<Option<bool>> = const { Cell::new(None) });
    if HURRIED.replace(Some(on)) != Some(on) {
        class::set(on);
    }
}

/// From another thread, when decoding fell behind. Held back in the
/// background it can't say so itself
pub fn push(on: bool) {
    class::push(on);
}

#[cfg(target_vendor = "apple")]
mod class {
    use std::{
        ffi::c_void,
        ptr::null_mut,
        sync::{
            Mutex,
            atomic::{AtomicPtr, Ordering},
        },
    };

    const USER_INITIATED: u32 = 0x19;
    /// Only the efficiency cores. Utility still ran on the fast ones, and cost
    /// more than not saying anything
    const BACKGROUND: u32 = 0x09;

    unsafe extern "C" {
        fn pthread_self() -> *mut c_void;
        fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
        fn pthread_override_qos_class_start_np(
            thread: *mut c_void,
            class: u32,
            relative: i32,
        ) -> *mut c_void;
        fn pthread_override_qos_class_end_np(pushed: *mut c_void) -> i32;
    }

    /// The decoding thread, which never ends
    static THREAD: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
    /// The override in place, as an address
    static PUSHED: Mutex<Option<usize>> = Mutex::new(None);

    pub fn set(hurry: bool) {
        let class = if hurry { USER_INITIATED } else { BACKGROUND };
        // Safety: only changes how this thread is scheduled
        unsafe {
            THREAD.store(pthread_self(), Ordering::Relaxed);
            pthread_set_qos_class_self_np(class, 0);
        }
    }

    pub fn push(on: bool) {
        let thread = THREAD.load(Ordering::Relaxed);
        let mut pushed = PUSHED.lock().unwrap();
        if thread.is_null() || on == pushed.is_some() {
            return;
        }
        // Safety: the thread lives as long as the app, each override ends once
        unsafe {
            if let Some(old) = pushed.take() {
                pthread_override_qos_class_end_np(old as *mut c_void);
            } else {
                let new = pthread_override_qos_class_start_np(thread, USER_INITIATED, 0);
                *pushed = (!new.is_null()).then_some(new as usize);
            }
        }
    }
}

/// Android: setpriority would go here
#[cfg(not(target_vendor = "apple"))]
mod class {
    pub fn set(_: bool) {}
    pub fn push(_: bool) {}
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn pushes_and_lets_go() {
        super::handle()
            .spawn(async { super::hurry(false) })
            .await
            .unwrap();
        for on in [true, true, false, false, true, false] {
            super::push(on);
        }
        // Still runs things
        assert_eq!(super::handle().spawn(async { 1 }).await.unwrap(), 1);
    }
}
