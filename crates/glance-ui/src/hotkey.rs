//! Rune runtime adapter for the hover-scoped `Cmd+V` shortcut (#60).
//!
//! The pure lifecycle lives in [`glance_core::hotkey`]. This adapter only turns the core's
//! register/release commands into Rune's runtime shortcut API (Carbon `RegisterEventHotKey` on
//! macOS, no Accessibility permission). Neither path takes application activation or keyboard
//! focus, and the app's background/gate filter never forwards the register command.

use std::sync::Arc;

use glance_core::hotkey::{
    SHELF_PASTE_ACCELERATOR, ShelfPasteShortcutBackend, ShelfPasteShortcutError,
};
use rune::{AppHandle, Shortcut, ShortcutError, ShortcutId};

/// Registers and releases the scoped `Cmd+V` shortcut through a running Rune host.
pub struct RuneShelfPasteShortcut {
    app: AppHandle<()>,
    accelerator: String,
    on_press: Arc<dyn Fn() + Send + Sync>,
}

impl RuneShelfPasteShortcut {
    /// `on_press` runs on the app thread; the app uses it to dispatch
    /// [`glance_core::platform::PlatformEvent::ShelfPasteHotkeyPressed`] into the notch shell.
    pub fn new(app: AppHandle<()>, on_press: impl Fn() + Send + Sync + 'static) -> Self {
        Self::with_accelerator(app, SHELF_PASTE_ACCELERATOR, on_press)
    }

    /// The live harness uses a harmless chord by default; production always uses
    /// [`SHELF_PASTE_ACCELERATOR`] through [`Self::new`].
    pub fn with_accelerator(
        app: AppHandle<()>,
        accelerator: impl Into<String>,
        on_press: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            app,
            accelerator: accelerator.into(),
            on_press: Arc::new(on_press),
        }
    }
}

impl ShelfPasteShortcutBackend for RuneShelfPasteShortcut {
    type Token = ShortcutId;

    fn register(&mut self) -> Result<ShortcutId, ShelfPasteShortcutError> {
        let shortcut: Shortcut = self.accelerator.parse().map_err(|error: ShortcutError| {
            ShelfPasteShortcutError::Unavailable(error.to_string())
        })?;
        let on_press = Arc::clone(&self.on_press);
        self.app
            .register_shortcut(shortcut.clone(), move |_state, _tx| on_press())
            .map_err(|error| match error {
                ShortcutError::Conflict => ShelfPasteShortcutError::Conflict {
                    owner: self.app.shortcut_owner(&shortcut),
                },
                other => ShelfPasteShortcutError::Unavailable(other.to_string()),
            })
    }

    fn unregister(&mut self, token: ShortcutId) {
        if let Err(error) = self.app.unregister_shortcut(token) {
            glance_core::diag::event(
                glance_core::diag::Level::Warn,
                "shelf.paste_shortcut_release_failed",
            )
            .field("error", error)
            .emit();
        }
    }
}
