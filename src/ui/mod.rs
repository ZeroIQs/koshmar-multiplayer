use crate::log;
use crate::net::steam::get_local_steam_id64;
use crate::sync::{self, SyncCommand};
use std::fs;
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use windows_sys::Win32::System::Console::AllocConsole;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

const VK_F1: i32 = 0x70;
const VK_F2: i32 = 0x71;
const VK_F3: i32 = 0x72;
const VK_F4: i32 = 0x73;
const VK_F5: i32 = 0x74;
const VK_F9: i32 = 0x78;

static CONSOLE_OPEN: AtomicBool = AtomicBool::new(false);

pub fn notify(msg: &str) {
    log::info(msg);
    if CONSOLE_OPEN.load(Ordering::Acquire) {
        println!("\n[CO-OP] {}", msg);
        print!("[{}] koshmar-mp> ", sync::prompt_tag());
        let _ = io::stdout().flush();
    }
}

pub struct Config {
    pub auto_mode: String, // "", "host_steam", "host_udp", "join_steam", "join_udp"
    pub udp_port: u16,
    pub target: String,    // IP:port or SteamID64
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto_mode: String::new(),
            udp_port: 27015,
            target: "127.0.0.1:27015".into(),
        }
    }
}

pub fn load_or_create_config() -> Config {
    let path = "koshmar_mp.ini";
    if !std::path::Path::new(path).exists() {
        let default_ini = "# Koshmar Multiplayer Mod Configuration\n\
# auto_mode: leave blank for manual hotkeys, or set to host_steam / host_udp / join_steam / join_udp\n\
auto_mode=\n\
udp_port=27015\n\
# For join_udp use IP:PORT (e.g. 127.0.0.1:27015); for join_steam use Host's SteamID64\n\
target=127.0.0.1:27015\n";
        let _ = fs::write(path, default_ini);
    }

    let mut cfg = Config::default();
    if let Ok(content) = fs::read_to_string(path) {
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "auto_mode" => cfg.auto_mode = v.trim().to_string(),
                    "udp_port" => {
                        if let Ok(p) = v.trim().parse::<u16>() {
                            cfg.udp_port = p;
                        }
                    }
                    "target" => cfg.target = v.trim().to_string(),
                    _ => {}
                }
            }
        }
    }
    cfg
}

pub fn apply_auto_mode(cfg: &Config) {
    match cfg.auto_mode.as_str() {
        "host_steam" => sync::push_command(SyncCommand::HostSteam),
        "host_udp" => sync::push_command(SyncCommand::HostUdp(cfg.udp_port)),
        "join_steam" => {
            if let Ok(id) = cfg.target.parse::<u64>() {
                sync::push_command(SyncCommand::JoinSteam(id));
            }
        }
        "join_udp" => sync::push_command(SyncCommand::JoinUdp(cfg.target.clone())),
        _ => {}
    }
}

