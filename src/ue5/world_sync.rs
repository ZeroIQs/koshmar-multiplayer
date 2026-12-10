use crate::log;
use crate::ue5::gameplay::{reflect_function, ReflectedFunction};
use crate::ue5::process_event;
use crate::ue5::reflection::for_each_object;
use crate::ue5::scanner::EngineAddresses;
use crate::ue5::types::{
    is_readable, object_full_name, object_name, read_ptr, FName, UObject,
};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;

#[repr(C)]
struct FString {
    data: *const u16,
    num: i32,
    max: i32,
}

const OFF_CHAR_MESH: usize = 0x0328;

pub struct WorldSyncApi {
    pub gameplay_statics_cdo: *mut c_void,
    pub kismet_string_cdo: *mut c_void,
    pub fn_open_level: Option<ReflectedFunction>,
    pub fn_str_to_name: Option<ReflectedFunction>,
    pub fn_play_montage: Option<ReflectedFunction>,
    pub fn_play_montage_ptr: usize,
    pub fn_get_anim_instance: Option<ReflectedFunction>,
    pub fn_get_active_montage: Option<ReflectedFunction>,
    pub fn_montage_play: Option<ReflectedFunction>,
    pub montage_cache: HashMap<String, usize>,
    pub interaction_funcs: HashSet<usize>,
    pub interaction_func_names: HashMap<usize, String>,
}

unsafe impl Send for WorldSyncApi {}
unsafe impl Sync for WorldSyncApi {}

fn is_syncable_interaction_name(name: &str) -> bool {
    matches!(
        name,
        "Interact"
            | "OnInteract"
            | "BP_Interact"
            | "StartInteraction"
            | "OnInteractionStarted"
            | "ExecuteInteraction"
            | "PerformInteraction"
            | "TriggerInteraction"
            | "Unlock"
            | "OnUnlock"
            | "OpenDoor"
            | "CloseDoor"
            | "ToggleDoor"
            | "OpenChest"
            | "OnOpenChest"
            | "OnPickedUp"
            | "PickUp"
            | "Activate"
            | "OnActivate"
            | "Toggle"
            | "PullLever"
            | "UseElevator"
            | "StartElevator"
            | "MoveElevator"
            | "ActivateElevator"
    )
}

pub struct SignalFNames {
    pub signal_on: u32,
    pub signal_off: u32,
    pub on_signal_on: u32,
    pub on: u32,
    pub on_winning_cond: u32,
}

impl WorldSyncApi {
    pub unsafe fn resolve_signal_fnames(&self, addrs: &EngineAddresses) -> SignalFNames {
        // Scan GNames directly or use Conv_StringToName after ProcessEvent trampoline is ready
        let idx = |s: &str| self.string_to_fname(s).map(|f| f.comparison_index).unwrap_or(0);
        let mut sf = SignalFNames {
            signal_on: idx("SignalOn"),
            signal_off: idx("SignalOff"),
            on_signal_on: idx("OnSignalOn"),
            on: idx("On"),
            on_winning_cond: idx("OnWinningConditionMet"),
        };
        // Fallback: if any index is 0, scan existing UFunction objects in GUObjectArray
        if sf.signal_on == 0 || sf.on == 0 || sf.on_signal_on == 0 {
            for_each_object(addrs, |_, obj| {
                let name = object_name(addrs.gnames, obj);
                let ci = (*obj).name_private.comparison_index;
                match name.as_str() {
                    "SignalOn" if sf.signal_on == 0 => sf.signal_on = ci,
                    "SignalOff" if sf.signal_off == 0 => sf.signal_off = ci,
                    "OnSignalOn" if sf.on_signal_on == 0 => sf.on_signal_on = ci,
                    "On" if sf.on == 0 => sf.on = ci,
                    "OnWinningConditionMet" if sf.on_winning_cond == 0 => sf.on_winning_cond = ci,
                    _ => {}
                }
            });
        }
        log::info(&format!(
            "Resolved lock-free signal FNames: SignalOn={} SignalOff={} OnSignalOn={} On={} WinCond={}",
            sf.signal_on, sf.signal_off, sf.on_signal_on, sf.on, sf.on_winning_cond
        ));
        sf
    }

