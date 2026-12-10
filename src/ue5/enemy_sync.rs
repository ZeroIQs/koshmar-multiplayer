use crate::log;
use crate::net::protocol::EnemyNetState;
use crate::ue5::gameplay::{read_actor_state, reflect_function, GameplayApi, ReflectedFunction};
use crate::ue5::process_event;
use crate::ue5::reflection::for_each_object;
use crate::ue5::scanner::EngineAddresses;
use crate::ue5::types::{is_readable, object_full_name, object_name, read_ptr};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

const OFF_CHAR_MOVEMENT: usize = 0x0330;

pub fn fnv1a_32(s: &str) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in s.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[inline]
fn is_plausible_ptr(p: usize) -> bool {
    p >= 0x10000 && p <= 0x0000_7FFF_FFFF_FFFF && (p & 7) == 0
}

unsafe fn is_subclass_of(mut cls: usize, target_base: usize) -> bool {
    if !is_plausible_ptr(cls) || target_base == 0 {
        return false;
    }
    for _ in 0..10 {
        if cls == target_base {
            return true;
        }
        let next = ((cls + 0x40) as *const usize).read_unaligned();
        if !is_plausible_ptr(next) {
            break;
        }
        cls = next;
    }
    false
}

pub struct EnemySyncApi {
    pub gameplay_statics_cdo: *mut c_void,
    pub enemy_base_class: usize,
    pub fn_apply_damage: Option<ReflectedFunction>,
    pub fn_recv_any_damage: usize,
    pub fn_recv_point_damage: usize,
    pub fn_destroy_actor: usize,
    pub death_funcs: HashSet<usize>,
    pub hash_to_actor: HashMap<u32, usize>,
    pub actor_to_hash: HashMap<usize, u32>,
    pub client_disabled_ai: HashSet<usize>,
    pub known_dead: HashSet<u32>,
    pub last_pos: HashMap<u32, [f32; 3]>,
}

unsafe impl Send for EnemySyncApi {}
unsafe impl Sync for EnemySyncApi {}

