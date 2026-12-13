//! Shared 2-thread Tokio runtime bridge for asynchronous Linux hardware and network services.
//!
//! Keeps background worker overhead strictly bounded (`worker_threads(2)`) while delivering
//! events back to the GTK4 main loop via `async-channel` and `glib::spawn_future_local`.

use std::sync::OnceLock;

use tokio::runtime::{Builder, Runtime};

/// Fixed worker thread count for the application's shared Tokio runtime.
pub const TOKIO_WORKER_THREADS: usize = 2;

static SHARED_RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// Returns the process-wide 2-worker-thread Tokio runtime initialized lazily on first use.
pub fn shared_runtime() -> &'static Runtime {
    SHARED_RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(TOKIO_WORKER_THREADS)
            .thread_name("sumo-tokio")
            .enable_all()
            .build()
            .unwrap_or_else(|err| {
                panic!("[sumo-app] failed to build 2-thread Tokio runtime: {err}")
            })
    })
}
