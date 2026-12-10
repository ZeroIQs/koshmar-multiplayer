use crate::log;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

const SEND_UNRELIABLE_NO_NAGLE: i32 = 5;
const SEND_RELIABLE: i32 = 8;
const STEAM_CHANNEL: i32 = 0;
const CALLBACK_SESSION_REQUEST: i32 = 1251; // SteamNetworkingMessagesSessionRequest_t

/// SteamNetworkingIdentity raw layout (136 bytes in Steamworks SDK v1.64):
/// +0x00: m_eType (i32) = 16 (k_ESteamNetworkingIdentityType_SteamID)
/// +0x04: m_cbSize (i32) = 8
/// +0x08: m_steamID64 (u64)
#[repr(C)]
#[derive(Clone, Copy)]
struct SteamNetworkingIdentity {
    e_type: i32,
    cb_size: i32,
    steam_id64: u64,
    _pad: [u8; 120],
}

impl SteamNetworkingIdentity {
    fn from_steam_id(id: u64) -> Self {
        Self {
            e_type: 16,
            cb_size: 8,
            steam_id64: id,
            _pad: [0u8; 120],
        }
    }
}

#[repr(C)]
struct SteamNetworkingMessage {
    data: *const u8,
    size: i32,
    conn: u32,
    identity_peer: SteamNetworkingIdentity,
    conn_user_data: i64,
    time_received: i64,
    message_number: i64,
    free_data: Option<unsafe extern "C" fn(*mut SteamNetworkingMessage)>,
    release: Option<unsafe extern "C" fn(*mut SteamNetworkingMessage)>,
    channel: i32,
    flags: i32,
    user_data: i64,
}

type FnGetMsgs = unsafe extern "C" fn() -> *mut c_void;
type FnGetUser = unsafe extern "C" fn() -> *mut c_void;
type FnGetSteamId = unsafe extern "C" fn(*mut c_void) -> u64;
type FnSendToUser = unsafe extern "C" fn(*mut c_void, *const SteamNetworkingIdentity, *const c_void, u32, i32, i32) -> i32;
type FnRecvChan = unsafe extern "C" fn(*mut c_void, i32, *mut *mut SteamNetworkingMessage, i32) -> i32;
type FnAcceptSession = unsafe extern "C" fn(*mut c_void, *const SteamNetworkingIdentity) -> bool;
type FnCloseSession = unsafe extern "C" fn(*mut c_void, *const SteamNetworkingIdentity) -> bool;
type FnRegisterCallback = unsafe extern "C" fn(*mut c_void, i32);

#[repr(C)]
struct CCallbackVTable {
    run_a: unsafe extern "C" fn(*mut c_void, *mut c_void),
    run_b: unsafe extern "C" fn(*mut c_void, *mut c_void, bool, u64),
    get_size: unsafe extern "C" fn(*mut c_void) -> i32,
}

#[repr(C)]
struct CCallbackBase {
    vtable: *const CCallbackVTable,
    flags: u8,
    _pad: [u8; 3],
    i_callback: i32,
}

unsafe impl Sync for CCallbackVTable {}
unsafe impl Sync for CCallbackBase {}

static CB_REGISTERED: AtomicBool = AtomicBool::new(false);
static CB_ACCEPT_HOST: AtomicBool = AtomicBool::new(false);
static CB_IFACE: AtomicUsize = AtomicUsize::new(0);
static CB_ACCEPT_FN: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn on_session_request_a(_this: *mut c_void, pv_param: *mut c_void) {
    handle_session_request(pv_param);
}

unsafe extern "C" fn on_session_request_b(_this: *mut c_void, pv_param: *mut c_void, _io_fail: bool, _call: u64) {
    handle_session_request(pv_param);
}

unsafe extern "C" fn get_session_request_size(_this: *mut c_void) -> i32 {
    std::mem::size_of::<SteamNetworkingIdentity>() as i32
}

unsafe fn handle_session_request(pv_param: *mut c_void) {
    if pv_param.is_null() || !CB_ACCEPT_HOST.load(Ordering::Acquire) {
        return;
    }
    let iface = CB_IFACE.load(Ordering::Acquire) as *mut c_void;
    let fn_ptr = CB_ACCEPT_FN.load(Ordering::Acquire);
    if iface.is_null() || fn_ptr == 0 {
        return;
    }
    let ident = &*(pv_param as *const SteamNetworkingIdentity);
    let accept: FnAcceptSession = std::mem::transmute(fn_ptr);
    let ok = accept(iface, ident);
    log::info(&format!(
        "Auto-accepted Steam P2P session request from SteamID64={} (ok={})",
        ident.steam_id64, ok
    ));
}

static SESSION_CB_VTABLE: CCallbackVTable = CCallbackVTable {
    run_a: on_session_request_a,
    run_b: on_session_request_b,
    get_size: get_session_request_size,
};