impl EnemySyncApi {
    pub unsafe fn resolve(addrs: &EngineAddresses) -> Self {
        let mut api = Self {
            gameplay_statics_cdo: std::ptr::null_mut(),
            enemy_base_class: 0,
            fn_apply_damage: None,
            fn_recv_any_damage: 0,
            fn_recv_point_damage: 0,
            fn_destroy_actor: 0,
            death_funcs: HashSet::new(),
            hash_to_actor: HashMap::new(),
            actor_to_hash: HashMap::new(),
            client_disabled_ai: HashSet::new(),
            known_dead: HashSet::new(),
            last_pos: HashMap::new(),
        };

        for_each_object(addrs, |_, obj| {
            let name = object_name(addrs.gnames, obj);
            match name.as_str() {
                "Default__GameplayStatics" => {
                    api.gameplay_statics_cdo = obj as *mut c_void;
                }
                "NEnemyCharacter" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full == "/Script/Nightmare.NEnemyCharacter" {
                        api.enemy_base_class = obj as usize;
                    }
                }
                "ApplyDamage" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("GameplayStatics.") {
                        api.fn_apply_damage = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "ReceiveAnyDamage" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("Engine.Actor.") {
                        api.fn_recv_any_damage = obj as usize;
                    }
                }
                "ReceivePointDamage" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("Engine.Actor.") {
                        api.fn_recv_point_damage = obj as usize;
                    }
                }
                "K2_DestroyActor" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("Engine.Actor.") {
                        api.fn_destroy_actor = obj as usize;
                    }
                }
                "OnDeath" | "Die" | "HandleDeath" | "Kill" => {
                    let cls = crate::ue5::types::object_class_name(addrs.gnames, obj);
                    if cls == "Function" {
                        api.death_funcs.insert(obj as usize);
                    }
                }
                _ => {}
            }
        });

        log::info(&format!(
            "EnemySyncApi resolved: NEnemyCharacter={:#x} ApplyDamage={} RecvAny={:#x} DeathFuncs={}",
            api.enemy_base_class,
            api.fn_apply_damage.is_some(),
            api.fn_recv_any_damage,
            api.death_funcs.len(),
        ));
        api
    }

    pub fn clear_world(&mut self) {
        self.hash_to_actor.clear();
        self.actor_to_hash.clear();
        self.client_disabled_ai.clear();
        self.known_dead.clear();
        self.last_pos.clear();
    }

    pub unsafe fn refresh_enemies(&mut self, addrs: &EngineAddresses) {
        if self.enemy_base_class == 0 {
            return;
        }
        let mut new_h2a = HashMap::new();
        let mut new_a2h = HashMap::new();

        for_each_object(addrs, |_, obj| {
            let ptr = obj as usize;
            let cls = (*obj).class_private as usize;
            if !is_subclass_of(cls, self.enemy_base_class) {
                return;
            }
            if !is_readable(ptr, 0x200) {
                return;
            }
            let name = object_name(addrs.gnames, obj);
            if name.is_empty() || name.starts_with("Default__") {
                return;
            }
            let h = fnv1a_32(&name);
            new_h2a.insert(h, ptr);
            new_a2h.insert(ptr, h);
        });

        // Detect enemies that disappeared (died) on Host since last scan
        for &old_h in self.hash_to_actor.keys() {
            if !new_h2a.contains_key(&old_h) {
                self.known_dead.insert(old_h);
            }
        }

        self.hash_to_actor = new_h2a;
        self.actor_to_hash = new_a2h;
    }

    pub unsafe fn collect_host_batch(&self) -> Vec<EnemyNetState> {
        let mut batch = Vec::with_capacity(self.hash_to_actor.len().min(32));
        for (&id_hash, &actor) in &self.hash_to_actor {
            if batch.len() >= 28 {
                break;
            }
            if !is_readable(actor, 0x350) {
                continue;
            }
            if let Some((pos, rot, vel)) = read_actor_state(actor) {
                batch.push(EnemyNetState {
                    id_hash,
                    pos: [pos[0] as f32, pos[1] as f32, pos[2] as f32],
                    yaw: rot[1] as f32,
                    vel: [vel[0] as f32, vel[1] as f32, vel[2] as f32],
                    alive: !self.known_dead.contains(&id_hash),
                });
            }
        }
        for &dead_h in &self.known_dead {
            if batch.len() >= 32 {
                break;
            }
            if !self.hash_to_actor.contains_key(&dead_h) {
                batch.push(EnemyNetState {
                    id_hash: dead_h,
                    pos: [0.0; 3],
                    yaw: 0.0,
                    vel: [0.0; 3],
                    alive: false,
                });
            }
        }
        batch
    }

    pub unsafe fn apply_host_batch(&mut self, api: &GameplayApi, batch: &[EnemyNetState]) {
        for e in batch {
            let Some(&actor) = self.hash_to_actor.get(&e.id_hash) else {
                continue;
            };
            if !is_readable(actor, 0x350) {
                continue;
            }
            if !e.alive {
                if self.known_dead.insert(e.id_hash) {
                    process_event::set_replaying(true);
                    api.destroy_actor(actor);
                    process_event::set_replaying(false);
                }
                continue;
            }

            // Disable Client enemy movement tick once so local AI doesn't fight Host positions
            if self.client_disabled_ai.insert(actor) {
                if let Some(cmc) = read_ptr(actor + OFF_CHAR_MOVEMENT) {
                    if cmc != 0 && is_readable(cmc, 0x200) {
                        if let Some(ref f_tick) = api.fn_set_comp_tick {
                            let mut tbuf = vec![0u8; f_tick.params_size + 16];
                            if let Some(&o) = f_tick.params.get("bEnabled") {
                                tbuf[o] = 0u8;
                            }
                            process_event::set_replaying(true);
                            process_event::call_original(
                                cmc as *mut c_void,
                                f_tick.ptr,
                                tbuf.as_mut_ptr() as *mut c_void,
                            );
                            process_event::set_replaying(false);
                        }
                    }
                }
            }

            let prev = self.last_pos.get(&e.id_hash).copied().unwrap_or(e.pos);
            let dist_sq = (e.pos[0] - prev[0]).powi(2)
                + (e.pos[1] - prev[1]).powi(2)
                + (e.pos[2] - prev[2]).powi(2);
            self.last_pos.insert(e.id_hash, e.pos);

            let teleport = dist_sq > 90_000.0;
            process_event::set_replaying(true);
            api.set_actor_transform_and_vel(
                actor,
                [e.pos[0] as f64, e.pos[1] as f64, e.pos[2] as f64],
                [0.0, e.yaw as f64, 0.0],
                [e.vel[0] as f64, e.vel[1] as f64, e.vel[2] as f64],
                1,
                teleport,
            );
            process_event::set_replaying(false);
        }
    }

    pub unsafe fn observe_event(
        &self,
        obj_addr: usize,
        func_addr: usize,
        params: *mut c_void,
    ) -> Option<(u32, f32, bool)> {
        let &id_hash = self.actor_to_hash.get(&obj_addr)?;
        if func_addr == self.fn_recv_any_damage || func_addr == self.fn_recv_point_damage {
            if !params.is_null() {
                // First parameter of ReceiveAnyDamage / ReceivePointDamage is float Damage at +0x00
                let dmg = *(params as *const f32);
                if dmg > 0.0 && dmg < 1_000_000.0 {
                    return Some((id_hash, dmg, false));
                }
            }
        } else if func_addr == self.fn_destroy_actor || self.death_funcs.contains(&func_addr) {
            return Some((id_hash, 0.0, true));
        }
        None
    }

    pub unsafe fn apply_remote_damage(
        &mut self,
        api: &GameplayApi,
        id_hash: u32,
        damage: f32,
        killed: bool,
        local_pawn: usize,
    ) {
        let Some(&actor) = self.hash_to_actor.get(&id_hash) else {
            return;
        };
        if !is_readable(actor, 0x200) {
            return;
        }
        if killed {
            if self.known_dead.insert(id_hash) {
                log::info(&format!("Syncing remote enemy kill (hash={:#x})", id_hash));
                process_event::set_replaying(true);
                api.destroy_actor(actor);
                process_event::set_replaying(false);
            }
            return;
        }
        if damage > 0.0 {
            if let Some(ref f_dmg) = self.fn_apply_damage {
                if !self.gameplay_statics_cdo.is_null() {
                    let mut buf = vec![0u8; f_dmg.params_size + 32];
                    let base = buf.as_mut_ptr();
                    if let Some(&o) = f_dmg.params.get("DamagedActor") {
                        (base.add(o) as *mut usize).write_unaligned(actor);
                    }
                    if let Some(&o) = f_dmg.params.get("BaseDamage") {
                        (base.add(o) as *mut f32).write_unaligned(damage);
                    }
                    if let Some(&o) = f_dmg.params.get("DamageCauser") {
                        (base.add(o) as *mut usize).write_unaligned(local_pawn);
                    }
                    log::info(&format!(
                        "Applying synced co-op damage {:.1} to enemy {:#x}",
                        damage, id_hash
                    ));
                    process_event::set_replaying(true);
                    process_event::call_original(
                        self.gameplay_statics_cdo,
                        f_dmg.ptr,
                        base as *mut c_void,
                    );
                    process_event::set_replaying(false);
                }
            }
        }
    }
}
