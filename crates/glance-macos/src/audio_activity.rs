//! Event-driven CoreAudio process-output watcher used to start the lazy
//! Browser & System Media helper only when a non-system process is producing audio.
//!
//! Uses the public HAL process-object API (`kAudioHardwarePropertyProcessObjectList`,
//! `kAudioProcessPropertyPID`, `kAudioProcessPropertyIsRunningOutput`) with property
//! listeners on the process list and each process object, plus the default output
//! device's `DeviceIsRunningSomewhere` property as a reliable wake-up for processes
//! that begin output immediately after they appear. Audibility is always confirmed
//! from the process list, so a system-only sound never starts the helper. No polling
//! timers, no always-running helper process, and no audio capture.

use std::collections::HashMap;
use std::ffi::{OsStr, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type AudioObjectID = u32;
type OSStatus = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioObjectPropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

const fn fourcc(value: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*value)
}

const SYSTEM_OBJECT: AudioObjectID = 1;
const SCOPE_GLOBAL: u32 = fourcc(b"glob");
const ELEMENT_MAIN: u32 = 0;
const PROPERTY_PROCESS_OBJECT_LIST: u32 = fourcc(b"prs#");
const PROPERTY_PROCESS_PID: u32 = fourcc(b"ppid");
const PROPERTY_PROCESS_IS_RUNNING_OUTPUT: u32 = fourcc(b"piro");
const PROC_PIDPATHINFO_MAXSIZE: u32 = 4096;

type PropertyListenerProc = unsafe extern "C" fn(
    in_object_id: AudioObjectID,
    in_number_addresses: u32,
    in_addresses: *const AudioObjectPropertyAddress,
    in_client_data: *mut c_void,
) -> OSStatus;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        out_data_size: *mut u32,
    ) -> OSStatus;
    fn AudioObjectGetPropertyData(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        io_data_size: *mut u32,
        out_data: *mut c_void,
    ) -> OSStatus;
    fn AudioObjectAddPropertyListener(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_listener: PropertyListenerProc,
        in_client_data: *mut c_void,
    ) -> OSStatus;
    fn AudioObjectRemovePropertyListener(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_listener: PropertyListenerProc,
        in_client_data: *mut c_void,
    ) -> OSStatus;
    fn proc_pidpath(pid: i32, buffer: *mut c_void, buffer_size: u32) -> i32;
}

const ADDRESS_PROCESS_LIST: AudioObjectPropertyAddress = AudioObjectPropertyAddress {
    selector: PROPERTY_PROCESS_OBJECT_LIST,
    scope: SCOPE_GLOBAL,
    element: ELEMENT_MAIN,
};
const ADDRESS_PROCESS_PID: AudioObjectPropertyAddress = AudioObjectPropertyAddress {
    selector: PROPERTY_PROCESS_PID,
    scope: SCOPE_GLOBAL,
    element: ELEMENT_MAIN,
};
const ADDRESS_RUNNING_OUTPUT: AudioObjectPropertyAddress = AudioObjectPropertyAddress {
    selector: PROPERTY_PROCESS_IS_RUNNING_OUTPUT,
    scope: SCOPE_GLOBAL,
    element: ELEMENT_MAIN,
};
const ADDRESS_PROCESS_RUNNING: AudioObjectPropertyAddress = AudioObjectPropertyAddress {
    selector: fourcc(b"piri"),
    scope: SCOPE_GLOBAL,
    element: ELEMENT_MAIN,
};
const ADDRESS_DEFAULT_OUTPUT_DEVICE: AudioObjectPropertyAddress = AudioObjectPropertyAddress {
    selector: fourcc(b"dOut"),
    scope: SCOPE_GLOBAL,
    element: ELEMENT_MAIN,
};
const ADDRESS_DEVICE_RUNNING_SOMEWHERE: AudioObjectPropertyAddress = AudioObjectPropertyAddress {
    selector: fourcc(b"gone"),
    scope: SCOPE_GLOBAL,
    element: ELEMENT_MAIN,
};

