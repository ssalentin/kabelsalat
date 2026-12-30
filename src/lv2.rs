//! LV2 plugin discovery via lilv — hand-written FFI (no bindgen/clang needed).
//!
//! First P3 milestone: enumerate the system's installed LV2 plugins. Full
//! hosting (instantiate → connect ports → run) is the follow-up; this proves
//! the lilv linkage and discovery path on which hosting builds.

use std::ffi::CStr;
use std::os::raw::{c_char, c_uint, c_void};

#[path = "lv2_ui.rs"]
pub mod ui;

// Opaque lilv types.
#[repr(C)]
struct LilvWorld {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvPlugins {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvPlugin {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvNode {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvNodes {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvPluginClass {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvIter {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvPort {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvScalePoints {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvScalePoint {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvUIs {
    _private: [u8; 0],
}
#[repr(C)]
struct LilvUI {
    _private: [u8; 0],
}

/// LV2 plugin descriptor (lv2/core/lv2.h) — function pointers we call directly.
/// `activate`/`deactivate` may be NULL per the spec.
pub(crate) type Lv2Handle = *mut c_void;
#[repr(C)]
pub(crate) struct Lv2Descriptor {
    pub uri: *const c_char,
    pub instantiate: Option<extern "C" fn(*const Lv2Descriptor, f64, *const c_char, *const *const c_void) -> Lv2Handle>,
    pub connect_port: Option<extern "C" fn(Lv2Handle, u32, *mut c_void)>,
    pub activate: Option<extern "C" fn(Lv2Handle)>,
    pub run: Option<extern "C" fn(Lv2Handle, u32)>,
    pub deactivate: Option<extern "C" fn(Lv2Handle)>,
    pub cleanup: Option<extern "C" fn(Lv2Handle)>,
    pub extension_data: Option<extern "C" fn(*const c_char) -> *const c_void>,
}

/// lilv exposes this struct in the ABI so hosts can inline run/connect_port.
#[repr(C)]
struct LilvInstance {
    lv2_descriptor: *const Lv2Descriptor,
    lv2_handle: Lv2Handle,
    pimpl: *mut c_void,
}

#[repr(C)]
struct LilvState {
    _private: [u8; 0],
}

/// LV2 feature (lv2/core/lv2.h) — passed to instantiate as a NULL-terminated
/// array of pointers.
#[repr(C)]
pub(crate) struct Lv2Feature {
    pub uri: *const c_char,
    pub data: *mut c_void,
}

/// LV2_URID__map feature data (lv2/ext/urid).
#[repr(C)]
pub(crate) struct Lv2UridMap {
    pub handle: *mut c_void,
    pub map: extern "C" fn(*mut c_void, *const c_char) -> u32,
}

/// LV2_URID__unmap feature data (lv2/ext/urid).
#[repr(C)]
pub(crate) struct Lv2UridUnmap {
    pub handle: *mut c_void,
    pub unmap: extern "C" fn(*mut c_void, u32) -> *const c_char,
}

/// LV2_OPTIONS__options entry (lv2/ext/options). Array is zero-terminated.
#[repr(C)]
pub(crate) struct Lv2Option {
    pub context: u32,
    pub subject: u32,
    pub key: u32,
    pub size: u32,
    pub ty: u32,
    pub value: *const c_void,
}

// ---------------------------------------------------------------------------
// LV2 Worker extension (lv2/ext/worker) — non-RT work scheduled from run().
// ---------------------------------------------------------------------------

const LV2_WORKER_INTERFACE_URI: &[u8] = b"http://lv2plug.in/ns/ext/worker#interface\0";
const LV2_WORKER_SCHEDULE_URI: &[u8] = b"http://lv2plug.in/ns/ext/worker#schedule\0";

const WORKER_SUCCESS: u32 = 0;
const WORKER_ERR_NO_SPACE: u32 = 2;

/// Fixed-size worker message slot. A larger message is rejected with
/// `LV2_WORKER_ERR_NO_SPACE`. setBfree's `struct worknfo { int cmd; int status;
/// char msg[1024]; }` is 1032 bytes; 2048 leaves a comfortable margin.
const WORKER_MSG_MAX: usize = 2048;
const WORKER_RING_CAP: usize = 64;

#[derive(Clone, Copy)]
struct WorkerMsg {
    len: u32,
    data: [u8; WORKER_MSG_MAX],
}

type Lv2WorkerRespondHandle = *mut c_void;
type Lv2WorkerScheduleHandle = *mut c_void;
type Lv2WorkerRespondFn = extern "C" fn(Lv2WorkerRespondHandle, u32, *const c_void) -> u32;

/// Plugin Worker Interface (`extension_data(worker#interface)`). Field order
/// matches the C struct in lv2/worker/worker.h exactly.
#[derive(Clone, Copy)]
#[repr(C)]
struct Lv2WorkerInterface {
    work: extern "C" fn(Lv2Handle, Lv2WorkerRespondFn, Lv2WorkerRespondHandle, u32, *const c_void) -> u32,
    work_response: extern "C" fn(Lv2Handle, u32, *const c_void) -> u32,
    end_run: Option<extern "C" fn(Lv2Handle) -> u32>,
}

/// Schedule Worker Host Feature (`work:schedule`). `handle` must be callable
/// from `run()` without blocking; the plugin calls `schedule_work` from its
/// audio callback.
#[repr(C)]
struct Lv2WorkerSchedule {
    handle: Lv2WorkerScheduleHandle,
    schedule_work: extern "C" fn(Lv2WorkerScheduleHandle, u32, *const c_void) -> u32,
}

/// Everything the `schedule_work` callback reaches through the feature handle.
/// Box'd and never moved while the instance lives, so its address is stable
/// even though `Lv2Plugin` itself moves between the loader and audio threads.
struct WorkerShared {
    /// Producer half of the request ring; `None` until a worker thread exists.
    req: Option<rtrb::Producer<WorkerMsg>>,
    /// The worker thread, `unpark`-ed by `schedule_work` to wake it.
    thread: std::thread::Thread,
    /// Number of queued/executing worker jobs, used to drain before state save/restore.
    in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

/// What the spawned worker thread needs. Raw `instance` is `!Send`, so this is
/// declared `Send` explicitly: the plugin keeps the instance alive until the
/// worker is joined in `Drop`.
struct WorkerCtx {
    iface: Lv2WorkerInterface,
    instance: Lv2Handle,
    in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

// SAFETY: `instance` points into the plugin, which joins this thread before the
// lilv instance is freed (or, for never-free plugins, keeps it parked forever).
unsafe impl Send for WorkerCtx {}

/// Per-instance worker: a non-RT thread that executes `interface->work()` on
/// requests the audio thread queues via `schedule_work` (rule 46 — never on the
/// audio thread, and rule 47 — it parks, never spins).
struct Lv2Worker {
    iface: Lv2WorkerInterface,
    instance: Lv2Handle,
    resp_rx: rtrb::Consumer<WorkerMsg>,
    in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    join: Option<std::thread::JoinHandle<()>>,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

fn copy_worker_msg(size: u32, data: *const c_void) -> WorkerMsg {
    let size = size as usize;
    let mut msg = WorkerMsg { len: size as u32, data: [0u8; WORKER_MSG_MAX] };
    if size > 0 && !data.is_null() {
        unsafe { std::ptr::copy_nonoverlapping(data as *const u8, msg.data.as_mut_ptr(), size) };
    }
    msg
}

extern "C" fn schedule_work_cb(handle: Lv2WorkerScheduleHandle, size: u32, data: *const c_void) -> u32 {
    if handle.is_null() || size as usize > WORKER_MSG_MAX {
        return WORKER_ERR_NO_SPACE;
    }
    let msg = copy_worker_msg(size, data);
    // SAFETY: `handle` is the WorkerShared boxed in the instance and kept alive
    // for its whole life; schedule_work is the sole writer of `req`.
    let shared = unsafe { &mut *(handle as *mut WorkerShared) };
    match shared.req.as_mut() {
        Some(req) => {
            shared.in_flight.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match req.push(msg) {
                Ok(()) => {
                    shared.thread.unpark();
                    WORKER_SUCCESS
                }
                Err(_) => {
                    shared.in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    WORKER_ERR_NO_SPACE
                }
            }
        }
        None => WORKER_ERR_NO_SPACE,
    }
}

extern "C" fn respond_cb(handle: Lv2WorkerRespondHandle, size: u32, data: *const c_void) -> u32 {
    if handle.is_null() || size as usize > WORKER_MSG_MAX {
        return WORKER_ERR_NO_SPACE;
    }
    let msg = copy_worker_msg(size, data);
    // SAFETY: `handle` is the worker thread's response producer, alive while
    // that thread runs (it never outlives the plugin).
    let tx = unsafe { &mut *(handle as *mut rtrb::Producer<WorkerMsg>) };
    match tx.push(msg) {
        Ok(()) => WORKER_SUCCESS,
        Err(_) => WORKER_ERR_NO_SPACE,
    }
}

/// Non-RT worker loop: runs `work()`, forwards its `respond()` calls into the
/// response ring. Parks when idle (bounded, so a lost wakeup cannot stall).
fn worker_loop(
    mut req_rx: rtrb::Consumer<WorkerMsg>,
    mut resp_tx: rtrb::Producer<WorkerMsg>,
    ctx: WorkerCtx,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    loop {
        if shutdown.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let msg = match req_rx.pop() {
            Ok(m) => m,
            Err(rtrb::PopError::Empty) => {
                if req_rx.is_abandoned() {
                    return;
                }
                std::thread::park_timeout(std::time::Duration::from_millis(50));
                continue;
            }
        };
        let resp_ptr = &mut resp_tx as *mut rtrb::Producer<WorkerMsg> as *mut c_void;
        (ctx.iface.work)(ctx.instance, respond_cb, resp_ptr, msg.len, msg.data.as_ptr() as *const c_void);
        ctx.in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Lv2Worker {
    /// Deliver queued worker responses on the audio thread (before `run()`).
    fn drain_responses(&mut self) {
        loop {
            match self.resp_rx.pop() {
                Ok(msg) => {
                    (self.iface.work_response)(self.instance, msg.len, msg.data.as_ptr() as *const c_void);
                }
                Err(_) => return,
            }
        }
    }

    /// Must be called after every `run()`, whether or not a response arrived.
    fn end_run(&self) {
        if let Some(end_run) = self.iface.end_run {
            (end_run)(self.instance);
        }
    }
}

struct UridTable {
    to_id: std::collections::HashMap<String, u32>,
    /// 1-based URID -> heap-pinned NUL-terminated C string (`by_id[id - 1]`).
    by_id: Vec<Box<std::ffi::CStr>>,
}

/// Thread-safe bidirectional URID mapper/unmapper shared between an LV2 DSP
/// instance and any co-hosted native GUI running in the same process.
pub(crate) struct SharedUridMap {
    inner: std::sync::Mutex<UridTable>,
}

impl SharedUridMap {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            inner: std::sync::Mutex::new(UridTable {
                to_id: std::collections::HashMap::new(),
                by_id: Vec::new(),
            }),
        })
    }

    pub fn map_str(&self, uri: &str) -> u32 {
        let mut t = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = t.to_id.get(uri) {
            return id;
        }
        let clean = uri.trim_end_matches('\0').replace('\0', "");
        let cstr = std::ffi::CString::new(clean).unwrap_or_else(|_| std::ffi::CString::new("").unwrap());
        let id = (t.by_id.len() + 1) as u32;
        t.by_id.push(cstr.into_boxed_c_str());
        t.to_id.insert(uri.to_string(), id);
        id
    }

    pub fn map_cstr(&self, uri: *const c_char) -> u32 {
        if uri.is_null() {
            return 0;
        }
        let s = unsafe { CStr::from_ptr(uri).to_string_lossy() };
        self.map_str(&s)
    }

