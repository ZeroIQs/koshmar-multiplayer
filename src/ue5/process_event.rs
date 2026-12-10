use crate::log;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use windows_sys::Win32::System::Memory::{
    VirtualAlloc, VirtualProtect, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

pub type ProcessEventFn = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);

const PROCESS_EVENT_RVA: usize = 0x0160_fde0;
const EXPECTED_PROLOGUE: [u8; 19] = [
    0x40, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57,
    0x48, 0x81, 0xEC, 0x00, 0x01, 0x00, 0x00,
];

static ORIG_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static GAME_THREAD_ID: AtomicUsize = AtomicUsize::new(0);
static IN_TICK: AtomicBool = AtomicBool::new(false);
static REPLAYING: AtomicBool = AtomicBool::new(false);
static TICK_CALLBACK: AtomicUsize = AtomicUsize::new(0);
static EVENT_OBSERVER: AtomicUsize = AtomicUsize::new(0);

pub type GameTickCallback = fn();
pub type EventObserverCallback = unsafe fn(*mut c_void, *mut c_void, *mut c_void);

pub fn set_replaying(val: bool) {
    REPLAYING.store(val, Ordering::SeqCst);
}

pub fn set_event_observer(cb: EventObserverCallback) {
    EVENT_OBSERVER.store(cb as *const () as usize, Ordering::Release);
}

pub unsafe fn call_original(obj: *mut c_void, func: *mut c_void, params: *mut c_void) {
    let tramp = ORIG_TRAMPOLINE.load(Ordering::Acquire);
    if tramp != 0 {
        let f: ProcessEventFn = std::mem::transmute(tramp);
        f(obj, func, params);
    }
}

unsafe extern "C" fn detour_process_event(
    obj: *mut c_void,
    func: *mut c_void,
    params: *mut c_void,
) {
    call_original(obj, func, params);

    // Pin to the first thread that runs ProcessEvent (UE5 Game Thread)
    let tid = GetCurrentThreadId() as usize;
    let mut expected = GAME_THREAD_ID.load(Ordering::Relaxed);
    if expected == 0 {
        let _ = GAME_THREAD_ID.compare_exchange(0, tid, Ordering::SeqCst, Ordering::Relaxed);
        expected = tid;
    }
    if tid != expected {
        return;
    }

    // Fast event observer for montages & world interactions (skipped when replaying remote events)
    if !REPLAYING.load(Ordering::Acquire) {
        let obs = EVENT_OBSERVER.load(Ordering::Acquire);
        if obs != 0 {
            let obs_fn: EventObserverCallback = std::mem::transmute(obs);
            obs_fn(obj, func, params);
        }
    }

    if IN_TICK
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_ok()
    {
        let cb_ptr = TICK_CALLBACK.load(Ordering::Acquire);
        if cb_ptr != 0 {
            let cb: GameTickCallback = std::mem::transmute(cb_ptr);
            cb();
        }
        IN_TICK.store(false, Ordering::Release);
    }
}

pub unsafe fn install_hook(module_base: usize, tick_cb: GameTickCallback) -> bool {
    if ORIG_TRAMPOLINE.load(Ordering::Acquire) != 0 {
        return true;
    }

    let target = module_base + PROCESS_EVENT_RVA;
    let cur = std::slice::from_raw_parts(target as *const u8, EXPECTED_PROLOGUE.len());
    if cur != EXPECTED_PROLOGUE {
        log::warn("ProcessEvent prologue mismatch — skipping hook to avoid crash");
        return false;
    }

    let tramp = VirtualAlloc(
        std::ptr::null(),
        64,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_EXECUTE_READWRITE,
    ) as *mut u8;
    if tramp.is_null() {
        log::warn("VirtualAlloc failed for ProcessEvent trampoline");
        return false;
    }

    // Copy original 19-byte prologue + absolute jmp back to target + 19
    std::ptr::copy_nonoverlapping(EXPECTED_PROLOGUE.as_ptr(), tramp, 19);
    let ret_addr = (target + 19) as u64;
    let jmp_back = [0xFFu8, 0x25, 0x00, 0x00, 0x00, 0x00];
    std::ptr::copy_nonoverlapping(jmp_back.as_ptr(), tramp.add(19), 6);
    std::ptr::copy_nonoverlapping(ret_addr.to_le_bytes().as_ptr(), tramp.add(25), 8);

    ORIG_TRAMPOLINE.store(tramp as usize, Ordering::Release);
    TICK_CALLBACK.store(tick_cb as usize, Ordering::Release);

    // Patch target with 14-byte absolute jmp to detour + 5 NOPs
    let mut old_prot = 0u32;
    if VirtualProtect(target as *const c_void, 19, PAGE_EXECUTE_READWRITE, &mut old_prot) == 0 {
        log::warn("VirtualProtect failed on ProcessEvent");
        return false;
    }

    let dst = target as *mut u8;
    let detour_addr = detour_process_event as *const () as usize as u64;
    std::ptr::copy_nonoverlapping(jmp_back.as_ptr(), dst, 6);
    std::ptr::copy_nonoverlapping(detour_addr.to_le_bytes().as_ptr(), dst.add(6), 8);
    for i in 14..19 {
        *dst.add(i) = 0x90;
    }

    let mut dummy = 0u32;
    let _ = VirtualProtect(target as *const c_void, 19, old_prot, &mut dummy);

    log::info(&format!(
        "Hooked UObject::ProcessEvent @ {:#x} (trampoline {:#x})",
        target, tramp as usize
    ));
    true
}