struct ListenerContext {
    inner: Arc<WatcherInner>,
}

struct WatcherInner {
    sink: Arc<dyn Fn(bool) + Send + Sync>,
    last_active: AtomicBool,
    listeners: Mutex<HashMap<AudioObjectID, Arc<ListenerContext>>>,
    device: Mutex<Option<AudioObjectID>>,
    /// Removed listener contexts retained until the watcher drops so an in-flight
    /// CoreAudio callback can never observe freed memory.
    retired: Mutex<Vec<Arc<ListenerContext>>>,
}

/// Live CoreAudio process-output watcher. Dropping it removes every property listener.
pub struct AudioActivityMonitor {
    inner: Arc<WatcherInner>,
    root_context: Arc<ListenerContext>,
}

impl AudioActivityMonitor {
    /// Installs the process-list and per-process output listeners. Returns `None` when
    /// the HAL rejects the listener installation (fail closed).
    pub fn install(sink: Arc<dyn Fn(bool) + Send + Sync>) -> Option<Self> {
        let inner = Arc::new(WatcherInner {
            sink,
            last_active: AtomicBool::new(false),
            listeners: Mutex::new(HashMap::new()),
            device: Mutex::new(None),
            retired: Mutex::new(Vec::new()),
        });
        let root_context = Arc::new(ListenerContext {
            inner: Arc::clone(&inner),
        });
        let root_ptr: *mut c_void = Arc::as_ptr(&root_context).cast_mut().cast();
        // SAFETY: `ADDRESS_PROCESS_LIST` is a valid HAL property address, `process_list_changed`
        // has the documented listener signature, and `root_context` outlives the registration.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                SYSTEM_OBJECT,
                &ADDRESS_PROCESS_LIST,
                process_list_changed,
                root_ptr,
            )
        };
        if status != 0 {
            return None;
        }
        // SAFETY: `ADDRESS_DEFAULT_OUTPUT_DEVICE` is a valid HAL property address,
        // `default_device_changed` has the documented listener signature, and `root_context`
        // outlives the registration.
        let device_status = unsafe {
            AudioObjectAddPropertyListener(
                SYSTEM_OBJECT,
                &ADDRESS_DEFAULT_OUTPUT_DEVICE,
                default_device_changed,
                root_ptr,
            )
        };
        if device_status != 0 {
            // SAFETY: The process-list listener above used this address, callback, and context.
            unsafe {
                AudioObjectRemovePropertyListener(
                    SYSTEM_OBJECT,
                    &ADDRESS_PROCESS_LIST,
                    process_list_changed,
                    root_ptr,
                );
            }
            return None;
        }
        let monitor = Self {
            inner,
            root_context,
        };
        monitor.refresh(true);
        Some(monitor)
    }

    /// Last observed aggregate output state.
    pub fn is_active(&self) -> bool {
        self.inner.last_active.load(Ordering::Relaxed)
    }

    fn refresh(&self, install_new: bool) {
        let process_objects = process_object_list();
        if install_new {
            install_process_listeners(&self.inner, &process_objects);
            install_device_listener(
                &self.inner,
                Arc::as_ptr(&self.root_context).cast_mut().cast(),
            );
        }
        let active = process_objects
            .iter()
            .any(|&object| process_is_audible(object));
        if self.inner.last_active.swap(active, Ordering::Relaxed) != active {
            (self.inner.sink)(active);
        }
    }
}