    pub fn unmap_ptr(&self, id: u32) -> *const c_char {
        if id == 0 {
            return std::ptr::null();
        }
        let t = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        t.by_id.get((id - 1) as usize).map_or(std::ptr::null(), |cs| cs.as_ptr())
    }
}

pub(crate) extern "C" fn shared_urid_map_cb(handle: *mut c_void, uri: *const c_char) -> u32 {
    if handle.is_null() || uri.is_null() {
        return 0;
    }
    let m = unsafe { &*(handle as *const SharedUridMap) };
    m.map_cstr(uri)
}

pub(crate) extern "C" fn shared_urid_unmap_cb(handle: *mut c_void, id: u32) -> *const c_char {
    if handle.is_null() {
        return std::ptr::null();
    }
    let m = unsafe { &*(handle as *const SharedUridMap) };
    m.unmap_ptr(id)
}

type LilvGetPortValueFn = Option<unsafe extern "C" fn(*const c_char, *mut c_void, *mut u32, *mut u32) -> *const c_void>;
type LilvSetPortValueFn = Option<unsafe extern "C" fn(*const c_char, *mut c_void, *const c_void, u32, u32)>;

#[link(name = "lilv-0")]
extern "C" {
    fn lilv_world_new() -> *mut LilvWorld;
    fn lilv_world_free(world: *mut LilvWorld);
    fn lilv_world_load_all(world: *mut LilvWorld);
    fn lilv_world_load_specifications(world: *mut LilvWorld);
    fn lilv_world_load_plugin_classes(world: *mut LilvWorld);
    fn lilv_world_load_resource(world: *mut LilvWorld, resource: *const LilvNode) -> i32;
    fn lilv_world_find_nodes(
        world: *mut LilvWorld,
        subject: *const LilvNode,
        predicate: *const LilvNode,
        object: *const LilvNode,
    ) -> *mut LilvNodes;
    fn lilv_world_get(
        world: *mut LilvWorld,
        subject: *const LilvNode,
        predicate: *const LilvNode,
        object: *const LilvNode,
    ) -> *mut LilvNode;
    fn lilv_world_get_all_plugins(world: *const LilvWorld) -> *const LilvPlugins;
    fn lilv_plugins_begin(collection: *const LilvPlugins) -> *mut LilvIter;
    fn lilv_plugins_is_end(collection: *const LilvPlugins, iter: *const LilvIter) -> bool;
    fn lilv_plugins_get(collection: *const LilvPlugins, iter: *const LilvIter) -> *const LilvPlugin;
    fn lilv_plugins_next(collection: *const LilvPlugins, iter: *const LilvIter) -> *mut LilvIter;
    fn lilv_plugin_get_uri(plugin: *const LilvPlugin) -> *mut LilvNode;
    fn lilv_plugin_get_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    fn lilv_plugin_get_author_name(plugin: *const LilvPlugin) -> *mut LilvNode;
    fn lilv_plugin_get_num_ports(plugin: *const LilvPlugin) -> c_uint;
    fn lilv_plugin_get_class(plugin: *const LilvPlugin) -> *const LilvPluginClass;
    fn lilv_plugin_class_get_uri(class: *const LilvPluginClass) -> *const LilvNode;
    fn lilv_plugin_get_value(plugin: *const LilvPlugin, predicate: *const LilvNode) -> *mut LilvNodes;
    fn lilv_plugin_get_bundle_uri(plugin: *const LilvPlugin) -> *const LilvNode;
    fn lilv_plugin_get_required_features(plugin: *const LilvPlugin) -> *mut LilvNodes;
    fn lilv_nodes_begin(nodes: *const LilvNodes) -> *mut LilvIter;
    fn lilv_nodes_get(nodes: *const LilvNodes, i: *mut LilvIter) -> *const LilvNode;
    fn lilv_nodes_next(nodes: *const LilvNodes, i: *mut LilvIter) -> *mut LilvIter;
    fn lilv_nodes_is_end(nodes: *const LilvNodes, i: *mut LilvIter) -> bool;
    fn lilv_nodes_free(nodes: *mut LilvNodes);
    fn lilv_node_is_uri(value: *const LilvNode) -> bool;
    fn lilv_node_is_blank(value: *const LilvNode) -> bool;
    fn lilv_node_is_string(value: *const LilvNode) -> bool;
    fn lilv_node_as_string(value: *const LilvNode) -> *const c_char;
    fn lilv_node_as_uri(value: *const LilvNode) -> *const c_char;
    fn lilv_plugin_get_library_uri(plugin: *const LilvPlugin) -> *const LilvNode;
    fn lilv_plugin_has_extension_data(plugin: *const LilvPlugin, uri: *const LilvNode) -> bool;
    fn lilv_file_uri_parse(uri: *const c_char, hostname: *mut *mut c_char) -> *mut c_char;
    fn lilv_free(ptr: *mut c_void);
    fn lilv_node_free(val: *mut LilvNode);
    fn lilv_new_uri(world: *mut LilvWorld, uri: *const c_char) -> *mut LilvNode;
    fn lilv_node_is_float(value: *const LilvNode) -> bool;
    fn lilv_node_is_int(value: *const LilvNode) -> bool;
    fn lilv_node_as_float(value: *const LilvNode) -> f32;
    fn lilv_node_as_int(value: *const LilvNode) -> i32;
    fn lilv_plugin_instantiate(
        plugin: *const LilvPlugin,
        sample_rate: f64,
        features: *const *const Lv2Feature,
    ) -> *mut LilvInstance;
    fn lilv_plugin_get_port_by_index(plugin: *const LilvPlugin, index: u32) -> *const LilvPort;
    fn lilv_port_get_symbol(plugin: *const LilvPlugin, port: *const LilvPort) -> *const LilvNode;
    fn lilv_port_get_name(plugin: *const LilvPlugin, port: *const LilvPort) -> *mut LilvNode;
    fn lilv_port_is_a(plugin: *const LilvPlugin, port: *const LilvPort, class: *const LilvNode) -> bool;
    fn lilv_port_supports_event(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        event_type: *const LilvNode,
    ) -> bool;
    fn lilv_port_has_property(plugin: *const LilvPlugin, port: *const LilvPort, property: *const LilvNode) -> bool;
    fn lilv_port_get(plugin: *const LilvPlugin, port: *const LilvPort, predicate: *const LilvNode) -> *mut LilvNode;
    fn lilv_port_get_value(plugin: *const LilvPlugin, port: *const LilvPort, predicate: *const LilvNode) -> *mut LilvNodes;
    fn lilv_port_get_scale_points(plugin: *const LilvPlugin, port: *const LilvPort) -> *mut LilvScalePoints;
    fn lilv_scale_points_begin(collection: *const LilvScalePoints) -> *mut LilvIter;
    fn lilv_scale_points_is_end(collection: *const LilvScalePoints, iter: *const LilvIter) -> bool;
    fn lilv_scale_points_get(collection: *const LilvScalePoints, iter: *const LilvIter) -> *const LilvScalePoint;
    fn lilv_scale_points_next(collection: *const LilvScalePoints, iter: *const LilvIter) -> *mut LilvIter;
    fn lilv_scale_points_free(collection: *mut LilvScalePoints);
    fn lilv_scale_point_get_label(point: *const LilvScalePoint) -> *const LilvNode;
    fn lilv_scale_point_get_value(point: *const LilvScalePoint) -> *const LilvNode;
    fn lilv_port_get_range(
        plugin: *const LilvPlugin,
        port: *const LilvPort,
        def: *mut *mut LilvNode,
        min: *mut *mut LilvNode,
        max: *mut *mut LilvNode,
    );
    fn lilv_instance_free(instance: *mut LilvInstance);
    fn lilv_plugin_has_latency(plugin: *const LilvPlugin) -> bool;
    fn lilv_plugin_get_latency_port_index(plugin: *const LilvPlugin) -> u32;
    fn lilv_new_file_uri(world: *mut LilvWorld, host: *const c_char, path: *const c_char) -> *mut LilvNode;
    fn lilv_world_load_bundle(world: *mut LilvWorld, bundle_uri: *const LilvNode);
    fn lilv_world_ask(
        world: *mut LilvWorld,
        subject: *const LilvNode,
        predicate: *const LilvNode,
        object: *const LilvNode,
    ) -> bool;
    fn lilv_plugin_get_uis(plugin: *const LilvPlugin) -> *mut LilvUIs;
    fn lilv_uis_begin(collection: *const LilvUIs) -> *mut LilvIter;
    fn lilv_uis_is_end(collection: *const LilvUIs, iter: *const LilvIter) -> bool;
    fn lilv_uis_get(collection: *const LilvUIs, iter: *const LilvIter) -> *const LilvUI;
    fn lilv_uis_next(collection: *const LilvUIs, iter: *mut LilvIter) -> *mut LilvIter;
    fn lilv_uis_free(collection: *mut LilvUIs);
    fn lilv_ui_get_uri(ui: *const LilvUI) -> *const LilvNode;
    fn lilv_ui_is_a(ui: *const LilvUI, class_uri: *const LilvNode) -> bool;
    fn lilv_ui_get_bundle_uri(ui: *const LilvUI) -> *const LilvNode;
    fn lilv_ui_get_binary_uri(ui: *const LilvUI) -> *const LilvNode;
    fn lilv_state_new_from_world(
        world: *mut LilvWorld,
        map: *mut Lv2UridMap,
        node: *const LilvNode,
    ) -> *mut LilvState;
    fn lilv_state_new_from_file(
        world: *mut LilvWorld,
        map: *mut Lv2UridMap,
        subject: *const LilvNode,
        path: *const c_char,
    ) -> *mut LilvState;
    fn lilv_state_new_from_instance(
        plugin: *const LilvPlugin,
        instance: *mut LilvInstance,
        map: *mut Lv2UridMap,
        scratch_dir: *const c_char,
        copy_dir: *const c_char,
        link_dir: *const c_char,
        save_dir: *const c_char,
        get_value: LilvGetPortValueFn,
        user_data: *mut c_void,
        flags: u32,
        features: *const *const Lv2Feature,
    ) -> *mut LilvState;
    fn lilv_state_restore(
        state: *const LilvState,
        instance: *mut LilvInstance,
        set_value: LilvSetPortValueFn,
        user_data: *mut c_void,
        flags: u32,
        features: *const *const Lv2Feature,
    );
    fn lilv_state_save(
        world: *mut LilvWorld,
        map: *mut Lv2UridMap,
        unmap: *mut Lv2UridUnmap,
        state: *const LilvState,
        uri: *const c_char,
        dir: *const c_char,
        filename: *const c_char,
    ) -> i32;
    fn lilv_state_set_label(state: *mut LilvState, label: *const c_char);
    fn lilv_state_free(state: *mut LilvState);
}

/// One MIDI event a MIDI-FX plugin wrote to its output port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FxOutEvent {
    NoteOn { channel: u8, note: u8, velocity: u8 },
    NoteOff { channel: u8, note: u8 },
    /// Raw 3-byte channel-voice MIDI (CC, pitch bend, aftertouch).
    Midi([u8; 3]),
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Lv2PluginInfo {
    pub uri: String,
    pub name: String,
    pub author: String,
    /// Most specific `lv2core` class local name (e.g. `"ReverbPlugin"`,
    /// `"CompressorPlugin"`, `"InstrumentPlugin"`, `"AnalyserPlugin"`), or
    /// empty when only generic `lv2:Plugin` is declared.
    pub lv2_class: String,
    pub num_ports: u32,
    pub is_instrument: bool,
    /// A MIDI-only unit: events in, events out, no audio port at all.
    pub is_midi_fx: bool,
    /// True when the plugin declares a native UI we can host (`ui:X11UI` or `ui:showInterface`).
    pub has_ui: bool,
    /// Bundle directory containing `manifest.ttl` (used by `plugin-worker` for fast single-bundle load).
    #[serde(default)]
    pub bundle_path: String,
}

/// Discovered native LV2 GUI metadata for one plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lv2UiInfo {
    pub ui_uri: String,
    pub bundle_path: String,
    pub binary_path: String,
    pub is_x11: bool,
    pub resizable: bool,
    pub needs_direct_access: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Lv2ControlDesc {
    pub index: usize,
    pub symbol: String,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub value: f32,
}

/// One discrete labeled value declared by an LV2 control port (`lv2:scalePoint`).
#[derive(Clone, Debug, PartialEq)]
pub struct Lv2ScalePoint {
    pub label: String,
    pub value: f32,
}

/// Rich LV2 control-input port metadata (units, port properties, scale points)
/// for assistant inspection, formatting, and musical-text parsing.
#[derive(Clone, Debug)]
pub struct Lv2ControlInfo {
    pub index: usize,
    pub port_index: usize,
    pub symbol: String,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: String,
    pub toggled: bool,
    pub integer: bool,
    pub logarithmic: bool,
    pub enumeration: bool,
    pub scale_points: Vec<Lv2ScalePoint>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Lv2Preset {
    pub name: String,
    pub uri: String,
    pub values: Vec<(String, f32)>,
    /// Preset `.ttl` path when discovered on disk (`lilv_state_new_from_file`).
    #[serde(default)]
    pub file_path: Option<String>,
    /// True when the preset declares `state:state` properties/files alongside port values.
    #[serde(default)]
    pub has_state: bool,
}

#[derive(Clone, Debug)]
struct ControlMeta {
    port_index: usize,
    symbol: String,
    name: String,
    min: f32,
    max: f32,
    default: f32,
}

/// Read `(default, min, max)` for a port, freeing the owned lilv nodes. A
/// missing default falls back to the minimum, and the default is clamped to
/// the range: a control input starts at the value the plugin declares.
unsafe fn read_port_range(plugin: *const LilvPlugin, port: *const LilvPort) -> (f32, f32, f32) {
    let mut def: *mut LilvNode = std::ptr::null_mut();
    let mut min: *mut LilvNode = std::ptr::null_mut();
    let mut max: *mut LilvNode = std::ptr::null_mut();
    lilv_port_get_range(plugin, port, &mut def, &mut min, &mut max);
    let lo = if !min.is_null() { let f = lilv_node_as_float(min); lilv_node_free(min); f } else { 0.0 };
    let hi = if !max.is_null() { let f = lilv_node_as_float(max); lilv_node_free(max); f } else { 1.0 };
    let d = if !def.is_null() { let f = lilv_node_as_float(def); lilv_node_free(def); f } else { lo };
    (d.clamp(lo.min(hi), lo.max(hi)), lo, hi)
}

/// Read metadata for all control-input ports of `plugin`.
unsafe fn read_control_meta(world: *mut LilvWorld, plugin: *const LilvPlugin) -> Vec<ControlMeta> {
    let control = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#ControlPort\0".as_ptr() as *const c_char);
    let input = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#InputPort\0".as_ptr() as *const c_char);
    let nports = lilv_plugin_get_num_ports(plugin);
    let mut out = Vec::new();
    for i in 0..nports {
        let port = lilv_plugin_get_port_by_index(plugin, i);
        if lilv_port_is_a(plugin, port, control) && lilv_port_is_a(plugin, port, input) {
            let (default, min, max) = read_port_range(plugin, port);
            let symbol = node_borrowed(lilv_port_get_symbol(plugin, port));
            let name = node_owned(lilv_port_get_name(plugin, port));
            out.push(ControlMeta {
                port_index: i as usize,
                symbol,
                name,
                min,
                max,
                default,
            });
        }
    }
    lilv_node_free(control);
    lilv_node_free(input);
    out
}

/// Inspect control-input port descriptions for a plugin URI without instantiating it.
/// Keep a plugin's shared library mapped for the life of the process.
/// Freeing an instance makes lilv dlclose the library; Vitalium's static
/// destructors then crash in `__cxa_finalize` (4 core dumps, 2026-11-16).
/// Hosts commonly pin plugin libraries; a second load is cheaper anyway.
unsafe fn pin_plugin_library(plugin: *const LilvPlugin) {
    let lib = lilv_plugin_get_library_uri(plugin);
    if lib.is_null() {
        return;
    }
    let path = lilv_file_uri_parse(lilv_node_as_uri(lib), std::ptr::null_mut());
    if path.is_null() {
        return;
    }
    // NOLOAD: only bump the already-mapped library; NODELETE: never unmap it.
    if libc::dlopen(path, libc::RTLD_NOW | libc::RTLD_NOLOAD | libc::RTLD_NODELETE).is_null() {
        eprintln!("lv2: could not pin {:?}", std::ffi::CStr::from_ptr(path));
    }
    lilv_free(path as *mut c_void);
}

/// Tests that run Vitalium hold this: two Vitalium instances processing on
/// parallel test threads crash inside the plugin (shared global state);
/// the app only ever runs instances on its one audio thread.
#[cfg(test)]
pub(crate) static VITALIUM_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Owns a `LilvWorld*` pointer; ONLY dropped while `LILV_STATE` is locked
/// (or leaked deliberately for `NEVER_FREE` plugins) so lilv calls never race.
struct OwnedWorld(*mut LilvWorld);
unsafe impl Send for OwnedWorld {}
unsafe impl Sync for OwnedWorld {}
impl Drop for OwnedWorld {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { lilv_world_free(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

struct LilvStateData {
    shared: Option<std::sync::Arc<OwnedWorld>>,
    gen: u64,
}

/// Serializes every lilv world build/load, plugin instantiation and free:
/// the app now does these from several threads (plugin scan, LV2 loader,
/// editor), and plugin libraries keep process-global state.
static LILV_STATE: std::sync::Mutex<LilvStateData> = std::sync::Mutex::new(LilvStateData {
    shared: None,
    gen: 1,
});
static WORLD_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn lilv_guard() -> std::sync::MutexGuard<'static, LilvStateData> {
    LILV_STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Drop the cached shared `LilvWorld` (if any) so the next query reloads
/// bundles from disk (used when bundles are added/removed or presets saved).
pub fn invalidate_world_cache() {
    let mut st = lilv_guard();
    st.shared = None;
    st.gen = st.gen.wrapping_add(1);
    WORLD_GEN.store(st.gen, std::sync::atomic::Ordering::Release);
}

unsafe fn ensure_shared_world(st: &mut LilvStateData) -> Option<std::sync::Arc<OwnedWorld>> {
    if let Some(w) = &st.shared {
        return Some(std::sync::Arc::clone(w));
    }
    let w = new_world_with_extras();
    if w.is_null() {
        return None;
    }
    let arc = std::sync::Arc::new(OwnedWorld(w));
    st.shared = Some(std::sync::Arc::clone(&arc));
    Some(arc)
}

fn with_shared_world<R>(f: impl FnOnce(*mut LilvWorld) -> R) -> Option<R> {
    with_shared_world_rescan(false, f)
}

fn with_shared_world_rescan<R>(
    reset: bool,
    f: impl FnOnce(*mut LilvWorld) -> R,
) -> Option<R> {
    let mut st = lilv_guard();
    if reset {
        st.shared = None;
        st.gen = st.gen.wrapping_add(1);
        WORLD_GEN.store(st.gen, std::sync::atomic::Ordering::Release);
    }
    let world = unsafe { ensure_shared_world(&mut st) }?;
    Some(f(world.0))
}

const LV2_SPEC_BUNDLES: &[&str] = &[
    "core.lv2",
    "lv2core.lv2",
    "atom.lv2",
    "buf-size.lv2",
    "data-access.lv2",
    "dynmanifest.lv2",
    "event.lv2",
    "instance-access.lv2",
    "log.lv2",
    "midi.lv2",
    "morph.lv2",
    "options.lv2",
    "parameters.lv2",
    "patch.lv2",
    "port-groups.lv2",
    "port-props.lv2",
    "presets.lv2",
    "resize-port.lv2",
    "schemas.lv2",
    "state.lv2",
    "time.lv2",
    "ui.lv2",
    "units.lv2",
    "uri-map.lv2",
    "urid.lv2",
    "worker.lv2",
];

fn spec_bundle_roots() -> Vec<std::path::PathBuf> {
    let mut roots = lv2_standard_paths();
    roots.push(std::path::PathBuf::from("/usr/lib/x86_64-linux-gnu/lv2"));
    roots.push(std::path::PathBuf::from("/usr/lib/aarch64-linux-gnu/lv2"));
    roots
}

/// Fast single-bundle `LilvWorld` loader for `plugin-worker`: loads only the LV2
/// standard spec TTLs + `bundle_dir`, avoiding parsing hundreds of unrelated bundles.
/// Must be called while holding `LILV_STATE`. Returns `None` if core specs are missing.
unsafe fn try_new_single_bundle_world(bundle_dir: &str) -> Option<std::sync::Arc<OwnedWorld>> {
    if bundle_dir.is_empty() || !std::path::Path::new(bundle_dir).is_dir() {
        return None;
    }
    let mut spec_dirs = Vec::new();
    let mut seen_names = std::collections::HashSet::new();
    let mut has_core = false;
    for root in spec_bundle_roots() {
        if !root.is_dir() {
            continue;
        }
        for &name in LV2_SPEC_BUNDLES {
            if seen_names.contains(name) {
                continue;
            }
            let cand = root.join(name);
            if cand.is_dir() {
                if name == "core.lv2" || name == "lv2core.lv2" {
                    has_core = true;
                }
                seen_names.insert(name);
                spec_dirs.push(cand);
            }
        }
    }
    if !has_core {
        return None;
    }
    let world = lilv_world_new();
    if world.is_null() {
        return None;
    }
    let load_dir = |dir: &std::path::Path| {
        if let Some(c) = bundle_cstring(dir) {
            let node = lilv_new_file_uri(world, std::ptr::null(), c.as_ptr());
            if !node.is_null() {
                lilv_world_load_bundle(world, node);
                lilv_node_free(node);
            }
        }
    };
    for spec in &spec_dirs {
        load_dir(spec);
    }
    load_dir(std::path::Path::new(bundle_dir));
    lilv_world_load_specifications(world);
    lilv_world_load_plugin_classes(world);
    Some(std::sync::Arc::new(OwnedWorld(world)))
}

const LV2_PARAMETERS_PREFIX: &str = "http://lv2plug.in/ns/ext/parameters#";

/// What the main-controls rule reads from a control port's metadata.
#[derive(Default)]
struct PortFacts {
    /// Every `lv2:designation` URI of the port.
    designations: Vec<String>,
    /// `pprops:notOnGUI` or `pprops:notAutomatic`.
    hidden: bool,
    /// `lv2:toggled`, `lv2:enumeration` or `lv2:integer`.
    stepped: bool,
}

/// One control input as a main-control candidate. `nth` is its ordinal among
/// the control inputs, the id `Lv2Plugin::set_control_normalized` takes.
///
/// A `param:` designation (gain, cutoffFrequency, …) marks a main control.
/// Any other designation (`lv2:freeWheeling`, `lv2:enabled`, …) is the host's
/// to drive, so that port is not a control for the player at all.
fn control_candidate(nth: usize, meta: &ControlMeta, facts: &PortFacts) -> crate::main_controls::Candidate {
    let designated = facts.designations.iter().any(|d| d.starts_with(LV2_PARAMETERS_PREFIX));
    let host_owned = !designated && !facts.designations.is_empty();
    crate::main_controls::Candidate {
        id: nth as u32,
        name: if meta.name.is_empty() { meta.symbol.clone() } else { meta.name.clone() },
        group: String::new(),
        min: meta.min as f64,
        max: meta.max as f64,
        default: meta.default as f64,
        usable: !facts.hidden && !host_owned,
        stepped: facts.stepped,
        designated,
    }
}

unsafe fn read_port_facts(world: *mut LilvWorld, plugin: *const LilvPlugin, port_index: usize) -> PortFacts {
    let uri = |u: &[u8]| lilv_new_uri(world, u.as_ptr() as *const c_char);
    let port = lilv_plugin_get_port_by_index(plugin, port_index as u32);
    let has = |u: &[u8]| {
        let node = uri(u);
        let yes = lilv_port_has_property(plugin, port, node);
        lilv_node_free(node);
        yes
    };
    let mut facts = PortFacts {
        designations: Vec::new(),
        hidden: has(b"http://lv2plug.in/ns/ext/port-props#notOnGUI\0")
            || has(b"http://lv2plug.in/ns/ext/port-props#notAutomatic\0"),
        stepped: has(b"http://lv2plug.in/ns/lv2core#toggled\0")
            || has(b"http://lv2plug.in/ns/lv2core#enumeration\0")
            || has(b"http://lv2plug.in/ns/lv2core#integer\0"),
    };
    let designation = uri(b"http://lv2plug.in/ns/lv2core#designation\0");
    let nodes = lilv_port_get_value(plugin, port, designation);
    if !nodes.is_null() {
        let mut it = lilv_nodes_begin(nodes);
        while !lilv_nodes_is_end(nodes, it) {
            let n = lilv_nodes_get(nodes, it);
            if !n.is_null() && lilv_node_is_uri(n) {
                facts.designations.push(node_borrowed(n));
            }
            it = lilv_nodes_next(nodes, it);
        }
        lilv_nodes_free(nodes);
    }
    lilv_node_free(designation);
    facts
}

/// Resolve a plugin's main controls from its port metadata, without
/// instantiating it. Loads a lilv world (blocking): call it from a worker
/// thread, or use [`main_controls_cached`] from the UI.
pub fn main_controls_for_uri(uri: &str) -> crate::main_controls::MainControls {
    with_shared_world(|world| unsafe {
        let plugin = find_plugin(world, uri);
        let candidates: Vec<_> = if plugin.is_null() {
            Vec::new()
        } else {
            read_control_meta(world, plugin)
                .iter()
                .enumerate()
                .map(|(nth, meta)| control_candidate(nth, meta, &read_port_facts(world, plugin, meta.port_index)))
                .collect()
        };
        crate::main_controls::resolve(&[], &candidates)
    })
    .unwrap_or_default()
}

type MainControlsCache = std::sync::Mutex<Vec<(String, Option<crate::main_controls::MainControls>)>>;
static MAIN_CONTROLS: MainControlsCache = std::sync::Mutex::new(Vec::new());

/// Main controls per plugin URI, resolved once on a worker thread. `None`
/// while that thread runs: the caller asks again on a later frame. Tests
/// never read the machine's plugins here: they see only what
/// [`set_main_controls_for_test`] stored.
pub fn main_controls_cached(uri: &str) -> Option<crate::main_controls::MainControls> {
    let mut cache = MAIN_CONTROLS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, found)) = cache.iter().find(|(u, _)| u == uri) {
        return found.clone();
    }
    if cfg!(test) {
        return None;
    }
    cache.push((uri.to_string(), None));
    drop(cache);
    let uri = uri.to_string();
    std::thread::spawn(move || {
        let found = main_controls_for_uri(&uri);
        store_main_controls(&uri, found);
    });
    None
}

/// [`main_controls_cached`] for callers that may block (headless MCP):
/// resolves on the calling thread when the cache has no answer yet.
pub fn main_controls_blocking(uri: &str) -> crate::main_controls::MainControls {
    if let Some(found) = main_controls_cached(uri) {
        return found;
    }
    if cfg!(test) {
        return Default::default();
    }
    let found = main_controls_for_uri(uri);
    store_main_controls(uri, found.clone());
    found
}

fn store_main_controls(uri: &str, found: crate::main_controls::MainControls) {
    let mut cache = MAIN_CONTROLS.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(u, _)| u != uri);
    cache.push((uri.to_string(), Some(found)));
}

#[cfg(test)]
pub(crate) fn set_main_controls_for_test(uri: &str, found: crate::main_controls::MainControls) {
    store_main_controls(uri, found);
}

type ControlDescsCache = std::sync::Mutex<Vec<(String, Option<Vec<Lv2ControlDesc>>)>>;
static CONTROL_DESCS: ControlDescsCache = std::sync::Mutex::new(Vec::new());

/// Control port descriptions per plugin URI, resolved once on a worker thread.
/// `None` while that thread runs: the caller asks again on a later frame.
/// Tests never read the machine's plugins here: they see only what
/// [`set_control_descs_for_test`] stored.
pub fn control_descs_cached(uri: &str) -> Option<Vec<Lv2ControlDesc>> {
    let mut cache = CONTROL_DESCS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, found)) = cache.iter().find(|(u, _)| u == uri) {
        return found.clone();
    }
    if cfg!(test) {
        return None;
    }
    cache.push((uri.to_string(), None));
    drop(cache);
    let uri = uri.to_string();
    std::thread::spawn(move || {
        let found = control_descs_for_uri(&uri);
        store_control_descs(&uri, found);
    });
    None
}

fn store_control_descs(uri: &str, found: Vec<Lv2ControlDesc>) {
    let mut cache = CONTROL_DESCS.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(u, _)| u != uri);
    cache.push((uri.to_string(), Some(found)));
}

#[cfg(test)]
pub(crate) fn set_control_descs_for_test(uri: &str, found: Vec<Lv2ControlDesc>) {
    store_control_descs(uri, found);
}

pub fn control_descs_for_uri(uri: &str) -> Vec<Lv2ControlDesc> {
    with_shared_world(|world| unsafe {
        let plugin = find_plugin(world, uri);
        if plugin.is_null() {
            Vec::new()
        } else {
            read_control_meta(world, plugin)
                .into_iter()
                .enumerate()
                .map(|(index, meta)| Lv2ControlDesc {
                    index,
                    symbol: meta.symbol,
                    name: meta.name,
                    min: meta.min,
                    max: meta.max,
                    default: meta.default,
                    value: meta.default,
                })
                .collect()
        }
    })
    .unwrap_or_default()
}

fn lv2_unit_symbol(uri: &str) -> Option<&'static str> {
    let local = uri.rsplit('#').next().unwrap_or(uri);
    match local {
        "db" => Some("dB"),
        "hz" => Some("Hz"),
        "khz" => Some("kHz"),
        "mhz" => Some("MHz"),
        "ms" => Some("ms"),
        "s" => Some("s"),
        "min" => Some("min"),
        "pc" => Some("%"),
        "bpm" => Some("BPM"),
        "semitone12TET" => Some("st"),
        "cent" => Some("cents"),
        "oct" => Some("oct"),
        "degree" => Some("deg"),
        "midiNote" => Some("note"),
        "coef" => Some("x"),
        "bar" => Some("bars"),
        "beat" => Some("beats"),
        "frame" => Some("frames"),
        "m" => Some("m"),
        "cm" => Some("cm"),
        "mm" => Some("mm"),
        "km" => Some("km"),
        "inch" => Some("in"),
        "mile" => Some("mi"),
        _ => None,
    }
}

unsafe fn resolve_unit_node_text(
    world: *mut LilvWorld,
    unit_node: *const LilvNode,
    symbol_pred: *const LilvNode,
    label_pred: *const LilvNode,
) -> String {
    for pred in [symbol_pred, label_pred] {
        let val = lilv_world_get(world, unit_node, pred, std::ptr::null());
        if !val.is_null() {
            let text = if lilv_node_is_string(val) {
                node_borrowed(val)
            } else {
                String::new()
            };
            lilv_node_free(val);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

unsafe fn read_control_infos(world: *mut LilvWorld, plugin: *const LilvPlugin) -> Vec<Lv2ControlInfo> {
    let uri = |u: &[u8]| lilv_new_uri(world, u.as_ptr() as *const c_char);
    let toggled_u = uri(b"http://lv2plug.in/ns/lv2core#toggled\0");
    let integer_u = uri(b"http://lv2plug.in/ns/lv2core#integer\0");
    let enum_u = uri(b"http://lv2plug.in/ns/lv2core#enumeration\0");
    let log_u = uri(b"http://lv2plug.in/ns/ext/port-props#logarithmic\0");
    let unit_pred = uri(b"http://lv2plug.in/ns/extensions/units#unit\0");
    let unit_symbol_pred = uri(b"http://lv2plug.in/ns/extensions/units#symbol\0");
    let rdfs_label_pred = uri(b"http://www.w3.org/2000/01/rdf-schema#label\0");

    let metas = read_control_meta(world, plugin);
    let mut out = Vec::with_capacity(metas.len());
    for (index, meta) in metas.into_iter().enumerate() {
        let port = lilv_plugin_get_port_by_index(plugin, meta.port_index as u32);
        let toggled = lilv_port_has_property(plugin, port, toggled_u);
        let integer = lilv_port_has_property(plugin, port, integer_u);
        let enumeration = lilv_port_has_property(plugin, port, enum_u);
        let logarithmic = lilv_port_has_property(plugin, port, log_u);

        let unit_node = lilv_port_get(plugin, port, unit_pred);
        let unit = if !unit_node.is_null() {
            let u = if lilv_node_is_uri(unit_node) {
                let raw = node_borrowed(unit_node);
                lv2_unit_symbol(&raw).map(str::to_string).unwrap_or_else(|| {
                    resolve_unit_node_text(world, unit_node, unit_symbol_pred, rdfs_label_pred)
                })
            } else if lilv_node_is_blank(unit_node) {
                resolve_unit_node_text(world, unit_node, unit_symbol_pred, rdfs_label_pred)
            } else if lilv_node_is_string(unit_node) {
                node_borrowed(unit_node)
            } else {
                String::new()
            };
            lilv_node_free(unit_node);
            u
        } else {
            String::new()
        };

        let mut scale_points = Vec::new();
        let sps = lilv_port_get_scale_points(plugin, port);
        if !sps.is_null() {
            let mut it = lilv_scale_points_begin(sps);
            while !lilv_scale_points_is_end(sps, it) {
                let sp = lilv_scale_points_get(sps, it);
                if !sp.is_null() {
                    let lbl = node_borrowed(lilv_scale_point_get_label(sp));
                    let val_node = lilv_scale_point_get_value(sp);
                    if !val_node.is_null() && !lbl.is_empty() {
                        let val = if lilv_node_is_float(val_node) {
                            lilv_node_as_float(val_node)
                        } else if lilv_node_is_int(val_node) {
                            lilv_node_as_int(val_node) as f32
                        } else {
                            lilv_node_as_float(val_node)
                        };
                        if val.is_finite() {
                            scale_points.push(Lv2ScalePoint { label: lbl, value: val });
                        }
                    }
                }
                it = lilv_scale_points_next(sps, it);
            }
            lilv_scale_points_free(sps);
            scale_points.sort_by(|a, b| a.value.partial_cmp(&b.value).unwrap_or(std::cmp::Ordering::Equal));
        }

        out.push(Lv2ControlInfo {
            index,
            port_index: meta.port_index,
            symbol: meta.symbol,
            name: meta.name,
            min: meta.min,
            max: meta.max,
            default: meta.default,
            unit,
            toggled,
            integer,
            logarithmic,
            enumeration,
            scale_points,
        });
    }

    lilv_node_free(toggled_u);
    lilv_node_free(integer_u);
    lilv_node_free(enum_u);
    lilv_node_free(log_u);
    lilv_node_free(unit_pred);
    lilv_node_free(unit_symbol_pred);
    lilv_node_free(rdfs_label_pred);
    out
}

pub fn control_infos_for_uri(uri: &str) -> Vec<Lv2ControlInfo> {
    with_shared_world(|world| unsafe {
        let plugin = find_plugin(world, uri);
        if plugin.is_null() {
            Vec::new()
        } else {
            read_control_infos(world, plugin)
        }
    })
    .unwrap_or_default()
}

type ControlInfosCache = std::sync::Mutex<Vec<(String, Option<Vec<Lv2ControlInfo>>)>>;
static CONTROL_INFOS: ControlInfosCache = std::sync::Mutex::new(Vec::new());

/// Rich LV2 control metadata per URI, resolved once on a worker thread.
/// Test-safe under `cfg(test)`: returns only what [`set_control_infos_for_test`] stored.
pub fn control_infos_cached(uri: &str) -> Option<Vec<Lv2ControlInfo>> {
    let mut cache = CONTROL_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, found)) = cache.iter().find(|(u, _)| u == uri) {
        return found.clone();
    }
    if cfg!(test) {
        return None;
    }
    cache.push((uri.to_string(), None));
    drop(cache);
    let uri = uri.to_string();
    std::thread::spawn(move || {
        let found = control_infos_for_uri(&uri);
        store_control_infos(&uri, found);
    });
    None
}

/// Blocking variant of [`control_infos_cached`] for headless MCP callers.
pub fn control_infos_blocking(uri: &str) -> Vec<Lv2ControlInfo> {
    if let Some(found) = control_infos_cached(uri) {
        return found;
    }
    if cfg!(test) {
        return Vec::new();
    }
    let found = control_infos_for_uri(uri);
    store_control_infos(uri, found.clone());
    found
}

fn store_control_infos(uri: &str, found: Vec<Lv2ControlInfo>) {
    let mut cache = CONTROL_INFOS.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(u, _)| u != uri);
    cache.push((uri.to_string(), Some(found)));
}

#[cfg(test)]
pub(crate) fn set_control_infos_for_test(uri: &str, found: Vec<Lv2ControlInfo>) {
    store_control_infos(uri, found);
}

/// Convert an LV2 port's native value to normalized 0..1 (matches `Lv2Plugin::set_control_normalized`).
pub fn lv2_native_to_norm(info: &Lv2ControlInfo, native: f32) -> f32 {
    let span = info.max - info.min;
    if span.abs() < 1e-12 {
        0.0
    } else {
        ((native - info.min) / span).clamp(0.0, 1.0)
    }
}

/// Convert normalized 0..1 to an LV2 port's native value.
pub fn lv2_norm_to_native(info: &Lv2ControlInfo, norm: f32) -> f32 {
    let mut v = info.min + norm.clamp(0.0, 1.0) * (info.max - info.min);
    if info.toggled {
        v = if v >= 0.5 * (info.min + info.max) { info.max } else { info.min };
    } else if info.integer {
        v = v.round().clamp(info.min, info.max);
    }
    v
}

/// Format an LV2 control port's native value with scale-point labels, toggle names, or units.
pub fn format_lv2_control_value(info: &Lv2ControlInfo, native: f32) -> String {
    if let Some(sp) = info.scale_points.iter().find(|sp| (sp.value - native).abs() < 1e-3) {
        return sp.label.clone();
    }
    if info.toggled {
        return if native >= 0.5 * (info.min + info.max) { "On".into() } else { "Off".into() };
    }
    let num = if info.integer {
        format!("{:.0}", native.round())
    } else if native.abs() >= 100.0 {
        format!("{native:.1}")
    } else {
        format!("{native:.2}")
    };
    if info.unit.is_empty() {
        num
    } else {
        format!("{num} {}", info.unit)
    }
}

/// Parse a musical text string (scale-point label, `"on"`/`"off"`, `"1.2 kHz"`, `"250 ms"`,
/// `"-6 dB"`, `"50%"`, or plain number) into an LV2 control port's native value.
pub fn parse_lv2_control_text(info: &Lv2ControlInfo, text: &str) -> Option<f32> {
    let raw = text.trim();
    let lower = raw.to_ascii_lowercase();
    if let Some(sp) = info.scale_points.iter().find(|sp| sp.label.eq_ignore_ascii_case(raw)) {
        return Some(sp.value.clamp(info.min, info.max));
    }
    if let Some(sp) = info.scale_points.iter().find(|sp| sp.label.to_ascii_lowercase().contains(&lower)) {
        return Some(sp.value.clamp(info.min, info.max));
    }
    if info.toggled {
        if matches!(lower.as_str(), "on" | "true" | "yes" | "1") {
            return Some(info.max);
        }
        if matches!(lower.as_str(), "off" | "false" | "no" | "0") {
            return Some(info.min);
        }
    }
    let mut num_end = 0;
    for (i, ch) in lower.char_indices() {
        if ch.is_ascii_digit() || matches!(ch, '.' | '+' | '-') {
            num_end = i + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_end == 0 {
        return None;
    }
    let mut val: f32 = lower[..num_end].parse().ok()?;
    let unit = lower[num_end..].trim();
    if unit == "khz" && info.unit.eq_ignore_ascii_case("hz") {
        val *= 1000.0;
    } else if unit == "hz" && info.unit.eq_ignore_ascii_case("khz") {
        val /= 1000.0;
    } else if unit == "s" && info.unit.eq_ignore_ascii_case("ms") {
        val *= 1000.0;
    } else if unit == "ms" && info.unit.eq_ignore_ascii_case("s") {
        val /= 1000.0;
    } else if unit == "%" && info.unit != "%" {
        // Treat % as percentage of the control's range when the port's native unit isn't %.
        return Some(lv2_norm_to_native(info, val / 100.0));
    }
    let mut out = val.clamp(info.min, info.max);
    if info.integer {
        out = out.round().clamp(info.min, info.max);
    }
    Some(out)
}

/// Classify a plugin as an instrument (#26): its declared LV2 types decide
/// (`lv2:InstrumentPlugin` yes, any other specific class — Delay, Compressor,
/// Utility… — no); only a plugin that declares no specific class falls back
/// to the ports. The old port-only guess called 198 of 208 installed effects
/// instruments (LSP effects take MIDI for sidechain/control).
unsafe fn classify_instrument(world: *mut LilvWorld, plugin: *const LilvPlugin) -> bool {
    let types = plugin_types(world, plugin);
    instrument_from_types(&types).unwrap_or_else(|| {
        let (atom_in, audio_in, audio_out) = port_counts(world, plugin);
        atom_in && audio_in == 0 && audio_out > 0
    })
}

/// Is the plugin a MIDI effect (AUM "MIDI strips"): a MIDI atom input AND a
/// MIDI atom output and no audio port. Never an instrument (that class
/// verdict, rule 72, wins) — the port shape decides only among the
/// non-instrument classes, where it is a fact (no audio port, so it can never
/// be an audio effect), not a guess. Carla's MIDI Transpose/Gain/Channel
/// Filter are `lv2:UtilityPlugin`s of this shape.
unsafe fn classify_midi_fx(world: *mut LilvWorld, plugin: *const LilvPlugin) -> bool {
    if classify_instrument(world, plugin) {
        return false;
    }
    let (atom_in, atom_out, audio) = midi_shape(world, plugin);
    atom_in && atom_out && audio == 0
}

/// (has an atom input, has an atom output, audio port count).
unsafe fn midi_shape(world: *mut LilvWorld, plugin: *const LilvPlugin) -> (bool, bool, u32) {
    let audio = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#AudioPort\0".as_ptr() as *const c_char);
    let atom = lilv_new_uri(world, b"http://lv2plug.in/ns/ext/atom#AtomPort\0".as_ptr() as *const c_char);
    let input = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#InputPort\0".as_ptr() as *const c_char);
    let (mut atom_in, mut atom_out, mut n_audio) = (false, false, 0u32);
    for i in 0..lilv_plugin_get_num_ports(plugin) {
        let port = lilv_plugin_get_port_by_index(plugin, i);
        if lilv_port_is_a(plugin, port, audio) {
            n_audio += 1;
        }
        if lilv_port_is_a(plugin, port, atom) {
            if lilv_port_is_a(plugin, port, input) { atom_in = true } else { atom_out = true }
        }
    }
    lilv_node_free(audio);
    lilv_node_free(atom);
    lilv_node_free(input);
    (atom_in, atom_out, n_audio)
}

/// The class verdict: Some(true) for an instrument, Some(false) for any other
/// specific LV2 class, None when only generic types (lv2:Plugin, doap:Project)
/// are declared.
fn instrument_from_types(types: &[String]) -> Option<bool> {
    const GENERIC: &[&str] = &[
        "http://lv2plug.in/ns/lv2core#Plugin",
        "http://usefulinc.com/ns/doap#Project",
    ];
    if types.iter().any(|t| t == "http://lv2plug.in/ns/lv2core#InstrumentPlugin") {
        return Some(true);
    }
    if types.iter().any(|t| t.starts_with(LV2_CORE_PREFIX) && !GENERIC.contains(&t.as_str())) {
        return Some(false);
    }
    None
}

/// (has an atom/MIDI input, audio inputs, audio outputs).
unsafe fn port_counts(world: *mut LilvWorld, plugin: *const LilvPlugin) -> (bool, u32, u32) {
    let audio = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#AudioPort\0".as_ptr() as *const c_char);
    let atom = lilv_new_uri(world, b"http://lv2plug.in/ns/ext/atom#AtomPort\0".as_ptr() as *const c_char);
    let input = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#InputPort\0".as_ptr() as *const c_char);
    let (mut atom_in, mut audio_in, mut audio_out) = (false, 0u32, 0u32);
    for i in 0..lilv_plugin_get_num_ports(plugin) {
        let port = lilv_plugin_get_port_by_index(plugin, i);
        let is_in = lilv_port_is_a(plugin, port, input);
        if lilv_port_is_a(plugin, port, atom) && is_in {
            atom_in = true;
        }
        if lilv_port_is_a(plugin, port, audio) {
            if is_in { audio_in += 1; } else { audio_out += 1; }
        }
    }
    lilv_node_free(audio);
    lilv_node_free(atom);
    lilv_node_free(input);
    (atom_in, audio_in, audio_out)
}

/// The plugin's declared LV2 types (`a lv2:InstrumentPlugin, lv2:Plugin`):
/// every URI `rdf:type` plus the class lilv picked. Blank nodes are skipped.
unsafe fn plugin_types(world: *mut LilvWorld, plugin: *const LilvPlugin) -> Vec<String> {
    let mut out = Vec::new();
    let rdf_type = lilv_new_uri(world, b"http://www.w3.org/1999/02/22-rdf-syntax-ns#type\0".as_ptr() as *const c_char);
    let nodes = lilv_plugin_get_value(plugin, rdf_type);
    if !nodes.is_null() {
        let mut it = lilv_nodes_begin(nodes);
        while !lilv_nodes_is_end(nodes, it) {
            let n = lilv_nodes_get(nodes, it);
            if !n.is_null() && lilv_node_is_uri(n) {
                out.push(node_borrowed(n));
            }
            it = lilv_nodes_next(nodes, it);
        }
        lilv_nodes_free(nodes);
    }
    lilv_node_free(rdf_type);
    let class = lilv_plugin_get_class(plugin);
    if !class.is_null() {
        let uri = lilv_plugin_class_get_uri(class);
        if !uri.is_null() && lilv_node_is_uri(uri) {
            let u = node_borrowed(uri);
            if !out.contains(&u) { out.push(u); }
        }
    }
    out
}

/// Read a borrowed node (owned by the plugin, e.g. get_uri) — do NOT free.
unsafe fn node_borrowed(node: *const LilvNode) -> String {
    if node.is_null() {
        return String::new();
    }
    let ptr = lilv_node_as_string(node);
    if ptr.is_null() {
        String::new()
    } else {
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

/// Read an owned node (e.g. get_name) and free it.
unsafe fn node_owned(node: *mut LilvNode) -> String {
    let s = node_borrowed(node);
    if !node.is_null() {
        lilv_node_free(node);
    }
    s
}

/// Pick the most specific `lv2core` plugin class local name from a plugin's
/// `rdf:type` list (e.g. `ReverbPlugin` over `DelayPlugin`/`SimulatorPlugin`,
/// `CompressorPlugin` over `DynamicsPlugin`, `ParaEQPlugin` over `FilterPlugin`).
pub fn primary_lv2_class(types: &[String]) -> String {
    fn rank(local: &str) -> u8 {
        match local {
            "InstrumentPlugin" => 100,
            "ReverbPlugin" => 95,
            "ChorusPlugin" | "FlangerPlugin" | "PhaserPlugin" => 92,
            "ParaEQPlugin" | "MultiEQPlugin" => 90,
            "LowpassPlugin" | "HighpassPlugin" | "BandpassPlugin" | "CombPlugin" | "AllpassPlugin" => 88,
            "CompressorPlugin" | "LimiterPlugin" | "GatePlugin" | "ExpanderPlugin" | "EnvelopePlugin" => 86,
            "WaveshaperPlugin" => 84,
            "PitchPlugin" => 82,
            "AnalyserPlugin" => 80,
            "MixerPlugin" | "ConverterPlugin" | "FunctionPlugin" => 78,
            "OscillatorPlugin" | "ConstantPlugin" => 76,
            "EQPlugin" => 74,
            "FilterPlugin" => 70,
            "DistortionPlugin" => 68,
            "AmplifierPlugin" => 66,
            "DelayPlugin" => 64,
            "ModulatorPlugin" => 62,
            "SpectralPlugin" | "SpatialPlugin" => 60,
            "SimulatorPlugin" => 58,
            "DynamicsPlugin" => 54,
            "GeneratorPlugin" => 50,
            "UtilityPlugin" => 40,
            _ => 10,
        }
    }
    let mut best: Option<(&str, u8)> = None;
    for t in types {
        let Some(local) = t.strip_prefix(LV2_CORE_PREFIX) else { continue };
        if local == "Plugin" || local == "PluginBase" || !local.ends_with("Plugin") {
            continue;
        }
        let r = rank(local);
        if best.is_none_or(|(_, br)| r > br) {
            best = Some((local, r));
        }
    }
    best.map(|(s, _)| s.to_string()).unwrap_or_default()
}

/// Why the plugin's binary can never load on this machine (built for another
/// CPU or system, #135), read from the file's header.
unsafe fn foreign_binary(plugin: *const LilvPlugin) -> Option<String> {
    let lib = lilv_plugin_get_library_uri(plugin);
    if lib.is_null() {
        return None;
    }
    let path = lilv_file_uri_parse(lilv_node_as_uri(lib), std::ptr::null_mut());
    if path.is_null() {
        return None;
    }
    let file = std::path::PathBuf::from(std::ffi::CStr::from_ptr(path).to_string_lossy().into_owned());
    lilv_free(path as *mut c_void);
    crate::binarch::foreign(&file)
}

static BUNDLE_PATHS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, String>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Best-known bundle folder (`.../foo.lv2/`) for `uri`, learned during plugin
/// discovery so `plugin-worker` can load only that bundle instead of all LV2 dirs.
pub fn bundle_path_for_uri(uri: &str) -> Option<String> {
    BUNDLE_PATHS
        .lock()
        .ok()
        .and_then(|m| m.get(uri).cloned())
}

fn record_bundle_paths(plugins: &[Lv2PluginInfo]) {
    if let Ok(mut map) = BUNDLE_PATHS.lock() {
        for p in plugins {
            if !p.bundle_path.is_empty() {
                map.insert(p.uri.clone(), p.bundle_path.clone());
            }
        }
    }
}

const LV2_SCAN_CACHE_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Lv2BundleStamp {
    path: String,
    dir_mtime_ns: u128,
    content_mtime_ns: u128,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Lv2ScanCache {
    version: u32,
    search_paths: Vec<String>,
    extra_bundles: Vec<String>,
    bundles: Vec<Lv2BundleStamp>,
    plugins: Vec<Lv2PluginInfo>,
    unloadable: Vec<String>,
}

fn mtime_ns(p: &std::path::Path) -> u128 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

fn max_bundle_content_mtime_ns(dir: &std::path::Path) -> u128 {
    let mut best = mtime_ns(&dir.join("manifest.ttl"));
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            best = best.max(mtime_ns(&entry.path()));
        }
    }
    best
}

fn collect_bundle_stamps() -> (Vec<String>, Vec<String>, Vec<Lv2BundleStamp>) {
    let search_paths: Vec<String> = lv2_search_paths()
        .into_iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let extra_bundles: Vec<String> = extra_bundle_cstrings()
        .into_iter()
        .filter_map(|c| c.into_string().ok())
        .collect();
    let mut raw_bundles: Vec<std::path::PathBuf> = Vec::new();
    for root in &search_paths {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir()
                && (p.extension().and_then(|s| s.to_str()) == Some("lv2")
                    || p.join("manifest.ttl").is_file())
            {
                raw_bundles.push(p);
            }
        }
    }
    for dir in &extra_bundles {
        let p = std::path::PathBuf::from(dir.trim_end_matches('/'));
        if p.is_dir() {
            raw_bundles.push(p);
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut stamps = Vec::new();
    for b in raw_bundles {
        let canon = std::fs::canonicalize(&b).unwrap_or_else(|_| b.clone());
        if seen.insert(canon.clone()) {
            stamps.push(Lv2BundleStamp {
                path: canon.to_string_lossy().into_owned(),
                dir_mtime_ns: mtime_ns(&canon),
                content_mtime_ns: max_bundle_content_mtime_ns(&canon),
            });
        }
    }
    stamps.sort_by(|a, b| a.path.cmp(&b.path));
    (search_paths, extra_bundles, stamps)
}

fn default_scan_cache_path() -> Option<std::path::PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return Some(std::path::PathBuf::from(xdg).join("kabelsalat").join("lv2-scan.json"));
        }
    }
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty())?;
    Some(std::path::PathBuf::from(home).join(".cache").join("kabelsalat").join("lv2-scan.json"))
}

/// Discover all installed LV2 plugins (uses persistent disk cache when valid).
pub fn discover() -> Vec<Lv2PluginInfo> {
    discover_with_unloadable().0
}

/// [`discover`], plus one sentence per plugin whose binary was built for
/// another CPU or system. Those are not listed: lilv reads only their
/// Turtle files, and they could never be instantiated.
pub fn discover_with_unloadable() -> (Vec<Lv2PluginInfo>, Vec<String>) {
    discover_with_unloadable_rescan(false)
}

/// Same as [`discover_with_unloadable`], with `force_rescan = true` bypassing
/// the on-disk scan cache and rebuilding the shared lilv world.
pub fn discover_with_unloadable_rescan(force_rescan: bool) -> (Vec<Lv2PluginInfo>, Vec<String>) {
    let cache = if cfg!(test) {
        None
    } else {
        default_scan_cache_path()
    };
    discover_with_unloadable_cache_path(cache.as_deref(), force_rescan)
}

pub(crate) fn discover_with_unloadable_cache_path(
    cache_path: Option<&std::path::Path>,
    force_rescan: bool,
) -> (Vec<Lv2PluginInfo>, Vec<String>) {
    let (search_paths, extra_bundles, bundles) = if cache_path.is_some() {
        collect_bundle_stamps()
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };
    if !force_rescan {
        if let Some(path) = cache_path {
            if let Ok(bytes) = std::fs::read(path) {
                if let Ok(cached) = serde_json::from_slice::<Lv2ScanCache>(&bytes) {
                    if cached.version == LV2_SCAN_CACHE_VERSION
                        && cached.search_paths == search_paths
                        && cached.extra_bundles == extra_bundles
                        && cached.bundles == bundles
                    {
                        record_bundle_paths(&cached.plugins);
                        return (cached.plugins, cached.unloadable);
                    }
                }
            }
        }
    }
    // Without a cache (tests) the shared world is rebuilt as well: it is
    // process-wide while the custom folders it reads are the calling test's
    // own, so a world another thread built would answer with its folders.
    let found = with_shared_world_rescan(force_rescan || cache_path.is_some() || cfg!(test), |world| unsafe {
        collect_plugins(world)
    })
    .unwrap_or_default();
    record_bundle_paths(&found.0);
    if let Some(path) = cache_path {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let payload = Lv2ScanCache {
            version: LV2_SCAN_CACHE_VERSION,
            search_paths,
            extra_bundles,
            bundles,
            plugins: found.0.clone(),
            unloadable: found.1.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
    found
}

unsafe fn new_world_with_extras() -> *mut LilvWorld {
    let world = lilv_world_new();
    if world.is_null() {
        return std::ptr::null_mut();
    }
    lilv_world_load_all(world);
    load_extra_bundles(world);
    world
}

unsafe fn parse_file_node_path(node: *const LilvNode) -> Option<String> {
    if node.is_null() {
        return None;
    }
    let uri = lilv_node_as_uri(node);
    if uri.is_null() {
        return None;
    }
    let path = lilv_file_uri_parse(uri, std::ptr::null_mut());
    if path.is_null() {
        return None;
    }
    let out = CStr::from_ptr(path).to_string_lossy().into_owned();
    lilv_free(path as *mut c_void);
    Some(out)
}

fn is_bridge_ui(ui_uri: &str, bundle_path: &str, binary_path: &str) -> bool {
    for s in [ui_uri, bundle_path, binary_path] {
        let lower = s.to_ascii_lowercase().replace('_', "-");
        if lower.contains("lv2-gtk-ui-bridge")
            || lower.contains("lv2-gtk2-ui-bridge")
            || lower.contains("gtk-ui-bridge")
            || lower.contains("gtk2-ui-bridge")
        {
            return true;
        }
    }
    false
}

/// `(supported, is_direct_access_feature)` for LV2 UI `requiredFeature` / `optionalFeature` URIs.
fn lv2_ui_feature_supported(uri: &str) -> (bool, bool) {
    match uri {
        "http://lv2plug.in/ns/ext/instance-access"
        | "http://lv2plug.in/ns/ext/data-access" => (true, true),
        "http://lv2plug.in/ns/extensions/ui#parent"
        | "http://lv2plug.in/ns/extensions/ui#resize"
        | "http://lv2plug.in/ns/extensions/ui#portMap"
        | "http://lv2plug.in/ns/extensions/ui#portSubscribe"
        | "http://lv2plug.in/ns/extensions/ui#touch"
        | "http://lv2plug.in/ns/extensions/ui#idleInterface"
        | "http://lv2plug.in/ns/extensions/ui#showInterface"
        | "http://lv2plug.in/ns/extensions/ui#fixedSize"
        | "http://lv2plug.in/ns/extensions/ui#noUserResize"
        | "http://lv2plug.in/ns/ext/urid#map"
        | "http://lv2plug.in/ns/ext/urid#unmap"
        | "http://lv2plug.in/ns/ext/options#options" => (true, false),
        _ => (false, false),
    }
}

unsafe fn ui_feature_uris(
    world: *mut LilvWorld,
    ui_node: *const LilvNode,
    p1: *const LilvNode,
    p2: *const LilvNode,
) -> Vec<String> {
    let mut out = Vec::new();
    for pred in [p1, p2] {
        if pred.is_null() {
            continue;
        }
        let nodes = lilv_world_find_nodes(world, ui_node, pred, std::ptr::null());
        if !nodes.is_null() {
            let mut it = lilv_nodes_begin(nodes);
            while !lilv_nodes_is_end(nodes, it) {
                let n = lilv_nodes_get(nodes, it);
                if !n.is_null() && lilv_node_is_uri(n) {
                    let u = node_borrowed(n);
                    if !u.is_empty() && !out.contains(&u) {
                        out.push(u);
                    }
                }
                it = lilv_nodes_next(nodes, it);
            }
            lilv_nodes_free(nodes);
        }
    }
    out
}

unsafe fn inspect_plugin_ui(world: *mut LilvWorld, plugin: *const LilvPlugin) -> Option<Lv2UiInfo> {
    let uis = lilv_plugin_get_uis(plugin);
    if uis.is_null() {
        return None;
    }
    let x11_ui = lilv_new_uri(world, b"http://lv2plug.in/ns/extensions/ui#X11UI\0".as_ptr() as *const c_char);
    let show_ui = lilv_new_uri(world, b"http://lv2plug.in/ns/extensions/ui#showInterface\0".as_ptr() as *const c_char);
    let lv2_ext = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#extensionData\0".as_ptr() as *const c_char);
    let ui_ext = lilv_new_uri(world, b"http://lv2plug.in/ns/extensions/ui#extensionData\0".as_ptr() as *const c_char);
    let opt_feat = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#optionalFeature\0".as_ptr() as *const c_char);
    let ui_opt_feat = lilv_new_uri(world, b"http://lv2plug.in/ns/extensions/ui#optionalFeature\0".as_ptr() as *const c_char);
    let req_feat = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#requiredFeature\0".as_ptr() as *const c_char);
    let ui_req_feat = lilv_new_uri(world, b"http://lv2plug.in/ns/extensions/ui#requiredFeature\0".as_ptr() as *const c_char);
    let fixed_size = lilv_new_uri(world, b"http://lv2plug.in/ns/extensions/ui#fixedSize\0".as_ptr() as *const c_char);
    let no_user_resize = lilv_new_uri(world, b"http://lv2plug.in/ns/extensions/ui#noUserResize\0".as_ptr() as *const c_char);

    let mut best_x11_clean: Option<Lv2UiInfo> = None;
    let mut best_x11_direct: Option<Lv2UiInfo> = None;
    let mut best_show_clean: Option<Lv2UiInfo> = None;
    let mut best_show_direct: Option<Lv2UiInfo> = None;

    let mut it = lilv_uis_begin(uis);
    while !it.is_null() && !lilv_uis_is_end(uis, it) {
        let ui = lilv_uis_get(uis, it);
        if !ui.is_null() {
            let ui_node = lilv_ui_get_uri(ui);
            let is_x11 = lilv_ui_is_a(ui, x11_ui);
            let has_show = lilv_world_ask(world, ui_node, lv2_ext, show_ui)
                || lilv_world_ask(world, ui_node, ui_ext, show_ui)
                || lilv_ui_is_a(ui, show_ui);
            if is_x11 || has_show {
                let ui_uri = node_borrowed(ui_node);
                let mut bundle_path = parse_file_node_path(lilv_ui_get_bundle_uri(ui)).unwrap_or_default();
                if !bundle_path.is_empty() && !bundle_path.ends_with('/') {
                    bundle_path.push('/');
                }
                let binary_path = parse_file_node_path(lilv_ui_get_binary_uri(ui)).unwrap_or_default();
                let native_bin = !binary_path.is_empty()
                    && crate::binarch::foreign(std::path::Path::new(&binary_path)).is_none();
                if !ui_uri.is_empty()
                    && native_bin
                    && !is_bridge_ui(&ui_uri, &bundle_path, &binary_path)
                {
                    let reqs = ui_feature_uris(world, ui_node, req_feat, ui_req_feat);
                    let opts = ui_feature_uris(world, ui_node, opt_feat, ui_opt_feat);
                    let mut all_supported = true;
                    let mut requires_direct = false;
                    for feat in &reqs {
                        let (ok, direct) = lv2_ui_feature_supported(feat);
                        if !ok {
                            all_supported = false;
                            break;
                        }
                        if direct {
                            requires_direct = true;
                        }
                    }
                    if all_supported {
                        let wants_direct = requires_direct
                            || opts.iter().any(|f| lv2_ui_feature_supported(f).1);
                        let fixed = lilv_world_ask(world, ui_node, opt_feat, fixed_size)
                            || lilv_world_ask(world, ui_node, req_feat, fixed_size)
                            || lilv_world_ask(world, ui_node, ui_opt_feat, fixed_size)
                            || lilv_world_ask(world, ui_node, ui_req_feat, fixed_size)
                            || lilv_world_ask(world, ui_node, opt_feat, no_user_resize)
                            || lilv_world_ask(world, ui_node, req_feat, no_user_resize)
                            || lilv_world_ask(world, ui_node, ui_opt_feat, no_user_resize)
                            || lilv_world_ask(world, ui_node, ui_req_feat, no_user_resize);
                        let info = Lv2UiInfo {
                            ui_uri,
                            bundle_path,
                            binary_path,
                            is_x11,
                            resizable: !fixed,
                            needs_direct_access: requires_direct,
                        };
                        if is_x11 {
                            if !wants_direct && best_x11_clean.is_none() {
                                best_x11_clean = Some(info);
                            } else if !requires_direct && best_x11_clean.is_none() {
                                best_x11_clean = Some(info);
                            } else if best_x11_direct.is_none() {
                                best_x11_direct = Some(info);
                            }
                        } else if has_show {
                            if !wants_direct && best_show_clean.is_none() {
                                best_show_clean = Some(info);
                            } else if !requires_direct && best_show_clean.is_none() {
                                best_show_clean = Some(info);
                            } else if best_show_direct.is_none() {
                                best_show_direct = Some(info);
                            }
                        }
                    }
                }
            }
        }
        it = lilv_uis_next(uis, it);
    }

    lilv_node_free(x11_ui);
    lilv_node_free(show_ui);
    lilv_node_free(lv2_ext);
    lilv_node_free(ui_ext);
    lilv_node_free(opt_feat);
    lilv_node_free(ui_opt_feat);
    lilv_node_free(req_feat);
    lilv_node_free(ui_req_feat);
    lilv_node_free(fixed_size);
    lilv_node_free(no_user_resize);
    lilv_uis_free(uis);

    best_x11_clean
        .or(best_x11_direct)
        .or(best_show_clean)
        .or(best_show_direct)
}

/// Discover native GUI metadata (`ui:X11UI` preferred, `ui:showInterface` fallback) for a plugin URI.
pub fn discover_ui_for_uri(uri: &str) -> Option<Lv2UiInfo> {
    with_shared_world(|world| unsafe {
        let plugin = find_plugin(world, uri);
        if plugin.is_null() {
            None
        } else {
            inspect_plugin_ui(world, plugin)
        }
    })
    .flatten()
}

type UiInfoCache = std::sync::Mutex<Vec<(String, Option<Option<Lv2UiInfo>>)>>;
static UI_INFO_CACHE: UiInfoCache = std::sync::Mutex::new(Vec::new());

/// Cached non-blocking [`discover_ui_for_uri`] lookup for the UI thread.
/// Returns `None` while resolving on a worker thread, `Some(None)` when the
/// plugin declares no hostable native UI, or `Some(Some(info))`.
pub fn discover_ui_cached(uri: &str) -> Option<Option<Lv2UiInfo>> {
    let mut cache = UI_INFO_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, found)) = cache.iter().find(|(u, _)| u == uri) {
        return found.clone();
    }
    if cfg!(test) {
        return None;
    }
    cache.push((uri.to_string(), None));
    drop(cache);
    let uri = uri.to_string();
    std::thread::spawn(move || {
        let found = discover_ui_for_uri(&uri);
        store_ui_info(&uri, found);
    });
    None
}

/// Non-blocking check for whether an LV2 plugin has a native UI (`None` while resolving).
pub fn has_ui_cached(uri: &str) -> Option<bool> {
    discover_ui_cached(uri).map(|opt| opt.is_some())
}

fn store_ui_info(uri: &str, found: Option<Lv2UiInfo>) {
    let mut cache = UI_INFO_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(u, _)| u != uri);
    cache.push((uri.to_string(), Some(found)));
}

#[cfg(test)]
pub(crate) fn set_ui_info_for_test(uri: &str, found: Option<Lv2UiInfo>) {
    store_ui_info(uri, found);
}

/// Return `(port_index, port_symbol)` pairs for every LV2 port of `uri`.
pub fn port_symbols_for_uri(uri: &str) -> Vec<(u32, String)> {
    with_shared_world(|world| unsafe {
        let plugin = find_plugin(world, uri);
        let mut out = Vec::new();
        if !plugin.is_null() {
            let n = lilv_plugin_get_num_ports(plugin);
            for idx in 0..n {
                let port = lilv_plugin_get_port_by_index(plugin, idx);
                if !port.is_null() {
                    let sym = node_borrowed(lilv_port_get_symbol(plugin, port));
                    if !sym.is_empty() {
                        out.push((idx, sym));
                    }
                }
            }
        }
        out
    })
    .unwrap_or_default()
}

/// What [`discover_with_unloadable`] reports for the plugins `world` holds.
unsafe fn collect_plugins(world: *mut LilvWorld) -> (Vec<Lv2PluginInfo>, Vec<String>) {
    {
        let plugins = lilv_world_get_all_plugins(world);
        let mut out = Vec::new();
        let mut unloadable: Vec<String> = Vec::new();
        if !plugins.is_null() {
            let mut iter = lilv_plugins_begin(plugins);
            while !iter.is_null() && !lilv_plugins_is_end(plugins, iter) {
                let plugin = lilv_plugins_get(plugins, iter);
                if let Some(reason) = if plugin.is_null() { None } else { foreign_binary(plugin) } {
                    // One binary often holds several plugins: say it once.
                    if !unloadable.contains(&reason) {
                        eprintln!("skip LV2 plugin {}: {reason}", node_borrowed(lilv_plugin_get_uri(plugin)));
                        unloadable.push(reason);
                    }
                } else if !plugin.is_null() {
                    let types = plugin_types(world, plugin);
                    let is_instrument = instrument_from_types(&types).unwrap_or_else(|| {
                        let (atom_in, audio_in, audio_out) = port_counts(world, plugin);
                        atom_in && audio_in == 0 && audio_out > 0
                    });
                    let is_midi_fx = if is_instrument {
                        false
                    } else {
                        let (atom_in, atom_out, audio) = midi_shape(world, plugin);
                        atom_in && atom_out && audio == 0
                    };
                    let ui_info = inspect_plugin_ui(world, plugin);
                    let has_ui = ui_info.is_some();
                    let mut bundle_path =
                        parse_file_node_path(lilv_plugin_get_bundle_uri(plugin)).unwrap_or_default();
                    if !bundle_path.is_empty() && !bundle_path.ends_with('/') {
                        bundle_path.push('/');
                    }
                    out.push(Lv2PluginInfo {
                        uri: node_borrowed(lilv_plugin_get_uri(plugin)),
                        name: node_owned(lilv_plugin_get_name(plugin)),
                        author: node_owned(lilv_plugin_get_author_name(plugin)),
                        lv2_class: primary_lv2_class(&types),
                        num_ports: lilv_plugin_get_num_ports(plugin),
                        is_instrument,
                        is_midi_fx,
                        has_ui,
                        bundle_path,
                    });
                }
                iter = lilv_plugins_next(plugins, iter);
            }
        }
        instruments_first(&mut out);
        (out, unloadable)
    }
}

/// lilv lists plugins by URI, so `urn:` instruments such as Vitalium came
/// after hundreds of `http:` effects and fell off every truncated listing:
/// the agent never saw Vitalium's URI and guessed ten wrong ones.
pub fn instruments_first(plugins: &mut [Lv2PluginInfo]) {
    plugins.sort_by_key(|p| (!p.is_instrument, !p.is_midi_fx));
}

/// CLI self-test: list installed LV2 plugins.
pub fn run_test() -> anyhow::Result<()> {
    let plugins = discover();
    println!("=== LV2 discovery (lilv FFI) ===");
    println!("{} plugins installed", plugins.len());
    for p in plugins.iter().take(40) {
        println!("  {} ({} ports) — {}", p.name, p.num_ports, p.uri);
    }
    if std::env::var_os("KABELSALAT_LV2_TYPES").is_some() {
        let _lilv = lilv_guard();
        unsafe {
            let world = lilv_world_new();
            lilv_world_load_all(world);
            let all = lilv_world_get_all_plugins(world);
            let mut it = lilv_plugins_begin(all);
            while !lilv_plugins_is_end(all, it) {
                let pl = lilv_plugins_get(all, it);
                let types: Vec<String> = plugin_types(world, pl).iter()
                    .map(|t| t.rsplit('#').next().unwrap_or(t).to_string()).collect();
                println!("TYPES {} | hint={} | {}", node_borrowed(lilv_plugin_get_uri(pl)), classify_instrument(world, pl), types.join(","));
                it = lilv_plugins_next(all, it);
            }
            lilv_world_free(world);
        }
    }
    let instruments: Vec<&Lv2PluginInfo> = plugins.iter().filter(|p| p.is_instrument).collect();
    println!("{} instruments (atom input + audio output):", instruments.len());
    for p in instruments.iter().take(20) {
        println!("  [inst] {} ({}) — {}", p.name, p.author, p.uri);
    }
    println!("By type:");
    let subs: Vec<_> = plugins.iter().map(crate::plugins::classify_lv2).collect();
    for ty in crate::plugins::PluginType::ALL {
        let per_sub: Vec<String> = crate::plugins::PluginSubtype::subtypes_for(ty)
            .iter()
            .filter_map(|sub| {
                let n = subs.iter().filter(|s| *s == sub).count();
                (n > 0).then(|| format!("{}={n}", sub.label()))
            })
            .collect();
        let n = subs.iter().filter(|s| s.plugin_type() == ty).count();
        println!("  {}: {n} ({})", ty.label(), per_sub.join(", "));
    }
    anyhow::ensure!(!plugins.is_empty(), "no LV2 plugins discovered");
    println!("lv2-test: OK — lilv linkage + discovery verified");
    Ok(())
}

/// Find a plugin whose URI contains `needle` (helper for the hosting test).
unsafe fn find_plugin(world: *mut LilvWorld, needle: &str) -> *const LilvPlugin {
    let plugins = lilv_world_get_all_plugins(world);
    if plugins.is_null() {
        return std::ptr::null();
    }
    // An exact URI first: AVL Drumkits' "…#BlondeBop" is also part of
    // "…#BlondeBopHR" and "…#BlondeBopMulti".
    let mut fallback: *const LilvPlugin = std::ptr::null();
    let mut iter = lilv_plugins_begin(plugins);
    while !iter.is_null() && !lilv_plugins_is_end(plugins, iter) {
        let plugin = lilv_plugins_get(plugins, iter);
        if !plugin.is_null() {
            let uri = node_borrowed(lilv_plugin_get_uri(plugin));
            if uri == needle {
                return plugin;
            }
            if fallback.is_null() && uri.contains(needle) {
                fallback = plugin;
            }
        }
        iter = lilv_plugins_next(plugins, iter);
    }
    fallback
}

/// Hosting self-test: instantiate a simple audio gain plugin, feed a known
/// signal, run it, and verify it produces output. Proves the LV2 audio path
/// (instantiate → connect ports → activate → run) end to end.
pub fn host_test() -> anyhow::Result<()> {
    unsafe {
        let world = lilv_world_new();
        anyhow::ensure!(!world.is_null(), "lilv_world_new failed");
        lilv_world_load_all(world);

        // LV2 core port classes.
        let audio = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#AudioPort\0".as_ptr() as *const c_char);
        let control = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#ControlPort\0".as_ptr() as *const c_char);
        let input = lilv_new_uri(world, b"http://lv2plug.in/ns/lv2core#InputPort\0".as_ptr() as *const c_char);

        // Host URID-map + unmap features (most plugins require urid#map).
        let urid = SharedUridMap::new();
        let handle = std::sync::Arc::as_ptr(&urid) as *mut c_void;
        let map_data = Lv2UridMap { handle, map: shared_urid_map_cb };
        let unmap_data = Lv2UridUnmap { handle, unmap: shared_urid_unmap_cb };
        let map_feature = Lv2Feature {
            uri: b"http://lv2plug.in/ns/ext/urid#map\0".as_ptr() as *const c_char,
            data: &map_data as *const Lv2UridMap as *mut c_void,
        };
        let unmap_feature = Lv2Feature {
            uri: b"http://lv2plug.in/ns/ext/urid#unmap\0".as_ptr() as *const c_char,
            data: &unmap_data as *const Lv2UridUnmap as *mut c_void,
        };

        // Options feature: parameters#sampleRate + maxBlockLength.
        let map_uri = |s: &[u8]| shared_urid_map_cb(handle, s.as_ptr() as *const c_char);
        let sr_key = map_uri(b"http://lv2plug.in/ns/ext/parameters#sampleRate\0");
        let bl_key = map_uri(b"http://lv2plug.in/ns/ext/buf-size#maxBlockLength\0");
        let float_ty = map_uri(b"http://lv2plug.in/ns/ext/atom#Float\0");
        let int_ty = map_uri(b"http://lv2plug.in/ns/ext/atom#Int\0");
        let sample_rate_val: f32 = 48000.0;
        let block_len_val: i32 = 256;
        let options = [
            Lv2Option { context: 0, subject: 0, key: sr_key, size: 4, ty: float_ty, value: &sample_rate_val as *const f32 as *const c_void },
            Lv2Option { context: 0, subject: 0, key: bl_key, size: 4, ty: int_ty, value: &block_len_val as *const i32 as *const c_void },
            Lv2Option { context: 0, subject: 0, key: 0, size: 0, ty: 0, value: std::ptr::null() },
        ];
        let options_feature = Lv2Feature {
            uri: b"http://lv2plug.in/ns/ext/options#options\0".as_ptr() as *const c_char,
            data: options.as_ptr() as *mut c_void,
        };
        let features: [*const Lv2Feature; 4] = [&map_feature, &unmap_feature, &options_feature, std::ptr::null()];

        // Try several simple audio plugins until one instantiates.
        let candidates = ["audiogain_s", "audiogain", "amp", "gx_amp", "fluida", "simple"];
        let mut plugin = std::ptr::null();
        let mut instance = std::ptr::null_mut();
        let mut chosen = String::new();
        for c in candidates {
            let p = find_plugin(world, c);
            if p.is_null() {
                continue;
            }
            crate::host::exit::plugin_code_loaded();
            let inst = lilv_plugin_instantiate(p, 48000.0, features.as_ptr());
            if !inst.is_null() {
                plugin = p;
                instance = inst;
                chosen = node_borrowed(lilv_plugin_get_uri(p));
                break;
            }
        }
        anyhow::ensure!(!instance.is_null(), "no candidate plugin could be instantiated");
        let _ = plugin;
        let desc = &*(*instance).lv2_descriptor;
        let handle = (*instance).lv2_handle;
        let connect_port = desc.connect_port.expect("LV2 descriptor has no connect_port");
        let run = desc.run.expect("LV2 descriptor has no run");

        let nports = lilv_plugin_get_num_ports(plugin);
        let frames = 256usize;
        let mut buffers: Vec<Vec<f32>> = (0..nports).map(|_| vec![0.0f32; frames]).collect();
        let mut audio_in = Vec::new();
        let mut audio_out = Vec::new();
        for i in 0..nports {
            let port = lilv_plugin_get_port_by_index(plugin, i);
            let is_audio = lilv_port_is_a(plugin, port, audio);
            let is_control = lilv_port_is_a(plugin, port, control);
            let is_in = lilv_port_is_a(plugin, port, input);
            if is_audio && is_in {
                audio_in.push(i as usize);
            } else if is_audio && !is_in {
                audio_out.push(i as usize);
            } else if is_control && is_in {
                buffers[i as usize][0] = read_port_range(plugin, port).0;
            }
            connect_port(handle, i, buffers[i as usize].as_mut_ptr() as *mut c_void);
        }
        anyhow::ensure!(!audio_in.is_empty() && !audio_out.is_empty(), "{chosen} has no audio in/out ports");

        // Feed a constant 0.5 signal.
        for &i in &audio_in {
            for s in buffers[i].iter_mut() {
                *s = 0.5;
            }
        }
        if let Some(activate) = desc.activate {
            activate(handle);
        }
        run(handle, frames as u32);
        if let Some(deactivate) = desc.deactivate {
            deactivate(handle);
        }

        let out_peak = audio_out
            .iter()
            .flat_map(|&i| buffers[i].iter())
            .fold(0.0f32, |m, s| m.max(s.abs()));
        let uri = chosen.clone();
        lilv_instance_free(instance);
        lilv_node_free(audio);
        lilv_node_free(control);
        lilv_node_free(input);
        lilv_world_free(world);

        anyhow::ensure!(out_peak > 1e-4, "LV2 plugin '{uri}' produced no output (peak {out_peak})");
        println!("lv2-host-test: OK — hosted '{uri}', ran {frames} frames, output peak {out_peak:.4}");
        Ok(())
    }
}

/// Read the plugin's `worker#interface` from its descriptor, if any.
unsafe fn query_worker_interface(desc: &Lv2Descriptor) -> Option<Lv2WorkerInterface> {
    let ext = desc.extension_data?;
    let ptr = ext(LV2_WORKER_INTERFACE_URI.as_ptr() as *const c_char);
    if ptr.is_null() {
        None
    } else {
        Some(std::ptr::read(ptr as *const Lv2WorkerInterface))
    }
}

const LV2_MIDNAM_INTERFACE_URI: &[u8] = b"http://ardour.org/lv2/midnam#interface\0";
const LV2_STATE_INTERFACE_URI: &[u8] = b"http://lv2plug.in/ns/ext/state#interface\0";
const LV2_STATE_IS_POD: u32 = 1;
const LV2_STATE_IS_PORTABLE: u32 = 2;

type Lv2StateRetrieve = extern "C" fn(*mut c_void, u32, *mut usize, *mut u32, *mut u32) -> *const c_void;

type Lv2StateStore = extern "C" fn(*mut c_void, u32, *const c_void, usize, u32, u32) -> i32;

/// `LV2_State_Interface` (lv2/state/state.h).
#[repr(C)]
struct Lv2StateInterface {
    save: Option<extern "C" fn(Lv2Handle, Lv2StateStore, *mut c_void, u32, *const *const Lv2Feature) -> i32>,
    restore: Option<extern "C" fn(Lv2Handle, Lv2StateRetrieve, *mut c_void, u32, *const *const Lv2Feature) -> i32>,
}

/// How a plugin's state is handed over: the one property it restores from.
pub struct StateFormat {
    pub key: &'static str,
    pub kind: &'static str,
}

const ATOM_CHUNK: &str = "http://lv2plug.in/ns/ext/atom#Chunk";

/// The state format of an LV2 plugin whose whole state lives in a single chunk
/// property (`urn:juce:stateBinary` for JUCE LV2 wrappers).
pub fn state_format(uri: &str) -> Option<StateFormat> {
    #[cfg(test)]
    if uri.starts_with("urn:kabelsalat:fixture:ui_gain:session-state:") {
        return Some(StateFormat { key: "urn:kabelsalat:fixture:state_bias", kind: ATOM_CHUNK });
    }
    (uri == "urn:distrho:vitalium").then_some(StateFormat { key: "urn:juce:stateBinary", kind: ATOM_CHUNK })
}

/// One property a restore hands the plugin: (key URID, type URID, value).
struct StateProperty<'a> {
    key: u32,
    kind: u32,
    value: &'a [u8],
}

extern "C" fn state_store(handle: *mut c_void, key: u32, value: *const c_void, size: usize, kind: u32, _flags: u32) -> i32 {
    unsafe {
        let saved = &mut *(handle as *mut Vec<(u32, u32, Vec<u8>)>);
        saved.push((key, kind, std::slice::from_raw_parts(value as *const u8, size).to_vec()));
    }
    0
}

extern "C" fn state_retrieve(handle: *mut c_void, key: u32, size: *mut usize, kind: *mut u32, flags: *mut u32) -> *const c_void {
    unsafe {
        let props = &*(handle as *const Vec<StateProperty<'_>>);
        let Some(p) = props.iter().find(|p| p.key == key) else { return std::ptr::null() };
        if !size.is_null() { *size = p.value.len(); }
        if !kind.is_null() { *kind = p.kind; }
        if !flags.is_null() { *flags = LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE; }
        p.value.as_ptr() as *const c_void
    }
}

/// Ardour's MIDNAM interface (`extension_data(midnam#interface)`): the plugin
/// hands out a MIDNAM XML document that names its MIDI programmes.
#[repr(C)]
struct Lv2MidnamInterface {
    midnam: Option<extern "C" fn(Lv2Handle) -> *mut c_char>,
    model: Option<extern "C" fn(Lv2Handle) -> *mut c_char>,
    free: Option<extern "C" fn(*mut c_char)>,
}

/// `(MIDI programme number, name)` of every `<Patch>` in a MIDNAM document.
pub fn parse_midnam_programs(xml: &str) -> Vec<(u8, String)> {
    let attr = |tag: &str, name: &str| -> Option<String> {
        let at = tag.find(&format!("{name}=\""))? + name.len() + 2;
        let end = tag[at..].find('"')?;
        Some(tag[at..at + end].replace("&amp;", "&").replace("&apos;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">"))
    };
    xml.split("<Patch ").skip(1).filter_map(|rest| {
        let tag = &rest[..rest.find('>')?];
        let program: u8 = attr(tag, "ProgramChange")?.trim().parse().ok().filter(|p| *p < 128)?;
        let name = attr(tag, "Name")?.trim().to_string();
        (!name.is_empty()).then_some((program, name))
    }).collect()
}

/// The MIDI programmes `uri` names in its MIDNAM document; empty when it does
/// not declare the interface. Instantiates the plugin to ask it, so this
/// belongs on a scan or loader thread (rule 46), never the audio or UI thread.
pub fn midi_programs(uri: &str) -> Vec<(u8, String)> {
    let declared = with_shared_world(|world| unsafe {
        let plugin = find_plugin(world, uri);
        let ext = lilv_new_uri(world, LV2_MIDNAM_INTERFACE_URI.as_ptr() as *const c_char);
        let yes = !plugin.is_null() && lilv_plugin_has_extension_data(plugin, ext);
        lilv_node_free(ext);
        yes
    })
    .unwrap_or(false);
    if !declared {
        return Vec::new();
    }
    let Ok(plugin) = Lv2Plugin::load(uri, 48000.0, 256) else { return Vec::new() };
    let programs = plugin.midnam().map(|xml| parse_midnam_programs(&xml)).unwrap_or_default();
    retire(plugin);
    programs
}

// ---------------------------------------------------------------------------
// Reusable LV2 plugin wrapper (foundation for engine rig nodes)
// ---------------------------------------------------------------------------

const LV2_STATE_MAP_PATH_URI: &[u8] = b"http://lv2plug.in/ns/ext/state#mapPath\0";
const LV2_STATE_MAKE_PATH_URI: &[u8] = b"http://lv2plug.in/ns/ext/state#makePath\0";
const LV2_STATE_FREE_PATH_URI: &[u8] = b"http://lv2plug.in/ns/ext/state#freePath\0";

#[repr(C)]
struct Lv2StateMapPath {
    handle: *mut c_void,
    abstract_path: extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    absolute_path: extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
}

#[repr(C)]
struct Lv2StateMakePath {
    handle: *mut c_void,
    path: extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
}

#[repr(C)]
struct Lv2StateFreePath {
    handle: *mut c_void,
    free_path: extern "C" fn(*mut c_void, *mut c_char),
}

struct StatePathCtx {
    base_dir: Option<std::path::PathBuf>,
    scratch_dir: std::path::PathBuf,
}

fn cstring_raw(s: &str) -> *mut c_char {
    let clean = s.replace('\0', "");
    std::ffi::CString::new(clean)
        .unwrap_or_else(|_| std::ffi::CString::new("").unwrap())
        .into_raw()
}

extern "C" fn state_abstract_path_cb(handle: *mut c_void, abs_ptr: *const c_char) -> *mut c_char {
    if abs_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let abs_str = unsafe { CStr::from_ptr(abs_ptr).to_string_lossy() };
    if !handle.is_null() {
        let ctx = unsafe { &*(handle as *const StatePathCtx) };
        if let Some(base) = &ctx.base_dir {
            if let Ok(rel) = std::path::Path::new(&*abs_str).strip_prefix(base) {
                return cstring_raw(&rel.to_string_lossy());
            }
        }
    }
    cstring_raw(&abs_str)
}

extern "C" fn state_absolute_path_cb(handle: *mut c_void, raw_ptr: *const c_char) -> *mut c_char {
    if raw_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let s = unsafe { CStr::from_ptr(raw_ptr).to_string_lossy() };
    let p = std::path::Path::new(&*s);
    if p.is_absolute() || handle.is_null() {
        return cstring_raw(&s);
    }
    let ctx = unsafe { &*(handle as *const StatePathCtx) };
    let root = ctx.base_dir.as_deref().unwrap_or(&ctx.scratch_dir);
    cstring_raw(&root.join(p).to_string_lossy())
}

extern "C" fn state_make_path_cb(handle: *mut c_void, rel_ptr: *const c_char) -> *mut c_char {
    if handle.is_null() || rel_ptr.is_null() {
        return std::ptr::null_mut();
    }
    let ctx = unsafe { &*(handle as *const StatePathCtx) };
    let rel_str = unsafe { CStr::from_ptr(rel_ptr).to_string_lossy() };
    let root = ctx.base_dir.as_deref().unwrap_or(&ctx.scratch_dir);
    let mut target = root.to_path_buf();
    for comp in std::path::Path::new(rel_str.trim_start_matches('/')).components() {
        if let std::path::Component::Normal(seg) = comp {
            target.push(seg);
        }
    }
    if rel_str.ends_with('/') {
        let _ = std::fs::create_dir_all(&target);
    } else if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    cstring_raw(&target.to_string_lossy())
}

extern "C" fn state_free_path_cb(_handle: *mut c_void, path: *mut c_char) {
    if !path.is_null() {
        unsafe {
            drop(std::ffi::CString::from_raw(path));
        }
    }
}

struct Lv2StateFeatureSet {
    _ctx: Box<StatePathCtx>,
    map_path: Lv2StateMapPath,
    make_path: Lv2StateMakePath,
    free_path: Lv2StateFreePath,
}

impl Lv2StateFeatureSet {
    fn new(base_dir: Option<std::path::PathBuf>) -> Box<Self> {
        let scratch_dir = std::env::temp_dir().join(format!("kabelsalat-lv2-state-{}", std::process::id()));
        let mut ctx = Box::new(StatePathCtx { base_dir, scratch_dir });
        let handle = &mut *ctx as *mut StatePathCtx as *mut c_void;
        Box::new(Self {
            _ctx: ctx,
            map_path: Lv2StateMapPath {
                handle,
                abstract_path: state_abstract_path_cb,
                absolute_path: state_absolute_path_cb,
            },
            make_path: Lv2StateMakePath {
                handle,
                path: state_make_path_cb,
            },
            free_path: Lv2StateFreePath {
                handle,
                free_path: state_free_path_cb,
            },
        })
    }
}

#[repr(C)]
struct RuntimeOptionVals {
    sample_rate: f32,
    min_block: i32,
    nominal_block: i32,
    max_block: i32,
}

struct Lv2RuntimeOptions {
    _vals: Box<RuntimeOptionVals>,
    table: [Lv2Option; 5],
}

impl Lv2RuntimeOptions {
    fn new(urid: &SharedUridMap, sample_rate: f64, block: usize) -> Box<Self> {
        let vals = Box::new(RuntimeOptionVals {
            sample_rate: sample_rate as f32,
            min_block: 1,
            nominal_block: block as i32,
            max_block: block as i32,
        });
        let sr_key = urid.map_str("http://lv2plug.in/ns/ext/parameters#sampleRate");
        let min_bl_key = urid.map_str("http://lv2plug.in/ns/ext/buf-size#minBlockLength");
        let nom_bl_key = urid.map_str("http://lv2plug.in/ns/ext/buf-size#nominalBlockLength");
        let max_bl_key = urid.map_str("http://lv2plug.in/ns/ext/buf-size#maxBlockLength");
        let float_ty = urid.map_str("http://lv2plug.in/ns/ext/atom#Float");
        let int_ty = urid.map_str("http://lv2plug.in/ns/ext/atom#Int");
        let table = [
            Lv2Option {
                context: 0,
                subject: 0,
                key: sr_key,
                size: 4,
                ty: float_ty,
                value: &vals.sample_rate as *const f32 as *const c_void,
            },
            Lv2Option {
                context: 0,
                subject: 0,
                key: min_bl_key,
                size: 4,
                ty: int_ty,
                value: &vals.min_block as *const i32 as *const c_void,
            },
            Lv2Option {
                context: 0,
                subject: 0,
                key: nom_bl_key,
                size: 4,
                ty: int_ty,
                value: &vals.nominal_block as *const i32 as *const c_void,
            },
            Lv2Option {
                context: 0,
                subject: 0,
                key: max_bl_key,
                size: 4,
                ty: int_ty,
                value: &vals.max_block as *const i32 as *const c_void,
            },
            Lv2Option {
                context: 0,
                subject: 0,
                key: 0,
                size: 0,
                ty: 0,
                value: std::ptr::null(),
            },
        ];
        Box::new(Self { _vals: vals, table })
    }
}

fn lv2_dsp_feature_supported(uri: &str) -> bool {
    matches!(
        uri,
        "http://lv2plug.in/ns/ext/urid#map"
            | "http://lv2plug.in/ns/ext/urid#unmap"
            | "http://lv2plug.in/ns/ext/options#options"
            | "http://lv2plug.in/ns/ext/buf-size#boundedBlockLength"
            | "http://lv2plug.in/ns/ext/worker#schedule"
            | "http://lv2plug.in/ns/ext/state#mapPath"
            | "http://lv2plug.in/ns/ext/state#makePath"
            | "http://lv2plug.in/ns/ext/state#freePath"
            | "http://lv2plug.in/ns/ext/state#loadDefaultState"
            | "http://lv2plug.in/ns/lv2core#hardRTCapable"
            | "http://lv2plug.in/ns/lv2core#inPlaceBroken"
            | "http://lv2plug.in/ns/lv2core#isLive"
    )
}

unsafe fn port_atom_capacity(
    world: *mut LilvWorld,
    plugin: *const LilvPlugin,
    port: *const LilvPort,
    default_bytes: usize,
) -> usize {
    let pred = lilv_new_uri(world, b"http://lv2plug.in/ns/ext/resize-port#minimumSize\0".as_ptr() as *const c_char);
    let mut cap = default_bytes;
    let nodes = lilv_port_get_value(plugin, port, pred);
    if !nodes.is_null() {
        let mut it = lilv_nodes_begin(nodes);
        while !lilv_nodes_is_end(nodes, it) {
            let n = lilv_nodes_get(nodes, it);
            if !n.is_null() {
                let requested = if lilv_node_is_int(n) {
                    lilv_node_as_int(n).max(0) as usize
                } else if lilv_node_is_float(n) {
                    lilv_node_as_float(n).max(0.0).ceil() as usize
                } else {
                    0
                };
                cap = cap.max(requested);
            }
            it = lilv_nodes_next(nodes, it);
        }
        lilv_nodes_free(nodes);
    }
    lilv_node_free(pred);
    // Align to 8 bytes and ensure minimum 64 bytes for headers + payload.
    ((cap.max(64) + 7) & !7).max(64)
}

struct AtomInPort {
    port_index: usize,
    supports_midi: bool,
    buf: Vec<u64>,
}

struct AtomOutPort {
    port_index: usize,
    buf: Vec<u64>,
}

fn atom_bytes_mut(buf: &mut [u64]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8) }
}

fn atom_bytes(buf: &[u64]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, buf.len() * 8) }
}

struct RestorePortCtx<'a> {
    by_symbol: &'a std::collections::HashMap<String, usize>,
    buffers: &'a mut [Vec<f32>],
    urid_float: u32,
    urid_double: u32,
    urid_int: u32,
}

unsafe extern "C" fn set_port_value_cb(
    port_symbol: *const c_char,
    user_data: *mut c_void,
    value: *const c_void,
    size: u32,
    ty: u32,
) {
    if port_symbol.is_null() || user_data.is_null() || value.is_null() {
        return;
    }
    let ctx = &mut *(user_data as *mut RestorePortCtx<'_>);
    let sym = CStr::from_ptr(port_symbol).to_string_lossy();
    let Some(&port_idx) = ctx.by_symbol.get(sym.as_ref()) else { return };
    let v = if ty == ctx.urid_float && size as usize >= 4 {
        Some(std::ptr::read_unaligned(value as *const f32))
    } else if ty == ctx.urid_double && size as usize >= 8 {
        Some(std::ptr::read_unaligned(value as *const f64) as f32)
    } else if ty == ctx.urid_int && size as usize >= 4 {
        Some(std::ptr::read_unaligned(value as *const i32) as f32)
    } else {
        None
    };
    if let Some(val) = v {
        if let Some(buf) = ctx.buffers.get_mut(port_idx) {
            buf[0] = val;
        }
    }
}

struct GetPortValueCtx<'a> {
    port_symbols: &'a [(usize, String)],
    control_in: &'a [usize],
    buffers: &'a [Vec<f32>],
    urid_float: u32,
}

unsafe extern "C" fn get_port_value_cb(
    port_symbol: *const c_char,
    user_data: *mut c_void,
    size: *mut u32,
    ty: *mut u32,
) -> *const c_void {
    if port_symbol.is_null() || user_data.is_null() {
        return std::ptr::null();
    }
    let ctx = &*(user_data as *const GetPortValueCtx<'_>);
    let sym = CStr::from_ptr(port_symbol).to_string_lossy();
    let Some((port_idx, _)) = ctx.port_symbols.iter().find(|(_, s)| s == sym.as_ref()) else {
        return std::ptr::null();
    };
    if !ctx.control_in.contains(port_idx) {
        return std::ptr::null();
    }
    let Some(buf) = ctx.buffers.get(*port_idx) else {
        return std::ptr::null();
    };
    if !size.is_null() {
        *size = 4;
    }
    if !ty.is_null() {
        *ty = ctx.urid_float;
    }
    buf.as_ptr() as *const c_void
}

/// A hosted LV2 plugin instance with audio buffers, ready to process blocks.
/// Owns the lilv world + instance and the persistent URID-map feature data.
/// `process` is allocation-free (buffers preallocated); `load` and `Drop`
/// block (world load, instantiate, free) and belong on the engine's LV2
/// loader thread, never the audio thread.
pub struct Lv2Plugin {
    world: Option<std::sync::Arc<OwnedWorld>>,
    instance: *mut LilvInstance,
    buffers: Vec<Vec<f32>>,
    audio_in: Vec<usize>,
    audio_out: Vec<usize>,
    control_in: Vec<usize>,
    control_out: Vec<usize>,
    control_ranges: Vec<(f32, f32)>,
    control_meta: Vec<ControlMeta>,
    control_by_symbol: std::collections::HashMap<String, usize>,
    port_symbols: Vec<(usize, String)>,
    // MIDI/atom instrument & UI messaging support (8-byte aligned buffers).
    atom_in: Vec<AtomInPort>,
    /// The last MIDI event handed to the plugin (verification only).
    last_event: Option<[u8; 3]>,
    /// Atom OUTPUT ports (#38): a u64-backed (8-byte aligned) buffer each;
    /// the header is reset to an empty Chunk of full capacity before run().
    atom_out: Vec<AtomOutPort>,
    urid_chunk: u32,
    urid_sequence: u32,
    urid_midi: u32,
    urid_float: u32,
    is_inst: bool,
    is_midi_fx: bool,
    _urid: std::sync::Arc<SharedUridMap>,
    _map_data: Box<Lv2UridMap>,
    _unmap_data: Box<Lv2UridUnmap>,
    _runtime_options: Box<Lv2RuntimeOptions>,
    _state_features: Box<Lv2StateFeatureSet>,
    // Worker extension: the schedule feature handed to instantiate, the shared
    // handle it points into (kept alive for the instance's life), and the
    // per-instance worker thread when the plugin exposes `worker#interface`.
    _worker_schedule: Option<Box<Lv2WorkerSchedule>>,
    _worker_shared: Option<Box<WorkerShared>>,
    worker: Option<Box<Lv2Worker>>,
    block: usize,
    uri: String,
    name: String,
    sample_rate: f64,
    /// The control output the plugin writes its latency to
    /// (`lv2:reportsLatency`), when it has one.
    latency_port: Option<usize>,
}

/// Bundles `Lv2Plugin::load` reads beside the LV2 search path.
static EXTRA_BUNDLES: std::sync::Mutex<Vec<std::ffi::CString>> = std::sync::Mutex::new(Vec::new());

fn bundle_cstring(dir: &std::path::Path) -> Option<std::ffi::CString> {
    let mut path = dir.to_string_lossy().into_owned();
    if !path.ends_with('/') {
        path.push('/');
    }
    std::ffi::CString::new(path).ok()
}

/// The bundles to load beside lilv's own search path: the registered ones,
/// then the bundles in the custom LV2 folders of Settings → Plugins (#414;
/// lilv itself reads only `LV2_PATH`).
fn extra_bundle_cstrings() -> Vec<std::ffi::CString> {
    let mut list: Vec<std::ffi::CString> = EXTRA_BUNDLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|p| p.to_str().is_ok_and(|s| std::path::Path::new(s).is_dir()))
        .cloned()
        .collect();
    for bundle in crate::plugin_dirs::lv2_bundles(&lv2_standard_paths()) {
        if let Some(path) = bundle_cstring(&bundle) {
            if !list.contains(&path) {
                list.push(path);
            }
        }
    }
    list
}

unsafe fn load_extra_bundles(world: *mut LilvWorld) {
    for dir in extra_bundle_cstrings() {
        let bundle = lilv_new_file_uri(world, std::ptr::null(), dir.as_ptr());
        lilv_world_load_bundle(world, bundle);
        lilv_node_free(bundle);
    }
}

/// Let `Lv2Plugin::load` find the plugins of the bundle folder `dir`,
/// wherever it lies (rule 116: a test loads its own bundle by path, and
/// `LV2_PATH` is the whole process's).
pub fn add_bundle(dir: &std::path::Path) {
    let Some(path) = bundle_cstring(dir) else { return };
    let changed = {
        let mut extra = EXTRA_BUNDLES.lock().unwrap_or_else(|e| e.into_inner());
        if extra.contains(&path) {
            false
        } else {
            extra.push(path);
            true
        }
    };
    if changed {
        invalidate_world_cache();
    }
}

/// Remove a bundle folder registered via [`add_bundle`] before deleting it on disk.
pub fn remove_bundle(dir: &std::path::Path) {
    let Some(path) = bundle_cstring(dir) else { return };
    let changed = {
        let mut extra = EXTRA_BUNDLES.lock().unwrap_or_else(|e| e.into_inner());
        let before = extra.len();
        extra.retain(|p| p != &path);
        extra.len() != before
    };
    if changed {
        invalidate_world_cache();
    }
}

/// Colon-separated extra LV2 bundle paths for child workers (`plugin-worker`).
pub fn extra_bundles_env() -> Option<String> {
    let mut list: Vec<String> = extra_bundle_cstrings()
        .into_iter()
        .filter_map(|p| p.into_string().ok())
        .collect();
    if let Ok(env_val) = std::env::var("KABELSALAT_EXTRA_LV2_BUNDLES") {
        for part in env_val.split(':').filter(|s| !s.is_empty()) {
            let s = part.to_string();
            if std::path::Path::new(&s).is_dir() && !list.contains(&s) {
                list.push(s);
            }
        }
    }
    if list.is_empty() {
        None
    } else {
        Some(list.join(":"))
    }
}

/// Register any extra LV2 bundles passed down via `KABELSALAT_EXTRA_LV2_BUNDLES`.
pub fn load_extra_bundles_from_env() {
    if let Ok(env_val) = std::env::var("KABELSALAT_EXTRA_LV2_BUNDLES") {
        for part in env_val.split(':').filter(|s| !s.is_empty()) {
            add_bundle(std::path::Path::new(part));
        }
    }
}

/// Plugins whose instances must never be freed (#14): Vitalium's own
/// threads keep running across instance teardown, so freeing (or creating
/// next to a freed one) corrupted the heap — every crash core showed a
/// Vitalium thread next to `lilv_instance_free`/`lilv_world_free` or a fresh
/// instantiate. Retired instances are parked instead and reused by `load`.
const NEVER_FREE: &[&str] = &["urn:distrho:vitalium"];

/// Parked, deactivated instances of `NEVER_FREE` plugins, reused by `load`.
/// Never dropped — not even at exit (statics are not destructed).
static PARKED: std::sync::Mutex<Vec<Lv2Plugin>> = std::sync::Mutex::new(Vec::new());

/// The state the first instance of each `NEVER_FREE` plugin started with
/// (URI, state chunk): what a reused instance is put back to, so a new unit
/// never plays the patch of the unit that had the instance before.
static INIT_STATE: std::sync::Mutex<Vec<(String, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());

fn never_free(uri: &str) -> bool {
    NEVER_FREE.iter().any(|u| uri.contains(u))
}

/// Retire a plugin instance off the audio thread: parks `NEVER_FREE`
/// plugins for reuse, frees everything else. Use this instead of `drop`.
pub fn retire(mut p: Lv2Plugin) {
    if never_free(&p.uri) {
        p.set_active(false);
        if let Ok(mut parked) = PARKED.lock() { parked.push(p); return; }
        std::mem::forget(p); // poisoned pool: leak rather than free
        return;
    }
    drop(p);
}

/// How many instances are parked (tests).
pub fn parked_count(uri_part: &str) -> usize {
    PARKED.lock().map(|v| v.iter().filter(|p| p.uri.contains(uri_part)).count()).unwrap_or(0)
}

// SAFETY: one thread owns an instance at a time (moved over the engine's
// rings: loader → audio thread for `process`, back to the loader to free);
// world/instance creation and freeing hold `LILV_STATE`, so lilv is never
// used from two threads at once.
unsafe impl Send for Lv2Plugin {}

/// An editor probe may instantiate an input-only meter without ever
/// offering it as an insert, where the lack of output would mute the rack.
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum LoadPurpose {
    #[default]
    Rack,
    EditorTest,
}

impl Lv2Plugin {
    /// Load the first plugin whose URI contains `needle`, instantiate it with
    /// urid-map/unmap + options + buf-size + worker + state path features,
    /// classify ports, and connect 8-byte-aligned buffers.
    pub fn load(needle: &str, sample_rate: f64, block: usize) -> anyhow::Result<Self> {
        Self::load_with_bundle(needle, sample_rate, block, None, LoadPurpose::Rack)
    }

