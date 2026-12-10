use crate::log;
use crate::ue5::scanner::EngineAddresses;
use crate::ue5::types::{
    is_readable, object_class_name, object_full_name, object_name, read_fname, read_ptr, read_u32,
    FChunkedFixedUObjectArray, UObject,
};
use std::fs::File;
use std::io::{BufWriter, Write};

use std::sync::atomic::{AtomicBool, Ordering};

const CHUNK_SIZE: i32 = 65536;
static LOGGED_OBJ_ARRAY: AtomicBool = AtomicBool::new(false);

pub unsafe fn resolve_uobject_array_info(addrs: &EngineAddresses) -> Option<(usize, i32, usize)> {
    if !is_readable(addrs.guobject_array, 0x28) {
        return None;
    }
    let arr = &*(addrs.guobject_array as *const FChunkedFixedUObjectArray);
    let objects_ptr = arr.objects as usize;
    if objects_ptr == 0 || !is_readable(objects_ptr, 8) {
        return None;
    }

    let f08 = arr.pre_allocated_or_max;
    let f0c = arr.field_0c;
    let f10 = arr.field_10;
    let f14 = arr.field_14;
    let f18 = arr.field_18;
    let f1c = arr.field_1c;
    let should_log = !LOGGED_OBJ_ARRAY.swap(true, Ordering::SeqCst);
    if should_log {
        log::info(&format!(
            "ObjArray hdr: Objects={:#x} +08={} +0c={} +10={} +14={} +18={} +1c={}",
            objects_ptr, f08, f0c, f10, f14, f18, f1c
        ));
    }

    // UE5.8 layout: +0x08=NumElements, +0x0C=MaxElements, +0x10=NumChunks, +0x14=MaxChunks
    let num_elements = if f0c > 10_000 && f08 > 1_000 && f08 <= f0c {
        f08
    } else if f08 > 10_000 && f0c > 1_000 && f0c <= f08 {
        f0c
    } else if f10 > 10_000 && f14 > 1_000 && f14 <= f10 {
        f14
    } else {
        let mut total = 0i32;
        for c in 0..64 {
            match read_ptr(objects_ptr + c * 8) {
                Some(p) if p != 0 => total += CHUNK_SIZE,
                _ => break,
            }
        }
        total
    };

    // Detect FUObjectItem object pointer offset (+0x00 vs +0x08) in stride 0x18
    let chunk0 = read_ptr(objects_ptr)?;
    let mut obj_offset = 0usize;
    if chunk0 != 0 {
        let p0 = read_ptr(chunk0).unwrap_or(0);
        let p8 = read_ptr(chunk0 + 0x08).unwrap_or(0);
        let ok0 = p0 != 0 && is_readable(p0, 0x28) && !object_name(addrs.gnames, p0 as *const UObject).is_empty();
        let ok8 = p8 != 0 && is_readable(p8, 0x28) && !object_name(addrs.gnames, p8 as *const UObject).is_empty();
        if !ok0 && ok8 {
            obj_offset = 0x08;
        }
        if should_log {
            let sample = if ok8 {
                object_full_name(addrs.gnames, p8 as *const UObject)
            } else if ok0 {
                object_full_name(addrs.gnames, p0 as *const UObject)
            } else {
                "<none>".into()
            };
            log::info(&format!(
                "Chunk0={:#x} +00={:#x}({}) +08={:#x}({}) -> obj_offset={:#x} sample='{}'",
                chunk0, p0, ok0, p8, ok8, obj_offset, sample
            ));
        }
    }

    Some((objects_ptr, num_elements, obj_offset))
}

#[inline]
fn is_plausible_ptr(p: usize) -> bool {
    p >= 0x10000 && p <= 0x0000_7FFF_FFFF_FFFF && (p & 7) == 0
}

pub unsafe fn for_each_object<F: FnMut(i32, *const UObject)>(
    addrs: &EngineAddresses,
    mut f: F,
) {
    let Some((objects_ptr, num_elements, obj_offset)) = resolve_uobject_array_info(addrs) else {
        return;
    };
    if num_elements <= 0 || num_elements > 4_000_000 {
        return;
    }
    let mut cached_chunk_idx = -1i32;
    let mut cached_chunk = 0usize;
    for i in 0..num_elements {
        let chunk_idx = i / CHUNK_SIZE;
        let in_chunk = (i % CHUNK_SIZE) as usize;
        if chunk_idx != cached_chunk_idx {
            cached_chunk_idx = chunk_idx;
            let raw = read_ptr(objects_ptr + (chunk_idx as usize) * 8).unwrap_or(0);
            // Validate the chunk once instead of calling VirtualQuery 65,536 times per chunk
            cached_chunk = if raw != 0 && is_readable(raw, 0x18) { raw } else { 0 };
        }
        if cached_chunk == 0 {
            continue;
        }
        let item_addr = cached_chunk + in_chunk * 0x18 + obj_offset;
        let obj_ptr = (item_addr as *const usize).read_unaligned();
        if !is_plausible_ptr(obj_ptr) {
            continue;
        }
        f(i, obj_ptr as *const UObject);
    }
}

