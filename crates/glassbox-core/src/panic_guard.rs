//! Panic guards that work the same in tests and in shipped binaries.
//!
//! Release builds unwind (`panic = "unwind"`, the default), so [`catch`] really catches a panic
//! in a tool handler, a normaliser or a backfill and the process carries on. Outside a guard a
//! panic should still end the process, as it did when release builds aborted: a worker thread
//! that died quietly would leave the app or the MCP server running but no longer doing its job.
//! [`abort_outside_guards`] installs a panic hook that does that; binaries call it first thing in
//! `main` (never in tests, where `#[should_panic]` and the test harness rely on unwinding).

use std::cell::Cell;
use std::panic::UnwindSafe;

thread_local! {
    /// How many [`catch`] calls are running on this thread (they can nest).
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Decrements [`DEPTH`] when the guarded call returns or unwinds.
struct Entered;

impl Entered {
    fn new() -> Self {
        DEPTH.with(|d| d.set(d.get().saturating_add(1)));
        Self
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        // `try_with`: never panic in a destructor, even during thread teardown.
        let _ = DEPTH.try_with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// [`std::panic::catch_unwind`] that marks the call as guarded, so the hook from
/// [`abort_outside_guards`] lets its panic unwind to here instead of aborting.
pub fn catch<F: FnOnce() -> R + UnwindSafe, R>(f: F) -> std::thread::Result<R> {
    let _entered = Entered::new();
    std::panic::catch_unwind(f)
}

/// Whether the current thread is inside a [`catch`].
pub fn guarded() -> bool {
    DEPTH.try_with(|d| d.get() > 0).unwrap_or(false)
}

/// Installs a panic hook that reports the panic as before (the previous hook runs first) and
/// then aborts the process unless the panic happened inside [`catch`].
pub fn abort_outside_guards() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if !guarded() {
            std::process::abort();
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catch_marks_the_call_guarded_and_unmarks_it_after() {
        assert!(!guarded());
        let inside = catch(guarded).expect("no panic");
        assert!(inside);
        assert!(!guarded());
    }

    #[test]
    fn catch_returns_the_panic_and_leaves_the_thread_unguarded() {
        let caught = catch(|| -> u32 { panic!("boom") });
        assert!(caught.is_err());
        assert!(!guarded(), "the depth is restored after unwinding");
    }

    #[test]
    fn nested_catches_stay_guarded_until_the_outermost_returns() {
        let outer = catch(|| {
            let inner = catch(|| -> () { panic!("inner") });
            assert!(inner.is_err());
            guarded()
        });
        assert_eq!(outer.ok(), Some(true));
        assert!(!guarded());
    }

    #[test]
    fn other_threads_are_not_guarded() {
        let other = catch(|| std::thread::spawn(guarded).join().expect("thread ran"));
        assert_eq!(other.ok(), Some(false));
    }

    const CHILD_ENV: &str = "GLASSBOX_PANIC_GUARD_CHILD";

    /// Runs only as the child of the test below: with the hook installed, a guarded panic is
    /// caught and an unguarded one aborts the process.
    #[test]
    fn hook_child() {
        if std::env::var_os(CHILD_ENV).is_none() {
            return;
        }
        abort_outside_guards();
        assert!(catch(|| -> () { panic!("guarded") }).is_err());
        println!("guarded panic caught");
        panic!("unguarded");
    }

    #[test]
    fn the_hook_aborts_only_outside_guards() {
        let exe = std::env::current_exe().expect("test binary path");
        let out = std::process::Command::new(exe)
            .args(["--exact", "panic_guard::tests::hook_child", "--nocapture"])
            .args(["--test-threads", "1"])
            .env(CHILD_ENV, "1")
            .output()
            .expect("run the child");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("guarded panic caught"), "{stdout}");
        assert!(!out.status.success());
        // An unwinding test failure exits with 101; an abort does not.
        assert_ne!(out.status.code(), Some(101), "{:?}", out.status);
    }
}