    /// Like [`Lv2Plugin::load`], with an optional `bundle_hint` folder so
    /// child workers can load just that one bundle instead of scanning LV2_PATH.
    pub fn load_with_bundle(
        needle: &str,
        sample_rate: f64,
        block: usize,
        bundle_hint: Option<&str>,
        purpose: LoadPurpose,
    ) -> anyhow::Result<Self> {
        if let Some(p) = Self::take_parked(needle, sample_rate, block) {
            return Ok(p);
        }
        let mut st = lilv_guard();
        unsafe {
            let bundle_dir = bundle_hint
                .map(|s| s.to_string())
                .or_else(|| bundle_path_for_uri(needle));
            let single = bundle_dir
                .as_deref()
                .and_then(|dir| try_new_single_bundle_world(dir))
                .filter(|w| !find_plugin(w.0, needle).is_null());
            let world = match single {
                Some(w) => w,
                None => ensure_shared_world(&mut *st)
                    .ok_or_else(|| anyhow::anyhow!("lilv_world_new failed"))?,
            };
            let plugin = find_plugin(world.0, needle);
            anyhow::ensure!(!plugin.is_null(), "LV2 plugin not found: {needle}");
            let uri = node_borrowed(lilv_plugin_get_uri(plugin));
            let name = node_owned(lilv_plugin_get_name(plugin));
            // Pre-check required features before calling instantiate() so a
            // plugin with an unsupported requirement rejects cleanly.
            let req_nodes = lilv_plugin_get_required_features(plugin);
            if !req_nodes.is_null() {
                let mut missing = Vec::new();
                let mut it = lilv_nodes_begin(req_nodes);
                while !lilv_nodes_is_end(req_nodes, it) {
                    let n = lilv_nodes_get(req_nodes, it);
                    if !n.is_null() && lilv_node_is_uri(n) {
                        let feat_uri = node_borrowed(n);
                        if !feat_uri.is_empty() && !lv2_dsp_feature_supported(&feat_uri) {
                            missing.push(feat_uri);
                        }
                    }
                    it = lilv_nodes_next(req_nodes, it);
                }
                lilv_nodes_free(req_nodes);
                anyhow::ensure!(
                    missing.is_empty(),
                    "{uri} requires unsupported LV2 feature(s): {}",
                    missing.join(", ")
                );
            }

            // A control output like any other: it is connected below.
            let latency_port = lilv_plugin_has_latency(plugin).then(|| lilv_plugin_get_latency_port_index(plugin) as usize);

            let urid = SharedUridMap::new();
            let handle = std::sync::Arc::as_ptr(&urid) as *mut c_void;
            let map_data = Box::new(Lv2UridMap { handle, map: shared_urid_map_cb });
            let unmap_data = Box::new(Lv2UridUnmap { handle, unmap: shared_urid_unmap_cb });
            let runtime_options = Lv2RuntimeOptions::new(&urid, sample_rate, block);
            let state_features = Lv2StateFeatureSet::new(None);
            let map_feature = Lv2Feature {
                uri: b"http://lv2plug.in/ns/ext/urid#map\0".as_ptr() as *const c_char,
                data: &*map_data as *const Lv2UridMap as *mut c_void,
            };
            let unmap_feature = Lv2Feature {
                uri: b"http://lv2plug.in/ns/ext/urid#unmap\0".as_ptr() as *const c_char,
                data: &*unmap_data as *const Lv2UridUnmap as *mut c_void,
            };
            let options_feature = Lv2Feature {
                uri: b"http://lv2plug.in/ns/ext/options#options\0".as_ptr() as *const c_char,
                data: runtime_options.table.as_ptr() as *mut c_void,
            };
            let bounded_block_feature = Lv2Feature {
                uri: b"http://lv2plug.in/ns/ext/buf-size#boundedBlockLength\0".as_ptr() as *const c_char,
                data: std::ptr::null_mut(),
            };
            let map_path_feature = Lv2Feature {
                uri: LV2_STATE_MAP_PATH_URI.as_ptr() as *const c_char,
                data: &state_features.map_path as *const Lv2StateMapPath as *mut c_void,
            };
            let make_path_feature = Lv2Feature {
                uri: LV2_STATE_MAKE_PATH_URI.as_ptr() as *const c_char,
                data: &state_features.make_path as *const Lv2StateMakePath as *mut c_void,
            };
            let free_path_feature = Lv2Feature {
                uri: LV2_STATE_FREE_PATH_URI.as_ptr() as *const c_char,
                data: &state_features.free_path as *const Lv2StateFreePath as *mut c_void,
            };

            // Worker schedule feature: the handle points at a heap block that
            // stays put for the instance's life; the request ring is filled in
            // below once we know the plugin exposes the worker interface.
            let in_flight = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut worker_shared = Box::new(WorkerShared {
                req: None,
                thread: std::thread::current(),
                in_flight: std::sync::Arc::clone(&in_flight),
            });
            let worker_shared_ptr = &mut *worker_shared as *mut WorkerShared as *mut c_void;
            let worker_schedule = Box::new(Lv2WorkerSchedule {
                handle: worker_shared_ptr,
                schedule_work: schedule_work_cb,
            });
            let worker_feature = Lv2Feature {
                uri: LV2_WORKER_SCHEDULE_URI.as_ptr() as *const c_char,
                data: &*worker_schedule as *const Lv2WorkerSchedule as *mut c_void,
            };
            let features: [*const Lv2Feature; 9] = [
                &map_feature,
                &unmap_feature,
                &options_feature,
                &bounded_block_feature,
                &worker_feature,
                &map_path_feature,
                &make_path_feature,
                &free_path_feature,
                std::ptr::null(),
            ];

            if let Some(reason) = foreign_binary(plugin) {
                anyhow::bail!("{uri}: {reason}");
            }
            crate::host::exit::plugin_code_loaded();
            let instance = lilv_plugin_instantiate(plugin, sample_rate, features.as_ptr());
            anyhow::ensure!(!instance.is_null(), "instantiate failed for {uri}");
            pin_plugin_library(plugin);

            // If the plugin exposes worker#interface, start its worker thread
            // and point the schedule handle's request ring and wake at it.
            let desc0 = &*(*instance).lv2_descriptor;
            let h0 = (*instance).lv2_handle;
            let worker = query_worker_interface(desc0).map(|iface| {
                let (req_tx, req_rx) = rtrb::RingBuffer::<WorkerMsg>::new(WORKER_RING_CAP);
                let (resp_tx, resp_rx) = rtrb::RingBuffer::<WorkerMsg>::new(WORKER_RING_CAP);
                let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let shutdown2 = std::sync::Arc::clone(&shutdown);
                let ctx = WorkerCtx {
                    iface,
                    instance: h0,
                    in_flight: std::sync::Arc::clone(&in_flight),
                };
                let join = std::thread::Builder::new()
                    .name("kabelsalat-lv2-worker".into())
                    .spawn(move || worker_loop(req_rx, resp_tx, ctx, shutdown2))
                    .expect("spawn lv2 worker");
                worker_shared.req = Some(req_tx);
                worker_shared.thread = join.thread().clone();
                Box::new(Lv2Worker {
                    iface,
                    instance: h0,
                    resp_rx,
                    in_flight,
                    join: Some(join),
                    shutdown,
                })
            });

            let audio = lilv_new_uri(world.0, b"http://lv2plug.in/ns/lv2core#AudioPort\0".as_ptr() as *const c_char);
            let control = lilv_new_uri(world.0, b"http://lv2plug.in/ns/lv2core#ControlPort\0".as_ptr() as *const c_char);
            let input = lilv_new_uri(world.0, b"http://lv2plug.in/ns/lv2core#InputPort\0".as_ptr() as *const c_char);
            let atom_class = lilv_new_uri(world.0, b"http://lv2plug.in/ns/ext/atom#AtomPort\0".as_ptr() as *const c_char);
            let midi_event_node = lilv_new_uri(world.0, b"http://lv2plug.in/ns/ext/midi#MidiEvent\0".as_ptr() as *const c_char);
            let urid_sequence = urid.map_str("http://lv2plug.in/ns/ext/atom#Sequence");
            let urid_midi = urid.map_str("http://lv2plug.in/ns/ext/midi#MidiEvent");
            let urid_chunk = urid.map_str("http://lv2plug.in/ns/ext/atom#Chunk");
            let urid_float = urid.map_str("http://lv2plug.in/ns/ext/atom#Float");
            let nports = lilv_plugin_get_num_ports(plugin);
            let mut buffers: Vec<Vec<f32>> = (0..nports).map(|_| vec![0.0f32; block]).collect();
            let mut audio_in = Vec::new();
            let mut audio_out = Vec::new();
            let mut control_in = Vec::new();
            let mut control_out = Vec::new();
            let mut control_ranges = Vec::new();
            let mut control_meta = Vec::new();
            let mut control_by_symbol = std::collections::HashMap::new();
            let mut port_symbols = Vec::with_capacity(nports as usize);
            let mut atom_in: Vec<AtomInPort> = Vec::new();
            let mut atom_out: Vec<AtomOutPort> = Vec::new();
            let desc = &*(*instance).lv2_descriptor;
            let h = (*instance).lv2_handle;
            let connect_port = desc.connect_port.expect("no connect_port");
            for i in 0..nports {
                let port = lilv_plugin_get_port_by_index(plugin, i);
                let symbol = node_borrowed(lilv_port_get_symbol(plugin, port));
                if !symbol.is_empty() {
                    port_symbols.push((i as usize, symbol.clone()));
                }
                let is_audio = lilv_port_is_a(plugin, port, audio);
                let is_control = lilv_port_is_a(plugin, port, control);
                let is_atom = lilv_port_is_a(plugin, port, atom_class);
                let is_in = lilv_port_is_a(plugin, port, input);
                if is_atom && is_in {
                    let cap = port_atom_capacity(world.0, plugin, port, ATOM_IN_BYTES);
                    let mut buf = vec![0u64; cap / 8];
                    init_atom_sequence(atom_bytes_mut(&mut buf), urid_sequence);
                    connect_port(h, i, buf.as_mut_ptr() as *mut c_void);
                    let supports_midi = lilv_port_supports_event(plugin, port, midi_event_node);
                    atom_in.push(AtomInPort {
                        port_index: i as usize,
                        supports_midi,
                        buf,
                    });
                    continue;
                }
                if is_atom {
                    let cap = port_atom_capacity(world.0, plugin, port, ATOM_OUT_BYTES);
                    let mut buf = vec![0u64; cap / 8];
                    reset_atom_output(&mut buf, urid_chunk);
                    connect_port(h, i, buf.as_mut_ptr() as *mut c_void);
                    atom_out.push(AtomOutPort {
                        port_index: i as usize,
                        buf,
                    });
                    continue;
                }
                if is_audio && is_in {
                    audio_in.push(i as usize);
                } else if is_audio && !is_in {
                    audio_out.push(i as usize);
                } else if is_control && is_in {
                    let (d, lo, hi) = read_port_range(plugin, port);
                    let name = node_owned(lilv_port_get_name(plugin, port));
                    buffers[i as usize][0] = d;
                    control_in.push(i as usize);
                    control_ranges.push((lo, hi));
                    control_by_symbol.insert(symbol.clone(), i as usize);
                    control_meta.push(ControlMeta {
                        port_index: i as usize,
                        symbol,
                        name,
                        min: lo,
                        max: hi,
                        default: d,
                    });
                } else if is_control && !is_in {
                    control_out.push(i as usize);
                }
                connect_port(h, i, buffers[i as usize].as_mut_ptr() as *mut c_void);
            }
            lilv_node_free(audio);
            lilv_node_free(control);
            lilv_node_free(input);
            lilv_node_free(atom_class);
            lilv_node_free(midi_event_node);
            let is_midi_fx = classify_midi_fx(world.0, plugin);
            let meter_probe = purpose == LoadPurpose::EditorTest && !audio_in.is_empty();
            anyhow::ensure!(!audio_out.is_empty() || is_midi_fx || meter_probe, "{uri} has no audio output");
            anyhow::ensure!(!audio_in.is_empty() || !atom_in.is_empty(), "{uri} has no audio/atom input");
            if let Some(activate) = desc.activate {
                activate(h);
            }
            let is_inst = classify_instrument(world.0, plugin);
            drop(st);
            let mut fresh = Self {
                world: Some(world),
                instance,
                buffers,
                audio_in,
                audio_out,
                control_in,
                control_out,
                control_ranges,
                control_meta,
                control_by_symbol,
                port_symbols,
                atom_in,
                last_event: None,
                atom_out,
                urid_chunk,
                urid_sequence,
                urid_midi,
                urid_float,
                is_inst,
                is_midi_fx,
                _urid: urid,
                _map_data: map_data,
                _unmap_data: unmap_data,
                _runtime_options: runtime_options,
                _state_features: state_features,
                _worker_schedule: Some(worker_schedule),
                _worker_shared: Some(worker_shared),
                worker,
                block,
                uri,
                name,
                sample_rate,
                latency_port,
            };
            fresh.remember_init_state();
            Ok(fresh)
        }
    }

