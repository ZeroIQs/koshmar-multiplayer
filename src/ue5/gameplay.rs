use crate::log;
use crate::ue5::process_event;
use crate::ue5::reflection::for_each_object;
use crate::ue5::scanner::EngineAddresses;
use crate::ue5::types::{
    is_readable, object_full_name, object_name, read_fname, read_ptr, read_u32, FRotator, FVector,
    UObject,
};
use std::collections::HashMap;
use std::ffi::c_void;

// Verified UE5.8.3 offsets from live dump
const OFF_WORLD_GAME_INSTANCE: usize = 0x0228;
const OFF_GI_LOCAL_PLAYERS: usize = 0x0038;
const OFF_PLAYER_CONTROLLER: usize = 0x0030;
const OFF_PC_ACK_PAWN: usize = 0x0350;
const OFF_ACTOR_ROOT_COMP: usize = 0x01B8;
const OFF_CHAR_MESH: usize = 0x0328;
const OFF_CHAR_MOVEMENT: usize = 0x0330;
const OFF_SCENE_REL_LOC: usize = 0x0148;
const OFF_SCENE_REL_ROT: usize = 0x0160;
const OFF_SCENE_VELOCITY: usize = 0x0190;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct FTransform {
    rot: [f64; 4],   // FQuat (x, y, z, w)
    trans: [f64; 3], // FVector
    _pad1: f64,
    scale: [f64; 3], // FVector
    _pad2: f64,
}

impl FTransform {
    fn from_pos_rot(pos: [f64; 3], rot_deg: [f64; 3]) -> Self {
        let q = euler_deg_to_quat(rot_deg[0], rot_deg[1], rot_deg[2]);
        Self {
            rot: q,
            trans: pos,
            _pad1: 0.0,
            scale: [1.0, 1.0, 1.0],
            _pad2: 0.0,
        }
    }
}

fn euler_deg_to_quat(pitch_deg: f64, yaw_deg: f64, roll_deg: f64) -> [f64; 4] {
    let half = std::f64::consts::PI / 360.0;
    let (sp, cp) = (pitch_deg * half).sin_cos();
    let (sy, cy) = (yaw_deg * half).sin_cos();
    let (sr, cr) = (roll_deg * half).sin_cos();
    [
        cr * sp * sy - sr * cp * cy,
        -cr * sp * cy - sr * cp * sy,
        cr * cp * sy - sr * sp * cy,
        cr * cp * cy + sr * sp * sy,
    ]
}

pub struct ReflectedFunction {
    pub ptr: *mut c_void,
    pub params_size: usize,
    pub params: HashMap<String, usize>,
}

pub struct GameplayApi {
    pub gameplay_statics_cdo: *mut c_void,
    pub engine_character_class: usize,
    pub fn_begin_spawn: Option<ReflectedFunction>,
    pub fn_finish_spawn: Option<ReflectedFunction>,
    pub fn_set_loc_rot: Option<ReflectedFunction>,
    pub fn_destroy_actor: Option<ReflectedFunction>,
    pub fn_set_collision: Option<ReflectedFunction>,
    pub fn_set_comp_tick: Option<ReflectedFunction>,
    pub fn_set_skinned_asset: Option<ReflectedFunction>,
    pub fn_set_anim_class: Option<ReflectedFunction>,
    pub off_cmc_velocity: usize,
    pub off_cmc_accel: usize,
    pub off_cmc_movement_mode: usize,
    pub off_mesh_skinned_asset: usize,
    pub off_mesh_anim_class: usize,
}

unsafe impl Send for GameplayApi {}
unsafe impl Sync for GameplayApi {}

