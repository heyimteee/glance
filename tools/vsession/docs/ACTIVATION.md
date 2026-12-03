# Cooperative activation model (macOS 14+)

The virtual input session never moves WindowServer focus. To test activation bugs (REG-069 class)
faithfully, the dylib models what macOS would do with the test build's request given the virtual
frontmost application. This note records the primary sources and the exact model.

## Primary sources

`AppKit.framework/Headers/NSApplication.h` on macOS 27.2.1 (26B131, SDK 27.2):

- `- (void)activate API_AVAILABLE(macos(14.0));`
  "Makes the receiver the active app, if possible. You shouldn't assume the app will be active
  immediately after sending this message. The framework also does not guarantee that the app will
  be activated at all. For cooperative activation, the other application should call
  `-yieldActivationToApplication:` or equivalent prior to the target application invoking
  `-activate`."
- `- (void)yieldActivationToApplication:(NSRunningApplication *)application API_AVAILABLE(macos(14.0));`
  "Explicitly allows another application to make itself active. Calling this method will not
  deactivate the current app, nor will it activate the other app. For cooperative or coordinated
  activation, the other app should request to be activated at some point in the future by calling
  `activate` or equivalent."
- `- (void)activateIgnoringOtherApps:(BOOL)ignoreOtherApps` is deprecated: "This method will be
  deprecated in a future release. Use NSApp.activate instead." It still forces activation on
  macOS 27 (measured by REG-069's fix and by the session's activation canary).

`AppKit.framework/Headers/NSRunningApplication.h`:

- `NSApplicationActivateIgnoringOtherApps` is deprecated for macOS 14: "ignoringOtherApps is
  deprecated in macOS 14 and will have no effect."
- `- (BOOL)activateFromApplication:(NSRunningApplication *)application options:(...)`:
  "Attempts to activate the application using the specified options... Additionally allows
  specifying another application to take the active status from, which can be used for
  coordinated or cooperative activation. The other application should call
  `-yieldActivationToApplication:` or equivalent prior to this request being sent. @return YES if
  the request has been allowed by the system, otherwise NO."
- `NSApplicationActivationPolicyAccessory`: "The application does not appear in the Dock and does
  not have a menu bar, but it may be activated programmatically or by clicking on one of its
  windows."

## Model implemented by `vp_focus.m`

| Request | Virtual frontmost is another app | Virtual frontmost is us |
|---|---|---|
| `-[NSApplication activate]` | declined (`activation_declined`, `cooperative_no_yield`) | no-op success |
| `-[NSApplication activateIgnoringOtherApps:YES]` | forced success | no-op success |
| `-[NSApplication activateIgnoringOtherApps:NO]` | declined | no-op success |
| `-[NSRunningApplication activateWithOptions:]` for self | declined (the ignoring option has no effect on 14+) | no-op success |
| `-[NSRunningApplication activateWithOptions:]` for another app | declined if we are inactive; if we are active, modelled as us yielding (we become inactive, the other app is virtually frontmost) and **never activates it for real** | same |
| `-[NSApplication yieldActivationToApplication:]` | us -> inactive, other app virtually frontmost; no real activation | same |
| `-[NSApplication activateFromApplication:options:]` on self | cooperative | no-op success |
| `-[NSWindow makeKeyWindow]` (normal window) | declined while the app is inactive | key |
| `-[NSWindow makeKeyWindow]` (`NSNonactivatingPanelMask`) | key without activating the app | key |
| Secure/global input | WindowServer focus never moves; real key input is never sent to any app | same |

The grant token (`cmd grant-activation`, `SIGUSR2`) models a real `yieldActivation` from the
frontmost app. Hidden mode cannot produce one, so a scenario must ask for it explicitly when it is
testing the cooperative-accept path.

A normal window cannot become key while its app is inactive; a nonactivating panel can. This is
why Settings' adopted nonactivating-panel design is tested separately from the old Immediate
activation path.

## Canary (REG-155)

`canaries/activation/build-activation-canary.sh` copies the fixed build and replaces the
Objective-C selector string `activateIgnoringOtherApps:` with `activate` (the old cooperative
pattern) **in the copied binary**, re-signs ad-hoc and changes the bundle id. No product code is
skipped by a runtime patch; the app calls `activate` exactly as the old build did. The activation
scenario opens Settings via an explicitly labelled direct-menu setup because the status-item click
would itself activate the app and mask the refusal. Run:

```
vsession-scenario activation --app <fixed.app> --activation-debug immediate
vsession-scenario activation --app <canary.app> --activation-debug immediate --expect-fail
```

Fixed: `settings_activation_grants_active` PASS. Canary: FAIL, because the request is declined and
`NSApp.isActive` stays false while another app is frontmost.
