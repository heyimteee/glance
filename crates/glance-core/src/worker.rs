//! Managed background workers with one lifecycle: named OS thread, cooperative cancellation,
//! contained panics, and bounded shutdown (grace, then detach).
//!
//! Audit finding 12-F2 documented five hand-rolled worker lifecycles with five shutdown
//! policies; four of them joined unconditionally from the main thread on quit or teardown,
//! allowing a hung AppleScript, XPC call, or probe to block app exit. This module enforces
//! one contract by construction:
//!
//! - Every worker runs on a named OS thread (`std::thread::Builder::new().name(...)`).
//! - Shutdown signals a [`ShutdownToken`] that wakes both [`ShutdownToken::wait_timeout`]
//!   and any attached [`WorkerReceiver`] immediately — never waiting out a poll interval.
//! - Panics inside the worker body are caught (`catch_unwind`), logged as a structured
//!   `worker.panic` diagnostic event (with the payload hashed per the privacy contract),
//!   and complete the worker cleanly without poisoning the host.
//! - [`WorkerHandle::stop`] (and [`Drop`]) waits at most `grace` for completion, then joins
//!   immediately if exited or detaches cleanly with a `worker.detach` diagnostic event if
//!   still blocked. Quit can never hang waiting for a stuck worker.

use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::diag::{self, Level};

/// Default grace period a worker handle waits on [`Drop`] or
/// [`WorkerHandle::stop_with_default_grace`] before detaching a blocked thread.
pub const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_millis(50);

/// Configuration for spawning a managed background worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerConfig {
    /// OS thread name and diagnostic identifier (e.g. `"glance-media"`).
    pub name: String,
    /// Grace window used by [`WorkerHandle::stop_with_default_grace`] and [`Drop`].
    pub shutdown_grace: Duration,
}

impl WorkerConfig {
    /// Creates a configuration with the given worker name and [`DEFAULT_SHUTDOWN_GRACE`].
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
        }
    }

    /// Overrides the default shutdown grace window used by [`Drop`] and
    /// [`WorkerHandle::stop_with_default_grace`].
    pub fn with_shutdown_grace(mut self, grace: Duration) -> Self {
        self.shutdown_grace = grace;
        self
    }
}

/// Result of stopping a managed worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownOutcome {
    /// The worker exited cleanly within the grace window and its OS thread was joined.
    Joined,
    /// The worker did not exit within the grace window; its OS thread was detached to
    /// guarantee bounded shutdown and a `worker.detach` diagnostic event was emitted.
    DetachedAfterGrace,
    /// The worker exited via a contained panic (logged as `worker.panic`) and its OS
    /// thread was joined cleanly.
    Panicked,
    /// The worker had already been stopped by an earlier call.
    AlreadyStopped,
}

/// Outcome of a timed receive on a [`WorkerReceiver`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecvOutcome<T> {
    /// A queued message was delivered.
    Message(T),
    /// The timeout elapsed with no message and no shutdown.
    Timeout,
    /// Shutdown was requested or all senders were dropped with an empty queue.
    Closed,
}

struct CancelState {
    cancelled: AtomicBool,
    lock: Mutex<()>,
    wake: Condvar,
}

