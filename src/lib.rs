#![allow(dead_code)]

mod log;
mod net;
mod proxy;
mod sync;
mod ue5;
mod ui;

use std::thread;
use std::time::Duration;
use windows_sys::Win32::Foundation::HINSTANCE;
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

#[no_mangle]
pub extern "system" fn DllMain(
    _hinst: HINSTANCE,
    reason: u32,
    _reserved: *mut std::ffi::c_void,
) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        unsafe { proxy::init_version_proxy() };
        thread::spawn(|| {
            worker_main();
        });
    }
    1
}

fn worker_main() {
    log::init();
    log::info("koshmar_mp proxy DLL attached");

    // Wait for UE5 engine initialization
    thread::sleep(Duration::from_secs(4));

    let Some(addrs) = (unsafe { ue5::scanner::locate_engine_addresses() }) else {
        log::warn("Could not locate UE5 engine addresses");
        return;
    };

    // Wait until GWorld is initialized
    for _ in 0..60 {
        let w = unsafe { ue5::types::read_ptr(addrs.gworld).unwrap_or(0) };
        if w != 0 {
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }

    let module_base = addrs.base;
    let api = unsafe { ue5::gameplay::GameplayApi::resolve(&addrs) };
    let world_sync = unsafe { ue5::world_sync::WorldSyncApi::resolve(&addrs) };
    let enemy_sync = unsafe { ue5::enemy_sync::EnemySyncApi::resolve(&addrs) };
    sync::init(addrs, api, world_sync, enemy_sync);
    ue5::process_event::set_event_observer(sync::on_process_event);

    if unsafe { ue5::process_event::install_hook(module_base, sync::game_thread_tick) } {
        sync::init_signal_fnames();
        let cfg = ui::load_or_create_config();
        ui::apply_auto_mode(&cfg);
        ui::run_hotkey_loop(cfg);
    } else {
        log::warn("Multiplayer hook disabled due to ProcessEvent signature mismatch");
    }
}