    /// Keep what a new instance of a `NEVER_FREE` plugin starts with, once
    /// per plugin, for `take_parked`.
    fn remember_init_state(&mut self) {
        if !never_free(&self.uri) { return; }
        let Some(format) = state_format(&self.uri) else { return };
        let mut store = INIT_STATE.lock().unwrap_or_else(|e| e.into_inner());
        if store.iter().any(|(uri, _)| *uri == self.uri) { return; }
        if let Ok(state) = self.saved_state(format.key) {
            store.push((self.uri.clone(), state));
        }
    }

    /// A parked instance of `needle` at this rate/block, reset to a fresh
    /// state: re-activated, controls at their declared defaults (rule 42),
    /// audio and MIDI buffers cleared, nothing sounding, and the plugin's
    /// own state back at what a new instance starts with. The control ports
    /// alone do not reset a patch: the JUCE wrapper pushes a port only when
    /// its value changed, so whatever the last unit restored kept playing.
    fn take_parked(needle: &str, sample_rate: f64, block: usize) -> Option<Self> {
        if !never_free(needle) { return None; }
        let mut parked = PARKED.lock().ok()?;
        let i = parked.iter().position(|p| p.uri.contains(needle) && p.sample_rate == sample_rate && p.block == block)?;
        let mut p = parked.swap_remove(i);
        drop(parked);
        for m in &p.control_meta {
            if let Some(b) = p.buffers.get_mut(m.port_index) { b.fill(m.default); }
        }
        for &i in p.audio_in.iter().chain(p.audio_out.iter()) {
            if let Some(b) = p.buffers.get_mut(i) { b.fill(0.0); }
        }
        for port in &mut p.atom_in {
            init_atom_sequence(atom_bytes_mut(&mut port.buf), p.urid_sequence);
        }
        // What the last unit left sounding ends before the next one plays:
        // a note whose note-off never reached a run(), and its effect tails
        // (All Sound Off, All Notes Off).
        p.control_change(120, 0);
        p.control_change(123, 0);
        p.last_event = None;
        p.set_active(true);
        let init = INIT_STATE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(uri, _)| *uri == p.uri).map(|(_, s)| s.clone());
        if let (Some(init), Some(format)) = (init, state_format(&p.uri)) {
            if let Err(e) = p.restore_state(&[(format.key, format.kind, &init)]) {
                eprintln!("lv2: {} kept its last state on reuse: {e}", p.uri);
            }
        }
        Some(p)
    }