impl CancelState {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            lock: Mutex::new(()),
            wake: Condvar::new(),
        }
    }

    fn cancel(&self) {
        let guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.cancelled.store(true, Ordering::Release);
        drop(guard);
        self.wake.notify_all();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Cooperative cancellation token shared with a running worker.
///
/// Cloning produces another handle to the same cancellation signal.
#[derive(Clone)]
pub struct ShutdownToken {
    state: Arc<CancelState>,
}

impl fmt::Debug for ShutdownToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShutdownToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl ShutdownToken {
    /// Returns `true` once shutdown has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.state.is_cancelled()
    }

    /// Blocks the current thread until shutdown is requested.
    pub fn wait(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut guard = self
            .state
            .lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while !self.state.cancelled.load(Ordering::Acquire) {
            guard = self
                .state
                .wake
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Waits up to `duration` for shutdown to be requested.
    ///
    /// Returns `true` if shutdown was requested before `duration` elapsed (or was already
    /// requested), and `false` if the full `duration` elapsed without cancellation.
    pub fn wait_timeout(&self, duration: Duration) -> bool {
        if self.is_cancelled() {
            return true;
        }
        if duration.is_zero() {
            return self.is_cancelled();
        }
        let deadline = Instant::now() + duration;
        let mut guard = self
            .state
            .lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if self.state.cancelled.load(Ordering::Acquire) {
                return true;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (next_guard, wait_result) = self
                .state
                .wake
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
            if self.state.cancelled.load(Ordering::Acquire) {
                return true;
            }
            if wait_result.timed_out() {
                return false;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Completion {
    Running,
    Finished,
    Panicked,
}

struct CompletionState {
    state: Mutex<Completion>,
    done: Condvar,
}

impl CompletionState {
    fn new() -> Self {
        Self {
            state: Mutex::new(Completion::Running),
            done: Condvar::new(),
        }
    }

    fn mark(&self, completion: Completion) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = completion;
        drop(guard);
        self.done.notify_all();
    }

    fn current(&self) -> Completion {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_timeout(&self, grace: Duration) -> Completion {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if *guard != Completion::Running || grace.is_zero() {
            return *guard;
        }
        let deadline = Instant::now() + grace;
        loop {
            if *guard != Completion::Running {
                return *guard;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return *guard;
            };
            if remaining.is_zero() {
                return *guard;
            }
            let (next_guard, wait_result) = self
                .done
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
            if *guard != Completion::Running || wait_result.timed_out() {
                return *guard;
            }
        }
    }
}

/// Ensures [`CompletionState`] is always transitioned out of `Running` when the worker
/// thread exits, even if an unexpected unwind occurs outside the inner `catch_unwind`.
struct CompletionGuard {
    state: Arc<CompletionState>,
    completed: bool,
}

impl CompletionGuard {
    fn new(state: Arc<CompletionState>) -> Self {
        Self {
            state,
            completed: false,
        }
    }

    fn finish(mut self, completion: Completion) {
        self.completed = true;
        self.state.mark(completion);
    }
}

impl Drop for CompletionGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.state.mark(Completion::Panicked);
        }
    }
}

struct MailboxQueue<M> {
    messages: VecDeque<M>,
    closed: bool,
    sender_count: usize,
}

struct MailboxInner<M> {
    queue: Mutex<MailboxQueue<M>>,
    wake: Condvar,
}

impl<M> MailboxInner<M> {
    fn new() -> Self {
        Self {
            queue: Mutex::new(MailboxQueue {
                messages: VecDeque::new(),
                closed: false,
                sender_count: 1,
            }),
            wake: Condvar::new(),
        }
    }

    fn close(&self) {
        let mut guard = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        guard.closed = true;
        guard.messages.clear();
        drop(guard);
        self.wake.notify_all();
    }
}

/// Sender half of a cancellation-aware worker mailbox created by
/// [`WorkerHandle::spawn_with_mailbox`].
pub struct WorkerSender<M> {
    inner: Arc<MailboxInner<M>>,
}

impl<M> Clone for WorkerSender<M> {
    fn clone(&self) -> Self {
        let mut guard = self
            .inner
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.sender_count = guard.sender_count.saturating_add(1);
        drop(guard);
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<M> fmt::Debug for WorkerSender<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerSender").finish_non_exhaustive()
    }
}

impl<M> WorkerSender<M> {
    /// Queues a message for the worker.
    ///
    /// Returns `false` if the worker has stopped or been cancelled; never blocks on I/O.
    pub fn send(&self, msg: M) -> bool {
        let mut guard = self
            .inner
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return false;
        }
        guard.messages.push_back(msg);
        drop(guard);
        self.inner.wake.notify_one();
        true
    }
}

impl<M> Drop for WorkerSender<M> {
    fn drop(&mut self) {
        let mut guard = self
            .inner
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.sender_count = guard.sender_count.saturating_sub(1);
        let disconnected = guard.sender_count == 0;
        drop(guard);
        if disconnected {
            self.inner.wake.notify_all();
        }
    }
}

/// Receiver half of a cancellation-aware worker mailbox created by
/// [`WorkerHandle::spawn_with_mailbox`].
///
/// Stopping the owning [`WorkerHandle`] closes the mailbox and wakes any blocked
/// [`recv`](Self::recv) or [`recv_timeout`](Self::recv_timeout) call immediately, even if
/// external callbacks still hold a cloned [`WorkerSender`].
pub struct WorkerReceiver<M> {
    inner: Arc<MailboxInner<M>>,
}

impl<M> fmt::Debug for WorkerReceiver<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerReceiver").finish_non_exhaustive()
    }
}

