use crate::log;
use crate::net::NetSession;
use crate::ue5::enemy_sync::EnemySyncApi;
use crate::ue5::gameplay::{
    get_current_world, get_local_player_pawn, get_world_name, read_actor_state, GameplayApi,
};
use crate::ue5::scanner::EngineAddresses;
use crate::ue5::types::{object_name, UObject};
use crate::ue5::world_sync::WorldSyncApi;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

pub enum SyncCommand {
    HostSteam,
    HostUdp(u16),
    JoinSteam(u64),
    JoinUdp(String),
    AcceptSteam(u64),
    Disconnect,
    TeleportToPeer,
}

struct SyncState {
    addrs: EngineAddresses,
    api: GameplayApi,
    world_sync: WorldSyncApi,
    enemy_sync: EnemySyncApi,
    session: Option<NetSession>,
    puppets: HashMap<u8, usize>,
    last_puppet_pos: HashMap<u8, [f64; 3]>,
    last_world: usize,
    last_map_name: String,
    last_net_tick: Instant,
    last_interp_tick: Instant,
    last_enemy_tick: Instant,
    last_enemy_scan: Instant,
    last_montage_poll: Instant,
    last_local_montage: usize,
    commands: VecDeque<SyncCommand>,
    out_montages: Vec<(String, f32)>,
    out_interactions: Vec<(String, String)>,
    out_enemy_damage: Vec<(u32, f32, bool)>,
}

static STATE: OnceLock<Mutex<SyncState>> = OnceLock::new();
static LOCAL_PAWN_PTR: AtomicUsize = AtomicUsize::new(0);
static PLAY_MONTAGE_FN_PTR: AtomicUsize = AtomicUsize::new(0);
static HAS_SESSION: AtomicBool = AtomicBool::new(false);
static TRACE_EVENTS: AtomicBool = AtomicBool::new(false);
static FN_IDX_SIGNAL_ON: AtomicU32 = AtomicU32::new(0);
static FN_IDX_SIGNAL_OFF: AtomicU32 = AtomicU32::new(0);
static FN_IDX_ON_SIGNAL_ON: AtomicU32 = AtomicU32::new(0);
static FN_IDX_ON: AtomicU32 = AtomicU32::new(0);
static FN_IDX_WIN_COND: AtomicU32 = AtomicU32::new(0);
static FN_IDX_RECV_ANY: AtomicU32 = AtomicU32::new(0);
static FN_IDX_RECV_POINT: AtomicU32 = AtomicU32::new(0);
static FN_IDX_ON_DEATH: AtomicU32 = AtomicU32::new(0);

pub fn set_trace(enabled: bool) {
    TRACE_EVENTS.store(enabled, Ordering::SeqCst);
    log::info(&format!("Interaction trace mode: {}", enabled));
}

pub fn init(
    addrs: EngineAddresses,
    api: GameplayApi,
    mut world_sync: WorldSyncApi,
    enemy_sync: EnemySyncApi,
) {
    PLAY_MONTAGE_FN_PTR.store(world_sync.fn_play_montage_ptr, Ordering::Release);
    FN_IDX_RECV_ANY.store(enemy_sync.fidx_recv_any, Ordering::Release);
    FN_IDX_RECV_POINT.store(enemy_sync.fidx_recv_point, Ordering::Release);
    FN_IDX_ON_DEATH.store(enemy_sync.fidx_on_death, Ordering::Release);
    unsafe { world_sync.preindex_montages(&addrs) };
    let now = Instant::now();
    let _ = STATE.set(Mutex::new(SyncState {
        addrs,
        api,
        world_sync,
        enemy_sync,
        session: None,
        puppets: HashMap::new(),
        last_puppet_pos: HashMap::new(),
        last_world: 0,
        last_map_name: String::new(),
        last_net_tick: now,
        last_interp_tick: now,
        last_enemy_tick: now,
        last_enemy_scan: now,
        last_montage_poll: now,
        last_local_montage: 0,
        commands: VecDeque::new(),
        out_montages: Vec::new(),
        out_interactions: Vec::new(),
        out_enemy_damage: Vec::new(),
    }));
}

