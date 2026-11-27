//! A persistent worker thread owned by the NVN context for running speculative work alongside front-end decode.

use std::any::Any;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;

#[derive(Clone, Copy)]
struct TaskPtr(*mut (dyn FnMut() + Send));

// SAFETY: `TaskPtr` is only dereferenced by the worker while `run_with` blocks until completion.
unsafe impl Send for TaskPtr {}

struct Shared {
    job: Option<TaskPtr>,
    done: bool,
    closed: bool,
    panic: Option<Box<dyn Any + Send>>,
}

struct Inner {
    state: Mutex<Shared>,
    work: Condvar,
    finished: Condvar,
}

/// Runs a held submit's speculative work on one persistent thread owned by `Gpu`.
pub(super) struct PrewalkWorker {
    inner: Arc<Inner>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl PrewalkWorker {
    /// Creates an idle worker whose OS thread spawns lazily on the first held submit.
    pub(super) fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(Shared {
                    job: None,
                    done: false,
                    closed: false,
                    panic: None,
                }),
                work: Condvar::new(),
                finished: Condvar::new(),
            }),
            thread: Mutex::new(None),
        }
    }

    fn ensure_started(&self) -> bool {
        let mut handle = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if handle.is_some() {
            return true;
        }
        let inner = Arc::clone(&self.inner);
        let Ok(h) = std::thread::Builder::new()
            .name("nxkit-prewalk".into())
            .spawn(move || loop_fn(&inner))
        else {
            return false;
        };
        *handle = Some(h);
        true
    }

    /// Runs `bg` (if `Some`) on the persistent worker concurrently with `fg` on the calling thread, joining before return.
    pub(super) fn run_with<'a>(
        &self,
        bg: Option<Box<dyn FnOnce() + Send + 'a>>,
        fg: impl FnOnce(),
    ) {
        let Some(job) = bg else {
            fg();
            return;
        };
        let mut slot = Some(job);
        let mut thunk = move || {
            if let Some(f) = slot.take() {
                f();
            }
        };
        let ptr: *mut (dyn FnMut() + Send + 'a) = &mut thunk;
        // SAFETY: `ptr` is erased to `'static` only for transport while `run_with` blocks until `finished`.
        let static_ptr: *mut (dyn FnMut() + Send) = unsafe { std::mem::transmute(ptr) };
        if !self.ensure_started() {
            fg();
            thunk();
            return;
        }
        {
            let mut g = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            g.done = false;
            g.panic = None;
            g.job = Some(TaskPtr(static_ptr));
            self.inner.work.notify_one();
        }
        let fg_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(fg));
        let mut g = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while !g.done {
            g = self
                .inner
                .finished
                .wait(g)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let bg_panic = g.panic.take();
        drop(g);
        if let Err(p) = fg_res {
            std::panic::resume_unwind(p);
        }
        if let Some(p) = bg_panic {
            std::panic::resume_unwind(p);
        }
    }
}

impl Drop for PrewalkWorker {
    fn drop(&mut self) {
        let mut g = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        g.closed = true;
        self.inner.work.notify_all();
        drop(g);
        if let Some(h) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = h.join();
        }
    }
}

fn loop_fn(inner: &Inner) {
    let mut g = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        while g.job.is_none() && !g.closed {
            g = inner.work.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
        if g.closed && g.job.is_none() {
            return;
        }
        let Some(ptr) = g.job.take() else {
            continue;
        };
        drop(g);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: caller blocks on `finished` while `ptr` remains live on its stack.
            unsafe { (*ptr.0)() };
        }));
        g = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        g.panic = res.err();
        g.done = true;
        inner.finished.notify_one();
    }
}
