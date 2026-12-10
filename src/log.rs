use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Mutex;

static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn init() {
    let _g = LOG_LOCK.lock().ok();
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open("koshmar_mp.log")
    {
        let _ = writeln!(f, "=== Koshmar MP Mod Log ===");
    }
}

pub fn info(msg: &str) {
    let _g = LOG_LOCK.lock().ok();
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("koshmar_mp.log")
    {
        let _ = writeln!(f, "[INFO] {}", msg);
    }
}

pub fn warn(msg: &str) {
    let _g = LOG_LOCK.lock().ok();
    if let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open("koshmar_mp.log")
    {
        let _ = writeln!(f, "[WARN] {}", msg);
    }
}