pub fn init_signal_fnames() {
    if let Some(m) = STATE.get() {
        if let Ok(st) = m.lock() {
            let sf = unsafe { st.world_sync.resolve_signal_fnames(&st.addrs) };
            FN_IDX_SIGNAL_ON.store(sf.signal_on, Ordering::Release);
            FN_IDX_SIGNAL_OFF.store(sf.signal_off, Ordering::Release);
            FN_IDX_ON_SIGNAL_ON.store(sf.on_signal_on, Ordering::Release);
            FN_IDX_ON.store(sf.on, Ordering::Release);
            FN_IDX_WIN_COND.store(sf.on_winning_cond, Ordering::Release);
        }
    }
}

pub fn push_command(cmd: SyncCommand) {
    if let Some(m) = STATE.get() {
        if let Ok(mut st) = m.lock() {
            st.commands.push_back(cmd);
        }
    }
}

pub fn prompt_tag() -> String {
    let Some(m) = STATE.get() else {
        return "LOADING".into();
    };
    let Ok(st) = m.try_lock() else {
        return "BUSY".into();
    };
    match &st.session {
        None => "OFFLINE".into(),
        Some(sess) if sess.is_host => {
            if sess.peers.is_empty() {
                "HOST | waiting for friends".into()
            } else {
                format!("HOST | {} joined | {}ms", sess.peers.len(), sess.rtt_ms)
            }
        }
        Some(sess) => {
            if sess.local_peer_id == 0 {
                "JOINING...".into()
            } else {
                format!("CONNECTED (Peer {}) | {}ms", sess.local_peer_id, sess.rtt_ms)
            }
        }
    }
}

pub fn status_string() -> String {
    let Some(m) = STATE.get() else {
        return "Mod not initialized yet".into();
    };
    let Ok(st) = m.try_lock() else {
        return "Busy (try again)".into();
    };
    let map = if st.last_map_name.is_empty() {
        "Loading..."
    } else {
        &st.last_map_name
    };
    match &st.session {
        None => format!(
            "State: NOT HOSTING / NOT CONNECTED | Current Map: {}\n  -> Type 'host steam' to host, or 'join steam <FriendSteamID>' to join.",
            map
        ),
        Some(sess) if sess.is_host => {
            let tip = if map.contains("MainMenu") {
                "Load into a level (Continue / New Game) so your friend can spawn with you."
            } else if sess.peers.is_empty() {
                "Waiting for your friend to run 'join steam <YourSteamID>'."
            } else {
                "In-game together! Press F5 (or type 'tp') to teleport to your friend."
            };
            format!(
                "State: HOSTING | Friends Connected: {} | Ping: {}ms | Puppets Spawned: {} | Map: {}\n  -> {}",
                sess.peers.len(),
                sess.rtt_ms,
                st.puppets.len(),
                map,
                tip
            )
        }
        Some(sess) => {
            let state = if sess.local_peer_id == 0 {
                "CONNECTING TO HOST..."
            } else {
                "CONNECTED TO HOST"
            };
            let tip = if sess.local_peer_id == 0 {
                "Make sure your friend typed 'host steam' and both of you launched via Steam."
            } else if map.contains("MainMenu") {
                "Waiting for Host to enter a level (you will auto-load with them)."
            } else {
                "In-game together! Press F5 (or type 'tp') to teleport right to your friend."
            };
            format!(
                "State: {} (Peer {}) | Ping: {}ms | Puppets Spawned: {} | Map: {}\n  -> {}",
                state,
                sess.local_peer_id,
                sess.rtt_ms,
                st.puppets.len(),
                map,
                tip
            )
        }
    }
}