impl Drop for AudioActivityMonitor {
    fn drop(&mut self) {
        let root_ptr: *mut c_void = Arc::as_ptr(&self.root_context).cast_mut().cast();
        // SAFETY: The root listener was registered in `install` with this exact address,
        // callback, and context pointer; the context is still alive here.
        unsafe {
            AudioObjectRemovePropertyListener(
                SYSTEM_OBJECT,
                &ADDRESS_PROCESS_LIST,
                process_list_changed,
                root_ptr,
            );
            AudioObjectRemovePropertyListener(
                SYSTEM_OBJECT,
                &ADDRESS_DEFAULT_OUTPUT_DEVICE,
                default_device_changed,
                root_ptr,
            );
        }
        if let Ok(mut device) = self.inner.device.lock()
            && let Some(device) = device.take()
        {
            // SAFETY: `device` was registered above with this address, callback, and context.
            unsafe {
                AudioObjectRemovePropertyListener(
                    device,
                    &ADDRESS_DEVICE_RUNNING_SOMEWHERE,
                    device_running_changed,
                    root_ptr,
                );
            }
        }
        let entries: Vec<(AudioObjectID, Arc<ListenerContext>)> = {
            let Ok(mut listeners) = self.inner.listeners.lock() else {
                return;
            };
            listeners.drain().collect()
        };
        for (object, context) in entries {
            // SAFETY: `context` was registered for `object` with `process_output_changed` on
            // both addresses; it is kept alive by this local until after the removal calls.
            unsafe {
                AudioObjectRemovePropertyListener(
                    object,
                    &ADDRESS_RUNNING_OUTPUT,
                    process_output_changed,
                    Arc::as_ptr(&context).cast_mut().cast(),
                );
                AudioObjectRemovePropertyListener(
                    object,
                    &ADDRESS_PROCESS_RUNNING,
                    process_output_changed,
                    Arc::as_ptr(&context).cast_mut().cast(),
                );
            }
        }
    }
}

/// Installs `IsRunning` and `IsRunningOutput` listeners for every live process object.
/// The `IsRunning` change is only a wake-up hint; audibility is always determined from
/// `IsRunningOutput`, so a browser process that exists without playing never starts the
/// helper.
fn install_process_listeners(inner: &Arc<WatcherInner>, process_objects: &[AudioObjectID]) {
    let Ok(mut listeners) = inner.listeners.lock() else {
        return;
    };
    let mut retired = inner.retired.lock().ok();

    // Remove listeners for process objects that exited.
    let mut removed = Vec::new();
    listeners.retain(|object, context| {
        if process_objects.contains(object) {
            true
        } else {
            removed.push((*object, Arc::clone(context)));
            false
        }
    });
    if let Some(retired) = retired.as_mut() {
        for (object, context) in removed {
            // SAFETY: `context` was registered for `object` with `process_output_changed` on
            // both addresses and remains alive in `retired` after removal.
            unsafe {
                AudioObjectRemovePropertyListener(
                    object,
                    &ADDRESS_RUNNING_OUTPUT,
                    process_output_changed,
                    Arc::as_ptr(&context).cast_mut().cast(),
                );
                AudioObjectRemovePropertyListener(
                    object,
                    &ADDRESS_PROCESS_RUNNING,
                    process_output_changed,
                    Arc::as_ptr(&context).cast_mut().cast(),
                );
            }
            retired.push(context);
        }
    }

    for &object in process_objects {
        if listeners.contains_key(&object) {
            continue;
        }
        let context = Arc::new(ListenerContext {
            inner: Arc::clone(inner),
        });
        let output_status = add_process_listener(object, &ADDRESS_RUNNING_OUTPUT, &context);
        let running_status = add_process_listener(object, &ADDRESS_PROCESS_RUNNING, &context);
        if output_status == 0 || running_status == 0 {
            listeners.insert(object, context);
        }
    }
}

fn add_process_listener(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
    context: &Arc<ListenerContext>,
) -> OSStatus {
    // SAFETY: `object` is a live HAL process object, `address` is a valid static property
    // address, `process_output_changed` has the documented listener signature, and
    // `context` is retained in the caller's `listeners`/`retired` storage.
    unsafe {
        AudioObjectAddPropertyListener(
            object,
            address,
            process_output_changed,
            Arc::as_ptr(context).cast_mut().cast(),
        )
    }
}