static mut SESSION_CB: CCallbackBase = CCallbackBase {
    vtable: &SESSION_CB_VTABLE,
    flags: 0,
    _pad: [0; 3],
    i_callback: CALLBACK_SESSION_REQUEST,
};

unsafe fn ensure_session_callback_registered(api: &SteamMsgApi) {
    CB_IFACE.store(api.iface as usize, Ordering::Release);
    CB_ACCEPT_FN.store(api.accept_session as usize, Ordering::Release);
    CB_ACCEPT_HOST.store(true, Ordering::Release);
    if CB_REGISTERED.swap(true, Ordering::SeqCst) {
        return;
    }
    let hmod = GetModuleHandleA(b"steam_api64.dll\0".as_ptr());
    if hmod.is_null() {
        return;
    }
    if let Some(reg) = load_proc::<FnRegisterCallback>(hmod, b"SteamAPI_RegisterCallback\0") {
        reg(std::ptr::addr_of_mut!(SESSION_CB) as *mut c_void, CALLBACK_SESSION_REQUEST);
        log::info("Registered SteamNetworkingMessagesSessionRequest_t (1251) auto-accept callback");
    }
}

struct SteamMsgApi {
    iface: *mut c_void,
    send_to_user: FnSendToUser,
    recv_channel: FnRecvChan,
    accept_session: FnAcceptSession,
    close_session: FnCloseSession,
}

unsafe fn load_proc<T>(hmod: *mut c_void, name: &[u8]) -> Option<T> {
    let p = GetProcAddress(hmod, name.as_ptr())?;
    Some(std::mem::transmute_copy(&p))
}

pub fn get_local_steam_id64() -> Option<u64> {
    unsafe {
        let hmod = GetModuleHandleA(b"steam_api64.dll\0".as_ptr());
        if hmod.is_null() {
            return None;
        }
        let get_user: FnGetUser = load_proc(hmod, b"SteamAPI_SteamUser_v023\0")?;
        let get_id: FnGetSteamId = load_proc(hmod, b"SteamAPI_ISteamUser_GetSteamID\0")?;
        let user = get_user();
        if user.is_null() {
            return None;
        }
        let id = get_id(user);
        if id == 0 { None } else { Some(id) }
    }
}

unsafe fn load_steam_msg_api() -> Result<SteamMsgApi, String> {
    let hmod = GetModuleHandleA(b"steam_api64.dll\0".as_ptr());
    if hmod.is_null() {
        return Err("steam_api64.dll not loaded (launch via Steam for Steam P2P)".into());
    }
    let get_iface: FnGetMsgs = load_proc(hmod, b"SteamAPI_SteamNetworkingMessages_SteamAPI_v002\0")
        .ok_or("Missing SteamNetworkingMessages_v002")?;
    let iface = get_iface();
    if iface.is_null() {
        return Err("ISteamNetworkingMessages returned null (is Steam running?)".into());
    }
    Ok(SteamMsgApi {
        iface,
        send_to_user: load_proc(hmod, b"SteamAPI_ISteamNetworkingMessages_SendMessageToUser\0")
            .ok_or("Missing SendMessageToUser")?,
        recv_channel: load_proc(hmod, b"SteamAPI_ISteamNetworkingMessages_ReceiveMessagesOnChannel\0")
            .ok_or("Missing ReceiveMessagesOnChannel")?,
        accept_session: load_proc(hmod, b"SteamAPI_ISteamNetworkingMessages_AcceptSessionWithUser\0")
            .ok_or("Missing AcceptSessionWithUser")?,
        close_session: load_proc(hmod, b"SteamAPI_ISteamNetworkingMessages_CloseSessionWithUser\0")
            .ok_or("Missing CloseSessionWithUser")?,
    })
}

pub struct SteamP2PTransport {
    api: SteamMsgApi,
    is_host: bool,
    host_steam_id: u64,
    peers: HashMap<u8, u64>,
    steam_to_peer: HashMap<u64, u8>,
    next_peer_id: u8,
}

unsafe impl Send for SteamP2PTransport {}

impl SteamP2PTransport {
    pub fn host(_virtual_port: i32) -> Result<Self, String> {
        unsafe {
            let api = load_steam_msg_api()?;
            ensure_session_callback_registered(&api);
            let my_id = get_local_steam_id64().unwrap_or(0);
            log::info(&format!(
                "Steam P2P Host ready (ISteamNetworkingMessages SDR) — Share your SteamID64: {}",
                my_id
            ));
            Ok(Self {
                api,
                is_host: true,
                host_steam_id: my_id,
                peers: HashMap::new(),
                steam_to_peer: HashMap::new(),
                next_peer_id: 2,
            })
        }
    }

    pub fn accept_peer_steam_id(&self, steam_id64: u64) -> bool {
        let ident = SteamNetworkingIdentity::from_steam_id(steam_id64);
        let ok = unsafe { (self.api.accept_session)(self.api.iface, &ident) };
        log::info(&format!(
            "Manually accepted SteamID64={} (ok={})",
            steam_id64, ok
        ));
        ok
    }