/// Fast ProcessEvent observer on the UE5 Game Thread.
/// Lock-free FName comparison_index check (<2ns) for Koshmar's 5 world signal events.
pub unsafe fn on_process_event(obj: *mut c_void, func: *mut c_void, params: *mut c_void) {
    if obj.is_null() || func.is_null() {
        return;
    }

    if HAS_SESSION.load(Ordering::Relaxed) && LOCAL_PAWN_PTR.load(Ordering::Relaxed) != 0 {
        let fidx = (*(func as *const UObject)).name_private.comparison_index;
        if fidx != 0 {
            // Lock-free enemy damage / death detection
            let is_dmg = fidx == FN_IDX_RECV_ANY.load(Ordering::Relaxed)
                || fidx == FN_IDX_RECV_POINT.load(Ordering::Relaxed);
            let is_death = fidx == FN_IDX_ON_DEATH.load(Ordering::Relaxed);
            if is_dmg || is_death {
                if let Some(m) = STATE.get() {
                    if let Ok(mut st) = m.try_lock() {
                        if let Some(&id_hash) = st.enemy_sync.actor_to_hash.get(&(obj as usize)) {
                            if is_death {
                                st.out_enemy_damage.push((id_hash, 0.0, true));
                            } else if !params.is_null() {
                                let dmg = *(params as *const f32);
                                if dmg > 0.0 && dmg < 1_000_000.0 {
                                    st.out_enemy_damage.push((id_hash, dmg, false));
                                }
                            }
                        }
                    }
                }
                return;
            }
        }
        let matched_name: Option<&'static str> = if fidx != 0 {
            if fidx == FN_IDX_SIGNAL_ON.load(Ordering::Relaxed) {
                Some("SignalOn")
            } else if fidx == FN_IDX_SIGNAL_OFF.load(Ordering::Relaxed) {
                Some("SignalOff")
            } else if fidx == FN_IDX_ON_SIGNAL_ON.load(Ordering::Relaxed) {
                Some("OnSignalOn")
            } else if fidx == FN_IDX_ON.load(Ordering::Relaxed) {
                Some("On")
            } else if fidx == FN_IDX_WIN_COND.load(Ordering::Relaxed) {
                Some("OnWinningConditionMet")
            } else {
                None
            }
        } else {
            None
        };

        if let Some(fname) = matched_name {
            if let Some(m) = STATE.get() {
                if let Ok(mut st) = m.try_lock() {
                    let aname = object_name(st.addrs.gnames, obj as *const UObject);
                    let lower = aname.to_lowercase();
                    let skip = aname.is_empty()
                        || aname.starts_with("Default__")
                        || aname.starts_with("BP_Companion_POI")
                        || aname.starts_with("BP_Street_Lamp")
                        || aname.starts_with("BP_SignalTrigger")
                        || aname.starts_with("BP_Lamp_Spot_Light")
                        || aname.starts_with("BP_CrowdShadow")
                        || lower.contains("throwableslot")
                        || lower.contains("abilityselection");
                    if !skip {
                        log::info(&format!("Syncing world signal: {}.{}()", aname, fname));
                        st.out_interactions.push((aname, fname.to_string()));
                    }
                }
            }
        }
    }

    if !TRACE_EVENTS.load(Ordering::Relaxed) {
        return;
    }

    if let Some(m) = STATE.get() {
        if let Ok(st) = m.try_lock() {
            let fname = object_name(st.addrs.gnames, func as *const UObject);
            let noisy = fname.contains("Tick")
                || fname.contains("Update")
                || fname.contains("Anim")
                || fname.contains("Paint")
                || fname.contains("Mouse")
                || fname.contains("Focus")
                || fname.contains("Hover")
                || fname.contains("Camera")
                || fname.contains("Evaluate")
                || fname.starts_with("Get");
            if !noisy && !fname.is_empty() {
                let aname = object_name(st.addrs.gnames, obj as *const UObject);
                if !aname.contains("Widget") && !aname.contains("HUD") {
                    log::info(&format!("[TRACE] {}.{}()", aname, fname));
                }
            }
        }
    }
}

