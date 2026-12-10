use crate::log;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleA;

pub struct EngineAddresses {
    pub base: usize,
    pub gnames: usize,
    pub guobject_array: usize,
    pub gworld: usize,
    pub gengine: usize,
}

// Verified fallback RVAs for UE5.8.3 build CL-58210709
const FALLBACK_GNAMES_RVA: usize = 0x0a92_8fc0;
const FALLBACK_GUOBJECT_ARRAY_RVA: usize = 0x0a9f_6fc0;
const FALLBACK_GWORLD_RVA: usize = 0x0aa7_9bf0;
const FALLBACK_GENGINE_RVA: usize = 0x0aa7_c908;

unsafe fn get_text_slice(base: usize) -> Option<&'static [u8]> {
    let dos = base as *const u8;
    if *(dos as *const u16) != 0x5A4D {
        return None;
    }
    let lfanew = *(dos.add(0x3C) as *const u32) as usize;
    let nt = dos.add(lfanew);
    let nsec = *(nt.add(6) as *const u16) as usize;
    let opt_sz = *(nt.add(20) as *const u16) as usize;
    let sec_hdrs = nt.add(24 + opt_sz);

    for i in 0..nsec {
        let s = sec_hdrs.add(i * 40);
        let name = std::slice::from_raw_parts(s, 8);
        if name.starts_with(b".text") {
            let vsize = *(s.add(8) as *const u32) as usize;
            let vaddr = *(s.add(12) as *const u32) as usize;
            return Some(std::slice::from_raw_parts((base + vaddr) as *const u8, vsize));
        }
    }
    None
}

fn find_pattern(haystack: &[u8], pattern: &[Option<u8>]) -> Option<usize> {
    if pattern.is_empty() || haystack.len() < pattern.len() {
        return None;
    }
    let first = pattern[0]?;
    let limit = haystack.len() - pattern.len();
    let mut i = 0;
    while i <= limit {
        if haystack[i] == first {
            let mut matched = true;
            for (j, &p) in pattern.iter().enumerate().skip(1) {
                if let Some(b) = p {
                    if haystack[i + j] != b {
                        matched = false;
                        break;
                    }
                }
            }
            if matched {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

unsafe fn resolve_rip(text_base: usize, hit_off: usize, instr_off: usize, instr_len: usize, disp_off: usize) -> usize {
    let ptr = (text_base + hit_off + instr_off + disp_off) as *const i32;
    let disp = ptr.read_unaligned() as isize;
    ((text_base + hit_off + instr_off + instr_len) as isize + disp) as usize
}

pub unsafe fn locate_engine_addresses() -> Option<EngineAddresses> {
    let base = GetModuleHandleA(std::ptr::null()) as usize;
    if base == 0 {
        log::warn("GetModuleHandleA(NULL) returned 0");
        return None;
    }
    let text = get_text_slice(base)?;
    let text_base = text.as_ptr() as usize;

    // GNames: 74 09 48 8D 15 ?? ?? ?? ?? EB 16
    let pat_gnames = [
        Some(0x74), Some(0x09), Some(0x48), Some(0x8D), Some(0x15),
        None, None, None, None, Some(0xEB), Some(0x16),
    ];
    let gnames = match find_pattern(text, &pat_gnames) {
        Some(off) => resolve_rip(text_base, off, 2, 7, 3),
        None => {
            log::warn("GNames AOB miss, using fallback RVA");
            base + FALLBACK_GNAMES_RVA
        }
    };

    // GUObjectArray.ObjObjects: 48 8B 05 ?? ?? ?? ?? 48 8B 0C C8 48 8D 04 D1
    let pat_gobjects = [
        Some(0x48), Some(0x8B), Some(0x05), None, None, None, None,
        Some(0x48), Some(0x8B), Some(0x0C), Some(0xC8),
        Some(0x48), Some(0x8D), Some(0x04), Some(0xD1),
    ];
    let guobject_array = match find_pattern(text, &pat_gobjects) {
        Some(off) => resolve_rip(text_base, off, 0, 7, 3),
        None => {
            log::warn("GUObjectArray AOB miss, using fallback RVA");
            base + FALLBACK_GUOBJECT_ARRAY_RVA
        }
    };

    // GWorld: 48 8B 1D ?? ?? ?? ?? 48 85 DB 74 ?? 41 B0 01
    let pat_gworld = [
        Some(0x48), Some(0x8B), Some(0x1D), None, None, None, None,
        Some(0x48), Some(0x85), Some(0xDB), Some(0x74), None,
        Some(0x41), Some(0xB0), Some(0x01),
    ];
    let gworld = match find_pattern(text, &pat_gworld) {
        Some(off) => resolve_rip(text_base, off, 0, 7, 3),
        None => {
            log::warn("GWorld AOB miss, using fallback RVA");
            base + FALLBACK_GWORLD_RVA
        }
    };

    let gengine = base + FALLBACK_GENGINE_RVA;

    log::info(&format!(
        "Base={:#x} GNames={:#x} (RVA {:#x}) GObjects={:#x} (RVA {:#x}) GWorld={:#x} (RVA {:#x})",
        base,
        gnames,
        gnames.wrapping_sub(base),
        guobject_array,
        guobject_array.wrapping_sub(base),
        gworld,
        gworld.wrapping_sub(base),
    ));

    Some(EngineAddresses {
        base,
        gnames,
        guobject_array,
        gworld,
        gengine,
    })
}