    /// Plugin activate/deactivate (instance run state; buffers stay).
    fn set_active(&mut self, on: bool) {
        unsafe {
            if self.instance.is_null() { return; }
            let desc = &*(*self.instance).lv2_descriptor;
            let h = (*self.instance).lv2_handle;
            match (on, desc.activate, desc.deactivate) {
                (true, Some(a), _) => a(h),
                (false, _, Some(d)) => d(h),
                _ => {}
            }
        }
    }

    pub fn uri(&self) -> &str {
        &self.uri
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the plugin reports a latency (`lv2:reportsLatency`), which
    /// may then change with any block.
    pub fn reports_latency(&self) -> bool {
        self.latency_port.is_some()
    }

    /// The latency the plugin wrote in its last `run`, in frames; 0 before
    /// the first one and for a plugin that reports none. Allocation-free.
    pub fn latency_frames(&self) -> u32 {
        let reported = self.latency_port.and_then(|i| self.buffers.get(i)).map_or(0.0, |b| b[0]);
        if reported.is_finite() && reported > 0.0 { reported.round() as u32 } else { 0 }
    }

    /// Number of control-input ports (knobs).
    pub fn control_count(&self) -> usize {
        self.control_in.len()
    }

    /// All control-output port indices (`lv2:ControlPort` + `lv2:OutputPort`).
    pub fn control_output_ports(&self) -> &[usize] {
        &self.control_out
    }

    /// Read current control-output port values (`(port_index, value)`). Allocation-free when `out` has capacity.
    pub fn copy_control_outputs(&self, out: &mut Vec<(usize, f32)>) {
        out.clear();
        for &port_idx in &self.control_out {
            if let Some(buf) = self.buffers.get(port_idx) {
                out.push((port_idx, buf[0]));
            }
        }
    }

    /// `(port_index, symbol)` for every port of this instance.
    pub fn port_symbols(&self) -> &[(usize, String)] {
        &self.port_symbols
    }

    pub(crate) fn raw_handle(&self) -> Lv2Handle {
        unsafe { (*self.instance).lv2_handle }
    }

    pub(crate) fn raw_descriptor(&self) -> *const Lv2Descriptor {
        unsafe { (*self.instance).lv2_descriptor }
    }

    pub(crate) fn shared_urid_map(&self) -> &std::sync::Arc<SharedUridMap> {
        &self._urid
    }

    /// Set the nth control port from a normalized 0..1 knob, mapped to the
    /// port's native range. Allocation-free (audio-thread safe).
    pub fn set_control_normalized(&mut self, nth: usize, value: f32) {
        if let (Some(&port), Some(&(lo, hi))) = (self.control_in.get(nth), self.control_ranges.get(nth)) {
            let v = lo + (hi - lo) * value.clamp(0.0, 1.0);
            self.buffers[port][0] = v;
        }
    }

    /// The nth control input as a normalized 0..1 knob value (allocation-free).
    pub fn control_normalized(&self, nth: usize) -> Option<f32> {
        let &port = self.control_in.get(nth)?;
        let &(lo, hi) = self.control_ranges.get(nth)?;
        let v = self.buffers[port][0];
        Some(if hi > lo { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 })
    }

    /// Set the nth control input to a native port value. Allocation-free.
    pub fn set_control_native(&mut self, nth: usize, value: f32) {
        if let Some(&port) = self.control_in.get(nth) {
            self.buffers[port][0] = value;
        }
    }

    /// Native value of a control input port by its raw LV2 port index.
    pub fn control_native_by_port(&self, port_index: usize) -> Option<f32> {
        if !self.control_in.contains(&port_index) {
            return None;
        }
        self.buffers.get(port_index).and_then(|b| b.first().copied())
    }

    /// Write a native value to a control input port by its raw LV2 port index. Allocation-free.
    pub fn set_control_native_by_port(&mut self, port_index: usize, value: f32) {
        if self.control_in.contains(&port_index) {
            if let Some(buf) = self.buffers.get_mut(port_index) {
                buf[0] = value;
            }
        }
    }

    /// Describe all control-input ports with their current buffer values.
    pub fn control_descs(&self) -> Vec<Lv2ControlDesc> {
        self.control_meta
            .iter()
            .enumerate()
            .map(|(index, meta)| Lv2ControlDesc {
                index,
                symbol: meta.symbol.clone(),
                name: meta.name.clone(),
                min: meta.min,
                max: meta.max,
                default: meta.default,
                value: self.buffers[meta.port_index][0],
            })
            .collect()
    }

    /// Apply a preset's control-input port values by symbol.
    pub fn apply_preset(&mut self, preset: &Lv2Preset) {
        for (sym, val) in &preset.values {
            if let Some(&port) = self.control_by_symbol.get(sym) {
                self.buffers[port][0] = *val;
            }
        }
    }

    /// Wait up to `timeout` for any in-flight `worker#interface::work()` job
    /// to complete and deliver its `work_response`/`end_run` on the caller's thread.
    /// Must NOT be called concurrently with `process()`.
    pub fn worker_wait_until_idle(&mut self, timeout: std::time::Duration) {
        let Some(ref mut w) = self.worker else { return };
        let start = std::time::Instant::now();
        while w.in_flight.load(std::sync::atomic::Ordering::SeqCst) > 0 && start.elapsed() < timeout {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        if !w.resp_rx.is_empty() {
            w.drain_responses();
            w.end_run();
        }
    }

    /// Restore a full LV2 preset (control port values + `state:state` properties/files
    /// via `lilv_state_new_from_file` / `lilv_state_new_from_world` + `lilv_state_restore`).
    pub fn apply_preset_full(&mut self, preset: &Lv2Preset) -> anyhow::Result<()> {
        self.apply_preset(preset);
        if !preset.has_state {
            return Ok(());
        }
        self.worker_wait_until_idle(std::time::Duration::from_millis(500));
        let urid_float = self._urid.map_str("http://lv2plug.in/ns/ext/atom#Float");
        let urid_double = self._urid.map_str("http://lv2plug.in/ns/ext/atom#Double");
        let urid_int = self._urid.map_str("http://lv2plug.in/ns/ext/atom#Int");
        let base_dir = preset
            .file_path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).parent().map(|d| d.to_path_buf()));
        let sf = Lv2StateFeatureSet::new(base_dir);
        let map_f = Lv2Feature {
            uri: LV2_STATE_MAP_PATH_URI.as_ptr() as *const c_char,
            data: &sf.map_path as *const Lv2StateMapPath as *mut c_void,
        };
        let make_f = Lv2Feature {
            uri: LV2_STATE_MAKE_PATH_URI.as_ptr() as *const c_char,
            data: &sf.make_path as *const Lv2StateMakePath as *mut c_void,
        };
        let free_f = Lv2Feature {
            uri: LV2_STATE_FREE_PATH_URI.as_ptr() as *const c_char,
            data: &sf.free_path as *const Lv2StateFreePath as *mut c_void,
        };
        let features: [*const Lv2Feature; 4] = [&map_f, &make_f, &free_f, std::ptr::null()];

        {
            let mut st = lilv_guard();
            unsafe {
                let state = if let Some(ref path) = preset.file_path {
                    let world = self
                        .world
                        .as_ref()
                        .map(|w| w.0)
                        .or_else(|| ensure_shared_world(&mut *st).map(|w| w.0))
                        .ok_or_else(|| anyhow::anyhow!("lilv world unavailable"))?;
                    let c_path = std::ffi::CString::new(path.as_str())?;
                    let subj = if !preset.uri.is_empty() && !preset.uri.starts_with("file://") {
                        let c_uri = std::ffi::CString::new(preset.uri.as_str())?;
                        lilv_new_uri(world, c_uri.as_ptr())
                    } else {
                        std::ptr::null_mut()
                    };
                    let mut s = lilv_state_new_from_file(world, &mut *self._map_data, subj, c_path.as_ptr());
                    if s.is_null() && !subj.is_null() {
                        s = lilv_state_new_from_file(world, &mut *self._map_data, std::ptr::null_mut(), c_path.as_ptr());
                    }
                    if !subj.is_null() {
                        lilv_node_free(subj);
                    }
                    s
                } else {
                    let world = ensure_shared_world(&mut *st)
                        .ok_or_else(|| anyhow::anyhow!("lilv world unavailable"))?;
                    let c_uri = std::ffi::CString::new(preset.uri.as_str())?;
                    let node = lilv_new_uri(world.0, c_uri.as_ptr());
                    let _ = lilv_world_load_resource(world.0, node);
                    let s = lilv_state_new_from_world(world.0, &mut *self._map_data, node);
                    lilv_node_free(node);
                    s
                };
                anyhow::ensure!(!state.is_null(), "failed to load LV2 preset state: {}", preset.uri);
                let mut ctx = RestorePortCtx {
                    by_symbol: &self.control_by_symbol,
                    buffers: &mut self.buffers,
                    urid_float,
                    urid_double,
                    urid_int,
                };
                lilv_state_restore(
                    state,
                    self.instance,
                    Some(set_port_value_cb),
                    &mut ctx as *mut RestorePortCtx<'_> as *mut c_void,
                    0,
                    features.as_ptr(),
                );
                lilv_state_free(state);
            }
        }
        self.worker_wait_until_idle(std::time::Duration::from_millis(500));
        Ok(())
    }

    /// Save the instance's current ports + state as a standard LV2 preset bundle
    /// under `root_dir/<slug>.lv2/` using `lilv_state_new_from_instance` +
    /// `lilv_state_save`.
    pub fn save_preset_bundle_to(
        &mut self,
        root_dir: &std::path::Path,
        preset_name: &str,
    ) -> anyhow::Result<Lv2Preset> {
        let trimmed = preset_name.trim();
        anyhow::ensure!(!trimmed.is_empty(), "preset name must not be empty");
        let slug: String = trimmed
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let slug = slug.trim_matches('_');
        let slug = if slug.is_empty() { "preset" } else { slug };
        std::fs::create_dir_all(root_dir)?;
        let mut bundle_dir = root_dir.join(format!("{slug}.lv2"));
        if bundle_dir.exists() {
            let mut n = 2usize;
            loop {
                let cand = root_dir.join(format!("{slug}_{n}.lv2"));
                if !cand.exists() {
                    bundle_dir = cand;
                    break;
                }
                n += 1;
            }
        }
        std::fs::create_dir_all(&bundle_dir)?;
        let filename = format!("{slug}.ttl");
        let ttl_path = bundle_dir.join(&filename);

        self.worker_wait_until_idle(std::time::Duration::from_millis(500));
        let values: Vec<(String, f32)> = self
            .control_meta
            .iter()
            .map(|m| (m.symbol.clone(), self.buffers[m.port_index][0]))
            .collect();

        let sf = Lv2StateFeatureSet::new(Some(bundle_dir.clone()));
        let free_f = Lv2Feature {
            uri: LV2_STATE_FREE_PATH_URI.as_ptr() as *const c_char,
            data: &sf.free_path as *const Lv2StateFreePath as *mut c_void,
        };
        let features: [*const Lv2Feature; 2] = [&free_f, std::ptr::null()];
        let c_dir = std::ffi::CString::new(bundle_dir.to_string_lossy().as_ref())?;
        let c_file = std::ffi::CString::new(filename.as_str())?;
        let c_label = std::ffi::CString::new(trimmed)?;
        let preset_uri = format!("file://{}", ttl_path.display());
        let c_uri = std::ffi::CString::new(preset_uri.as_str())?;

        {
            let st = lilv_guard();
            unsafe {
                let world = self
                    .world
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("plugin has no lilv world"))?;
                let plugin = find_plugin(world.0, &self.uri);
                anyhow::ensure!(!plugin.is_null(), "plugin missing from world: {}", self.uri);
                let mut get_ctx = GetPortValueCtx {
                    port_symbols: &self.port_symbols,
                    control_in: &self.control_in,
                    buffers: &self.buffers,
                    urid_float: self.urid_float,
                };
                let state = lilv_state_new_from_instance(
                    plugin,
                    self.instance,
                    &mut *self._map_data,
                    c_dir.as_ptr(),
                    c_dir.as_ptr(),
                    c_dir.as_ptr(),
                    c_dir.as_ptr(),
                    Some(get_port_value_cb),
                    &mut get_ctx as *mut GetPortValueCtx<'_> as *mut c_void,
                    0,
                    features.as_ptr(),
                );
                anyhow::ensure!(!state.is_null(), "lilv_state_new_from_instance failed");
                lilv_state_set_label(state, c_label.as_ptr());
                let rc = lilv_state_save(
                    world.0,
                    &mut *self._map_data,
                    &mut *self._unmap_data,
                    state,
                    c_uri.as_ptr(),
                    c_dir.as_ptr(),
                    c_file.as_ptr(),
                );
                lilv_state_free(state);
                anyhow::ensure!(rc == 0, "lilv_state_save failed (rc {rc})");
            }
            drop(st);
        }
        invalidate_world_cache();

        Ok(Lv2Preset {
            name: trimmed.to_string(),
            uri: preset_uri,
            values,
            file_path: Some(ttl_path.to_string_lossy().into_owned()),
            has_state: true,
        })
    }

    /// Save the instance's current state as a user preset bundle under `~/.lv2/`.
    pub fn save_preset_bundle(&mut self, preset_name: &str) -> anyhow::Result<Lv2Preset> {
        let home = std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| anyhow::anyhow!("HOME not set"))?;
        let root = std::path::PathBuf::from(home).join(".lv2");
        self.save_preset_bundle_to(&root, preset_name)
    }

    /// True if this is an instrument (atom/MIDI input + audio output).
    pub fn is_instrument(&self) -> bool {
        self.is_inst
    }

    /// True for a MIDI-only unit (MIDI in, MIDI out, no audio port).
    pub fn is_midi_fx(&self) -> bool {
        self.is_midi_fx
    }

    /// True when the plugin declares an atom/MIDI input port.
    pub fn has_midi_in(&self) -> bool {
        !self.atom_in.is_empty()
    }

    /// Queue one raw 3-byte channel-voice message (channel kept) for the
    /// next run(). Allocation-free; a full buffer drops the event.
    pub fn send_midi(&mut self, ev: [u8; 3]) {
        self.queue_midi(ev);
    }