impl<M> WorkerReceiver<M> {
    /// Blocks until the next message arrives, or returns `None` immediately when shutdown
    /// is requested or when all senders have been dropped and the queue is empty.
    pub fn recv(&self) -> Option<M> {
        let mut guard = self
            .inner
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if guard.closed {
                return None;
            }
            if let Some(msg) = guard.messages.pop_front() {
                return Some(msg);
            }
            if guard.sender_count == 0 {
                return None;
            }
            guard = self
                .inner
                .wake
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Returns the next queued message without blocking, or `None` if closed or empty.
    pub fn try_recv(&self) -> Option<M> {
        let mut guard = self
            .inner
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return None;
        }
        guard.messages.pop_front()
    }

    /// Waits up to `timeout` for the next message, waking immediately on shutdown.
    pub fn recv_timeout(&self, timeout: Duration) -> RecvOutcome<M> {
        let mut guard = self
            .inner
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return RecvOutcome::Closed;
        }
        if let Some(msg) = guard.messages.pop_front() {
            return RecvOutcome::Message(msg);
        }
        if guard.sender_count == 0 {
            return RecvOutcome::Closed;
        }
        if timeout.is_zero() {
            return RecvOutcome::Timeout;
        }
        let deadline = Instant::now() + timeout;
        loop {
            if guard.closed {
                return RecvOutcome::Closed;
            }
            if let Some(msg) = guard.messages.pop_front() {
                return RecvOutcome::Message(msg);
            }
            if guard.sender_count == 0 {
                return RecvOutcome::Closed;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return RecvOutcome::Timeout;
            };
            if remaining.is_zero() {
                return RecvOutcome::Timeout;
            }
            let (next_guard, wait_result) = self
                .inner
                .wake
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
            if guard.closed {
                return RecvOutcome::Closed;
            }
            if let Some(msg) = guard.messages.pop_front() {
                return RecvOutcome::Message(msg);
            }
            if guard.sender_count == 0 {
                return RecvOutcome::Closed;
            }
            if wait_result.timed_out() {
                return RecvOutcome::Timeout;
            }
        }
    }
}

impl<M> Drop for WorkerReceiver<M> {
    fn drop(&mut self) {
        self.inner.close();
    }
}

/// Owned handle for one managed background worker thread.
///
/// Dropping a `WorkerHandle` invokes [`stop`](Self::stop) with the configured
/// `shutdown_grace`, so a worker can never outlive its owner silently or block teardown
/// past its bound.
pub struct WorkerHandle {
    name: String,
    default_grace: Duration,
    cancel: Arc<CancelState>,
    on_cancel: Option<Box<dyn Fn() + Send + Sync>>,
    completion: Arc<CompletionState>,
    join: Option<JoinHandle<()>>,
}

impl fmt::Debug for WorkerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerHandle")
            .field("name", &self.name)
            .field("default_grace", &self.default_grace)
            .field("cancelled", &self.cancel.is_cancelled())
            .field("completion", &self.completion.current())
            .field("stopped", &self.join.is_none())
            .finish()
    }
}

impl WorkerHandle {
    /// Spawns a named background worker receiving a [`ShutdownToken`].
    pub fn spawn<F>(config: WorkerConfig, body: F) -> io::Result<Self>
    where
        F: FnOnce(ShutdownToken) + Send + 'static,
    {
        Self::spawn_internal(config, None, body)
    }

    /// Spawns a named background worker paired with a cancellation-aware mailbox.
    ///
    /// Calling [`request_stop`](Self::request_stop) or [`stop`](Self::stop) closes the
    /// mailbox and wakes any blocked [`WorkerReceiver::recv`] immediately.
    pub fn spawn_with_mailbox<M, F>(
        config: WorkerConfig,
        body: F,
    ) -> io::Result<(WorkerSender<M>, Self)>
    where
        M: Send + 'static,
        F: FnOnce(WorkerReceiver<M>, ShutdownToken) + Send + 'static,
    {
        let mailbox = Arc::new(MailboxInner::new());
        let sender = WorkerSender {
            inner: Arc::clone(&mailbox),
        };
        let receiver = WorkerReceiver {
            inner: Arc::clone(&mailbox),
        };
        let closer: Box<dyn Fn() + Send + Sync> = Box::new(move || mailbox.close());
        let handle =
            Self::spawn_internal(config, Some(closer), move |token| body(receiver, token))?;
        Ok((sender, handle))
    }

