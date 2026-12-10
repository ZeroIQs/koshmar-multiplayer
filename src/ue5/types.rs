use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_READONLY, PAGE_READWRITE,
};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FName {
    pub comparison_index: u32,
    pub number: u32,
}

#[repr(C)]
pub struct UObject {
    pub vtable: *const *const usize,
    pub object_flags: u32,
    pub internal_index: i32,
    pub class_private: *const UObject,
    pub name_private: FName,
    pub outer_private: *const UObject,
}

#[repr(C)]
pub struct FUObjectItem {
    pub object: *const UObject,
    pub flags: i32,
    pub cluster_root_index: i32,
    pub serial_number: i32,
    pub ref_count: i32,
}

#[repr(C)]
pub struct FChunkedFixedUObjectArray {
    pub objects: *const *const FUObjectItem,
    pub pre_allocated_or_max: i32,
    pub field_0c: i32,
    pub field_10: i32,
    pub field_14: i32,
    pub field_18: i32,
    pub field_1c: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FVector {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FRotator {
    pub pitch: f64,
    pub yaw: f64,
    pub roll: f64,
}

pub fn is_readable(addr: usize, size: usize) -> bool {
    if addr < 0x10000 || addr > 0x0000_7FFF_FFFF_FFFF {
        return false;
    }
    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    let ret = unsafe {
        VirtualQuery(
            addr as *const _,
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    if ret == 0 || mbi.State != MEM_COMMIT {
        return false;
    }
    let prot = mbi.Protect & 0xFF;
    let ok = prot == PAGE_READONLY
        || prot == PAGE_READWRITE
        || prot == PAGE_EXECUTE_READ
        || prot == PAGE_EXECUTE_READWRITE;
    if !ok {
        return false;
    }
    let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
    addr.saturating_add(size) <= region_end
}

pub unsafe fn read_ptr(addr: usize) -> Option<usize> {
    if !is_readable(addr, 8) {
        return None;
    }
    Some((addr as *const usize).read_unaligned())
}

pub unsafe fn read_u32(addr: usize) -> Option<u32> {
    if !is_readable(addr, 4) {
        return None;
    }
    Some((addr as *const u32).read_unaligned())
}

pub unsafe fn read_u16(addr: usize) -> Option<u16> {
    if !is_readable(addr, 2) {
        return None;
    }
    Some((addr as *const u16).read_unaligned())
}

/// Reads an FName string from UE5's FNamePool (Blocks array starts at gnames + 0x10).
pub unsafe fn read_fname(gnames: usize, idx: u32) -> Option<String> {
    let block_idx = (idx >> 16) as usize;
    let offset = ((idx & 0xFFFF) as usize) * 2;
    if block_idx >= 8192 {
        return None;
    }
    let block_ptr = read_ptr(gnames + 0x10 + block_idx * 8)?;
    if block_ptr == 0 {
        return None;
    }
    let entry_addr = block_ptr + offset;
    let header = read_u16(entry_addr)?;
    let is_wide = (header & 1) != 0;
    let len = (header >> 6) as usize;
    if len == 0 || len > 512 {
        return None;
    }
    let str_addr = entry_addr + 2;
    if is_wide {
        if !is_readable(str_addr, len * 2) {
            return None;
        }
        let slice = std::slice::from_raw_parts(str_addr as *const u16, len);
        Some(String::from_utf16_lossy(slice))
    } else {
        if !is_readable(str_addr, len) {
            return None;
        }
        let slice = std::slice::from_raw_parts(str_addr as *const u8, len);
        Some(String::from_utf8_lossy(slice).into_owned())
    }
}

pub unsafe fn object_name(gnames: usize, obj: *const UObject) -> String {
    if !is_readable(obj as usize, std::mem::size_of::<UObject>()) {
        return String::new();
    }
    let fname = (*obj).name_private;
    let mut s = read_fname(gnames, fname.comparison_index).unwrap_or_default();
    if fname.number > 0 {
        s.push_str(&format!("_{}", fname.number - 1));
    }
    s
}

pub unsafe fn object_class_name(gnames: usize, obj: *const UObject) -> String {
    if !is_readable(obj as usize, std::mem::size_of::<UObject>()) {
        return String::new();
    }
    let cls = (*obj).class_private;
    if cls.is_null() {
        return String::new();
    }
    object_name(gnames, cls)
}

pub unsafe fn object_full_name(gnames: usize, obj: *const UObject) -> String {
    let mut parts = Vec::new();
    let mut cur = obj;
    for _ in 0..8 {
        if cur.is_null() || !is_readable(cur as usize, std::mem::size_of::<UObject>()) {
            break;
        }
        parts.push(object_name(gnames, cur));
        cur = (*cur).outer_private;
    }
    parts.reverse();
    parts.join(".")
}
