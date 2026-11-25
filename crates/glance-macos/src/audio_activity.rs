//! Event-driven CoreAudio process-output watcher used to start the lazy
//! Browser & System Media helper only when a non-system process is producing audio.
//!
//! Uses the public HAL process-object API (`kAudioHardwarePropertyProcessObjectList`,
//! `kAudioProcessPropertyPID`, `kAudioProcessPropertyIsRunningOutput`) with property
//! listeners on the process list and each process object. No polling timers, no
//! always-running helper process, and no audio capture.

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

struct ListenerContext {
    inner: Arc<WatcherInner>,
}

struct WatcherInner {
    sink: Arc<dyn Fn(bool) + Send + Sync>,
    last_active: AtomicBool,
    listeners: Mutex<HashMap<AudioObjectID, Arc<ListenerContext>>>,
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
            retired: Mutex::new(Vec::new()),
        });
        let root_context = Arc::new(ListenerContext {
            inner: Arc::clone(&inner),
        });
        // SAFETY: `ADDRESS_PROCESS_LIST` is a valid HAL property address, `process_list_changed`
        // has the documented listener signature, and `root_context` outlives the registration.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                SYSTEM_OBJECT,
                &ADDRESS_PROCESS_LIST,
                process_list_changed,
                Arc::as_ptr(&root_context).cast_mut().cast(),
            )
        };
        if status != 0 {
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
        // SAFETY: The root listener was registered in `install` with this exact address,
        // callback, and context pointer; the context is still alive here.
        unsafe {
            AudioObjectRemovePropertyListener(
                SYSTEM_OBJECT,
                &ADDRESS_PROCESS_LIST,
                process_list_changed,
                Arc::as_ptr(&self.root_context).cast_mut().cast(),
            );
        }
        let entries: Vec<(AudioObjectID, Arc<ListenerContext>)> = {
            let Ok(mut listeners) = self.inner.listeners.lock() else {
                return;
            };
            listeners.drain().collect()
        };
        for (object, context) in entries {
            // SAFETY: `context` was registered for `object` with `process_output_changed`;
            // it is kept alive by this local until after the removal call.
            unsafe {
                AudioObjectRemovePropertyListener(
                    object,
                    &ADDRESS_RUNNING_OUTPUT,
                    process_output_changed,
                    Arc::as_ptr(&context).cast_mut().cast(),
                );
            }
        }
    }
}

/// Installs one `IsRunningOutput` listener for every live process object.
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
            // SAFETY: `context` was registered for `object` with `process_output_changed` and
            // remains alive in `retired` after removal.
            unsafe {
                AudioObjectRemovePropertyListener(
                    object,
                    &ADDRESS_RUNNING_OUTPUT,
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
        // SAFETY: `object` is a live HAL process object, the address is valid, the callback
        // has the documented signature, and `context` is retained in `listeners`/`retired`
        // for at least as long as the registration.
        let status = unsafe {
            AudioObjectAddPropertyListener(
                object,
                &ADDRESS_RUNNING_OUTPUT,
                process_output_changed,
                Arc::as_ptr(&context).cast_mut().cast(),
            )
        };
        if status == 0 {
            listeners.insert(object, context);
        }
    }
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
    // SAFETY: `client_data` is an `Arc<ListenerContext>` pointer registered in `install`;
    // the context is retained by the monitor for the listener's lifetime.
    let context = unsafe { &*client_data.cast::<ListenerContext>() };
    let process_objects = process_object_list();
    install_process_listeners(&context.inner, &process_objects);
    let active = process_objects
        .iter()
        .any(|&object| process_is_audible(object));
    if context.inner.last_active.swap(active, Ordering::Relaxed) != active {
        (context.inner.sink)(active);
    }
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
    // SAFETY: `client_data` is a retained `Arc<ListenerContext>` registered with this callback.
    let context = unsafe { &*client_data.cast::<ListenerContext>() };
    let active = process_object_list()
        .iter()
        .any(|&object| process_is_audible(object));
    if context.inner.last_active.swap(active, Ordering::Relaxed) != active {
        (context.inner.sink)(active);
    }
    0
}