/// Tracks the default output device's `DeviceIsRunningSomewhere` property. This is a
/// reliable wake-up when a long-lived process starts output; the process-object
/// `IsRunningOutput` listeners are advisory and can miss a process that begins output
/// immediately after it appears.
fn install_device_listener(inner: &Arc<WatcherInner>, context_ptr: *mut c_void) {
    let Ok(mut device) = inner.device.lock() else {
        return;
    };
    let next = default_output_device();
    if *device == next {
        return;
    }
    if let Some(old) = device.take() {
        // SAFETY: `old` was registered with this address, callback, and context pointer.
        unsafe {
            AudioObjectRemovePropertyListener(
                old,
                &ADDRESS_DEVICE_RUNNING_SOMEWHERE,
                device_running_changed,
                context_ptr,
            );
        }
    }
    if let Some(new) = next {
        // SAFETY: `new` is a live HAL output device, the address is valid, and
        // `device_running_changed` has the documented listener signature.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                new,
                &ADDRESS_DEVICE_RUNNING_SOMEWHERE,
                device_running_changed,
                context_ptr,
            )
        };
        if status == 0 {
            *device = Some(new);
        }
    }
}

fn default_output_device() -> Option<AudioObjectID> {
    let mut device = 0u32;
    let mut size = 4u32;
    // SAFETY: `device` is a 4-byte buffer for the documented default-output-device property.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM_OBJECT,
            &ADDRESS_DEFAULT_OUTPUT_DEVICE,
            0,
            std::ptr::null(),
            &mut size,
            (&mut device as *mut u32).cast(),
        )
    };
    (status == 0 && size == 4 && device != 0).then_some(device)
}

fn recompute_active(inner: &WatcherInner) {
    let active = process_object_list()
        .iter()
        .any(|&object| process_is_audible(object));
    if inner.last_active.swap(active, Ordering::Relaxed) != active {
        (inner.sink)(active);
    }
}

/// Returns PIDs currently exposing non-system running output. Used by live
/// diagnostics to distinguish "the session has no audio device" from "the listener
/// failed to deliver an event the HAL actually reported".
pub fn non_system_output_pids() -> Vec<u32> {
    process_object_list()
        .into_iter()
        .filter(|&object| process_is_audible(object))
        .filter_map(|object| read_u32(object, &ADDRESS_PROCESS_PID).filter(|pid| *pid != 0))
        .collect()
}

fn process_object_list() -> Vec<AudioObjectID> {
    let mut size: u32 = 0;
    // SAFETY: Standard HAL property size query with a valid address pointer.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            SYSTEM_OBJECT,
            &ADDRESS_PROCESS_LIST,
            0,
            std::ptr::null(),
            &mut size,
        )
    };
    if status != 0 || size < 4 {
        return Vec::new();
    }
    // Bound the process list so a corrupt HAL size can never grow an unbounded buffer.
    let count = ((size / 4) as usize).min(4096);
    let mut objects = vec![0u32; count];
    let mut io_size = (count as u32).saturating_mul(4);
    // SAFETY: `objects` is sized for exactly `io_size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM_OBJECT,
            &ADDRESS_PROCESS_LIST,
            0,
            std::ptr::null(),
            &mut io_size,
            objects.as_mut_ptr().cast(),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    objects.truncate((io_size / 4) as usize);
    objects
}

fn process_is_audible(object: AudioObjectID) -> bool {
    let running = read_u32(object, &ADDRESS_RUNNING_OUTPUT).unwrap_or(0) != 0;
    if !running {
        return false;
    }
    let Some(pid) = read_u32(object, &ADDRESS_PROCESS_PID) else {
        return false;
    };
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid == std::process::id() as i32 {
        return false;
    }
    let Some(path) = process_path(pid) else {
        return false;
    };
    !is_system_process(&path)
}