    /// Queue a raw serialized `LV2_Atom` (`[size: u32, type: u32, payload...]`)
    /// onto a specific atom-input `port_index` (`u32::MAX as usize` falls back
    /// to the first atom input port). Allocation-free.
    pub fn push_atom_in_raw(&mut self, port_index: usize, atom_bytes: &[u8]) -> bool {
        if atom_bytes.len() < 8 {
            return false;
        }
        let body_size = u32::from_le_bytes(atom_bytes[0..4].try_into().unwrap()) as usize;
        let body_type = u32::from_le_bytes(atom_bytes[4..8].try_into().unwrap());
        if 8 + body_size > atom_bytes.len() {
            return false;
        }
        let idx = if port_index == u32::MAX as usize {
            0
        } else {
            self.atom_in
                .iter()
                .position(|p| p.port_index == port_index)
                .unwrap_or(0)
        };
        let Some(p) = self.atom_in.get_mut(idx) else {
            return false;
        };
        append_atom_event(
            atom_bytes_mut(&mut p.buf),
            body_type,
            0,
            &atom_bytes[8..8 + body_size],
        )
    }

    /// Collect all LV2 atom events written to every atom output port during the
    /// last `run()` as `(port_index as u32, raw_lv2_atom_bytes)` pairs.
    pub fn drain_atom_outs(&self, out: &mut Vec<(u32, Vec<u8>)>) {
        out.clear();
        for port in &self.atom_out {
            let bytes = atom_bytes(&port.buf);
            if bytes.len() < 8 {
                continue;
            }
            let size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
            let ty = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            if ty == self.urid_sequence {
                let end = (8 + size).min(bytes.len());
                let mut at = 16;
                while at + 16 <= end {
                    let n = u32::from_le_bytes(bytes[at + 8..at + 12].try_into().unwrap()) as usize;
                    let body = at + 16;
                    if body + n > end {
                        break;
                    }
                    out.push((port.port_index as u32, bytes[at + 8..body + n].to_vec()));
                    at = body + ((n + 7) & !7);
                }
            } else if ty != self.urid_chunk && ty != 0 && 8 + size <= bytes.len() {
                out.push((port.port_index as u32, bytes[0..8 + size].to_vec()));
            }
        }
    }

    /// Append the MIDI events the plugin wrote to its first atom output in
    /// the last run() into `out` (bounded by `out`'s capacity, so a
    /// preallocated vector never allocates). Note-on/off arrive as such,
    /// other channel-voice messages as raw bytes.
    pub fn read_midi_out(&self, out: &mut Vec<FxOutEvent>) {
        let Some(port) = self.atom_out.first() else { return };
        // The chunk header was rewritten by the plugin into a sequence atom.
        let bytes = atom_bytes(&port.buf);
        let size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        let ty = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if ty != self.urid_sequence {
            return;
        }
        let end = (8 + size).min(bytes.len());
        let mut at = 16; // atom header (8) + sequence unit/pad (8)
        while at + 16 <= end && out.len() < out.capacity() {
            let n = u32::from_le_bytes(bytes[at + 8..at + 12].try_into().unwrap()) as usize;
            let ety = u32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap());
            let body = at + 16;
            if body + n > end {
                break;
            }
            if ety == self.urid_midi && n >= 3 {
                let d = [bytes[body], bytes[body + 1], bytes[body + 2]];
                let (status, ch) = (d[0] & 0xF0, d[0] & 0x0F);
                out.push(match status {
                    0x90 if d[2] > 0 => FxOutEvent::NoteOn { channel: ch, note: d[1], velocity: d[2] },
                    0x80 | 0x90 => FxOutEvent::NoteOff { channel: ch, note: d[1] },
                    0xB0 | 0xE0 | 0xA0 => FxOutEvent::Midi(d),
                    _ => {
                        at = body + ((n + 7) & !7);
                        continue;
                    }
                });
            }
            at = body + ((n + 7) & !7);
        }
    }

    /// Queue a MIDI note-on for the next run() (frame 0). Events queue up
    /// within a block, so every note of a chord reaches the plugin.
    pub fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_ch(note, velocity, 0);
    }

    /// Queue a MIDI note-off for the next run().
    pub fn note_off(&mut self, note: u8) {
        self.note_off_ch(note, 0);
    }

    /// Note-on on a 0-based MIDI channel: the organ dock's Lower Manual
    /// plays channel 1 while the Upper plays channel 0 (#163).
    pub fn note_on_ch(&mut self, note: u8, velocity: u8, channel: u8) {
        self.queue_midi([0x90 | (channel & 0x0F), note, velocity]);
    }

    /// Note-off on a 0-based MIDI channel.
    pub fn note_off_ch(&mut self, note: u8, channel: u8) {
        self.queue_midi([0x80 | (channel & 0x0F), note, 0]);
    }

    /// Queue a MIDI control change (channel 1) for the next run().
    pub fn control_change(&mut self, cc: u8, value: u8) {
        self.control_change_ch(cc, value, 0);
    }

    /// Control change on a 0-based MIDI channel.
    pub fn control_change_ch(&mut self, cc: u8, value: u8, channel: u8) {
        self.queue_midi([0xB0 | (channel & 0x0F), cc & 0x7F, value & 0x7F]);
    }

    /// Queue a channel-pressure (aftertouch) message: how wind patches read
    /// breath (allocation-free).
    pub fn channel_pressure(&mut self, value: u8) {
        self.midi(&[0xD0, value & 0x7F]);
    }

    fn append_midi_to_ports(&mut self, msg: &[u8]) -> bool {
        let mut wrote = false;
        let urid_midi = self.urid_midi;
        let any_explicit = self.atom_in.iter().any(|p| p.supports_midi);
        for port in &mut self.atom_in {
            if any_explicit && !port.supports_midi {
                continue;
            }
            if append_midi_event(atom_bytes_mut(&mut port.buf), urid_midi, 0, msg) {
                wrote = true;
            }
            if !any_explicit {
                break;
            }
        }
        wrote
    }

    /// Queue one channel message as it goes on the wire, 2 or 3 bytes
    /// (allocation-free).
    pub fn midi(&mut self, msg: &[u8]) {
        if msg.len() <= 3 && self.append_midi_to_ports(msg) {
            let mut last = [0; 3];
            last[..msg.len()].copy_from_slice(msg);
            self.last_event = Some(last);
        }
    }

    /// Queue a MIDI programme change for the next run() (allocation-free).
    pub fn program_change(&mut self, program: u8) {
        let program = program.min(127);
        let ev = [0xC0, program];
        if self.append_midi_to_ports(&ev) {
            self.last_event = Some([0xC0, program, 0]);
        }
    }

    /// The plugin's MIDNAM document, when it implements the interface.
    pub fn midnam(&self) -> Option<String> {
        unsafe {
            let desc = &*(*self.instance).lv2_descriptor;
            let ptr = (desc.extension_data?)(LV2_MIDNAM_INTERFACE_URI.as_ptr() as *const c_char);
            if ptr.is_null() {
                return None;
            }
            let iface = &*(ptr as *const Lv2MidnamInterface);
            let text = (iface.midnam?)((*self.instance).lv2_handle);
            if text.is_null() {
                return None;
            }
            let xml = CStr::from_ptr(text).to_string_lossy().into_owned();
            if let Some(free) = iface.free {
                free(text);
            }
            Some(xml)
        }
    }

    /// Restore the plugin's state from `(key URI, atom type URI, value)`
    /// properties through its `state#interface`. Blocks for as long as the
    /// plugin takes (a Vital patch rebuilds its wavetables): call it on the
    /// loader thread, before the instance goes to the audio thread.
    pub fn restore_state(&mut self, properties: &[(&str, &str, &[u8])]) -> anyhow::Result<()> {
        let restore = self.state_interface()?.restore.ok_or_else(|| anyhow::anyhow!("{} has no state restore", self.uri))?;
        self.worker_wait_until_idle(std::time::Duration::from_millis(500));
        // The JUCE wrapper pushes a control port to the plugin only when it
        // differs from the value it saw last; one block lets it see the
        // ports as they are now (a reused instance comes back at defaults),
        // so the first block after the restore overrides nothing.
        let silence = vec![0.0f32; 2];
        let mut out = vec![0.0f32; 2];
        self.process(&silence, &mut out, 1);
        let props: Vec<StateProperty<'_>> = properties
            .iter()
            .map(|(k, t, v)| StateProperty {
                key: self._urid.map_str(k),
                kind: self._urid.map_str(t),
                value: v,
            })
            .collect();
        let map_f = Lv2Feature {
            uri: LV2_STATE_MAP_PATH_URI.as_ptr() as *const c_char,
            data: &self._state_features.map_path as *const Lv2StateMapPath as *mut c_void,
        };
        let make_f = Lv2Feature {
            uri: LV2_STATE_MAKE_PATH_URI.as_ptr() as *const c_char,
            data: &self._state_features.make_path as *const Lv2StateMakePath as *mut c_void,
        };
        let free_f = Lv2Feature {
            uri: LV2_STATE_FREE_PATH_URI.as_ptr() as *const c_char,
            data: &self._state_features.free_path as *const Lv2StateFreePath as *mut c_void,
        };
        unsafe {
            let features: [*const Lv2Feature; 4] = [&map_f, &make_f, &free_f, std::ptr::null()];
            let status = restore((*self.instance).lv2_handle, state_retrieve, &props as *const Vec<StateProperty<'_>> as *mut c_void, 0, features.as_ptr());
            anyhow::ensure!(status == 0, "{} refused the state (status {status})", self.uri);
        }
        Ok(())
    }

    /// The state property stored under `key`, as the plugin saves it now.
    /// Same thread rules as `restore_state`.
    pub fn saved_state(&mut self, key: &str) -> anyhow::Result<Vec<u8>> {
        let save = self.state_interface()?.save.ok_or_else(|| anyhow::anyhow!("{} has no state save", self.uri))?;
        self.worker_wait_until_idle(std::time::Duration::from_millis(500));
        let mut saved: Vec<(u32, u32, Vec<u8>)> = Vec::new();
        let key = self._urid.map_str(key);
        let map_f = Lv2Feature {
            uri: LV2_STATE_MAP_PATH_URI.as_ptr() as *const c_char,
            data: &self._state_features.map_path as *const Lv2StateMapPath as *mut c_void,
        };
        let make_f = Lv2Feature {
            uri: LV2_STATE_MAKE_PATH_URI.as_ptr() as *const c_char,
            data: &self._state_features.make_path as *const Lv2StateMakePath as *mut c_void,
        };
        let free_f = Lv2Feature {
            uri: LV2_STATE_FREE_PATH_URI.as_ptr() as *const c_char,
            data: &self._state_features.free_path as *const Lv2StateFreePath as *mut c_void,
        };
        unsafe {
            let features: [*const Lv2Feature; 4] = [&map_f, &make_f, &free_f, std::ptr::null()];
            let status = save((*self.instance).lv2_handle, state_store, &mut saved as *mut _ as *mut c_void, 0, features.as_ptr());
            anyhow::ensure!(status == 0, "{} could not save its state (status {status})", self.uri);
        }
        saved.into_iter().find(|p| p.0 == key).map(|p| p.2).ok_or_else(|| anyhow::anyhow!("{} saved nothing under that key", self.uri))
    }

    fn state_interface(&self) -> anyhow::Result<&Lv2StateInterface> {
        unsafe {
            let desc = &*(*self.instance).lv2_descriptor;
            let ext = desc.extension_data.ok_or_else(|| anyhow::anyhow!("{} has no extension data", self.uri))?;
            let ptr = ext(LV2_STATE_INTERFACE_URI.as_ptr() as *const c_char);
            anyhow::ensure!(!ptr.is_null(), "{} has no state interface", self.uri);
            Ok(&*(ptr as *const Lv2StateInterface))
        }
    }

    fn queue_midi(&mut self, ev: [u8; 3]) {
        if self.append_midi_to_ports(&ev) {
            self.last_event = Some(ev);
        }
    }

    /// The last MIDI event handed to the plugin (for verification).
    pub fn last_midi_event(&self) -> Option<[u8; 3]> {
        self.last_event
    }

    /// Clear the recorded last MIDI event (verification baseline before a turn).
    pub fn clear_last_midi_event(&mut self) {
        self.last_event = None;
    }

    /// Bytes the plugin wrote to its first atom output in the last run()
    /// (the sequence body; 8 = an empty sequence). None without atom outputs.
    pub fn atom_output_size(&self) -> Option<u32> {
        self.atom_out.first().map(|p| (p.buf[0] & 0xffff_ffff) as u32)
    }

    /// True while a worker-thread response waits to be delivered in `process()`.
    /// Allocation- and lock-free.
    pub fn has_pending_worker_response(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| !w.resp_rx.is_empty())
    }

    /// Process a stereo-interleaved block (allocation-free).
    pub fn process(&mut self, input: &[f32], output: &mut [f32], frames: usize) {
        let frames = frames.min(self.block);
        // Worker spec: deliver any responses queued by the worker thread before
        // run(), then call end_run() after every run() (rule 46 — the plugin's
        // work_response/end_run run on the audio thread, in the run() context).
        if let Some(w) = self.worker.as_mut() {
            w.drain_responses();
        }
        unsafe {
            // A stereo plugin's inputs take L and R in port order; a mono
            // one takes L.
            let stereo = self.audio_in.len() >= 2;
            for (k, &i) in self.audio_in.iter().enumerate() {
                let ch = if stereo { k % 2 } else { 0 };
                for f in 0..frames {
                    self.buffers[i][f] = input.get(f * 2 + ch).copied().unwrap_or(0.0);
                }
            }
            // Atom outputs: an empty Chunk of full capacity before every run (#38).
            for port in self.atom_out.iter_mut() {
                reset_atom_output(&mut port.buf, self.urid_chunk);
            }
            let desc = &*(*self.instance).lv2_descriptor;
            (desc.run.expect("no run"))((*self.instance).lv2_handle, frames as u32);
        }
        // Inputs are consumed by run(): never deliver the same events twice.
        for port in &mut self.atom_in {
            init_atom_sequence(atom_bytes_mut(&mut port.buf), self.urid_sequence);
        }
        if let Some(w) = self.worker.as_ref() {
            w.end_run();
        }
        for f in 0..frames {
            let l = self.audio_out.first().map(|&i| self.buffers[i][f]).unwrap_or(0.0);
            let r = self.audio_out.get(1).map(|&i| self.buffers[i][f]).unwrap_or(l);
            if f * 2 + 1 < output.len() {
                output[f * 2] = l;
                output[f * 2 + 1] = r;
            }
        }
    }
}

impl Drop for Lv2Plugin {
    fn drop(&mut self) {
        // Safety net for #14: a NEVER_FREE plugin that was dropped instead of
        // `retire`d is leaked whole (instance, world and the memory it points
        // into), never freed.
        if never_free(&self.uri) {
            self.set_active(false);
            let old_urid = std::mem::replace(&mut self._urid, SharedUridMap::new());
            let old_map = std::mem::replace(&mut self._map_data, Box::new(Lv2UridMap { handle: std::ptr::null_mut(), map: shared_urid_map_cb }));
            let old_unmap = std::mem::replace(&mut self._unmap_data, Box::new(Lv2UridUnmap { handle: std::ptr::null_mut(), unmap: shared_urid_unmap_cb }));
            let old_opts = std::mem::replace(&mut self._runtime_options, Lv2RuntimeOptions::new(&self._urid, self.sample_rate, self.block));
            let old_sf = std::mem::replace(&mut self._state_features, Lv2StateFeatureSet::new(None));
            std::mem::forget(old_urid);
            std::mem::forget(old_map);
            std::mem::forget(old_unmap);
            std::mem::forget(old_opts);
            std::mem::forget(old_sf);
            std::mem::forget(self.world.take());
            std::mem::forget(std::mem::take(&mut self.buffers));
            std::mem::forget(std::mem::take(&mut self.atom_in));
            std::mem::forget(std::mem::take(&mut self.atom_out));
            // A parked never-free instance keeps its worker thread alive too.
            std::mem::forget(self.worker.take());
            std::mem::forget(self._worker_shared.take());
            std::mem::forget(self._worker_schedule.take());
            return;
        }
        // Stop the worker thread (set the flag, wake it, join) before the lilv
        // instance is freed, so work()/work_response() can never run on a
        // dangling handle.
        let wake = self._worker_shared.as_ref().map(|s| s.thread.clone());
        if let Some(mut w) = self.worker.take() {
            w.shutdown.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(t) = &wake {
                t.unpark();
            }
            if let Some(join) = w.join.take() {
                let _ = join.join();
            }
        }
        let _lilv = lilv_guard();
        unsafe {
            if !self.instance.is_null() {
                let desc = &*(*self.instance).lv2_descriptor;
                if let Some(deactivate) = desc.deactivate {
                    deactivate((*self.instance).lv2_handle);
                }
                lilv_instance_free(self.instance);
            }
            drop(self.world.take());
        }
    }
}

/// CLI self-test for the reusable wrapper: load a plugin, process a block.
pub fn voice_test() -> anyhow::Result<()> {
    let mut plugin = Lv2Plugin::load("audiogain_s", 48000.0, 256)
        .or_else(|_| Lv2Plugin::load("amp", 48000.0, 256))?;
    let input = vec![0.5f32; 256 * 2];
    let mut output = vec![0.0f32; 256 * 2];
    plugin.process(&input, &mut output, 256);
    let peak = output.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    anyhow::ensure!(peak > 1e-4, "Lv2Plugin produced no output (peak {peak})");
    // Deterministic knob check: sweeping a control must change the output
    // (direction-agnostic — port ranges/signs vary by plugin).
    if plugin.control_count() > 0 {
        let measure = |p: &mut Lv2Plugin, v: f32| -> f32 {
            p.set_control_normalized(0, v);
            let mut o = vec![0.0f32; 256 * 2];
            for _ in 0..4 {
                p.process(&input, &mut o, 256);
            }
            o.iter().fold(0.0f32, |m, s| m.max(s.abs()))
        };
        let peak_max = measure(&mut plugin, 1.0);
        let peak_min = measure(&mut plugin, 0.0);
        anyhow::ensure!(
            (peak_max - peak_min).abs() > 1e-3,
            "LV2 knob had no effect (max {peak_max} vs min {peak_min})"
        );
        println!("lv2-voice-test: knob control verified (control sweep {peak_min:.4} ↔ {peak_max:.4})");
    }
    println!("lv2-voice-test: OK — reusable Lv2Plugin '{}' processed 256 frames, peak {peak:.4}", plugin.uri());
    Ok(())
}

/// Default capacity of each atom input / output port buffer, in bytes.
const ATOM_IN_BYTES: usize = 8192;
const ATOM_OUT_BYTES: usize = 8192;

/// Before run(), an atom OUTPUT port holds an atom:Chunk whose size is the
/// space the plugin may write (LV2 atom spec); a zeroed buffer reads as 0
/// bytes (setBfree: "LV message buffer is only 0 bytes").
fn reset_atom_output(buf: &mut [u64], chunk_urid: u32) {
    let capacity = (buf.len() * 8 - 8) as u64; // body bytes after the 8-byte header
    buf[0] = capacity | ((chunk_urid as u64) << 32); // atom.size | atom.type (LE)
}

/// Append one typed atom event to an atom:Sequence (8-byte aligned, per the LV2
/// atom spec). False (event dropped) if the buffer is full. Allocation-free.
fn append_atom_event(buf: &mut [u8], body_type: u32, frame: i64, body: &[u8]) -> bool {
    if buf.len() < 16 {
        return false;
    }
    let size = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize; // body bytes
    let e = 8 + size; // next event offset (body starts at 8; seq header is 8 of it)
    let padded = (16 + body.len() + 7) & !7;
    if e + padded > buf.len() {
        return false;
    }
    buf[e..e + padded].fill(0);
    buf[e..e + 8].copy_from_slice(&frame.to_le_bytes()); // time.frames
    buf[e + 8..e + 12].copy_from_slice(&(body.len() as u32).to_le_bytes()); // body.size
    buf[e + 12..e + 16].copy_from_slice(&body_type.to_le_bytes()); // body.type
    if !body.is_empty() {
        buf[e + 16..e + 16 + body.len()].copy_from_slice(body);
    }
    buf[0..4].copy_from_slice(&((size + padded) as u32).to_le_bytes());
    true
}

/// Append one MIDI event to an atom:Sequence (8-byte aligned, per the LV2
/// atom spec). False (event dropped) if the buffer is full. Allocation-free.
fn append_midi_event(buf: &mut [u8], midi_urid: u32, frame: i64, midi: &[u8]) -> bool {
    append_atom_event(buf, midi_urid, frame, midi)
}

/// Initialize an atom:Sequence buffer as empty (time unit = audio frames).
fn init_atom_sequence(buf: &mut [u8], seq_urid: u32) {
    if buf.len() < 16 {
        return;
    }
    buf[0..4].copy_from_slice(&8u32.to_le_bytes()); // atom.size = unit+pad only
    buf[4..8].copy_from_slice(&seq_urid.to_le_bytes()); // atom.type = Sequence
    buf[8..12].copy_from_slice(&0u32.to_le_bytes()); // body.unit = 0 (frames)
    buf[12..16].copy_from_slice(&0u32.to_le_bytes()); // body.pad
}

const LV2_CORE_PREFIX: &str = "http://lv2plug.in/ns/lv2core#";
const LV2_PSET_PREFIX: &str = "http://lv2plug.in/ns/ext/presets#";
const RDFS_PREFIX: &str = "http://www.w3.org/2000/01/rdf-schema#";
const RDF_TYPE_URI: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

#[derive(Debug, Clone, PartialEq)]
enum TtlTok {
    Uri(String),
    Str(String),
    Word(String),
    LBracket,
    RBracket,
    LParen,
    RParen,
    Semi,
    Comma,
    Dot,
}

fn tokenize_turtle(src: &str) -> Vec<TtlTok> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut toks = Vec::new();
    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'#' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'<' {
            i += 1;
            let start = i;
            while i < len && bytes[i] != b'>' {
                i += 1;
            }
            let s = String::from_utf8_lossy(&bytes[start..i]).into_owned();
            if i < len {
                i += 1;
            }
            toks.push(TtlTok::Uri(s));
            continue;
        }
        if b == b'"' {
            let triple = i + 2 < len && bytes[i + 1] == b'"' && bytes[i + 2] == b'"';
            i += if triple { 3 } else { 1 };
            let mut out = String::new();
            while i < len {
                if triple {
                    if i + 2 < len && bytes[i] == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
                        i += 3;
                        break;
                    }
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 1;
                    match bytes[i] {
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        other => out.push(other as char),
                    }
                    i += 1;
                } else {
                    let ch = src[i..].chars().next().unwrap_or('\0');
                    out.push(ch);
                    i += ch.len_utf8();
                }
            }
            // Skip optional @lang or ^^datatype suffix.
            if i < len && bytes[i] == b'@' {
                i += 1;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                    i += 1;
                }
            } else if i + 1 < len && bytes[i] == b'^' && bytes[i + 1] == b'^' {
                i += 2;
                if i < len && bytes[i] == b'<' {
                    while i < len && bytes[i] != b'>' {
                        i += 1;
                    }
                    if i < len {
                        i += 1;
                    }
                } else {
                    while i < len && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b';' | b',' | b'.' | b']' | b')') {
                        i += 1;
                    }
                }
            }
            toks.push(TtlTok::Str(out));
            continue;
        }
        match b {
            b'[' => { toks.push(TtlTok::LBracket); i += 1; continue; }
            b']' => { toks.push(TtlTok::RBracket); i += 1; continue; }
            b'(' => { toks.push(TtlTok::LParen); i += 1; continue; }
            b')' => { toks.push(TtlTok::RParen); i += 1; continue; }
            b';' => { toks.push(TtlTok::Semi); i += 1; continue; }
            b',' => { toks.push(TtlTok::Comma); i += 1; continue; }
            b'.' if !(i + 1 < len && bytes[i + 1].is_ascii_digit()) => {
                toks.push(TtlTok::Dot);
                i += 1;
                continue;
            }
            _ => {}
        }
        let start = i;
        while i < len {
            let c = bytes[i];
            if c.is_ascii_whitespace() || matches!(c, b'[' | b']' | b'(' | b')' | b';' | b',' | b'#' | b'"' | b'<') {
                break;
            }
            if c == b'.' && !(i + 1 < len && bytes[i + 1].is_ascii_digit()) {
                break;
            }
            i += 1;
        }
        if i > start {
            toks.push(TtlTok::Word(String::from_utf8_lossy(&bytes[start..i]).into_owned()));
        } else {
            i += 1;
        }
    }
    toks
}

fn resolve_term(tok: &TtlTok, prefixes: &std::collections::HashMap<String, String>) -> Option<String> {
    match tok {
        TtlTok::Uri(u) => Some(u.clone()),
        TtlTok::Word(w) => {
            if w == "a" {
                return Some(RDF_TYPE_URI.to_string());
            }
            if let Some((pfx, local)) = w.split_once(':') {
                if let Some(base) = prefixes.get(pfx) {
                    return Some(format!("{base}{local}"));
                }
            }
            Some(w.clone())
        }
        _ => None,
    }
}

fn default_ttl_prefixes() -> std::collections::HashMap<String, String> {
    let mut m = std::collections::HashMap::new();
    m.insert("lv2".to_string(), LV2_CORE_PREFIX.to_string());
    m.insert("pset".to_string(), LV2_PSET_PREFIX.to_string());
    m.insert("state".to_string(), "http://lv2plug.in/ns/ext/state#".to_string());
    m.insert("rdfs".to_string(), RDFS_PREFIX.to_string());
    m.insert("rdf".to_string(), "http://www.w3.org/1999/02/22-rdf-syntax-ns#".to_string());
    m
}

struct ParsedPresetStmt {
    subject: String,
    is_preset: bool,
    applies_to: Vec<String>,
    see_also: Vec<String>,
    label: Option<String>,
    values: Vec<(String, f32)>,
    has_state: bool,
}

fn parse_turtle_presets(src: &str) -> Vec<ParsedPresetStmt> {
    parse_turtle_preset_stmts(src, true)
}