    pub unsafe fn preindex_montages(&mut self, addrs: &EngineAddresses) {
        self.montage_cache.clear();
        for_each_object(addrs, |_, obj| {
            let cls = crate::ue5::types::object_class_name(addrs.gnames, obj);
            if cls == "AnimMontage" {
                let name = object_name(addrs.gnames, obj);
                if !name.is_empty() {
                    self.montage_cache.insert(name, obj as usize);
                }
            }
        });
        log::info(&format!("Pre-indexed {} AnimMontage assets", self.montage_cache.len()));
    }

    pub unsafe fn resolve(addrs: &EngineAddresses) -> Self {
        let mut api = Self {
            gameplay_statics_cdo: std::ptr::null_mut(),
            kismet_string_cdo: std::ptr::null_mut(),
            fn_open_level: None,
            fn_str_to_name: None,
            fn_play_montage: None,
            fn_play_montage_ptr: 0,
            fn_get_anim_instance: None,
            fn_get_active_montage: None,
            fn_montage_play: None,
            montage_cache: HashMap::new(),
            interaction_funcs: HashSet::new(),
            interaction_func_names: HashMap::new(),
        };

        for_each_object(addrs, |_, obj| {
            let name = object_name(addrs.gnames, obj);
            match name.as_str() {
                "Default__GameplayStatics" => {
                    api.gameplay_statics_cdo = obj as *mut c_void;
                }
                "Default__KismetStringLibrary" => {
                    api.kismet_string_cdo = obj as *mut c_void;
                }
                "OpenLevel" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("GameplayStatics.") {
                        api.fn_open_level = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "Conv_StringToName" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("KismetStringLibrary.") {
                        api.fn_str_to_name = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "PlayAnimMontage" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("Engine.Character.") {
                        api.fn_play_montage_ptr = obj as usize;
                        api.fn_play_montage = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "GetAnimInstance" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("SkeletalMeshComponent.") {
                        api.fn_get_anim_instance = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "GetCurrentActiveMontage" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("AnimInstance.") {
                        api.fn_get_active_montage = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                "Montage_Play" => {
                    let full = object_full_name(addrs.gnames, obj);
                    if full.contains("AnimInstance.") {
                        api.fn_montage_play = Some(reflect_function(addrs.gnames, obj as usize));
                    }
                }
                _ => {
                    if is_syncable_interaction_name(&name) {
                        let cls = crate::ue5::types::object_class_name(addrs.gnames, obj);
                        if cls == "Function" {
                            let rf = reflect_function(addrs.gnames, obj as usize);
                            // Only auto-sync zero-param or tiny single-pointer functions to stay 100% crash-safe
                            if rf.params.len() <= 1 {
                                api.interaction_funcs.insert(obj as usize);
                                api.interaction_func_names.insert(obj as usize, name);
                            }
                        }
                    }
                }
            }
        });

        log::info(&format!(
            "WorldSyncApi resolved: OpenLevel={} StrToName={} GetAnimInst={} GetActiveMontage={} MontagePlay={} InteractionFuncs={}",
            api.fn_open_level.is_some(),
            api.fn_str_to_name.is_some(),
            api.fn_get_anim_instance.is_some(),
            api.fn_get_active_montage.is_some(),
            api.fn_montage_play.is_some(),
            api.interaction_funcs.len(),
        ));
        api
    }

    pub unsafe fn get_actor_anim_instance(&self, actor: usize) -> Option<usize> {
        if actor == 0 || !is_readable(actor + OFF_CHAR_MESH, 8) {
            return None;
        }
        let mesh = read_ptr(actor + OFF_CHAR_MESH)?;
        if mesh == 0 || !is_readable(mesh, 0x200) {
            return None;
        }
        let f = self.fn_get_anim_instance.as_ref()?;
        let mut buf = vec![0u8; f.params_size + 16];
        process_event::set_replaying(true);
        process_event::call_original(mesh as *mut c_void, f.ptr, buf.as_mut_ptr() as *mut c_void);
        process_event::set_replaying(false);
        let ret_off = *f.params.get("ReturnValue")?;
        let anim_inst = (buf.as_ptr().add(ret_off) as *const usize).read_unaligned();
        if anim_inst == 0 || !is_readable(anim_inst, 0x28) {
            None
        } else {
            Some(anim_inst)
        }
    }

    pub unsafe fn get_active_montage(&self, addrs: &EngineAddresses, actor: usize) -> Option<(usize, String)> {
        let anim_inst = self.get_actor_anim_instance(actor)?;
        let f = self.fn_get_active_montage.as_ref()?;
        let mut buf = vec![0u8; f.params_size + 16];
        process_event::set_replaying(true);
        process_event::call_original(anim_inst as *mut c_void, f.ptr, buf.as_mut_ptr() as *mut c_void);
        process_event::set_replaying(false);
        let ret_off = *f.params.get("ReturnValue")?;
        let montage = (buf.as_ptr().add(ret_off) as *const usize).read_unaligned();
        if montage == 0 || !is_readable(montage, 0x28) {
            return None;
        }
        let name = object_name(addrs.gnames, montage as *const UObject);
        if name.is_empty() {
            None
        } else {
            Some((montage, name))
        }
    }

    pub unsafe fn refresh_interaction_funcs(&mut self, addrs: &EngineAddresses) {
        self.interaction_funcs.clear();
        self.interaction_func_names.clear();
        for_each_object(addrs, |_, obj| {
            let name = object_name(addrs.gnames, obj);
            if is_syncable_interaction_name(&name) {
                let cls = crate::ue5::types::object_class_name(addrs.gnames, obj);
                if cls == "Function" {
                    let rf = reflect_function(addrs.gnames, obj as usize);
                    if rf.params.len() <= 1 {
                        self.interaction_funcs.insert(obj as usize);
                        self.interaction_func_names.insert(obj as usize, name);
                    }
                }
            }
        });
        log::info(&format!(
            "Refreshed {} syncable interaction functions for current map",
            self.interaction_funcs.len()
        ));
    }

    pub unsafe fn string_to_fname(&self, s: &str) -> Option<FName> {
        let cdo = self.kismet_string_cdo;
        let f = self.fn_str_to_name.as_ref()?;
        if cdo.is_null() {
            return None;
        }
        let mut wide: Vec<u16> = s.encode_utf16().collect();
        wide.push(0);
        let fstr = FString {
            data: wide.as_ptr(),
            num: wide.len() as i32,
            max: wide.len() as i32,
        };
        let mut buf = vec![0u8; f.params_size + 32];
        let base = buf.as_mut_ptr();
        if let Some(&o) = f.params.get("InString") {
            (base.add(o) as *mut FString).write_unaligned(fstr);
        }
        process_event::set_replaying(true);
        process_event::call_original(cdo, f.ptr, base as *mut c_void);
        process_event::set_replaying(false);
        let ret_off = *f.params.get("ReturnValue")?;
        Some((base.add(ret_off) as *const FName).read_unaligned())
    }

    pub unsafe fn open_level(&self, world: usize, level_name: &str) {
        let cdo = self.gameplay_statics_cdo;
        let Some(f) = self.fn_open_level.as_ref() else {
            return;
        };
        if cdo.is_null() || world == 0 || level_name.is_empty() {
            return;
        }
        let Some(fname) = self.string_to_fname(level_name) else {
            log::warn(&format!("Conv_StringToName failed for '{}'", level_name));
            return;
        };
        let mut buf = vec![0u8; f.params_size + 32];
        let base = buf.as_mut_ptr();
        if let Some(&o) = f.params.get("WorldContextObject") {
            (base.add(o) as *mut usize).write_unaligned(world);
        }
        if let Some(&o) = f.params.get("LevelName") {
            (base.add(o) as *mut FName).write_unaligned(fname);
        }
        if let Some(&o) = f.params.get("bAbsolute") {
            *base.add(o) = 1u8;
        }
        log::info(&format!("Auto-loading Host map: {}", level_name));
        process_event::set_replaying(true);
        process_event::call_original(cdo, f.ptr, base as *mut c_void);
        process_event::set_replaying(false);
    }

    pub unsafe fn play_montage_by_name(
        &mut self,
        addrs: &EngineAddresses,
        actor: usize,
        montage_name: &str,
        play_rate: f32,
    ) {
        if actor == 0 || !is_readable(actor, 0x200) || montage_name.is_empty() {
            return;
        }
        // O(1) lookup from pre-indexed montage cache (never scan 97k objects on Game Thread during combat!)
        let montage_ptr = self.montage_cache.get(montage_name).copied().unwrap_or(0);
        if montage_ptr == 0 || !is_readable(montage_ptr, 0x28) {
            return;
        }
        if object_name(addrs.gnames, montage_ptr as *const UObject) != montage_name {
            self.montage_cache.remove(montage_name);
            return;
        }

        // Prefer UAnimInstance::Montage_Play (works even when CharacterMovement tick is disabled)
        if let (Some(anim_inst), Some(ref f_mp)) =
            (self.get_actor_anim_instance(actor), &self.fn_montage_play)
        {
            let mut buf = vec![0u8; f_mp.params_size + 32];
            let base = buf.as_mut_ptr();
            if let Some(&o) = f_mp.params.get("MontageToPlay") {
                (base.add(o) as *mut usize).write_unaligned(montage_ptr);
            }
            if let Some(&o) = f_mp.params.get("InPlayRate") {
                (base.add(o) as *mut f32).write_unaligned(if play_rate > 0.01 { play_rate } else { 1.0 });
            }
            if let Some(&o) = f_mp.params.get("bStopAllMontages") {
                *base.add(o) = 1u8;
            }
            process_event::set_replaying(true);
            process_event::call_original(anim_inst as *mut c_void, f_mp.ptr, base as *mut c_void);
            process_event::set_replaying(false);
            return;
        }

        let Some(ref f) = self.fn_play_montage else {
            return;
        };
        let mut buf = vec![0u8; f.params_size + 32];
        let base = buf.as_mut_ptr();
        if let Some(&o) = f.params.get("AnimMontage") {
            (base.add(o) as *mut usize).write_unaligned(montage_ptr);
        }
        if let Some(&o) = f.params.get("InPlayRate") {
            (base.add(o) as *mut f32).write_unaligned(if play_rate > 0.01 { play_rate } else { 1.0 });
        }
        process_event::set_replaying(true);
        process_event::call_original(actor as *mut c_void, f.ptr, base as *mut c_void);
        process_event::set_replaying(false);
    }

    pub unsafe fn replay_interaction(
        &self,
        addrs: &EngineAddresses,
        actor_name: &str,
        func_name: &str,
        instigator: usize,
    ) {
        if actor_name.is_empty() || func_name.is_empty() {
            return;
        }
        let mut target_actor = 0usize;
        for_each_object(addrs, |_, obj| {
            if target_actor == 0 && object_name(addrs.gnames, obj) == actor_name {
                // Skip Default__ CDOs
                if !actor_name.starts_with("Default__") {
                    target_actor = obj as usize;
                }
            }
        });
        if target_actor == 0 || !is_readable(target_actor, 0x28) {
            return;
        }
        // Walk actor's UClass -> SuperStruct chain to find the matching UFunction
        let mut cls = (*(target_actor as *const UObject)).class_private as usize;
        let mut target_func = 0usize;
        for _ in 0..10 {
            if cls == 0 || !is_readable(cls, 0x60) {
                break;
            }
            let mut child = read_ptr(cls + 0x48).unwrap_or(0);
            for _ in 0..120 {
                if child == 0 || !is_readable(child, 0x38) {
                    break;
                }
                if object_name(addrs.gnames, child as *const UObject) == func_name {
                    target_func = child;
                    break;
                }
                // UField::Next is at +0x28 in UE5
                child = read_ptr(child + 0x28).unwrap_or(0);
            }
            if target_func != 0 {
                break;
            }
            cls = read_ptr(cls + 0x40).unwrap_or(0);
        }
        if target_func == 0 {
            return;
        }

        let rf = reflect_function(addrs.gnames, target_func);
        let mut buf = vec![0u8; rf.params_size + 32];
        if rf.params.len() == 1 && instigator != 0 {
            if let Some((pname, &off)) = rf.params.iter().next() {
                let lower = pname.to_lowercase();
                if lower.contains("actor")
                    || lower.contains("player")
                    || lower.contains("char")
                    || lower.contains("instigator")
                    || lower.contains("interactor")
                    || lower.contains("pawn")
                {
                    (buf.as_mut_ptr().add(off) as *mut usize).write_unaligned(instigator);
                }
            }
        }

        log::info(&format!(
            "Replaying shared interaction {}.{}()",
            actor_name, func_name
        ));
        process_event::set_replaying(true);
        process_event::call_original(
            target_actor as *mut c_void,
            target_func as *mut c_void,
            buf.as_mut_ptr() as *mut c_void,
        );
        process_event::set_replaying(false);
    }
}
