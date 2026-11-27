//! Scoped system shortcut for hover-expanded Shelf paste (#60).
//!
//! The pure machine decides when a hover-expanded notch owns `Cmd+V`; this module owns the
//! backend lifecycle behind that decision. A controller never retries a chord the platform
//! refused: the explicit Shelf path stays available and Glance never falls back to taking
//! keyboard focus.

use std::fmt;

/// The one system-wide accelerator Glance claims, and only while the notch is hover-expanded.
pub const SHELF_PASTE_ACCELERATOR: &str = "cmd+v";

/// A platform shortcut refusal with the context a user-facing log needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShelfPasteShortcutError {
    /// Another app (or an enabled macOS symbolic hotkey) holds the chord. `owner` names it
    /// when the backend can say.
    Conflict { owner: Option<String> },
    /// The backend is unavailable or refused for another reason.
    Unavailable(String),
}

impl fmt::Display for ShelfPasteShortcutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict { owner: Some(owner) } => {
                write!(f, "{SHELF_PASTE_ACCELERATOR} is held by {owner}")
            }
            Self::Conflict { owner: None } => {
                write!(f, "{SHELF_PASTE_ACCELERATOR} is already claimed")
            }
            Self::Unavailable(reason) => f.write_str(reason),
        }
    }
}

/// The outcome of one enable/disable request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShelfPasteShortcutChange {
    /// The request changed nothing (already registered, already released, or a sticky failure).
    Unchanged,
    /// The backend accepted the registration.
    Registered,
    /// The backend released the registration.
    Unregistered,
    /// The backend refused the registration; the controller will not retry it this session.
    Failed(ShelfPasteShortcutError),
}

/// The native seam behind the scoped shortcut.
pub trait ShelfPasteShortcutBackend {
    /// Opaque native registration token.
    type Token;

    /// Claim [`SHELF_PASTE_ACCELERATOR`] system-wide.
    fn register(&mut self) -> Result<Self::Token, ShelfPasteShortcutError>;

    /// Release a previously returned token.
    fn unregister(&mut self, token: Self::Token);
}

/// Owns the register/unregister lifecycle for the hover-scoped `Cmd+V` shortcut.
#[derive(Debug)]
pub struct ShelfPasteShortcut<B: ShelfPasteShortcutBackend> {
    backend: B,
    token: Option<B::Token>,
    failure: Option<ShelfPasteShortcutError>,
}

impl<B: ShelfPasteShortcutBackend> ShelfPasteShortcut<B> {
    pub const fn new(backend: B) -> Self {
        Self {
            backend,
            token: None,
            failure: None,
        }
    }

    pub const fn backend(&self) -> &B {
        &self.backend
    }

    pub const fn is_registered(&self) -> bool {
        self.token.is_some()
    }

    /// The sticky refusal, if the backend rejected the chord this session.
    pub const fn failure(&self) -> Option<&ShelfPasteShortcutError> {
        self.failure.as_ref()
    }

    /// Applies the machine's `SetShelfPasteShortcut { enabled }` command.
    pub fn set_enabled(&mut self, enabled: bool) -> ShelfPasteShortcutChange {
        if enabled {
            self.register()
        } else {
            self.unregister()
        }
    }

    fn register(&mut self) -> ShelfPasteShortcutChange {
        if self.token.is_some() || self.failure.is_some() {
            return ShelfPasteShortcutChange::Unchanged;
        }
        match self.backend.register() {
            Ok(token) => {
                self.token = Some(token);
                ShelfPasteShortcutChange::Registered
            }
            Err(error) => {
                self.failure = Some(error.clone());
                ShelfPasteShortcutChange::Failed(error)
            }
        }
    }

    fn unregister(&mut self) -> ShelfPasteShortcutChange {
        let Some(token) = self.token.take() else {
            return ShelfPasteShortcutChange::Unchanged;
        };
        self.backend.unregister(token);
        ShelfPasteShortcutChange::Unregistered
    }
}