/// Called from our ProcessEvent detour on the UE5 Game Thread.
pub fn game_thread_tick() {
    let Some(m) = STATE.get() else {
        return;
    };
    let Ok(mut st) = m.try_lock() else {
        return;
    };

    let do_interp = st.last_interp_tick.elapsed().as_millis() >= 8;
    let do_net = st.last_net_tick.elapsed().as_millis() >= 16;
    if !do_interp && !do_net {
        return;
    }
    if do_interp {
        st.last_interp_tick = Instant::now();
    }
    if do_net {
        st.last_net_tick = Instant::now();
    }

    unsafe {
        let world = get_current_world(&st.addrs);
        if world != st.last_world {
            st.puppets.clear();
            st.last_puppet_pos.clear();
            st.world_sync.montage_cache.clear();
            st.enemy_sync.clear_world();
            st.last_world = world;
            st.last_map_name = get_world_name(&st.addrs, world);
            log::info(&format!(
                "World changed -> {:#x} ({})",
                world, st.last_map_name
            ));
            if let Some(ref sess) = st.session {
                if !st.last_map_name.is_empty() && !st.last_map_name.contains("MainMenu") {
                    sess.notify_level_change(&st.last_map_name);
                }
            }
        }

        while let Some(cmd) = st.commands.pop_front() {
            handle_command(&mut st, cmd);
        }

        // Zero overhead when playing solo (no active multiplayer session)
        if st.session.is_none() {
            return;
        }

        let current_map = st.last_map_name.clone();
        let local_pawn_info = get_local_player_pawn(&st.addrs);
        LOCAL_PAWN_PTR.store(local_pawn_info.map(|(p, _)| p).unwrap_or(0), Ordering::Relaxed);

        let mut pending_level: Option<String> = None;
        let mut recv_montages: Vec<(u8, String, f32)> = Vec::new();
        let mut recv_interactions: Vec<(String, String)> = Vec::new();
        let mut recv_enemy_batches = Vec::new();
        let mut recv_enemy_damage = Vec::new();

        if do_net {
            let local_state = local_pawn_info.and_then(|(pawn, _)| {
                let (pos, rot, vel) = read_actor_state(pawn)?;
                let mode = st.api.read_actor_movement_mode(pawn);
                Some((pos, rot, vel, mode))
            });

            let out_m = std::mem::take(&mut st.out_montages);
            let out_i = std::mem::take(&mut st.out_interactions);
            let out_ed = std::mem::take(&mut st.out_enemy_damage);

            // Poll UAnimInstance::GetCurrentActiveMontage every 50ms to catch 100% of GAS/C++/BP actions!
            let mut polled_montage: Option<String> = None;
            if let Some((pawn, _)) = local_pawn_info {
                if !current_map.contains("MainMenu") && st.last_montage_poll.elapsed().as_millis() >= 50 {
                    st.last_montage_poll = Instant::now();
                    let active = st.world_sync.get_active_montage(&st.addrs, pawn);
                    match active {
                        Some((mptr, mname)) if mptr != st.last_local_montage => {
                            st.last_local_montage = mptr;
                            polled_montage = Some(mname);
                        }
                        None => {
                            st.last_local_montage = 0;
                        }
                        _ => {}
                    }
                }
            }

            // Fast GC-safe enemy scan via UGameplayStatics::GetAllActorsOfClass every 500ms
            if local_pawn_info.is_some()
                && world != 0
                && !current_map.contains("MainMenu")
                && st.last_enemy_scan.elapsed().as_millis() >= 500
            {
                st.last_enemy_scan = Instant::now();
                let addrs_ptr = &st.addrs as *const EngineAddresses;
                st.enemy_sync.refresh_enemies_in_world(&*addrs_ptr, world);
            }

            let send_enemies = st.last_enemy_tick.elapsed().as_millis() >= 50;
            let host_enemy_batch =
                if send_enemies && st.session.as_ref().map_or(false, |s| s.is_host) {
                    st.last_enemy_tick = Instant::now();
                    st.enemy_sync.collect_host_batch()
                } else {
                    Vec::new()
                };

            let Some(ref mut sess) = st.session else {
                return;
            };

            sess.poll(&current_map);

            for (mname, rate) in out_m {
                sess.send_play_montage(&mname, rate);
            }
            if let Some(mname) = polled_montage {
                sess.send_play_montage(&mname, 1.0);
            }
            for (aname, fname) in out_i {
                sess.send_world_interaction(&aname, &fname);
            }
            for (h, dmg, killed) in out_ed {
                sess.send_enemy_damage(h, dmg, killed);
            }
            if !host_enemy_batch.is_empty() {
                sess.send_enemy_batch(host_enemy_batch);
            }

            if let Some((pos, rot, vel, mode)) = local_state {
                sess.send_local_snapshot(pos, rot, vel, mode as u16);
            } else {
                sess.send_local_snapshot([0.0; 3], [0.0; 3], [0.0; 3], 1);
            }

            pending_level = sess.pending_level_change.take();
            recv_montages = std::mem::take(&mut sess.pending_montages);
            recv_interactions = std::mem::take(&mut sess.pending_interactions);
            recv_enemy_batches = std::mem::take(&mut sess.pending_enemy_batches);
            recv_enemy_damage = std::mem::take(&mut sess.pending_enemy_damage);
        }

        // Never auto-call OpenLevel during loading screens (it interrupts Koshmar's save & sublevel streaming).
        if let Some(target_map) = pending_level {
            if !target_map.is_empty() && !target_map.contains("MainMenu") && target_map != current_map {
                crate::ui::notify(&format!(
                    "Host is in '{}' (you are in '{}'). Load into the same map normally so your save & abilities work!",
                    target_map, current_map
                ));
            }
        }

        let Some((local_pawn, local_class)) = local_pawn_info else {
            return;
        };
        if world == 0 || current_map.contains("MainMenu") {
            return;
        }

        // 2. Replay remote attack / dodge / ability montages
        for (peer_id, mname, rate) in recv_montages {
            if let Some(&puppet) = st.puppets.get(&peer_id) {
                let addrs_ptr = &st.addrs as *const EngineAddresses;
                st.world_sync
                    .play_montage_by_name(&*addrs_ptr, puppet, &mname, rate);
            }
        }

        // 3. Replay shared world interactions (doors, locks, chests, pickups)
        for (aname, fname) in recv_interactions {
            st.world_sync
                .replay_interaction(&st.addrs, &aname, &fname, local_pawn);
        }

        // 3b. Apply synced enemy positions (client) & shared enemy damage/kills (both)
        for batch in recv_enemy_batches {
            let api_ptr = &st.api as *const GameplayApi;
            st.enemy_sync.apply_host_batch(&*api_ptr, &batch);
        }
        for (id_hash, dmg, killed) in recv_enemy_damage {
            let api_ptr = &st.api as *const GameplayApi;
            st.enemy_sync
                .apply_remote_damage(&*api_ptr, id_hash, dmg, killed, local_pawn);
        }

        // 4. Smooth per-frame puppet interpolation
        let Some(ref sess) = st.session else {
            return;
        };
        let now_ms = sess.now_ms();
        let mut updates: Vec<(u8, [f64; 3], [f64; 3], [f64; 3], u8)> = Vec::new();
        for (&peer_id, peer) in &sess.peers {
            if now_ms.saturating_sub(peer.last_seen_ms) > 10_000 {
                continue;
            }
            if let Some((pos, rot, vel, flags)) = peer.interp.sample(now_ms) {
                if pos != [0.0, 0.0, 0.0] {
                    updates.push((peer_id, pos, rot, vel, (flags & 0xFF) as u8));
                }
            }
        }

        for (peer_id, pos, rot, vel, mode) in updates {
            let (puppet, is_new) = if let Some(&actor) = st.puppets.get(&peer_id) {
                (actor, false)
            } else if let Some(spawned) =
                st.api.spawn_clean_puppet(world, local_pawn, local_class, pos, rot)
            {
                st.puppets.insert(peer_id, spawned);
                // Re-index montages once when the first puppet spawns in a new level (fast, <2ms)
                let addrs_ptr = &st.addrs as *const EngineAddresses;
                st.world_sync.preindex_montages(&*addrs_ptr);
                crate::ui::notify(&format!(
                    "Player {} spawned in your world! Press F5 (or type 'tp') to teleport to them.",
                    peer_id
                ));
                (spawned, true)
            } else {
                continue;
            };

            let dist_sq = st
                .last_puppet_pos
                .get(&peer_id)
                .map(|p| (pos[0] - p[0]).powi(2) + (pos[1] - p[1]).powi(2) + (pos[2] - p[2]).powi(2))
                .unwrap_or(f64::MAX);
            st.last_puppet_pos.insert(peer_id, pos);

            let teleport = is_new || dist_sq > 90_000.0;
            st.api
                .set_actor_transform_and_vel(puppet, pos, rot, vel, mode, teleport);
        }
    }
}

