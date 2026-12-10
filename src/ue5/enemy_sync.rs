use crate::log;
use crate::net::protocol::EnemyNetState;
use crate::ue5::gameplay::{read_actor_state, reflect_function, GameplayApi, ReflectedFunction};
use crate::ue5::process_event;
use crate::ue5::reflection::for_each_object;
use crate::ue5::scanner::EngineAddresses;
use crate::ue5::types::{is_readable, object_full_name, object_name, read_ptr, UObject};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

const OFF_CHAR_MOVEMENT: usize = 0x0330;

#[repr(C)]
struct RawTArray {
    data: *mut usize,
    num: i32,
    max: i32,
}

pub fn fnv1a_32(s: &str) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for &b in s.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub struct EnemySyncApi {
    pub gameplay_statics_cdo: *mut c_void,
    pub enemy_base_class: usize,
    pub fn_get_all_actors: Option<ReflectedFunction>,
    pub fn_apply_damage: Option<ReflectedFunction>,
    pub fidx_recv_any: u32,
    pub fidx_recv_point: u32,
    pub fidx_on_death: u32,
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
            fn_get_all_actors: None,
            fn_apply_damage: None,
            fidx_recv_any: 0,
            fidx_recv_point: 0,
            fidx_on_death: 0,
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
                "GetAllActorsOfClass" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("GameplayStatics.") {
                        api.fn_get_all_actors = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "ApplyDamage" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("GameplayStatics.") {
                        api.fn_apply_damage = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "ReceiveAnyDamage" => {
                    api.fidx_recv_any = (*obj).name_private.comparison_index;
                }
                "ReceivePointDamage" => {
                    api.fidx_recv_point = (*obj).name_private.comparison_index;
                }
                "OnDeath" => {
                    api.fidx_on_death = (*obj).name_private.comparison_index;
                }
                _ => {}
            }
        });

        log::info(&format!(
            "EnemySyncApi resolved: NEnemyCharacter={:#x} GetAllActors={} ApplyDamage={} RecvAnyIdx={}",
            api.enemy_base_class,
            api.fn_get_all_actors.is_some(),
            api.fn_apply_damage.is_some(),
            api.fidx_recv_any,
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

    /// Uses UGameplayStatics::GetAllActorsOfClass(world, NEnemyCharacter) — 100% GC-safe and <0.05ms!
    /// Matches wave-spawned enemies deterministically by (ClassName + spawn index).
    pub unsafe fn refresh_enemies_in_world(&mut self, addrs: &EngineAddresses, world: usize) {
        if world == 0 || self.enemy_base_class == 0 || self.gameplay_statics_cdo.is_null() {
            return;
        }
        let Some(ref f_get) = self.fn_get_all_actors else {
            return;
        };

        let mut buf = vec![0u8; f_get.params_size + 32];
        let base = buf.as_mut_ptr();
        if let Some(&o) = f_get.params.get("WorldContextObject") {
            (base.add(o) as *mut usize).write_unaligned(world);
        }
        if let Some(&o) = f_get.params.get("ActorClass") {
            (base.add(o) as *mut usize).write_unaligned(self.enemy_base_class);
        }

        process_event::set_replaying(true);
        process_event::call_original(self.gameplay_statics_cdo, f_get.ptr, base as *mut c_void);
        process_event::set_replaying(false);

        let Some(&out_off) = f_get.params.get("OutActors") else {
            return;
        };
        let arr = (base.add(out_off) as *const RawTArray).read_unaligned();
        let count = arr.num.clamp(0, 64) as usize;

        let mut new_h2a = HashMap::new();
        let mut new_a2h = HashMap::new();
        let mut class_counts: HashMap<String, u32> = HashMap::new();

        if !arr.data.is_null() && count > 0 && is_readable(arr.data as usize, count * 8) {
            for i in 0..count {
                let actor = *arr.data.add(i);
                if actor == 0 || !is_readable(actor, 0x200) {
                    continue;
                }
                let cls_ptr = (*(actor as *const UObject)).class_private;
                let cls_name = if !cls_ptr.is_null() {
                    object_name(addrs.gnames, cls_ptr)
                } else {
                    "Enemy".into()
                };
                let idx = class_counts.entry(cls_name.clone()).or_insert(0);
                let key = format!("{}#{}", cls_name, *idx);
                *idx += 1;

                let h = fnv1a_32(&key);
                new_h2a.insert(h, actor);
                new_a2h.insert(actor, h);
            }
        }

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