    pub fn join(host_steam_id64: u64, _virtual_port: i32) -> Result<Self, String> {
        unsafe {
            let api = load_steam_msg_api()?;
            let ident = SteamNetworkingIdentity::from_steam_id(host_steam_id64);
            let _ = (api.accept_session)(api.iface, &ident);
            log::info(&format!(
                "Steam P2P Client targeting Host SteamID64={}",
                host_steam_id64
            ));
            Ok(Self {
                api,
                is_host: false,
                host_steam_id: host_steam_id64,
                peers: HashMap::new(),
                steam_to_peer: HashMap::new(),
                next_peer_id: 2,
            })
        }
    }

    pub fn poll_recv(&mut self) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        let mut msgs: [*mut SteamNetworkingMessage; 32] = [std::ptr::null_mut(); 32];
        unsafe {
            let count = (self.api.recv_channel)(self.api.iface, STEAM_CHANNEL, msgs.as_mut_ptr(), 32);
            for i in 0..count.max(0) as usize {
                let m = msgs[i];
                if m.is_null() {
                    continue;
                }
                let sender_ident = (*m).identity_peer;
                let sender_id = sender_ident.steam_id64;
                let len = (*m).size.max(0) as usize;
                let payload = if !(*m).data.is_null() && len > 0 {
                    std::slice::from_raw_parts((*m).data, len).to_vec()
                } else {
                    Vec::new()
                };
                if let Some(rel) = (*m).release {
                    rel(m);
                }

                let peer_id = if self.is_host {
                    if let Some(&id) = self.steam_to_peer.get(&sender_id) {
                        id
                    } else {
                        let _ = (self.api.accept_session)(self.api.iface, &sender_ident);
                        let id = self.next_peer_id;
                        self.next_peer_id = self.next_peer_id.wrapping_add(1).max(2);
                        self.peers.insert(id, sender_id);
                        self.steam_to_peer.insert(sender_id, id);
                        log::info(&format!(
                            "Accepted Steam P2P session from SteamID64={} -> Peer {}",
                            sender_id, id
                        ));
                        id
                    }
                } else {
                    1
                };

                if !payload.is_empty() {
                    out.push((peer_id, payload));
                }
            }
        }
        out
    }

    pub fn send_to(&self, peer_id: u8, data: &[u8], reliable: bool) {
        let flags = if reliable { SEND_RELIABLE } else { SEND_UNRELIABLE_NO_NAGLE };
        let target = if self.is_host {
            self.peers.get(&peer_id).copied().unwrap_or(0)
        } else {
            self.host_steam_id
        };
        if target != 0 {
            let ident = SteamNetworkingIdentity::from_steam_id(target);
            unsafe {
                let _ = (self.api.send_to_user)(
                    self.api.iface,
                    &ident,
                    data.as_ptr() as *const c_void,
                    data.len() as u32,
                    flags,
                    STEAM_CHANNEL,
                );
            }
        }
    }

    pub fn broadcast(&self, data: &[u8], reliable: bool, exclude_peer: Option<u8>) {
        let flags = if reliable { SEND_RELIABLE } else { SEND_UNRELIABLE_NO_NAGLE };
        unsafe {
            if self.is_host {
                for (&id, &steam_id) in &self.peers {
                    if Some(id) != exclude_peer && steam_id != 0 {
                        let ident = SteamNetworkingIdentity::from_steam_id(steam_id);
                        let _ = (self.api.send_to_user)(
                            self.api.iface,
                            &ident,
                            data.as_ptr() as *const c_void,
                            data.len() as u32,
                            flags,
                            STEAM_CHANNEL,
                        );
                    }
                }
            } else if self.host_steam_id != 0 {
                let ident = SteamNetworkingIdentity::from_steam_id(self.host_steam_id);
                let _ = (self.api.send_to_user)(
                    self.api.iface,
                    &ident,
                    data.as_ptr() as *const c_void,
                    data.len() as u32,
                    flags,
                    STEAM_CHANNEL,
                );
            }
        }
    }

    pub fn peer_count(&self) -> usize {
        if self.is_host {
            self.peers.len()
        } else if self.host_steam_id != 0 {
            1
        } else {
            0
        }
    }
}

impl Drop for SteamP2PTransport {
    fn drop(&mut self) {
        if self.is_host {
            CB_ACCEPT_HOST.store(false, Ordering::Release);
        }
        unsafe {
            if !self.is_host && self.host_steam_id != 0 {
                let ident = SteamNetworkingIdentity::from_steam_id(self.host_steam_id);
                let _ = (self.api.close_session)(self.api.iface, &ident);
            }
            for &steam_id in self.peers.values() {
                let ident = SteamNetworkingIdentity::from_steam_id(steam_id);
                let _ = (self.api.close_session)(self.api.iface, &ident);
            }
        }
    }
}