pub fn run_hotkey_loop(cfg: Config) {
    log::info("Hotkeys ready: F1=Host Steam P2P | F2=Host UDP | F3=Join (koshmar_mp.ini) | F4=Disconnect | F5=TP to Friend | F9=Console");

    let mut prev = [false; 6];
    let keys = [VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F9];

    loop {
        for (i, &vk) in keys.iter().enumerate() {
            let down = unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
            if down && !prev[i] {
                match vk {
                    VK_F1 => {
                        log::info("Hotkey F1 -> Host Steam P2P");
                        sync::push_command(SyncCommand::HostSteam);
                    }
                    VK_F2 => {
                        log::info(&format!("Hotkey F2 -> Host UDP :{}", cfg.udp_port));
                        sync::push_command(SyncCommand::HostUdp(cfg.udp_port));
                    }
                    VK_F3 => {
                        let fresh = load_or_create_config();
                        if fresh.target.contains(':') {
                            log::info(&format!("Hotkey F3 -> Join UDP {}", fresh.target));
                            sync::push_command(SyncCommand::JoinUdp(fresh.target));
                        } else if let Ok(id) = fresh.target.parse::<u64>() {
                            log::info(&format!("Hotkey F3 -> Join Steam {}", id));
                            sync::push_command(SyncCommand::JoinSteam(id));
                        }
                    }
                    VK_F4 => {
                        log::info("Hotkey F4 -> Disconnect");
                        sync::push_command(SyncCommand::Disconnect);
                    }
                    VK_F5 => {
                        log::info("Hotkey F5 -> Teleport to friend");
                        sync::push_command(SyncCommand::TeleportToPeer);
                    }
                    VK_F9 => {
                        open_console_once();
                    }
                    _ => {}
                }
            }
            prev[i] = down;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn print_help() {
    println!("Commands:");
    println!("  host steam            - Start hosting on FREE Steam P2P (gives you a join line for friends)");
    println!("  join steam <steamid>  - Join your friend's Steam P2P game (auto-loads their map!)");
    println!("  tp                    - Teleport right next to your friend (or press F5 in-game)");
    println!("  status                - Show if you are Hosting / Joined, friend count, ping & map");
    println!("  disconnect            - Leave or stop hosting the current session");
    println!("  host udp [port]       - Host on LAN / Direct IP (default 27015)");
    println!("  join udp <ip:port>    - Join a LAN / Direct IP host");
    println!("  help                  - Show this help menu again");
}

fn open_console_once() {
    if CONSOLE_OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(|| {
        unsafe {
            AllocConsole();
        }
        println!("====================================================");
        println!("   Koshmar: The Last Reverie — Online Co-op v0.3.0  ");
        println!("        by Amir Ali (https://zeroiq.site)           ");
        println!("====================================================");
        if let Some(id) = get_local_steam_id64() {
            println!("Your SteamID64 : {}", id);
            println!("To invite a friend, type 'host steam' and send them:");
            println!("  join steam {}", id);
        } else {
            println!("SteamID64      : Not detected (launch via Steam for Steam P2P, or use UDP)");
        }
        println!("----------------------------------------------------");
        println!("{}", sync::status_string());
        println!("----------------------------------------------------");
        print_help();
        println!();

        let stdin = io::stdin();
        loop {
            print!("[{}] koshmar-mp> ", sync::prompt_tag());
            let _ = io::stdout().flush();
            let mut line = String::new();
            if stdin.lock().read_line(&mut line).is_err() {
                break;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts.as_slice() {
                ["host", "steam"] => {
                    sync::push_command(SyncCommand::HostSteam);
                    thread::sleep(Duration::from_millis(60));
                    if let Some(id) = get_local_steam_id64() {
                        println!("\n[HOSTING] Free Steam P2P Host started!");
                        println!("  Step 1: Send this exact line to your friend:");
                        println!("          join steam {}", id);
                        println!("  Step 2: Load into a level (Continue or New Game) — your friend will auto-connect & follow you!");
                        println!("  Step 3: Press F5 (or type 'tp') anytime to teleport to each other.\n");
                    } else {
                        println!("\n[WARN] Steam not detected. Make sure you launched the game through Steam (or use 'host udp').\n");
                    }
                }
                ["host", "udp"] => {
                    sync::push_command(SyncCommand::HostUdp(27015));
                    println!("\n[HOSTING] Direct UDP Host started on port 27015!");
                    println!("  Tell your friend to run: join udp <YourIP>:27015\n");
                }
                ["host", "udp", port] => {
                    if let Ok(p) = port.parse::<u16>() {
                        sync::push_command(SyncCommand::HostUdp(p));
                        println!("\n[HOSTING] Direct UDP Host started on port {}!", p);
                        println!("  Tell your friend to run: join udp <YourIP>:{}\n", p);
                    } else {
                        println!("Invalid port number.");
                    }
                }
                ["join", "steam", sid] => {
                    if let Ok(id) = sid.parse::<u64>() {
                        sync::push_command(SyncCommand::JoinSteam(id));
                        thread::sleep(Duration::from_millis(60));
                        println!("\n[JOINING] Connecting to Host {} via free Steam P2P...", id);
                        println!("  -> Stay right here — once connected, you'll see a [CO-OP] message and auto-load into the Host's map!");
                        println!("  -> Once in-game, press F5 (or type 'tp') to teleport to your friend.");
                        println!("  -> Type 'status' anytime to check your connection & ping.\n");
                    } else {
                        println!("Invalid SteamID64. Example: join steam 76561198954857100");
                    }
                }
                ["join", "udp", addr] => {
                    sync::push_command(SyncCommand::JoinUdp((*addr).to_string()));
                    println!("\n[JOINING] Connecting to UDP Host {}...", addr);
                    println!("  -> Type 'status' to check connection, and press F5 ('tp') once in-game!\n");
                }
                ["accept", sid] => {
                    if let Ok(id) = sid.parse::<u64>() {
                        sync::push_command(SyncCommand::AcceptSteam(id));
                        println!("Manually approved SteamID64 {}!", id);
                    } else {
                        println!("Invalid SteamID64.");
                    }
                }
                ["tp"] => {
                    sync::push_command(SyncCommand::TeleportToPeer);
                    println!("Teleporting to your friend...");
                }
                ["status"] => {
                    println!("\n{}\n", sync::status_string());
                }
                ["disconnect"] => {
                    sync::push_command(SyncCommand::Disconnect);
                    thread::sleep(Duration::from_millis(60));
                    println!("\n[OFFLINE] Disconnected from multiplayer session.\n");
                }
                ["trace", "on"] => {
                    sync::set_trace(true);
                    println!("Trace ON: interact with the elevator/door, then type 'trace off' and check koshmar_mp.log");
                }
                ["trace", "off"] => {
                    sync::set_trace(false);
                    println!("Trace OFF.");
                }
                ["help"] | ["?"] => {
                    println!();
                    print_help();
                    println!();
                }
                [] => {}
                _ => println!("Unknown command. Type 'help' to see all commands."),
            }
        }
    });
}