pub unsafe fn dump_runtime_summary(addrs: &EngineAddresses, tag: &str) {
    let name0 = read_fname(addrs.gnames, 0).unwrap_or_else(|| "<ERR>".into());
    log::info(&format!("[{}] GNames[0] = '{}'", tag, name0));

    let world_ptr = read_ptr(addrs.gworld).unwrap_or(0);
    let world_name = if world_ptr != 0 {
        object_full_name(addrs.gnames, world_ptr as *const UObject)
    } else {
        "<null>".into()
    };
    log::info(&format!("[{}] GWorld={:#x} ({})", tag, world_ptr, world_name));

    let dump_path = format!("koshmar_dump_{}.txt", tag);
    let Ok(file) = File::create(&dump_path) else {
        log::warn("Failed to create dump file");
        return;
    };
    let mut out = BufWriter::new(file);
    let _ = writeln!(
        out,
        "=== Koshmar UE5.8 Runtime Dump ({}) ===\nGNames[0]={}\nGWorld={:#x} ({})\n",
        tag, name0, world_ptr, world_name
    );

    let mut total_valid = 0usize;
    let mut interesting = 0usize;
    for_each_object(addrs, |idx, obj| {
        total_valid += 1;
        let cls = object_class_name(addrs.gnames, obj);
        let name = object_name(addrs.gnames, obj);
        let full = object_full_name(addrs.gnames, obj);
        let is_core_class = (cls == "Class" || cls == "BlueprintGeneratedClass")
            && (name == "World"
                || name == "Level"
                || name == "Actor"
                || name == "Pawn"
                || name == "Character"
                || name == "Controller"
                || name == "PlayerController"
                || name == "GameModeBase"
                || name == "GameMode"
                || name == "GameInstance"
                || name == "LocalPlayer"
                || name == "Player"
                || name == "SceneComponent"
                || name == "CharacterMovementComponent"
                || name == "SkeletalMeshComponent"
                || name == "GameplayStatics"
                || full.starts_with("/Script/Nightmare.NPlayer")
                || full.starts_with("/Script/Nightmare.NCharacter")
                || full.starts_with("/Script/Nightmare.NGame")
                || full.starts_with("/Script/Nightmare.NightmareGame")
                || full.starts_with("/Script/Nightmare.NRift")
                || full.starts_with("/Script/Nightmare.NEnemy")
                || name.starts_with("BP_Player")
                || name.starts_with("BP_GameMode")
                || name.starts_with("BP_GameInstance"));

        if is_core_class {
            interesting += 1;
            let _ = writeln!(out, "[{:06}] ({}) {} @ {:#x}", idx, cls, full, obj as usize);
            dump_struct_properties(addrs, obj as usize, &mut out);
        }
    });

    let _ = out.flush();
    log::info(&format!(
        "[{}] Scanned {} valid objects, wrote {} key classes to {}",
        tag, total_valid, interesting, dump_path
    ));
}

unsafe fn dump_struct_properties(addrs: &EngineAddresses, ustruct: usize, out: &mut BufWriter<File>) {
    if !is_readable(ustruct, 0x60) {
        return;
    }
    let super_ptr = read_ptr(ustruct + 0x40).unwrap_or(0);
    let props_size = read_u32(ustruct + 0x58).unwrap_or(0);
    if super_ptr != 0 {
        let super_name = object_name(addrs.gnames, super_ptr as *const UObject);
        let _ = writeln!(out, "    Super={} Size={:#x}", super_name, props_size);
    }

    // Walk FField ChildProperties at +0x50
    // Compact UE5.3+ FField: VTable(+0x0), ClassPrivate(+0x8), Owner(+0x10, 8 bytes), Next(+0x18), NamePrivate(+0x20), Flags(+0x28)
    // FProperty: ArrayDim(+0x30), ElementSize(+0x34), PropertyFlags(+0x38), RepIndex(+0x40), Offset_Internal(+0x44)
    let mut field = read_ptr(ustruct + 0x50).unwrap_or(0);
    let mut count = 0;
    while field != 0 && count < 120 {
        if !is_readable(field, 0x50) {
            break;
        }
        // Auto-detect compact (+0x20) vs legacy (+0x28) NamePrivate
        let n20 = read_u32(field + 0x20).unwrap_or(0);
        let s20 = read_fname(addrs.gnames, n20).unwrap_or_default();
        let (next_off, prop_name, off_off) = if !s20.is_empty() && s20 != "None" && s20.is_ascii() {
            (0x18usize, s20, 0x44usize)
        } else {
            let n28 = read_u32(field + 0x28).unwrap_or(0);
            let s28 = read_fname(addrs.gnames, n28).unwrap_or_default();
            (0x20usize, s28, 0x4Cusize)
        };
        let fclass = read_ptr(field + 0x08).unwrap_or(0);
        let fclass_name = if fclass != 0 && is_readable(fclass, 8) {
            let fc_idx = read_u32(fclass).unwrap_or(0);
            read_fname(addrs.gnames, fc_idx).unwrap_or_default()
        } else {
            String::new()
        };
        let offset = read_u32(field + off_off).unwrap_or(0);
        if !prop_name.is_empty() {
            let _ = writeln!(out, "    +0x{:04x} {} ({})", offset, prop_name, fclass_name);
        }
        field = read_ptr(field + next_off).unwrap_or(0);
        count += 1;
    }
}