impl<B: ShelfPasteShortcutBackend> Drop for ShelfPasteShortcut<B> {
    /// A dropped controller can never leave the chord captured: normal teardown, an early
    /// return, or an unwinding panic all release the native token.
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            self.backend.unregister(token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default)]
    struct FakeShortcutBackend {
        next_token: u32,
        register_attempts: u32,
        registered: Vec<u32>,
        unregistered: Vec<u32>,
        failure: Option<ShelfPasteShortcutError>,
    }

    impl ShelfPasteShortcutBackend for FakeShortcutBackend {
        type Token = u32;

        fn register(&mut self) -> Result<Self::Token, ShelfPasteShortcutError> {
            self.register_attempts += 1;
            if let Some(failure) = &self.failure {
                return Err(failure.clone());
            }
            self.next_token += 1;
            self.registered.push(self.next_token);
            Ok(self.next_token)
        }

        fn unregister(&mut self, token: Self::Token) {
            self.unregistered.push(token);
        }
    }

    #[test]
    fn claims_once_releases_once_and_ignores_duplicate_requests() {
        let mut shortcut = ShelfPasteShortcut::new(FakeShortcutBackend::default());

        assert_eq!(
            shortcut.set_enabled(true),
            ShelfPasteShortcutChange::Registered
        );
        assert!(shortcut.is_registered());
        assert_eq!(
            shortcut.set_enabled(true),
            ShelfPasteShortcutChange::Unchanged
        );
        assert_eq!(shortcut.backend().register_attempts, 1);

        assert_eq!(
            shortcut.set_enabled(false),
            ShelfPasteShortcutChange::Unregistered
        );
        assert!(!shortcut.is_registered());
        assert_eq!(shortcut.backend().unregistered, vec![1]);
        assert_eq!(
            shortcut.set_enabled(false),
            ShelfPasteShortcutChange::Unchanged
        );
        assert_eq!(shortcut.backend().unregistered, vec![1]);

        // A later hover claims again with a fresh native token.
        assert_eq!(
            shortcut.set_enabled(true),
            ShelfPasteShortcutChange::Registered
        );
        assert_eq!(shortcut.backend().registered, vec![1, 2]);
    }

    #[derive(Default)]
    struct SharedBackend(std::sync::Arc<std::sync::Mutex<Vec<u32>>>);

    impl ShelfPasteShortcutBackend for SharedBackend {
        type Token = u32;

        fn register(&mut self) -> Result<Self::Token, ShelfPasteShortcutError> {
            Ok(1)
        }

        fn unregister(&mut self, token: Self::Token) {
            self.0.lock().expect("drop log").push(token);
        }
    }

    #[test]
    fn dropping_an_active_controller_releases_the_shortcut() {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut shortcut = ShelfPasteShortcut::new(SharedBackend(std::sync::Arc::clone(&log)));
        assert_eq!(
            shortcut.set_enabled(true),
            ShelfPasteShortcutChange::Registered
        );

        drop(shortcut);

        assert_eq!(
            *log.lock().expect("drop log"),
            vec![1],
            "teardown, early return and an unwinding panic must all release the token"
        );
    }

    #[test]
    fn a_conflict_is_reported_once_and_never_retried_in_the_session() {
        let mut shortcut = ShelfPasteShortcut::new(FakeShortcutBackend {
            failure: Some(ShelfPasteShortcutError::Conflict {
                owner: Some("Terminal".into()),
            }),
            ..FakeShortcutBackend::default()
        });

        let change = shortcut.set_enabled(true);
        assert_eq!(
            change,
            ShelfPasteShortcutChange::Failed(ShelfPasteShortcutError::Conflict {
                owner: Some("Terminal".into())
            })
        );
        assert!(!shortcut.is_registered());
        assert_eq!(shortcut.backend().register_attempts, 1);
        assert!(shortcut.failure().is_some());

        // Repeated hovers must not hammer the backend or repeat the log.
        assert_eq!(
            shortcut.set_enabled(false),
            ShelfPasteShortcutChange::Unchanged
        );
        assert_eq!(
            shortcut.set_enabled(true),
            ShelfPasteShortcutChange::Unchanged
        );
        assert_eq!(shortcut.backend().register_attempts, 1);
    }
}
