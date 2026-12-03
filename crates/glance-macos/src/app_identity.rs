//! Process bundle identity.
//!
//! The data-root isolation rule keys off this value: only the shipped bundle id may use the
//! production `Glance` data directory. Test bundles, `.dev` builds and unbundled binaries must
//! resolve elsewhere.

/// The main bundle's `CFBundleIdentifier`, when the executable is inside a macOS app bundle.
#[cfg(target_os = "macos")]
pub fn bundle_identifier() -> Option<String> {
    objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
}

/// Non-macOS hosts have no app bundle identity; callers fall back to the non-production root.
#[cfg(not(target_os = "macos"))]
pub fn bundle_identifier() -> Option<String> {
    None
}