pub unsafe fn reflect_function(gnames: usize, ufunc: usize) -> ReflectedFunction {
    let params_size = read_u32(ufunc + 0x58).unwrap_or(0) as usize;
    let mut params = HashMap::new();
    let mut field = read_ptr(ufunc + 0x50).unwrap_or(0);
    for _ in 0..32 {
        if field == 0 || !is_readable(field, 0x50) {
            break;
        }
        let n20 = read_u32(field + 0x20).unwrap_or(0);
        let s20 = read_fname(gnames, n20).unwrap_or_default();
        let (next_off, pname, off_off) = if !s20.is_empty() && s20 != "None" && s20.is_ascii() {
            (0x18usize, s20, 0x44usize)
        } else {
            let n28 = read_u32(field + 0x28).unwrap_or(0);
            let s28 = read_fname(gnames, n28).unwrap_or_default();
            (0x20usize, s28, 0x4Cusize)
        };
        let offset = read_u32(field + off_off).unwrap_or(0) as usize;
        if !pname.is_empty() {
            params.insert(pname, offset);
        }
        field = read_ptr(field + next_off).unwrap_or(0);
    }
    ReflectedFunction {
        ptr: ufunc as *mut c_void,
        params_size: params_size.max(0x100),
        params,
    }
}

unsafe fn find_property_offset(gnames: usize, mut ustruct: usize, target: &str) -> Option<usize> {
    for _ in 0..8 {
        if ustruct == 0 || !is_readable(ustruct, 0x60) {
            break;
        }
        let mut field = read_ptr(ustruct + 0x50).unwrap_or(0);
        for _ in 0..160 {
            if field == 0 || !is_readable(field, 0x50) {
                break;
            }
            let n20 = read_u32(field + 0x20).unwrap_or(0);
            let s20 = read_fname(gnames, n20).unwrap_or_default();
            let (next_off, pname, off_off) = if !s20.is_empty() && s20 != "None" && s20.is_ascii() {
                (0x18usize, s20, 0x44usize)
            } else {
                let n28 = read_u32(field + 0x28).unwrap_or(0);
                let s28 = read_fname(gnames, n28).unwrap_or_default();
                (0x20usize, s28, 0x4Cusize)
            };
            if pname == target {
                return Some(read_u32(field + off_off).unwrap_or(0) as usize);
            }
            field = read_ptr(field + next_off).unwrap_or(0);
        }
        ustruct = read_ptr(ustruct + 0x40).unwrap_or(0);
    }
    None
}