unsafe fn handle_command(st: &mut SyncState, cmd: SyncCommand) {
    match cmd {
        SyncCommand::HostSteam => {
            cleanup_puppets(st);
            match NetSession::host_steam(0) {
                Ok(s) => {
                    st.session = Some(s);
                    HAS_SESSION.store(true, Ordering::Release);
                }
                Err(e) => log::warn(&format!("HostSteam failed: {}", e)),
            }
        }
        SyncCommand::HostUdp(port) => {
            cleanup_puppets(st);
            match NetSession::host_udp(port) {
                Ok(s) => {
                    st.session = Some(s);
                    HAS_SESSION.store(true, Ordering::Release);
                }
                Err(e) => log::warn(&format!("HostUdp failed: {}", e)),
            }
        }
        SyncCommand::JoinSteam(steam_id) => {
            cleanup_puppets(st);
            match NetSession::join_steam(steam_id, 0) {
                Ok(s) => {
                    st.session = Some(s);
                    HAS_SESSION.store(true, Ordering::Release);
                }
                Err(e) => log::warn(&format!("JoinSteam failed: {}", e)),
            }
        }
        SyncCommand::JoinUdp(target) => {
            cleanup_puppets(st);
            match NetSession::join_udp(&target) {
                Ok(s) => {
                    st.session = Some(s);
                    HAS_SESSION.store(true, Ordering::Release);
                }
                Err(e) => log::warn(&format!("JoinUdp failed: {}", e)),
            }
        }
        SyncCommand::AcceptSteam(steam_id) => {
            if let Some(ref sess) = st.session {
                if let crate::net::Transport::Steam(ref s) = sess.transport {
                    s.accept_peer_steam_id(steam_id);
                }
            }
        }
        SyncCommand::Disconnect => {
            cleanup_puppets(st);
            st.session = None;
            HAS_SESSION.store(false, Ordering::Release);
            log::info("Disconnected from multiplayer session");
        }
        SyncCommand::TeleportToPeer => {
            if let (Some((local_pawn, _)), Some(ref sess)) =
                (get_local_player_pawn(&st.addrs), &st.session)
            {
                let now_ms = sess.now_ms();
                if let Some(peer) = sess.peers.values().next() {
                    if let Some((pos, rot, _, _)) = peer.interp.sample(now_ms) {
                        st.api.set_actor_transform_and_vel(
                            local_pawn,
                            [pos[0], pos[1], pos[2] + 50.0],
                            rot,
                            [0.0; 3],
                            1,
                            true,
                        );
                        log::info(&format!("Teleported to peer at {:?}", pos));
                    }
                }
            }
        }
    }
}

unsafe fn cleanup_puppets(st: &mut SyncState) {
    for (_, actor) in st.puppets.drain() {
        st.api.destroy_actor(actor);
    }
    st.last_puppet_pos.clear();
}