    fn spawn_internal<F>(
        config: WorkerConfig,
        on_cancel: Option<Box<dyn Fn() + Send + Sync>>,
        body: F,
    ) -> io::Result<Self>
    where
        F: FnOnce(ShutdownToken) + Send + 'static,
    {
        let cancel = Arc::new(CancelState::new());
        let completion = Arc::new(CompletionState::new());

        let worker_name = config.name.clone();
        let worker_cancel = Arc::clone(&cancel);
        let worker_completion = Arc::clone(&completion);

        let join = thread::Builder::new()
            .name(config.name.clone())
            .spawn(move || {
                let guard = CompletionGuard::new(worker_completion);
                let token = ShutdownToken {
                    state: Arc::clone(&worker_cancel),
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    body(token);
                }));
                let outcome = match result {
                    Ok(()) => Completion::Finished,
                    Err(payload) => {
                        let message = panic_payload_message(payload.as_ref());
                        let during_shutdown = worker_cancel.is_cancelled();
                        diag::event(Level::Error, "worker.panic")
                            .field("name", &worker_name)
                            .field("during_shutdown", during_shutdown)
                            .private("message", message)
                            .emit();
                        Completion::Panicked
                    }
                };
                guard.finish(outcome);
            })?;

        Ok(Self {
            name: config.name,
            default_grace: config.shutdown_grace,
            cancel,
            on_cancel,
            completion,
            join: Some(join),
        })
    }

    /// Configured worker name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Default grace window used by [`stop_with_default_grace`](Self::stop_with_default_grace)
    /// and [`Drop`].
    pub fn shutdown_grace(&self) -> Duration {
        self.default_grace
    }

    /// Returns a clone of this worker's [`ShutdownToken`].
    pub fn shutdown_token(&self) -> ShutdownToken {
        ShutdownToken {
            state: Arc::clone(&self.cancel),
        }
    }

    /// Returns `true` if the worker body has exited (either normally or via a contained panic).
    pub fn is_finished(&self) -> bool {
        self.completion.current() != Completion::Running
    }

    /// Signals cooperative cancellation and wakes any sleeping token wait or mailbox receive
    /// without blocking the caller.
    pub fn request_stop(&self) {
        self.cancel.cancel();
        if let Some(on_cancel) = &self.on_cancel {
            on_cancel();
        }
    }

    /// Signals shutdown and waits up to `grace` for the worker to exit.
    ///
    /// - If the worker exits within `grace`, joins the OS thread immediately and returns
    ///   [`ShutdownOutcome::Joined`] (or [`ShutdownOutcome::Panicked`] if it exited via a
    ///   contained panic).
    /// - If the worker is still blocked after `grace`, detaches the OS thread, emits a
    ///   `worker.detach` warning diagnostic event, and returns
    ///   [`ShutdownOutcome::DetachedAfterGrace`].
    /// - Calling `stop` more than once is idempotent and returns
    ///   [`ShutdownOutcome::AlreadyStopped`].
    pub fn stop(&mut self, grace: Duration) -> ShutdownOutcome {
        let Some(join) = self.join.take() else {
            return ShutdownOutcome::AlreadyStopped;
        };
        self.request_stop();

        match self.completion.wait_timeout(grace) {
            Completion::Finished => {
                if join.join().is_err() {
                    ShutdownOutcome::Panicked
                } else {
                    ShutdownOutcome::Joined
                }
            }
            Completion::Panicked => {
                join.join().ok();
                ShutdownOutcome::Panicked
            }
            Completion::Running => {
                diag::event(Level::Warn, "worker.detach")
                    .field("name", &self.name)
                    .field("grace_ms", grace.as_millis())
                    .emit();
                drop(join);
                ShutdownOutcome::DetachedAfterGrace
            }
        }
    }

    /// Equivalent to `self.stop(self.shutdown_grace())`.
    pub fn stop_with_default_grace(&mut self) -> ShutdownOutcome {
        self.stop(self.default_grace)
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        let _ = self.stop(self.default_grace);
    }
}

fn panic_payload_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "<non-string panic payload>".to_owned())
}