impl GameplayApi {
    pub unsafe fn resolve(addrs: &EngineAddresses) -> Self {
        let mut api = Self {
            gameplay_statics_cdo: std::ptr::null_mut(),
            engine_character_class: 0,
            fn_begin_spawn: None,
            fn_finish_spawn: None,
            fn_set_loc_rot: None,
            fn_destroy_actor: None,
            fn_set_collision: None,
            fn_set_comp_tick: None,
            fn_set_skinned_asset: None,
            fn_set_anim_class: None,
            off_cmc_velocity: 0,
            off_cmc_accel: 0,
            off_cmc_movement_mode: 0,
            off_mesh_skinned_asset: 0,
            off_mesh_anim_class: 0,
        };

        for_each_object(addrs, |_, obj| {
            let name = object_name(addrs.gnames, obj);
            match name.as_str() {
                "Default__GameplayStatics" => {
                    api.gameplay_statics_cdo = obj as *mut c_void;
                }
                "Character" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full == "/Script/Engine.Character" {
                        api.engine_character_class = obj as usize;
                    }
                }
                "SkeletalMeshComponent" => {
                    if api.off_mesh_skinned_asset == 0 {
                        if let Some(o) = find_property_offset(addrs.gnames, obj as usize, "SkinnedAsset")
                            .or_else(|| find_property_offset(addrs.gnames, obj as usize, "SkeletalMesh"))
                        {
                            api.off_mesh_skinned_asset = o;
                        }
                    }
                    if api.off_mesh_anim_class == 0 {
                        if let Some(o) = find_property_offset(addrs.gnames, obj as usize, "AnimClass") {
                            api.off_mesh_anim_class = o;
                        }
                    }
                }
                "SetSkinnedAssetAndUpdate" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("SkinnedMeshComponent.") {
                        api.fn_set_skinned_asset = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "SetAnimInstanceClass" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("SkeletalMeshComponent.") {
                        api.fn_set_anim_class = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "CharacterMovementComponent" => {
                    if api.off_cmc_velocity == 0 {
                        if let Some(o) = find_property_offset(addrs.gnames, obj as usize, "Velocity") {
                            api.off_cmc_velocity = o;
                        }
                    }
                    if api.off_cmc_accel == 0 {
                        if let Some(o) = find_property_offset(addrs.gnames, obj as usize, "Acceleration") {
                            api.off_cmc_accel = o;
                        }
                    }
                    if api.off_cmc_movement_mode == 0 {
                        if let Some(o) = find_property_offset(addrs.gnames, obj as usize, "MovementMode") {
                            api.off_cmc_movement_mode = o;
                        }
                    }
                }
                "BeginDeferredActorSpawnFromClass" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("GameplayStatics.") {
                        api.fn_begin_spawn = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "FinishSpawningActor" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("GameplayStatics.") {
                        api.fn_finish_spawn = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "K2_SetActorLocationAndRotation" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("Engine.Actor.") {
                        api.fn_set_loc_rot = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "K2_DestroyActor" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("Engine.Actor.") {
                        api.fn_destroy_actor = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "SetActorEnableCollision" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("Engine.Actor.") {
                        api.fn_set_collision = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "SetComponentTickEnabled" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("ActorComponent.") {
                        api.fn_set_comp_tick = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                _ => {}
            }
        });

        log::info(&format!(
            "GameplayApi resolved: CharClass={:#x} SetMesh={} SetAnimCls={} MeshOff={:#x} AnimClsOff={:#x} CMC_Vel={:#x} CMC_Mode={:#x}",
            api.engine_character_class,
            api.fn_set_skinned_asset.is_some(),
            api.fn_set_anim_class.is_some(),
            api.off_mesh_skinned_asset,
            api.off_mesh_anim_class,
            api.off_cmc_velocity,
            api.off_cmc_movement_mode,
        ));
        api
    }

    /// Spawns a clean /Script/Engine.Character puppet and copies the local player's mesh + AnimClass.
    /// Avoids running BP_Player_Base_C::BeginPlay so the puppet never steals input, abilities, or HUD.
    pub unsafe fn spawn_clean_puppet(
        &self,
        world: usize,
        local_pawn: usize,
        fallback_class: usize,
        pos: [f64; 3],
        rot: [f64; 3],
    ) -> Option<usize> {
        let can_copy_mesh = self.engine_character_class != 0
            && self.fn_set_skinned_asset.is_some()
            && self.off_mesh_skinned_asset != 0
            && local_pawn != 0;
        let spawn_class = if can_copy_mesh {
            self.engine_character_class
        } else {
            fallback_class
        };

        let spawned = self.spawn_actor_of_class(world, spawn_class, pos, rot)?;

        if can_copy_mesh {
            if let (Some(src_mesh), Some(dst_mesh)) = (
                read_ptr(local_pawn + OFF_CHAR_MESH),
                read_ptr(spawned + OFF_CHAR_MESH),
            ) {
                if src_mesh != 0 && dst_mesh != 0 && is_readable(src_mesh, 0x600) && is_readable(dst_mesh, 0x600) {
                    // Copy mesh relative offset & rotation (typically Z=-90, Yaw=-90 on UE Characters)
                    if is_readable(src_mesh + OFF_SCENE_REL_ROT, 24) && is_readable(dst_mesh + OFF_SCENE_REL_ROT, 24) {
                        let mloc = ((src_mesh + OFF_SCENE_REL_LOC) as *const FVector).read_unaligned();
                        let mrot = ((src_mesh + OFF_SCENE_REL_ROT) as *const FRotator).read_unaligned();
                        ((dst_mesh + OFF_SCENE_REL_LOC) as *mut FVector).write_unaligned(mloc);
                        ((dst_mesh + OFF_SCENE_REL_ROT) as *mut FRotator).write_unaligned(mrot);
                    }
                    // Copy SkeletalMesh asset
                    if let Some(asset) = read_ptr(src_mesh + self.off_mesh_skinned_asset) {
                        if asset != 0 {
                            if let Some(ref f_mesh) = self.fn_set_skinned_asset {
                                let mut buf = vec![0u8; f_mesh.params_size + 16];
                                if let Some(&o) = f_mesh.params.get("NewMesh") {
                                    (buf.as_mut_ptr().add(o) as *mut usize).write_unaligned(asset);
                                }
                                if let Some(&o) = f_mesh.params.get("bReinitPose") {
                                    buf[o] = 1u8;
                                }
                                process_event::set_replaying(true);
                                process_event::call_original(
                                    dst_mesh as *mut c_void,
                                    f_mesh.ptr,
                                    buf.as_mut_ptr() as *mut c_void,
                                );
                                process_event::set_replaying(false);
                            }
                        }
                    }
                    // Copy AnimBlueprint class so walk/run/jump/montage animations play identically
                    if self.off_mesh_anim_class != 0 {
                        if let Some(anim_cls) = read_ptr(src_mesh + self.off_mesh_anim_class) {
                            if anim_cls != 0 {
                                if let Some(ref f_anim) = self.fn_set_anim_class {
                                    let mut buf = vec![0u8; f_anim.params_size + 16];
                                    if let Some(&o) = f_anim.params.get("NewClass") {
                                        (buf.as_mut_ptr().add(o) as *mut usize).write_unaligned(anim_cls);
                                    }
                                    process_event::set_replaying(true);
                                    process_event::call_original(
                                        dst_mesh as *mut c_void,
                                        f_anim.ptr,
                                        buf.as_mut_ptr() as *mut c_void,
                                    );
                                    process_event::set_replaying(false);
                                }
                            }
                        }
                    }
                }
            }
        }

        Some(spawned)
    }

    pub unsafe fn spawn_actor_of_class(
        &self,
        world: usize,
        actor_class: usize,
        pos: [f64; 3],
        rot: [f64; 3],
    ) -> Option<usize> {
        let cdo = self.gameplay_statics_cdo;
        if cdo.is_null() || world == 0 || actor_class == 0 {
            return None;
        }
        let f_begin = self.fn_begin_spawn.as_ref()?;
        let f_finish = self.fn_finish_spawn.as_ref()?;

        let xform = FTransform::from_pos_rot(pos, rot);

        // 1. BeginDeferredActorSpawnFromClass
        let mut buf = vec![0u8; f_begin.params_size + 32];
        let base = buf.as_mut_ptr();
        if let Some(&o) = f_begin.params.get("WorldContextObject") {
            (base.add(o) as *mut usize).write_unaligned(world);
        }
        if let Some(&o) = f_begin.params.get("ActorClass") {
            (base.add(o) as *mut usize).write_unaligned(actor_class);
        }
        if let Some(&o) = f_begin.params.get("SpawnTransform") {
            (base.add(o) as *mut FTransform).write_unaligned(xform);
        }
        if let Some(&o) = f_begin.params.get("CollisionHandlingOverride") {
            // 1 = AlwaysSpawn
            *base.add(o) = 1u8;
        }
        process_event::call_original(cdo, f_begin.ptr, base as *mut c_void);

        let ret_off = *f_begin.params.get("ReturnValue")?;
        let spawned = (base.add(ret_off) as *const usize).read_unaligned();
        if spawned == 0 {
            return None;
        }

        // 2. FinishSpawningActor
        let mut fbuf = vec![0u8; f_finish.params_size + 32];
        let fbase = fbuf.as_mut_ptr();
        if let Some(&o) = f_finish.params.get("Actor") {
            (fbase.add(o) as *mut usize).write_unaligned(spawned);
        }
        if let Some(&o) = f_finish.params.get("SpawnTransform") {
            (fbase.add(o) as *mut FTransform).write_unaligned(xform);
        }
        process_event::call_original(cdo, f_finish.ptr, fbase as *mut c_void);

        // Disable collision on remote puppet so players don't block each other
        if let Some(f_col) = self.fn_set_collision.as_ref() {
            let mut cbuf = vec![0u8; f_col.params_size + 16];
            if let Some(&o) = f_col.params.get("bNewActorEnableCollision") {
                cbuf[o] = 0u8;
            }
            process_event::call_original(spawned as *mut c_void, f_col.ptr, cbuf.as_mut_ptr() as *mut c_void);
        }

        // Disable CharacterMovementComponent tick so gravity never pulls the puppet through the floor
        if let Some(cmc) = read_ptr(spawned + OFF_CHAR_MOVEMENT) {
            if cmc != 0 && is_readable(cmc, 0x200) {
                if let Some(f_tick) = self.fn_set_comp_tick.as_ref() {
                    let mut tbuf = vec![0u8; f_tick.params_size + 16];
                    if let Some(&o) = f_tick.params.get("bEnabled") {
                        tbuf[o] = 0u8;
                    }
                    process_event::call_original(cmc as *mut c_void, f_tick.ptr, tbuf.as_mut_ptr() as *mut c_void);
                }
                if self.off_cmc_movement_mode != 0 && is_readable(cmc + self.off_cmc_movement_mode, 1) {
                    // 1 = MOVE_Walking (keeps character in grounded idle/walk/run AnimBP state)
                    *((cmc + self.off_cmc_movement_mode) as *mut u8) = 1u8;
                }
            }
        }

        log::info(&format!("Spawned remote player puppet @ {:#x}", spawned));
        Some(spawned)
    }

    pub unsafe fn set_actor_transform_and_vel(
        &self,
        actor: usize,
        pos: [f64; 3],
        rot: [f64; 3],
        vel: [f64; 3],
        movement_mode: u8,
        force_teleport: bool,
    ) {
        if actor == 0 || !is_readable(actor, 0x350) {
            return;
        }
        if let Some(f_set) = self.fn_set_loc_rot.as_ref() {
            let mut buf = vec![0u8; f_set.params_size + 32];
            let base = buf.as_mut_ptr();
            if let Some(&o) = f_set.params.get("NewLocation") {
                (base.add(o) as *mut FVector).write_unaligned(FVector { x: pos[0], y: pos[1], z: pos[2] });
            }
            if let Some(&o) = f_set.params.get("NewRotation") {
                (base.add(o) as *mut FRotator).write_unaligned(FRotator { pitch: rot[0], yaw: rot[1], roll: rot[2] });
            }
            if let Some(&o) = f_set.params.get("bSweep") {
                *base.add(o) = 0u8;
            }
            if let Some(&o) = f_set.params.get("bTeleport") {
                *base.add(o) = if force_teleport { 1u8 } else { 0u8 };
            }
            process_event::call_original(actor as *mut c_void, f_set.ptr, base as *mut c_void);
        }

        // Write velocity to RootComponent and CharacterMovementComponent so AnimBP plays real walk/run/jump anims
        if let Some(root) = read_ptr(actor + OFF_ACTOR_ROOT_COMP) {
            if root != 0 && is_readable(root + OFF_SCENE_VELOCITY, 24) {
                let vptr = (root + OFF_SCENE_VELOCITY) as *mut FVector;
                vptr.write_unaligned(FVector { x: vel[0], y: vel[1], z: vel[2] });
            }
        }
        if let Some(cmc) = read_ptr(actor + OFF_CHAR_MOVEMENT) {
            if cmc != 0 {
                if self.off_cmc_velocity != 0 && is_readable(cmc + self.off_cmc_velocity, 24) {
                    let vptr = (cmc + self.off_cmc_velocity) as *mut FVector;
                    vptr.write_unaligned(FVector { x: vel[0], y: vel[1], z: vel[2] });
                }
                if self.off_cmc_accel != 0 && is_readable(cmc + self.off_cmc_accel, 24) {
                    let speed_sq = vel[0] * vel[0] + vel[1] * vel[1];
                    let accel = if speed_sq > 25.0 {
                        FVector { x: vel[0], y: vel[1], z: 0.0 }
                    } else {
                        FVector::default()
                    };
                    ((cmc + self.off_cmc_accel) as *mut FVector).write_unaligned(accel);
                }
                if self.off_cmc_movement_mode != 0 && is_readable(cmc + self.off_cmc_movement_mode, 1) {
                    let mode = if movement_mode == 0 { 1u8 } else { movement_mode };
                    *((cmc + self.off_cmc_movement_mode) as *mut u8) = mode;
                }
            }
        }
    }

    pub unsafe fn read_actor_movement_mode(&self, actor: usize) -> u8 {
        if actor == 0 || self.off_cmc_movement_mode == 0 {
            return 1;
        }
        let Some(cmc) = read_ptr(actor + OFF_CHAR_MOVEMENT) else {
            return 1;
        };
        if cmc == 0 || !is_readable(cmc + self.off_cmc_movement_mode, 1) {
            return 1;
        }
        *((cmc + self.off_cmc_movement_mode) as *const u8)
    }

    pub unsafe fn destroy_actor(&self, actor: usize) {
        if actor == 0 || !is_readable(actor, 0x28) {
            return;
        }
        if let Some(f_del) = self.fn_destroy_actor.as_ref() {
            let mut buf = vec![0u8; f_del.params_size + 16];
            process_event::call_original(actor as *mut c_void, f_del.ptr, buf.as_mut_ptr() as *mut c_void);
        }
    }
}

pub unsafe fn get_current_world(addrs: &EngineAddresses) -> usize {
    read_ptr(addrs.gworld).unwrap_or(0)
}

pub unsafe fn get_world_name(addrs: &EngineAddresses, world: usize) -> String {
    if world == 0 {
        return String::new();
    }
    object_name(addrs.gnames, world as *const UObject)
}

pub unsafe fn get_local_player_pawn(addrs: &EngineAddresses) -> Option<(usize, usize)> {
    let world = get_current_world(addrs);
    if world == 0 {
        return None;
    }
    let gi = read_ptr(world + OFF_WORLD_GAME_INSTANCE)?;
    if gi == 0 {
        return None;
    }
    // TArray<ULocalPlayer*> Data pointer at +0x00, Num at +0x08
    let lp_data = read_ptr(gi + OFF_GI_LOCAL_PLAYERS)?;
    let lp_num = read_u32(gi + OFF_GI_LOCAL_PLAYERS + 8)?;
    if lp_data == 0 || lp_num == 0 {
        return None;
    }
    let lp0 = read_ptr(lp_data)?;
    if lp0 == 0 {
        return None;
    }
    let pc = read_ptr(lp0 + OFF_PLAYER_CONTROLLER)?;
    if pc == 0 {
        return None;
    }
    let pawn = read_ptr(pc + OFF_PC_ACK_PAWN)?;
    if pawn == 0 || !is_readable(pawn, 0x200) {
        return None;
    }
    let cls = (*(pawn as *const UObject)).class_private as usize;
    Some((pawn, cls))
}

pub unsafe fn read_actor_state(actor: usize) -> Option<([f64; 3], [f64; 3], [f64; 3])> {
    let root = read_ptr(actor + OFF_ACTOR_ROOT_COMP)?;
    if root == 0 || !is_readable(root + OFF_SCENE_VELOCITY, 24) {
        return None;
    }
    let loc = ((root + OFF_SCENE_REL_LOC) as *const FVector).read_unaligned();
    let rot = ((root + OFF_SCENE_REL_ROT) as *const FRotator).read_unaligned();
    let vel = ((root + OFF_SCENE_VELOCITY) as *const FVector).read_unaligned();
    Some(([loc.x, loc.y, loc.z], [rot.pitch, rot.yaw, rot.roll], [vel.x, vel.y, vel.z]))
}