fn read_u32(object: AudioObjectID, address: &AudioObjectPropertyAddress) -> Option<u32> {
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: `value` is a 4-byte buffer for the documented UInt32 HAL property.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            address,
            0,
            std::ptr::null(),
            &mut size,
            (&mut value as *mut u32).cast(),
        )
    };
    (status == 0 && size == 4).then_some(value)
}

fn process_path(pid: i32) -> Option<String> {
    let mut buffer = vec![0u8; PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buffer` is writable for `PROC_PIDPATHINFO_MAXSIZE` bytes.
    let len = unsafe { proc_pidpath(pid, buffer.as_mut_ptr().cast(), PROC_PIDPATHINFO_MAXSIZE) };
    if len <= 0 {
        return None;
    }
    let bytes = buffer.get(..len as usize)?;
    let path = OsStr::from_bytes(bytes).to_string_lossy().into_owned();
    (!path.is_empty()).then_some(path)
}

fn is_system_process(path: &str) -> bool {
    let path = Path::new(path);
    path.starts_with("/System/Library")
        || path.starts_with("/System/Volumes")
        || path.starts_with("/usr/libexec")
        || path.starts_with("/usr/sbin")
        || path.starts_with("/sbin")
        || path.starts_with("/Library/Apple/System")
}

unsafe extern "C" fn process_list_changed(
    _object_id: AudioObjectID,
    _number_addresses: u32,
    _addresses: *const AudioObjectPropertyAddress,
    client_data: *mut c_void,
) -> OSStatus {
    if client_data.is_null() {
        return 0;
    }
    crate::objc_guard::guarded_void("audio_activity.process_list_changed", || {
        // SAFETY: `client_data` is an `Arc<ListenerContext>` pointer registered in `install`;
        // the context is retained by the monitor for the listener's lifetime.
        let context = unsafe { &*client_data.cast::<ListenerContext>() };
        let process_objects = process_object_list();
        install_process_listeners(&context.inner, &process_objects);
        recompute_active(&context.inner);
    });
    0
}

unsafe extern "C" fn process_output_changed(
    _object_id: AudioObjectID,
    _number_addresses: u32,
    _addresses: *const AudioObjectPropertyAddress,
    client_data: *mut c_void,
) -> OSStatus {
    if client_data.is_null() {
        return 0;
    }
    crate::objc_guard::guarded_void("audio_activity.process_output_changed", || {
        // SAFETY: `client_data` is a retained `Arc<ListenerContext>` registered with this callback.
        let context = unsafe { &*client_data.cast::<ListenerContext>() };
        recompute_active(&context.inner);
    });
    0
}

unsafe extern "C" fn default_device_changed(
    _object_id: AudioObjectID,
    _number_addresses: u32,
    _addresses: *const AudioObjectPropertyAddress,
    client_data: *mut c_void,
) -> OSStatus {
    if client_data.is_null() {
        return 0;
    }
    crate::objc_guard::guarded_void("audio_activity.default_device_changed", || {
        // SAFETY: `client_data` is a retained `Arc<ListenerContext>` registered with this callback.
        let context = unsafe { &*client_data.cast::<ListenerContext>() };
        install_device_listener(&context.inner, client_data);
        recompute_active(&context.inner);
    });
    0
}

unsafe extern "C" fn device_running_changed(
    _object_id: AudioObjectID,
    _number_addresses: u32,
    _addresses: *const AudioObjectPropertyAddress,
    client_data: *mut c_void,
) -> OSStatus {
    if client_data.is_null() {
        return 0;
    }
    crate::objc_guard::guarded_void("audio_activity.device_running_changed", || {
        // SAFETY: `client_data` is a retained `Arc<ListenerContext>` registered with this callback.
        let context = unsafe { &*client_data.cast::<ListenerContext>() };
        recompute_active(&context.inner);
    });
    0
}
