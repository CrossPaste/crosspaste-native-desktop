//! Shared idle-memory reclamation helper for Linux UI teardown paths.

use crosspaste_ui_core::AppHost;

/// Triggers non-blocking SQLite page-cache reclamation on the active host (when present) and
/// asks glibc to return freed heap arenas back to the Linux kernel.
pub fn reclaim_idle_memory(host: Option<&AppHost>) {
    if let Some(host) = host {
        host.release_idle_memory();
    }
    #[cfg(target_env = "gnu")]
    // SAFETY: `malloc_trim(0)` is a thread-safe glibc hint with no pointer arguments.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}