fn parse_turtle_preset_stmts(src: &str, require_preset_type: bool) -> Vec<ParsedPresetStmt> {
    let toks = tokenize_turtle(src);
    let mut prefixes = default_ttl_prefixes();
    let mut out = Vec::new();
    let mut i = 0;
    let preset_type = format!("{LV2_PSET_PREFIX}Preset");
    let applies_to_pred = format!("{LV2_CORE_PREFIX}appliesTo");
    let port_pred = format!("{LV2_CORE_PREFIX}port");
    let symbol_pred = format!("{LV2_CORE_PREFIX}symbol");
    let value_pred = format!("{LV2_PSET_PREFIX}value");
    let state_pred = "http://lv2plug.in/ns/ext/state#state".to_string();
    let label_pred = format!("{RDFS_PREFIX}label");
    let see_also_pred = format!("{RDFS_PREFIX}seeAlso");

    while i < toks.len() {
        // Handle @prefix / @base directives.
        if let TtlTok::Word(w) = &toks[i] {
            if w == "@prefix" || w.eq_ignore_ascii_case("PREFIX") {
                if i + 2 < toks.len() {
                    if let (TtlTok::Word(pfx), TtlTok::Uri(ns)) = (&toks[i + 1], &toks[i + 2]) {
                        let key = pfx.trim_end_matches(':').to_string();
                        prefixes.insert(key, ns.clone());
                    }
                }
                while i < toks.len() && toks[i] != TtlTok::Dot {
                    i += 1;
                }
                if i < toks.len() {
                    i += 1;
                }
                continue;
            }
            if w == "@base" || w.eq_ignore_ascii_case("BASE") {
                while i < toks.len() && toks[i] != TtlTok::Dot {
                    i += 1;
                }
                if i < toks.len() {
                    i += 1;
                }
                continue;
            }
        }

        // Collect one top-level statement up to Dot at depth 0.
        let stmt_start = i;
        let mut depth = 0usize;
        while i < toks.len() {
            match toks[i] {
                TtlTok::LBracket | TtlTok::LParen => depth += 1,
                TtlTok::RBracket | TtlTok::RParen => depth = depth.saturating_sub(1),
                TtlTok::Dot if depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        let stmt = &toks[stmt_start..i];
        if i < toks.len() && toks[i] == TtlTok::Dot {
            i += 1;
        }
        if stmt.len() < 3 {
            continue;
        }

        let Some(subject) = resolve_term(&stmt[0], &prefixes) else { continue };
        let mut parsed = ParsedPresetStmt {
            subject,
            is_preset: false,
            applies_to: Vec::new(),
            see_also: Vec::new(),
            label: None,
            values: Vec::new(),
            has_state: false,
        };

        // Parse predicate-object pairs separated by Semi at depth 0.
        let mut j = 1;
        while j < stmt.len() {
            if stmt[j] == TtlTok::Semi {
                j += 1;
                continue;
            }
            let Some(pred) = resolve_term(&stmt[j], &prefixes) else {
                break;
            };
            if pred == state_pred {
                parsed.has_state = true;
            }
            j += 1;
            // Parse comma-separated objects until Semi or end of stmt.
            while j < stmt.len() && stmt[j] != TtlTok::Semi {
                if stmt[j] == TtlTok::Comma {
                    j += 1;
                    continue;
                }
                if stmt[j] == TtlTok::LBracket {
                    let b_start = j + 1;
                    let mut b_depth = 1usize;
                    j += 1;
                    while j < stmt.len() && b_depth > 0 {
                        match stmt[j] {
                            TtlTok::LBracket => b_depth += 1,
                            TtlTok::RBracket => b_depth -= 1,
                            _ => {}
                        }
                        j += 1;
                    }
                    let b_end = j.saturating_sub(1);
                    if pred == port_pred && b_end > b_start {
                        let inner = &stmt[b_start..b_end];
                        let (mut sym, mut val) = (None, None);
                        let mut k = 0;
                        while k + 1 < inner.len() {
                            if inner[k] == TtlTok::Semi || inner[k] == TtlTok::Comma {
                                k += 1;
                                continue;
                            }
                            if let Some(ip) = resolve_term(&inner[k], &prefixes) {
                                if ip == symbol_pred {
                                    if let TtlTok::Str(s) = &inner[k + 1] {
                                        sym = Some(s.clone());
                                    }
                                } else if ip == value_pred {
                                    match &inner[k + 1] {
                                        TtlTok::Word(w) => {
                                            if let Ok(v) = w.parse::<f32>() {
                                                val = Some(v);
                                            }
                                        }
                                        TtlTok::Str(s) => {
                                            if let Ok(v) = s.parse::<f32>() {
                                                val = Some(v);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            k += 2;
                        }
                        if let (Some(s), Some(v)) = (sym, val) {
                            parsed.values.push((s, v));
                        }
                    }
                } else if stmt[j] == TtlTok::LParen {
                    let mut p_depth = 1usize;
                    j += 1;
                    while j < stmt.len() && p_depth > 0 {
                        match stmt[j] {
                            TtlTok::LParen => p_depth += 1,
                            TtlTok::RParen => p_depth -= 1,
                            _ => {}
                        }
                        j += 1;
                    }
                } else {
                    if pred == RDF_TYPE_URI {
                        if resolve_term(&stmt[j], &prefixes).as_deref() == Some(preset_type.as_str()) {
                            parsed.is_preset = true;
                        }
                    } else if pred == applies_to_pred {
                        if let Some(u) = resolve_term(&stmt[j], &prefixes) {
                            parsed.applies_to.push(u);
                        }
                    } else if pred == see_also_pred {
                        if let Some(u) = resolve_term(&stmt[j], &prefixes) {
                            parsed.see_also.push(u);
                        }
                    } else if pred == label_pred {
                        if let TtlTok::Str(s) = &stmt[j] {
                            parsed.label = Some(s.clone());
                        }
                    }
                    j += 1;
                }
            }
        }

        if parsed.is_preset
            || (!require_preset_type
                && (!parsed.values.is_empty() || parsed.has_state || parsed.label.is_some()))
        {
            out.push(parsed);
        }
    }
    out
}

/// The folders lilv searches by itself: `LV2_PATH`, then the standard ones.
fn lv2_standard_paths() -> Vec<std::path::PathBuf> {
    let mut raw = Vec::new();
    if let Ok(lv2_path) = std::env::var("LV2_PATH") {
        for p in lv2_path.split(':') {
            if !p.is_empty() {
                raw.push(std::path::PathBuf::from(p));
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        raw.push(std::path::PathBuf::from(home).join(".lv2"));
    }
    raw.push(std::path::PathBuf::from("/usr/lib/lv2"));
    raw.push(std::path::PathBuf::from("/usr/local/lib/lv2"));
    raw
}

/// Every folder that holds LV2 bundles: lilv's own, then the custom folders
/// of Settings → Plugins (#414).
fn lv2_search_paths() -> Vec<std::path::PathBuf> {
    let mut raw = lv2_standard_paths();
    raw.extend(crate::plugin_dirs::custom(crate::plugin_dirs::Format::Lv2));

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for p in raw {
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            out.push(p);
        }
    }
    out
}

fn resolve_preset_uri(subject: &str, file_path: &std::path::Path) -> String {
    if subject.is_empty() || !subject.contains(':') {
        let canon = std::fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
        if subject.is_empty() {
            format!("file://{}", canon.display())
        } else {
            let dir = canon.parent().unwrap_or(std::path::Path::new("/"));
            format!("file://{}", dir.join(subject).display())
        }
    } else {
        subject.to_string()
    }
}

/// Discover installed LV2 presets (`pset:Preset`) that apply to `plugin_uri`.
pub fn discover_presets(plugin_uri: &str) -> Vec<Lv2Preset> {
    let mut bundles: Vec<std::path::PathBuf> = Vec::new();
    for root in lv2_search_paths() {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        for entry in entries.flatten() {
            let bundle = entry.path();
            if bundle.is_dir() {
                bundles.push(bundle);
            }
        }
    }
    for extra in extra_bundle_cstrings() {
        if let Ok(s) = extra.into_string() {
            let p = std::path::PathBuf::from(s.trim_end_matches('/'));
            if p.is_dir() {
                bundles.push(p);
            }
        }
    }
    discover_presets_in_bundles(plugin_uri, &bundles)
}

pub(crate) fn discover_presets_in_bundles(
    plugin_uri: &str,
    bundles: &[std::path::PathBuf],
) -> Vec<Lv2Preset> {
    let mut presets = Vec::new();
    let mut seen_uris = std::collections::HashSet::new();
    let mut seen_bundles = std::collections::HashSet::new();

    for bundle in bundles {
        if !bundle.is_dir() {
            continue;
        }
        let canon_bundle = std::fs::canonicalize(bundle).unwrap_or_else(|_| bundle.clone());
        if !seen_bundles.insert(canon_bundle) {
            continue;
        }
        let manifest_path = bundle.join("manifest.ttl");
        let Ok(manifest_src) = std::fs::read_to_string(&manifest_path) else { continue };
        for m_stmt in parse_turtle_presets(&manifest_src) {
            if !m_stmt.applies_to.is_empty() && !m_stmt.applies_to.iter().any(|u| u == plugin_uri) {
                continue;
            }
            if m_stmt.see_also.is_empty() {
                if m_stmt.applies_to.iter().any(|u| u == plugin_uri)
                    && (!m_stmt.values.is_empty() || m_stmt.has_state)
                {
                    let uri = resolve_preset_uri(&m_stmt.subject, &manifest_path);
                    if seen_uris.insert(uri.clone()) {
                        let name = m_stmt.label.unwrap_or_else(|| uri.clone());
                        presets.push(Lv2Preset {
                            name,
                            uri,
                            values: m_stmt.values,
                            file_path: Some(manifest_path.to_string_lossy().into_owned()),
                            has_state: m_stmt.has_state,
                        });
                    }
                }
                continue;
            }
            for rel in m_stmt.see_also {
                let target = if let Some(p) = rel.strip_prefix("file://") {
                    std::path::PathBuf::from(p)
                } else {
                    bundle.join(&rel)
                };
                let Ok(preset_src) = std::fs::read_to_string(&target) else { continue };
                for p_stmt in parse_turtle_preset_stmts(&preset_src, false) {
                    let applies = p_stmt.applies_to.iter().any(|u| u == plugin_uri)
                        || (p_stmt.applies_to.is_empty() && m_stmt.applies_to.iter().any(|u| u == plugin_uri));
                    if !applies {
                        continue;
                    }
                    let subj = if p_stmt.subject.is_empty() { &m_stmt.subject } else { &p_stmt.subject };
                    let uri = resolve_preset_uri(subj, &target);
                    if !seen_uris.insert(uri.clone()) {
                        continue;
                    }
                    let name = p_stmt.label
                        .or_else(|| m_stmt.label.clone())
                        .unwrap_or_else(|| {
                            target.file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or(&uri)
                                .replace('_', " ")
                        });
                    presets.push(Lv2Preset {
                        name,
                        uri,
                        values: p_stmt.values,
                        file_path: Some(target.to_string_lossy().into_owned()),
                        has_state: p_stmt.has_state || m_stmt.has_state,
                    });
                }
            }
        }
    }

    presets.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.uri.cmp(&b.uri)));
    presets
}

#[cfg(test)]
mod tests {
    use super::*;

    /// lilv lists a plugin from its Turtle files alone, so one whose binary
    /// was built for another CPU showed up and then failed to instantiate
    /// (#135). It is left out, with the reason.
    #[test]
    fn a_plugin_built_for_another_cpu_is_not_listed_and_says_why() {
        let dir = std::env::temp_dir().join(format!("kabelsalat-lv2-foreign-{}", std::process::id()));
        let bundle = dir.join("foreign.lv2");
        std::fs::create_dir_all(&bundle).unwrap();
        let ttl = |binary: &str, uri: &str| {
            format!(
                "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n@prefix doap: <http://usefulinc.com/ns/doap#> .\n\
                 <{uri}> a lv2:Plugin ; doap:name \"Probe\" ; lv2:binary <{binary}> .\n"
            )
        };
        let (foreign, native) = ("urn:kabelsalat:test:foreign", "urn:kabelsalat:test:native");
        std::fs::write(bundle.join("manifest.ttl"), ttl("foreign.so", foreign) + &ttl("native.so", native)).unwrap();
        let (machine, name) = crate::binarch::other_machine();
        std::fs::write(bundle.join("foreign.so"), crate::binarch::fake_elf(machine)).unwrap();
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), bundle.join("native.so")).unwrap();

        let _lilv = lilv_guard();
        let (listed, unloadable) = unsafe {
            let world = lilv_world_new();
            let uri = std::ffi::CString::new(format!("file://{}/", bundle.display())).unwrap();
            let node = lilv_new_uri(world, uri.as_ptr());
            lilv_world_load_bundle(world, node);
            lilv_node_free(node);
            let found = collect_plugins(world);
            lilv_world_free(world);
            found
        };
        let _ = std::fs::remove_dir_all(&dir);
        let uris: Vec<&str> = listed.iter().map(|p| p.uri.as_str()).collect();
        assert_eq!(uris, vec![native], "only the plugin that can run here is listed");
        assert_eq!(
            unloadable,
            vec![format!("foreign.so is built for {name}; this machine is {}, so it cannot be loaded", std::env::consts::ARCH)]
        );
    }

    #[test]
    fn atom_midi_events_append_within_a_block() {
        let mut buf = vec![0u8; 256];
        let (seq, midi) = (42u32, 43u32);
        init_atom_sequence(&mut buf, seq);
        assert_eq!(u32::from_le_bytes(buf[0..4].try_into().unwrap()), 8); // empty
        assert!(append_midi_event(&mut buf, midi, 0, &[0x90, 60, 100]));
        // atom.size = 8 + pad(16+3=19 → 24) = 32
        assert_eq!(u32::from_le_bytes(buf[0..4].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(buf[4..8].try_into().unwrap()), seq);
        // event at offset 16: time.frames = 0, body.size = 3, body.type = MidiEvent
        assert_eq!(i64::from_le_bytes(buf[16..24].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(buf[24..28].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(buf[28..32].try_into().unwrap()), midi);
        assert_eq!(&buf[32..35], &[0x90, 60, 100]);
        // A second note of the chord follows at offset 40 — not a reset.
        assert!(append_midi_event(&mut buf, midi, 0, &[0x90, 64, 100]));
        assert_eq!(u32::from_le_bytes(buf[0..4].try_into().unwrap()), 56);
        assert_eq!(&buf[32..35], &[0x90, 60, 100], "first note kept");
        assert_eq!(&buf[56..59], &[0x90, 64, 100]);
        // Full buffer: events are dropped, never written past the end.
        let mut small = vec![0u8; 48];
        init_atom_sequence(&mut small, seq);
        assert!(append_midi_event(&mut small, midi, 0, &[0x80, 60, 0]));
        assert!(!append_midi_event(&mut small, midi, 0, &[0x80, 61, 0]));
        assert_eq!(u32::from_le_bytes(small[0..4].try_into().unwrap()), 32);
    }

    /// #38: an atom output starts every run as an empty Chunk of full capacity.
    /// #26: the declared class decides; ports only without one.
    #[test]
    fn a_param_designation_marks_a_main_control_and_any_other_one_belongs_to_the_host() {
        let meta = |name: &str| ControlMeta { port_index: 9, symbol: "sym".into(), name: name.into(), min: 0.0, max: 2.0, default: 1.0 };
        let facts = |d: &[&str]| PortFacts { designations: d.iter().map(|s| s.to_string()).collect(), ..Default::default() };

        let gain = control_candidate(3, &meta("Gain"), &facts(&["http://lv2plug.in/ns/ext/parameters#gain"]));
        assert!(gain.designated && gain.usable);
        assert_eq!((gain.id, gain.max), (3, 2.0), "the id is the control ordinal, not the port index");

        let freewheel = control_candidate(0, &meta("Freewheel"), &facts(&["http://lv2plug.in/ns/lv2core#freeWheeling"]));
        assert!(!freewheel.designated && !freewheel.usable);

        let plain = control_candidate(1, &meta(""), &facts(&[]));
        assert!(plain.usable && !plain.designated);
        assert_eq!(plain.name, "sym", "an unnamed port goes by its symbol");

        let hidden = control_candidate(2, &meta("Internal"), &PortFacts { hidden: true, ..Default::default() });
        assert!(!hidden.usable);
    }

    #[test]
    fn instrument_class_comes_from_the_declared_types() {
        let t = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let lv2 = |c: &str| format!("http://lv2plug.in/ns/lv2core#{c}");
        let doap = "http://usefulinc.com/ns/doap#Project";
        assert_eq!(instrument_from_types(&t(&[doap, &lv2("Plugin"), &lv2("InstrumentPlugin")])), Some(true));
        assert_eq!(instrument_from_types(&t(&[doap, &lv2("Plugin"), &lv2("DelayPlugin")])), Some(false), "LSP delay takes MIDI but is an effect");
        assert_eq!(instrument_from_types(&t(&[&lv2("UtilityPlugin")])), Some(false));
        assert_eq!(instrument_from_types(&t(&[doap, &lv2("Plugin")])), None, "generic only → ports decide");
        assert_eq!(instrument_from_types(&[]), None);
    }

    #[test]
    fn atom_output_header_announces_its_capacity() {
        let mut buf = vec![0u64; ATOM_OUT_BYTES / 8];
        reset_atom_output(&mut buf, 7);
        let bytes: Vec<u8> = buf[0].to_le_bytes().to_vec();
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize, ATOM_OUT_BYTES - 8);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 7);
        assert_eq!(buf.as_ptr() as usize % 8, 0, "8-byte aligned");
    }

    /// Rule 63: lines of the document setBfree 0.8 hands out, not a retyped shape.
    #[test]
    fn midnam_programs_are_read_from_setbfrees_document() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<MIDINameDocument>
  <Author>setBfree -- Robin Gareus</Author>
  <MasterDeviceNames>
    <Model>setBfree:0xffffb414d</Model>
    <ChannelNameSet Name="Upper Manual">
      <AvailableForChannels>
        <AvailableChannel Channel="1" Available="true"/>
      </AvailableForChannels>
      <PatchBank Name="Organ Presets">
      <Patch Number="000" Name="Jazz 1 all" ProgramChange="0"/>
      <Patch Number="022" Name="8' solo" ProgramChange="22"/>
      <Patch Number="064" Name="L:Flute &amp; String" ProgramChange="64"/>
      <Patch Number="085" Name="U:Flutes 8'&amp;4'" ProgramChange="85"/>
      </PatchBank>
    </ChannelNameSet>
  </MasterDeviceNames>
</MIDINameDocument>"#;
        assert_eq!(parse_midnam_programs(xml), vec![
            (0, "Jazz 1 all".to_string()), (22, "8' solo".to_string()),
            (64, "L:Flute & String".to_string()), (85, "U:Flutes 8'&4'".to_string()),
        ]);
        assert!(parse_midnam_programs("<MIDINameDocument/>").is_empty());
        assert!(parse_midnam_programs(r#"<Patch Number="1" Name="Out of range" ProgramChange="128"/>"#).is_empty());
    }

    #[test]
    fn turtle_preset_parser_extracts_ports_and_label() {
        let ttl = r#"
@prefix lv2: <http://lv2plug.in/ns/lv2core#> .
@prefix pset: <http://lv2plug.in/ns/ext/presets#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix state: <http://lv2plug.in/ns/ext/state#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .

<>
    a pset:Preset ;
    lv2:appliesTo <urn:distrho:vitalium> ;
    rdfs:label "Test Brass" ;
    lv2:port [
        lv2:symbol "band_lower_ratio" ;
        pset:value 0.9
    ] , [
        lv2:symbol "bypass" ;
        pset:value 0.0
    ] ;
    state:state [
        <urn:juce:stateBinary> "eyJmb28iOiAiYmFyIn0="^^xsd:base64Binary
    ] .
"#;
        let parsed = parse_turtle_presets(ttl);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].label.as_deref(), Some("Test Brass"));
        assert_eq!(parsed[0].applies_to, vec!["urn:distrho:vitalium"]);
        assert_eq!(parsed[0].values.len(), 2);
        assert_eq!(parsed[0].values[0].0, "band_lower_ratio");
        assert!((parsed[0].values[0].1 - 0.9).abs() < 1e-6);
        assert_eq!(parsed[0].values[1].0, "bypass");
        assert!((parsed[0].values[1].1 - 0.0).abs() < 1e-6);
    }

    #[test]
    fn discover_presets_vitalium() {
        if !std::path::Path::new("/usr/local/lib/lv2/Vitalium-unfa.lv2").exists() {
            return;
        }
        let presets = discover_presets("urn:distrho:vitalium");
        assert!(!presets.is_empty(), "expected Vitalium-unfa presets");
        let brass = presets.iter().find(|p| p.name == "Analog Brass").expect("Analog Brass preset missing");
        assert!(!brass.uri.is_empty());
        assert!(!brass.values.is_empty());
    }

    #[test]
    fn vitalium_survives_repeated_load_and_free() {
        let _one_at_a_time = VITALIUM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Freeing the last instance used to dlclose vitalium-lv2.so, whose
        // static destructors crash; the second load then hit freed state.
        for _ in 0..5 {
            let Ok(p) = Lv2Plugin::load("urn:distrho:vitalium", 48000.0, 256) else { return };
            retire(p);
        }
        // Parked and reused, never freed (#14): five loads, one instance.
        assert!(parked_count("vitalium") >= 1);
    }

    #[test]
    fn vitalium_apply_preset_and_render_audio() {
        let _one_at_a_time = VITALIUM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut plugin) = Lv2Plugin::load("urn:distrho:vitalium", 48000.0, 256) else {
            return;
        };
        let descs = plugin.control_descs();
        assert!(!descs.is_empty(), "expected Vitalium control descs");
        assert!(descs.iter().all(|d| !d.symbol.is_empty()));

        let presets = discover_presets("urn:distrho:vitalium");
        if let Some(preset) = presets.iter().find(|p| p.name == "Analog Brass").or_else(|| presets.first()) {
            plugin.apply_preset(preset);
            let after = plugin.control_descs();
            if let Some((sym, val)) = preset.values.first() {
                if let Some(d) = after.iter().find(|d| d.symbol == *sym) {
                    assert!((d.value - *val).abs() < 1e-5, "control {sym} not updated by apply_preset");
                }
            }
        }

        plugin.note_on(60, 100);
        let input = vec![0.0f32; 256 * 2];
        let mut output = vec![0.0f32; 256 * 2];
        let mut peak = 0.0f32;
        for _ in 0..20 {
            plugin.process(&input, &mut output, 256);
            peak = peak.max(output.iter().fold(0.0f32, |m, s| m.max(s.abs())));
        }
        plugin.note_off(60);
        assert!(peak > 1e-4, "expected non-zero audio from Vitalium, got peak={peak}");
        retire(plugin);
    }

    /// Rising zero crossings per second of the left channel.
    fn pitch_hz(plugin: &mut Lv2Plugin, note: u8) -> f32 {
        let input = vec![0.0f32; 256 * 2];
        let mut output = vec![0.0f32; 256 * 2];
        plugin.note_on(note, 100);
        let mut left: Vec<f32> = Vec::new();
        for _ in 0..80 {
            plugin.process(&input, &mut output, 256);
            left.extend(output.iter().step_by(2));
        }
        plugin.note_off(note);
        for _ in 0..40 { plugin.process(&input, &mut output, 256); }
        let tail = &left[left.len() / 2..];
        let rising = tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        rising as f32 * 48000.0 / tail.len() as f32
    }

    #[test]
    fn a_restored_vital_patch_is_what_vitalium_plays() {
        let _one_at_a_time = VITALIUM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut plugin) = Lv2Plugin::load("urn:distrho:vitalium", 48000.0, 256) else { return };
        let init = pitch_hz(&mut plugin, 57);
        assert!((init - 220.0).abs() < 15.0, "init patch plays A3 at 220 Hz, measured {init}");
        let saved = plugin.saved_state("urn:juce:stateBinary").expect("save");
        let text = String::from_utf8_lossy(&saved);
        let mut patch: serde_json::Value = serde_json::from_str(text.trim_end_matches('\0')).expect("Vitalium saves JSON");
        patch["settings"]["osc_1_transpose"] = serde_json::json!(12.0);
        let patch = patch.to_string();
        plugin.restore_state(&[("urn:juce:stateBinary", "http://lv2plug.in/ns/ext/atom#Chunk", patch.as_bytes())]).expect("restore");
        let up = pitch_hz(&mut plugin, 57);
        assert!((up - 440.0).abs() < 30.0, "the patch's +12 transpose plays A4 at 440 Hz, measured {up}");
        retire(plugin);
    }

    #[test]
    fn a_reused_vitalium_plays_the_init_patch_not_the_last_units() {
        let _one_at_a_time = VITALIUM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut plugin) = Lv2Plugin::load("urn:distrho:vitalium", 48000.0, 256) else { return };
        let saved = plugin.saved_state("urn:juce:stateBinary").expect("save");
        let text = String::from_utf8_lossy(&saved);
        let mut patch: serde_json::Value = serde_json::from_str(text.trim_end_matches('\0')).expect("Vitalium saves JSON");
        patch["settings"]["osc_1_transpose"] = serde_json::json!(12.0);
        let patch = patch.to_string();
        plugin.restore_state(&[("urn:juce:stateBinary", "http://lv2plug.in/ns/ext/atom#Chunk", patch.as_bytes())]).expect("restore");
        let up = pitch_hz(&mut plugin, 57);
        assert!((up - 440.0).abs() < 30.0, "the unit's patch plays A4 at 440 Hz, measured {up}");
        // The unit goes while a key is held: its note-off never runs.
        let (input, mut output) = (vec![0.0f32; 512], vec![0.0f32; 512]);
        plugin.note_on(64, 100);
        for _ in 0..20 { plugin.process(&input, &mut output, 256); }
        assert!(output.iter().any(|s| s.abs() > 1e-4), "the held note sounds");
        retire(plugin);
        // Whichever parked instance the next unit gets, it is silent and
        // plays the init patch: take them all (other tests park theirs too).
        let mut taken = Vec::new();
        for _ in 0..parked_count("vitalium") {
            let mut next = Lv2Plugin::load("urn:distrho:vitalium", 48000.0, 256).expect("reload");
            let mut peak = 0.0f32;
            for _ in 0..20 {
                next.process(&input, &mut output, 256);
                peak = output.iter().fold(peak, |m, s| m.max(s.abs()));
            }
            assert!(peak < 1e-4, "a reused instance starts silent, peak {peak}");
            let hz = pitch_hz(&mut next, 57);
            assert!((hz - 220.0).abs() < 15.0, "a reused instance plays the init patch, A3 at 220 Hz, measured {hz}");
            taken.push(next);
        }
        assert!(!taken.is_empty(), "the retired instance was parked");
        for p in taken { retire(p); }
    }

    #[test]
    fn reused_vitalium_starts_fresh_and_still_plays() {
        let _one_at_a_time = VITALIUM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut first) = Lv2Plugin::load("urn:distrho:vitalium", 48000.0, 256) else { return };
        let d = first.control_descs().into_iter().find(|d| d.max > d.min).expect("a control");
        first.set_control_normalized(d.index, if d.default == d.max { 0.0 } else { 1.0 });
        retire(first);
        let before = parked_count("vitalium");
        let mut again = Lv2Plugin::load("urn:distrho:vitalium", 48000.0, 256).expect("reload");
        assert_eq!(parked_count("vitalium"), before - 1, "the parked instance was reused, not a new one built");
        let now = again.control_descs().into_iter().find(|c| c.index == d.index).unwrap();
        assert!((now.value - d.default).abs() < 1e-6, "controls back at their defaults: {} vs {}", now.value, d.default);
        again.note_on(60, 100);
        let (input, mut output, mut peak) = (vec![0.0f32; 512], vec![0.0f32; 512], 0.0f32);
        for _ in 0..20 {
            again.process(&input, &mut output, 256);
            peak = peak.max(output.iter().fold(0.0f32, |m, s| m.max(s.abs())));
        }
        assert!(peak > 1e-4, "a reused instance still plays: peak={peak}");
        retire(again);
    }

    #[test]
    fn a_stereo_effect_hears_left_and_right_apart() {
        // Carla's stereo Audio Gain passes each channel through on its own:
        // a tone on the left only must leave the right output silent. Every
        // input read the left channel before. Skips where Carla is missing.
        let Ok(mut gain) = Lv2Plugin::load("http://kxstudio.sf.net/carla/plugins/audiogain_s", 48000.0, 256) else { return };
        let block = 256usize;
        let mut inp = vec![0.0f32; block * 2];
        let mut out = vec![0.0f32; block * 2];
        let (mut left, mut right) = (0.0f32, 0.0f32);
        for b in 0..20 {
            for i in 0..block {
                inp[i * 2] = (2.0 * std::f32::consts::PI * 440.0 * ((b * block + i) as f32 / 48000.0)).sin() * 0.5;
            }
            gain.process(&inp, &mut out, block);
            left = out.iter().step_by(2).fold(left, |m, s| m.max(s.abs()));
            right = out.iter().skip(1).step_by(2).fold(right, |m, s| m.max(s.abs()));
        }
        retire(gain);
        assert!(left > 0.1, "the left tone comes through: peak {left}");
        assert!(right < 1e-4, "the right output stays silent: peak {right}");
    }

    #[test]
    fn guitarix_amps_process_from_the_first_block() {
        // Guitarix's amps declare an `lv2:enabled` port named BYPASS with
        // default 1 (bypassed). The host must enable such a plugin on
        // instantiation: a unit the player adds starts processing (the
        // Guitar rig would pass audio untouched otherwise). Probes the real
        // plugin when the Guitarix card is installed, skips in CI.
        let _one_at_a_time = VITALIUM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut amp) = Lv2Plugin::load("http://guitarix.sourceforge.net/plugins/gx_amp#GUITARIX", 48000.0, 512) else { return };

        fn harmonics_over_fundamental(amp: &mut Lv2Plugin, bypass: Option<f32>) -> f32 {
            let block = 512usize;
            let mut inp = vec![0.0f32; block * 2];
            let mut out = vec![0.0f32; block * 2];
            let mut l = Vec::new();
            for b in 0..(48000 / block) {
                for i in 0..block {
                    let s = (2.0 * std::f32::consts::PI * 220.0 * ((b * block + i) as f32 / 48000.0)).sin() * 0.45;
                    inp[i * 2] = s;
                    inp[i * 2 + 1] = s;
                }
                amp.process(&inp, &mut out, block);
                if b > 20 {
                    l.extend(out.iter().step_by(2).copied());
                }
            }
            let g = |x: &[f32], f: f32| {
                let k = 2.0 * std::f32::consts::PI * f / 48000.0;
                let (mut s1, mut s2) = (0.0f32, 0.0f32);
                for &v in x {
                    let s0 = v + 2.0 * k.cos() * s1 - s2;
                    s2 = s1;
                    s1 = s0;
                }
                (s1 * s1 + s2 * s2 - 2.0 * k.cos() * s1 * s2) / (x.len().max(1) as f32).powi(2)
            };
            let f0 = g(&l, 220.0);
            if f0 <= 1e-12 {
                return 0.0;
            }
            (g(&l, 440.0) + g(&l, 660.0) + g(&l, 880.0)) / f0
        }

        let by_desc = amp.control_descs().into_iter().find(|d| d.symbol == "BYPASS");
        let Some(desc) = by_desc else {
            // No enabled port: the amp crunches as it declares.
            let plain = harmonics_over_fundamental(&mut amp, None);
            assert!(plain > 0.02, "the amp transforms its input (harmonics {plain:.4})");
            retire(amp);
            return;
        };
        // The amp as the bundle ships it: enabled (per the LV2 `enabled`
        // designation, 1 = processing) but nearly clean at its defaults.
        let as_shipped = harmonics_over_fundamental(&mut amp, None);
        println!("guitarix amp as the bundle ships it (BYPASS={}): harmonics {as_shipped:.4}", desc.value);
        assert!(as_shipped > 0.0, "the enabled port must not mute the amp: {as_shipped:.4}");
        // The Guitar rig drives its amp: "Drive" (the tube stage's gain)
        // is the one control that turns the modelled clean channel into a
        // crunch — the template sets it to its maximum.
        let ctl = |p: &Lv2Plugin, sym: &str| p.control_descs().into_iter().find(|d| d.symbol == sym).expect(sym);
        let (drive, pregain, distortion, highgain) = (
            ctl(&amp, "Drive"), ctl(&amp, "PreGain"), ctl(&amp, "Distortion"), ctl(&amp, "HIGHGAIN"),
        );
        for (sym, idx, v) in [
            ("Drive", drive.index, 1.0),
            ("Distortion", distortion.index, 0.8),
            ("HIGHGAIN", highgain.index, 1.0),
            ("PreGain", pregain.index, 0.8),
        ] {
            amp.set_control_normalized(idx, v);
            println!("guitarix amp with {sym}={v}: harmonics {:.4}", harmonics_over_fundamental(&mut amp, None));
        }
        // The template's amp: everything at the plugin's declared defaults
        // (normalized: PreGain 0 dB = 0.5, Distortion 20 = ~0.19) except Drive.
        for (idx, v) in [
            (drive.index, 1.0),
            (pregain.index, 0.5),
            (distortion.index, (20.0f32 - 1.0) / 99.0),
            (highgain.index, 0.0),
        ] {
            amp.set_control_normalized(idx, v);
        }
        let driven = harmonics_over_fundamental(&mut amp, None);
        println!("guitarix amp at the template's setting (Drive max, rest default): harmonics {driven:.4}");
        assert!(
            driven > as_shipped * 2.0 + 0.02,
            "the rig's amp setting must transform the input: as-shipped {as_shipped:.4} vs driven {driven:.4}"
        );
        retire(amp);
    }

    // -- LV2 worker plumbing -------------------------------------------------

    #[derive(Default)]
    struct TestInstanceState {
        work_data: std::sync::Mutex<Vec<u8>>,
        response_data: std::sync::Mutex<Vec<u8>>,
        end_run_count: std::sync::atomic::AtomicU32,
    }

    extern "C" fn fake_work(
        instance: Lv2Handle,
        respond: Lv2WorkerRespondFn,
        handle: Lv2WorkerRespondHandle,
        size: u32,
        data: *const c_void,
    ) -> u32 {
        unsafe {
            let st = &*(instance as *const TestInstanceState);
            if size > 0 && !data.is_null() {
                *st.work_data.lock().unwrap() = std::slice::from_raw_parts(data as *const u8, size as usize).to_vec();
            }
            respond(handle, size, data);
        }
        WORKER_SUCCESS
    }

    extern "C" fn fake_work_response(instance: Lv2Handle, size: u32, body: *const c_void) -> u32 {
        unsafe {
            let st = &*(instance as *const TestInstanceState);
            if size > 0 && !body.is_null() {
                *st.response_data.lock().unwrap() = std::slice::from_raw_parts(body as *const u8, size as usize).to_vec();
            }
        }
        WORKER_SUCCESS
    }

    extern "C" fn fake_end_run(instance: Lv2Handle) -> u32 {
        unsafe {
            let st = &*(instance as *const TestInstanceState);
            st.end_run_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        WORKER_SUCCESS
    }

    #[test]
    fn worker_ring_roundtrips_schedule_work_and_respond() {
        let state = Box::new(TestInstanceState::default());
        let instance = &*state as *const TestInstanceState as Lv2Handle;

        let in_flight = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut shared = Box::new(WorkerShared {
            req: None,
            thread: std::thread::current(),
            in_flight: std::sync::Arc::clone(&in_flight),
        });
        let shared_ptr = &mut *shared as *mut WorkerShared as *mut c_void;
        let iface = Lv2WorkerInterface { work: fake_work, work_response: fake_work_response, end_run: Some(fake_end_run) };

        let (req_tx, req_rx) = rtrb::RingBuffer::<WorkerMsg>::new(WORKER_RING_CAP);
        let (resp_tx, resp_rx) = rtrb::RingBuffer::<WorkerMsg>::new(WORKER_RING_CAP);
        let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shutdown2 = std::sync::Arc::clone(&shutdown);
        let ctx = WorkerCtx {
            iface,
            instance,
            in_flight: std::sync::Arc::clone(&in_flight),
        };
        let join = std::thread::spawn(move || worker_loop(req_rx, resp_tx, ctx, shutdown2));
        shared.req = Some(req_tx);
        shared.thread = join.thread().clone();
        let mut worker = Lv2Worker {
            iface,
            instance,
            resp_rx,
            in_flight,
            join: Some(join),
            shutdown,
        };

        // Audio thread: schedule a request through the feature callback.
        let payload = [0x90u8, 60, 100, 0x42];
        assert_eq!(schedule_work_cb(shared_ptr, payload.len() as u32, payload.as_ptr() as *const c_void), WORKER_SUCCESS);

        // Wait for the worker to run work() and deliver its response.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while worker.resp_rx.slots() == 0 {
            assert!(std::time::Instant::now() < deadline, "worker never responded");
            std::thread::yield_now();
        }
        assert_eq!(state.work_data.lock().unwrap().as_slice(), &payload, "work() got the scheduled data");

        // Audio thread: drain the response -> work_response() sees the data.
        worker.drain_responses();
        assert_eq!(state.response_data.lock().unwrap().as_slice(), &payload, "work_response() got the response");

        // end_run() must be callable after every run cycle.
        worker.end_run();
        assert_eq!(state.end_run_count.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Clean shutdown: flag + wake + join.
        worker.shutdown.store(true, std::sync::atomic::Ordering::Relaxed);
        shared.thread.unpark();
        let _ = worker.join.take().unwrap().join();
    }

    #[test]
    fn setbfree_plays_a_note() {
        let uri = "http://gareus.org/oss/lv2/b_synth";
        // Skip cleanly when the organ is not installed (not a failure).
        if !discover().iter().any(|p| p.uri == uri) {
            return;
        }
        let mut plugin = Lv2Plugin::load(uri, 48000.0, 256).expect("setBfree is installed but failed to load");
        assert!(plugin.is_instrument(), "setBfree must classify as an instrument");
        plugin.note_on(60, 100);
        let input = vec![0.0f32; 256 * 2];
        let mut output = vec![0.0f32; 256 * 2];
        let mut peak = 0.0f32;
        for _ in 0..120 {
            plugin.process(&input, &mut output, 256);
            peak = peak.max(output.iter().fold(0.0f32, |m, s| m.max(s.abs())));
        }
        plugin.note_off(60);
        retire(plugin);
        eprintln!("setbfree note peak: {peak:.4}");
        assert!(peak > 1e-3, "setBfree produced no audio while a key was held: peak={peak}");
    }

    #[test]
    fn setbfree_clear_last_midi_event_resets_baseline_and_records_subsequent_events() {
        let uri = "http://gareus.org/oss/lv2/b_synth";
        if !discover().iter().any(|p| p.uri == uri) {
            return;
        }
        let mut plugin = Lv2Plugin::load(uri, 48000.0, 256).expect("setBfree is installed but failed to load");
        plugin.control_change(91, 25);
        assert_eq!(plugin.last_midi_event(), Some([0xB0, 91, 25]));
        plugin.clear_last_midi_event();
        assert_eq!(plugin.last_midi_event(), None);

        plugin.program_change(0);
        assert_eq!(plugin.last_midi_event(), Some([0xC0, 0, 0]));
        plugin.clear_last_midi_event();
        assert_eq!(plugin.last_midi_event(), None);

        plugin.note_on(60, 100);
        assert_eq!(plugin.last_midi_event(), Some([0x90, 60, 100]));
        plugin.clear_last_midi_event();
        assert_eq!(plugin.last_midi_event(), None);

        plugin.control_change(91, 25);
        assert_eq!(plugin.last_midi_event(), Some([0xB0, 91, 25]));
        retire(plugin);
    }

    #[test]
    fn primary_lv2_class_picks_most_specific_core_class() {
        let mk = |names: &[&str]| -> Vec<String> {
            names.iter().map(|n| format!("http://lv2plug.in/ns/lv2core#{n}")).collect()
        };
        assert_eq!(primary_lv2_class(&mk(&["Plugin", "DelayPlugin", "SimulatorPlugin", "ReverbPlugin"])), "ReverbPlugin");
        assert_eq!(primary_lv2_class(&mk(&["Plugin", "DynamicsPlugin", "CompressorPlugin"])), "CompressorPlugin");
        assert_eq!(primary_lv2_class(&mk(&["Plugin", "FilterPlugin", "EQPlugin", "ParaEQPlugin"])), "ParaEQPlugin");
        assert_eq!(primary_lv2_class(&mk(&["Plugin", "UtilityPlugin", "AnalyserPlugin"])), "AnalyserPlugin");
        assert_eq!(primary_lv2_class(&mk(&["Plugin", "GeneratorPlugin", "InstrumentPlugin"])), "InstrumentPlugin");
        assert_eq!(primary_lv2_class(&mk(&["Plugin"])), "");
    }

    #[test]
    fn lv2_control_info_format_and_parse_units_and_scale_points() {
        let filter_mode = Lv2ControlInfo {
            index: 0,
            port_index: 2,
            symbol: "mode".into(),
            name: "Filter Mode".into(),
            min: 0.0,
            max: 2.0,
            default: 0.0,
            unit: String::new(),
            toggled: false,
            integer: true,
            logarithmic: false,
            enumeration: true,
            scale_points: vec![
                Lv2ScalePoint { label: "Lowpass".into(), value: 0.0 },
                Lv2ScalePoint { label: "Bandpass".into(), value: 1.0 },
                Lv2ScalePoint { label: "Highpass".into(), value: 2.0 },
            ],
        };
        assert_eq!(format_lv2_control_value(&filter_mode, 1.0), "Bandpass");
        assert_eq!(parse_lv2_control_text(&filter_mode, "highpass"), Some(2.0));
        assert_eq!(parse_lv2_control_text(&filter_mode, "band"), Some(1.0));

        let cutoff = Lv2ControlInfo {
            index: 1,
            port_index: 3,
            symbol: "cutoff".into(),
            name: "Cutoff".into(),
            min: 20.0,
            max: 20000.0,
            default: 1000.0,
            unit: "Hz".into(),
            toggled: false,
            integer: false,
            logarithmic: true,
            enumeration: false,
            scale_points: Vec::new(),
        };
        assert_eq!(format_lv2_control_value(&cutoff, 1200.0), "1200.0 Hz");
        assert_eq!(parse_lv2_control_text(&cutoff, "2.5 kHz"), Some(2500.0));
        let norm = lv2_native_to_norm(&cutoff, 2500.0);
        assert!((lv2_norm_to_native(&cutoff, norm) - 2500.0).abs() < 1e-2);

        let bypass = Lv2ControlInfo {
            index: 2,
            port_index: 4,
            symbol: "enabled".into(),
            name: "Enabled".into(),
            min: 0.0,
            max: 1.0,
            default: 1.0,
            unit: String::new(),
            toggled: true,
            integer: false,
            logarithmic: false,
            enumeration: false,
            scale_points: Vec::new(),
        };
        assert_eq!(format_lv2_control_value(&bypass, 1.0), "On");
        assert_eq!(format_lv2_control_value(&bypass, 0.0), "Off");
        assert_eq!(parse_lv2_control_text(&bypass, "off"), Some(0.0));
        assert_eq!(parse_lv2_control_text(&bypass, "on"), Some(1.0));
    }

    #[test]
    fn bridge_uis_and_unsupported_required_features_are_filtered() {
        assert!(is_bridge_ui("urn:test:ui", "/usr/lib/lv2/foo.lv2/", "/usr/lib/lv2/lv2-gtk-ui-bridge.so"));
        assert!(is_bridge_ui("urn:test:ui", "/tmp/lv2_gtk2_ui_bridge.lv2/", "/tmp/ui.so"));
        assert!(!is_bridge_ui("urn:test:ui", "/tmp/real.lv2/", "/tmp/real_x11.so"));

        let dir = std::env::temp_dir().join(format!("kabelsalat-lv2-ui-filter-{}", std::process::id()));
        let bundle = dir.join("filter.lv2");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&bundle).unwrap();
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), bundle.join("dsp.so")).unwrap();
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), bundle.join("lv2-gtk-ui-bridge.so")).unwrap();
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), bundle.join("real_ui.so")).unwrap();

        let p_only_bad = "urn:kabelsalat:test:ui-filter:only-bad";
        let p_mixed = "urn:kabelsalat:test:ui-filter:mixed";
        let bridge_ui = "urn:kabelsalat:test:ui:bridge";
        let unsupported_ui = "urn:kabelsalat:test:ui:unsupported";
        let good_ui = "urn:kabelsalat:test:ui:good";

        std::fs::write(
            bundle.join("manifest.ttl"),
            format!(
                "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
                 @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
                 @prefix ui: <http://lv2plug.in/ns/extensions/ui#> .\n\
                 <{p_only_bad}> a lv2:Plugin ; lv2:binary <dsp.so> ; rdfs:seeAlso <plugin.ttl> .\n\
                 <{p_mixed}> a lv2:Plugin ; lv2:binary <dsp.so> ; rdfs:seeAlso <plugin.ttl> .\n\
                 <{bridge_ui}> a ui:X11UI ; ui:binary <lv2-gtk-ui-bridge.so> .\n\
                 <{unsupported_ui}> a ui:X11UI ; ui:binary <real_ui.so> .\n\
                 <{good_ui}> a ui:X11UI ; ui:binary <real_ui.so> .\n"
            ),
        )
        .unwrap();
        std::fs::write(
            bundle.join("plugin.ttl"),
            format!(
                "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
                 @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
                 @prefix ui: <http://lv2plug.in/ns/extensions/ui#> .\n\
                 <{p_only_bad}> a lv2:Plugin ; doap:name \"Only Bad\" ;\n\
                     ui:ui <{bridge_ui}>, <{unsupported_ui}> .\n\
                 <{p_mixed}> a lv2:Plugin ; doap:name \"Mixed\" ;\n\
                     ui:ui <{bridge_ui}>, <{unsupported_ui}>, <{good_ui}> .\n\
                 <{unsupported_ui}> ui:requiredFeature <http://example.org/lv2#unsupportedUiFeature> .\n\
                 <{good_ui}> ui:requiredFeature <http://lv2plug.in/ns/ext/urid#map>, <http://lv2plug.in/ns/extensions/ui#parent> .\n"
            ),
        )
        .unwrap();

        let _st = lilv_guard();
        let (only_bad_res, mixed_res, plugins) = unsafe {
            let world = lilv_world_new();
            let c = bundle_cstring(&bundle).unwrap();
            let n = lilv_new_file_uri(world, std::ptr::null(), c.as_ptr());
            lilv_world_load_bundle(world, n);
            lilv_node_free(n);
            let bad = find_plugin(world, p_only_bad);
            let mix = find_plugin(world, p_mixed);
            let r_bad = inspect_plugin_ui(world, bad);
            let r_mix = inspect_plugin_ui(world, mix);
            let (plugins, _) = collect_plugins(world);
            lilv_world_free(world);
            (r_bad, r_mix, plugins)
        };
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(only_bad_res, None, "bridge & unsupported UIs must be rejected");
        assert_eq!(mixed_res.as_ref().map(|u| u.ui_uri.as_str()), Some(good_ui));
        assert!(!plugins.iter().find(|p| p.uri == p_only_bad).unwrap().has_ui);
        assert!(plugins.iter().find(|p| p.uri == p_mixed).unwrap().has_ui);
    }

    #[test]
    fn scan_cache_hits_and_invalidates_on_bundle_change() {
        // The cache key includes the process-wide extra bundle list. Other
        // tests register and remove fixtures between these three scans, so
        // give this test a private registry and an empty LV2 search path.
        const CHILD_DIR: &str = "KABELSALAT_TEST_LV2_CACHE_DIR";
        let Some(dir) = std::env::var_os(CHILD_DIR) else {
            let dir =
                std::env::temp_dir().join(format!("kabelsalat-lv2-cache-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let empty = dir.join("empty");
            std::fs::create_dir_all(&empty).unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env(CHILD_DIR, &dir)
                .env("HOME", &dir)
                .env("LV2_PATH", &empty)
                .output()
                .unwrap();
            // An unmatched --exact filter also exits successfully.
            let scanned = dir.join("lv2-scan.json").is_file();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(
                child.status.success() && scanned,
                "isolated LV2 cache test did not complete ({})\n{}\n{}",
                child.status,
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr),
            );
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let bundle = dir.join("cached.lv2");
        let cache_file = dir.join("lv2-scan.json");
        std::fs::create_dir_all(&bundle).unwrap();
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), bundle.join("cached.so")).unwrap();

        let uri = "urn:kabelsalat:test:scan-cache";
        let manifest = format!(
            "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
             @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
             <{uri}> a lv2:Plugin ; doap:name \"Real Name\" ; lv2:binary <cached.so> .\n"
        );
        std::fs::write(bundle.join("manifest.ttl"), &manifest).unwrap();
        add_bundle(&bundle);

        let (first, _) = discover_with_unloadable_cache_path(Some(&cache_file), true);
        assert!(cache_file.is_file(), "scan cache JSON should be written");
        assert_eq!(first.iter().find(|p| p.uri == uri).unwrap().name, "Real Name");
        assert!(bundle_path_for_uri(uri).is_some(), "bundle_path_for_uri must be populated");

        // Mutate the cached JSON in place so we can prove cache hits skip lilv.
        let mut cached: Lv2ScanCache = serde_json::from_slice(&std::fs::read(&cache_file).unwrap()).unwrap();
        cached.plugins.iter_mut().find(|p| p.uri == uri).unwrap().name = "From Cache".into();
        std::fs::write(&cache_file, serde_json::to_vec(&cached).unwrap()).unwrap();

        let (hit, _) = discover_with_unloadable_cache_path(Some(&cache_file), false);
        assert_eq!(hit.iter().find(|p| p.uri == uri).unwrap().name, "From Cache");

        // Touch manifest.ttl with a newer mtime -> cache invalidates -> rescans disk.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(
            bundle.join("manifest.ttl"),
            manifest.replace("Real Name", "Updated Name"),
        )
        .unwrap();

        let (miss, _) = discover_with_unloadable_cache_path(Some(&cache_file), false);
        assert_eq!(miss.iter().find(|p| p.uri == uri).unwrap().name, "Updated Name");

        remove_bundle(&bundle);
    }

    #[test]
    fn dsp_load_provides_options_unmap_resize_port_multi_atom_and_rejects_unsupported_required() {
        let (dir, uri) = ui::build_fixture_bundle("dsp-compliance").unwrap();
        let mut plugin = Lv2Plugin::load_with_bundle(
            &uri,
            48000.0,
            256,
            Some(dir.to_string_lossy().as_ref()),
            LoadPurpose::Rack,
        )
        .unwrap();

        #[repr(C)]
        struct FixtureExt {
            magic: extern "C" fn(Lv2Handle) -> u32,
            feature_flags: extern "C" fn(Lv2Handle) -> u32,
            atom_out_cap: extern "C" fn(Lv2Handle) -> u32,
        }
        let ext = unsafe {
            let ext_fn = (*plugin.raw_descriptor()).extension_data.expect("fixture extension_data");
            let p = ext_fn(c"urn:kabelsalat:fixture:ext".as_ptr());
            assert!(!p.is_null(), "fixture ext missing");
            &*(p as *const FixtureExt)
        };
        assert_eq!((ext.magic)(plugin.raw_handle()), 0x4B53_4C54);
        let flags = (ext.feature_flags)(plugin.raw_handle());
        assert_eq!(
            flags & 0x7f,
            0x7f,
            "expected all 7 DSP features (urid#map/unmap, options, boundedBlockLength, state mapPath/makePath/freePath), got {flags:#b}"
        );

        let urid_ping = plugin.shared_urid_map().map_str("urn:kabelsalat:fixture:ping");
        let urid_pong = plugin.shared_urid_map().map_str("urn:kabelsalat:fixture:pong");
        let mut ping_atom = Vec::new();
        ping_atom.extend_from_slice(&4u32.to_le_bytes());
        ping_atom.extend_from_slice(&urid_ping.to_le_bytes());
        ping_atom.extend_from_slice(&42u32.to_le_bytes());
        assert!(plugin.push_atom_in_raw(6, &ping_atom));

        let inp = vec![0.5f32; 256 * 2];
        let mut out = vec![0.0f32; 256 * 2];
        plugin.process(&inp, &mut out, 256);

        let out_cap = (ext.atom_out_cap)(plugin.raw_handle());
        assert!(out_cap >= 16384 - 8, "rsz:minimumSize 16384 not honored (cap={out_cap})");
        let mut outs = Vec::new();
        plugin.drain_atom_outs(&mut outs);
        assert!(
            outs.iter().any(|(port, bytes)| *port == 7
                && bytes.len() >= 12
                && u32::from_le_bytes(bytes[4..8].try_into().unwrap()) == urid_pong),
            "expected pong atom on port 7, got {outs:?}"
        );
        let mut ctrl_outs = Vec::new();
        plugin.copy_control_outputs(&mut ctrl_outs);
        assert!(ctrl_outs.iter().any(|&(p, v)| p == 5 && v > 0.1), "meter control output missing: {ctrl_outs:?}");

        drop(plugin);
        remove_bundle(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        // Verify plugins declaring an unsupported lv2:requiredFeature fail before instantiate.
        let bad_dir = std::env::temp_dir().join(format!("kabelsalat-lv2-reqfeat-{}", std::process::id()));
        let bad_bundle = bad_dir.join("reqfeat.lv2");
        let _ = std::fs::remove_dir_all(&bad_dir);
        std::fs::create_dir_all(&bad_bundle).unwrap();
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), bad_bundle.join("reqfeat.so")).unwrap();
        let bad_uri = "urn:kabelsalat:test:unsupported-required";
        std::fs::write(
            bad_bundle.join("manifest.ttl"),
            format!(
                "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
                 @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
                 <{bad_uri}> a lv2:Plugin ; doap:name \"Unsupported Required\" ;\n\
                     lv2:requiredFeature <http://example.org/lv2#missingHostFeature> ;\n\
                     lv2:binary <reqfeat.so> .\n"
            ),
        )
        .unwrap();
        add_bundle(&bad_bundle);
        let err = match Lv2Plugin::load(bad_uri, 48000.0, 256) {
            Ok(_) => panic!("plugin with unsupported requiredFeature must fail"),
            Err(e) => format!("{e:#}"),
        };
        remove_bundle(&bad_bundle);
        let _ = std::fs::remove_dir_all(&bad_dir);
        assert!(err.contains("unsupported LV2 feature"), "unexpected error: {err}");
    }

    #[test]
    fn save_and_restore_full_preset_bundle_preserves_controls_and_state() {
        let (dir, uri) = ui::build_fixture_bundle("full-preset").unwrap();
        let preset_root = std::env::temp_dir().join(format!("kabelsalat-lv2-preset-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&preset_root);

        let mut p1 = Lv2Plugin::load(&uri, 48000.0, 256).unwrap();
        p1.set_control_native(0, 1.4);
        let bias: f32 = 0.25;
        p1.restore_state(&[(
            "urn:kabelsalat:fixture:state_bias",
            "http://lv2plug.in/ns/ext/atom#Chunk",
            &bias.to_le_bytes(),
        )])
        .unwrap();
        let saved = p1.save_preset_bundle_to(&preset_root, "Warm Fixture").unwrap();
        assert!(saved.has_state && saved.file_path.is_some(), "saved preset metadata incomplete: {saved:?}");

        let bundle_dirs: Vec<std::path::PathBuf> = std::fs::read_dir(&preset_root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        let discovered = discover_presets_in_bundles(&uri, &bundle_dirs);
        let found = discovered
            .into_iter()
            .find(|p| p.name == "Warm Fixture")
            .expect("saved preset bundle not discovered");
        assert!(found.has_state, "discovered preset must detect state:state");

        let mut p2 = Lv2Plugin::load(&uri, 48000.0, 256).unwrap();
        let inp = vec![1.0f32; 256 * 2];
        let mut out = vec![0.0f32; 256 * 2];
        p2.process(&inp, &mut out, 256);
        assert!((out[0] - 1.0).abs() < 1e-4, "fresh instance should output 1.0, got {}", out[0]);

        p2.apply_preset_full(&found).unwrap();
        p2.process(&inp, &mut out, 256);
        // 1.4 gain * 0.25 state_bias = 0.35
        assert!(
            (out[0] - 0.35).abs() < 1e-3,
            "full preset restore should combine gain=1.4 and bias=0.25 -> 0.35, got {}",
            out[0]
        );

        drop(p1);
        drop(p2);
        remove_bundle(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&preset_root);
    }
}

/// Instrument-detection self-test: load LV2 instruments and confirm atom-port
/// classification (is_instrument) and MIDI write path.
pub fn instrument_test() -> anyhow::Result<()> {
    let candidates = ["multisampler_x12", "multisampler", "oscillator", "synth"];
    let mut found = 0;
    let mut sounding = 0;
    for c in candidates {
        match Lv2Plugin::load(c, 48000.0, 256) {
            Ok(mut p) => {
                let is_inst = p.is_instrument();
                // Probe MIDI→audio: send a note and measure output.
                let mut peak = 0.0f32;
                if is_inst {
                    p.note_on(60, 100);
                    let input = vec![0.0f32; 256 * 2];
                    let mut output = vec![0.0f32; 256 * 2];
                    for _ in 0..20 {
                        p.process(&input, &mut output, 256);
                        peak = peak.max(output.iter().fold(0.0f32, |m, s| m.max(s.abs())));
                    }
                    p.note_off(60);
                }
                println!(
                    "  {} — instrument={} controls={} atom={} note_peak={:.4}",
                    p.uri(),
                    is_inst,
                    p.control_count(),
                    !p.atom_in.is_empty(),
                    peak
                );
                if is_inst {
                    found += 1;
                    if peak > 1e-4 {
                        sounding += 1;
                    }
                }
            }
            Err(_) => continue,
        }
    }
    anyhow::ensure!(found > 0, "no LV2 instrument detected among candidates");
    println!("lv2-instrument-test: OK — {found} instrument(s) detected, {sounding} produced audio from a MIDI note");
    Ok(())
}

#[cfg(test)]
mod unit_resolution_tests {
    use super::*;

    #[test]
    fn lv2_blank_node_units_resolve_to_symbol_or_label() {
        let dir = std::env::temp_dir().join(format!(
            "kabelsalat-lv2-unit-test-{}.lv2",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let plugin_uri = "http://example.org/kabelsalat/blank_unit_test";
        std::fs::write(
            dir.join("manifest.ttl"),
            format!(
                "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
                 @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
                 <{plugin_uri}> a lv2:Plugin ;\n\
                     rdfs:seeAlso <plugin.ttl> .\n"
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("plugin.ttl"),
            format!(
                "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
                 @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
                 @prefix units: <http://lv2plug.in/ns/extensions/units#> .\n\
                 <{plugin_uri}> a lv2:Plugin ;\n\
                     lv2:port [\n\
                         a lv2:InputPort, lv2:ControlPort ;\n\
                         lv2:index 0 ;\n\
                         lv2:symbol \"gain\" ;\n\
                         lv2:name \"Input gain\" ;\n\
                         lv2:default 1.0 ;\n\
                         lv2:minimum 0.0 ;\n\
                         lv2:maximum 10.0 ;\n\
                         units:unit [\n\
                             a units:Unit ;\n\
                             rdfs:label \"gain\" ;\n\
                             units:symbol \"G\" ;\n\
                         ] ;\n\
                     ] , [\n\
                         a lv2:InputPort, lv2:ControlPort ;\n\
                         lv2:index 1 ;\n\
                         lv2:symbol \"steps\" ;\n\
                         lv2:name \"Steps\" ;\n\
                         lv2:default 1.0 ;\n\
                         lv2:minimum 1.0 ;\n\
                         lv2:maximum 8.0 ;\n\
                         units:unit [\n\
                             a units:Unit ;\n\
                             rdfs:label \"steps\" ;\n\
                         ] ;\n\
                     ] , [\n\
                         a lv2:InputPort, lv2:ControlPort ;\n\
                         lv2:index 2 ;\n\
                         lv2:symbol \"lookahead\" ;\n\
                         lv2:name \"Lookahead\" ;\n\
                         lv2:default 0.0 ;\n\
                         lv2:minimum 0.0 ;\n\
                         lv2:maximum 20.0 ;\n\
                         units:unit units:ms ;\n\
                     ] .\n"
            ),
        )
        .unwrap();

        let _lilv = lilv_guard();
        let infos = unsafe {
            let world = lilv_world_new();
            assert!(!world.is_null());
            let mut path_str = dir.to_string_lossy().into_owned();
            if !path_str.ends_with('/') {
                path_str.push('/');
            }
            let c_path = std::ffi::CString::new(path_str).unwrap();
            let bundle_uri = lilv_new_file_uri(world, std::ptr::null(), c_path.as_ptr());
            lilv_world_load_bundle(world, bundle_uri);
            lilv_node_free(bundle_uri);
            let plugin = find_plugin(world, plugin_uri);
            assert!(!plugin.is_null(), "test LV2 bundle did not load");
            let infos = read_control_infos(world, plugin);
            lilv_world_free(world);
            infos
        };

        let _ = std::fs::remove_dir_all(&dir);
        let by_sym = |s: &str| infos.iter().find(|i| i.symbol == s).unwrap().unit.clone();
        assert_eq!(by_sym("gain"), "G");
        assert_eq!(by_sym("steps"), "steps");
        assert_eq!(by_sym("lookahead"), "ms");
    }
}
