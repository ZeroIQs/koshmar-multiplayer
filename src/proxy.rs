use std::arch::global_asm;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

macro_rules! define_proxy_exports {
    ($($idx:expr => $name:ident),* $(,)?) => {
        #[no_mangle]
        pub static mut REAL_VERSION_FNS: [usize; 17] = [0; 17];

        pub unsafe fn init_version_proxy() {
            static LOADED: AtomicUsize = AtomicUsize::new(0);
            if LOADED.swap(1, Ordering::SeqCst) != 0 {
                return;
            }
            let hmod = LoadLibraryA(b"C:\\Windows\\System32\\version.dll\0".as_ptr());
            if hmod.is_null() {
                return;
            }
            $(
                let proc_name = concat!(stringify!($name), "\0");
                if let Some(f) = GetProcAddress(hmod, proc_name.as_ptr()) {
                    REAL_VERSION_FNS[$idx] = f as usize;
                }
            )*
        }

        $(
            global_asm!(
                concat!(".global ", stringify!($name)),
                concat!(stringify!($name), ":"),
                concat!("    lea rax, [rip + REAL_VERSION_FNS + ", stringify!($idx), " * 8]"),
                "    jmp qword ptr [rax]",
            );
        )*
    };
}

define_proxy_exports! {
    0 => GetFileVersionInfoA,
    1 => GetFileVersionInfoByHandle,
    2 => GetFileVersionInfoExA,
    3 => GetFileVersionInfoExW,
    4 => GetFileVersionInfoSizeA,
    5 => GetFileVersionInfoSizeExA,
    6 => GetFileVersionInfoSizeExW,
    7 => GetFileVersionInfoSizeW,
    8 => GetFileVersionInfoW,
    9 => VerFindFileA,
    10 => VerFindFileW,
    11 => VerInstallFileA,
    12 => VerInstallFileW,
    13 => VerLanguageNameA,
    14 => VerLanguageNameW,
    15 => VerQueryValueA,
    16 => VerQueryValueW,
}
