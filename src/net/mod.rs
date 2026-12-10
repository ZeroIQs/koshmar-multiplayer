pub mod interp;
pub mod protocol;
pub mod steam;
pub mod udp;

use crate::log;
use interp::{InterpBuffer, Snapshot};
use protocol::{EnemyNetState, Packet, PROTOCOL_VERSION};
use std::collections::HashMap;
use std::time::Instant;
use steam::SteamP2PTransport;
use udp::UdpTransport;

pub enum Transport {
    Udp(UdpTransport),
    Steam(SteamP2PTransport),
}

impl Transport {
    fn poll_recv(&mut self) -> Vec<(u8, Vec<u8>)> {
        match self {
            Transport::Udp(u) => u.poll_recv(),
            Transport::Steam(s) => s.poll_recv(),
        }
    }

    fn send_to(&self, peer_id: u8, data: &[u8], reliable: bool) {
        match self {
            Transport::Udp(u) => u.send_to(peer_id, data),
            Transport::Steam(s) => s.send_to(peer_id, data, reliable),
        }
    }

    fn broadcast(&self, data: &[u8], reliable: bool, exclude_peer: Option<u8>) {
        match self {
            Transport::Udp(u) => u.broadcast(data, exclude_peer),
            Transport::Steam(s) => s.broadcast(data, reliable, exclude_peer),
        }
    }

    pub fn peer_count(&self) -> usize {
        match self {
            Transport::Udp(u) => u.peer_count(),
            Transport::Steam(s) => s.peer_count(),
        }
    }
}

pub struct RemotePeer {
    pub id: u8,
    pub name: String,
    pub interp: InterpBuffer,
    pub last_seen_ms: u64,
}

pub struct NetSession {
    pub is_host: bool,
    pub local_peer_id: u8,
    pub transport: Transport,
    pub peers: HashMap<u8, RemotePeer>,
    pub rtt_ms: u32,
    pub pending_level_change: Option<String>,
    pub pending_montages: Vec<(u8, String, f32)>,
    pub pending_interactions: Vec<(String, String)>,
    pub pending_enemy_batches: Vec<Vec<EnemyNetState>>,
    pub pending_enemy_damage: Vec<(u32, f32, bool)>,
    start_time: Instant,
    send_seq: u32,
    last_ping_ms: u64,
    last_hello_ms: u64,
    welcomed: bool,
}

impl NetSession {
    pub fn host_udp(port: u16) -> Result<Self, String> {
        let t = UdpTransport::host(port)?;
        log::info(&format!("Hosting UDP multiplayer on port {}", port));
        Ok(Self::new(true, Transport::Udp(t)))
    }

    pub fn join_udp(target: &str) -> Result<Self, String> {
        let t = UdpTransport::join(target)?;
        log::info(&format!("Joining UDP host {}", target));
        Ok(Self::new(false, Transport::Udp(t)))
    }

    pub fn host_steam(virtual_port: i32) -> Result<Self, String> {
        let t = SteamP2PTransport::host(virtual_port)?;
        log::info(&format!("Hosting Steam P2P on virtual port {}", virtual_port));
        Ok(Self::new(true, Transport::Steam(t)))
    }

    pub fn join_steam(host_steam_id: u64, virtual_port: i32) -> Result<Self, String> {
        let t = SteamP2PTransport::join(host_steam_id, virtual_port)?;
        log::info(&format!("Joining Steam P2P host {}", host_steam_id));
        Ok(Self::new(false, Transport::Steam(t)))
    }

    fn new(is_host: bool, transport: Transport) -> Self {
        Self {
            is_host,
            local_peer_id: if is_host { 1 } else { 0 },
            transport,
            peers: HashMap::new(),
            rtt_ms: 0,
            pending_level_change: None,
            pending_montages: Vec::new(),
            pending_interactions: Vec::new(),
            pending_enemy_batches: Vec::new(),
            pending_enemy_damage: Vec::new(),
            start_time: Instant::now(),
            send_seq: 0,
            last_ping_ms: 0,
            last_hello_ms: 0,
            welcomed: is_host,
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.start_time.elapsed().as_millis() as u64
    }

    pub fn send_local_snapshot(
        &mut self,
        pos: [f64; 3],
        rot: [f64; 3],
        vel: [f64; 3],
        flags: u16,
    ) {
        let now = self.now_ms();

        // Client keeps sending Hello every 500ms until Welcome is received
        if !self.is_host && !self.welcomed && now.saturating_sub(self.last_hello_ms) >= 500 {
            self.last_hello_ms = now;
            let hello = Packet::Hello {
                version: PROTOCOL_VERSION,
                name: "Player".into(),
            }
            .encode();
            self.transport.send_to(1, &hello, true);
            return;
        }

        // Send Ping every 1s
        if now.saturating_sub(self.last_ping_ms) >= 1000 {
            self.last_ping_ms = now;
            let ping = Packet::Ping { sent_ms: now }.encode();
            self.transport.broadcast(&ping, false, None);
        }

        self.send_seq = self.send_seq.wrapping_add(1);
        let pkt = Packet::PlayerSnapshot {
            peer_id: self.local_peer_id,
            seq: self.send_seq,
            timestamp_ms: now,
            pos,
            rot,
            vel,
            flags,
        }
        .encode();
        self.transport.broadcast(&pkt, false, None);
    }

    pub fn notify_level_change(&self, map_name: &str) {
        if !self.is_host {
            return;
        }
        let pkt = Packet::LevelChange {
            map_name: map_name.to_string(),
        }
        .encode();
        self.transport.broadcast(&pkt, true, None);
    }

    pub fn send_play_montage(&self, montage_name: &str, play_rate: f32) {
        let pkt = Packet::PlayMontage {
            peer_id: self.local_peer_id,
            montage_name: montage_name.to_string(),
            play_rate,
        }
        .encode();
        self.transport.broadcast(&pkt, true, None);
    }

    pub fn send_world_interaction(&self, actor_name: &str, func_name: &str) {
        let pkt = Packet::WorldInteraction {
            actor_name: actor_name.to_string(),
            func_name: func_name.to_string(),
        }
        .encode();
        self.transport.broadcast(&pkt, true, None);
    }

    pub fn send_enemy_batch(&self, enemies: Vec<EnemyNetState>) {
        if !self.is_host || enemies.is_empty() {
            return;
        }
        let pkt = Packet::EnemyBatch { enemies }.encode();
        self.transport.broadcast(&pkt, false, None);
    }

    pub fn send_enemy_damage(&self, id_hash: u32, damage: f32, killed: bool) {
        let pkt = Packet::EnemyDamage {
            id_hash,
            damage,
            killed,
        }
        .encode();
        self.transport.broadcast(&pkt, true, None);
    }

    pub fn poll(&mut self, current_map: &str) {
        let now = self.now_ms();
        let packets = self.transport.poll_recv();
        for (src_peer, raw) in packets {
            let Some(pkt) = Packet::decode(&raw) else {
                continue;
            };
            match pkt {
                Packet::Hello { version, name } => {
                    if self.is_host && version == PROTOCOL_VERSION {
                        let is_new = !self.peers.contains_key(&src_peer);
                        log::info(&format!("Peer {} ('{}') connected!", src_peer, name));
                        if is_new {
                            crate::ui::notify(&format!(
                                "Friend connected! (Peer {}) — Load into a gameplay map and they will follow you. Press F5 or type 'tp' to meet up!",
                                src_peer
                            ));
                        }
                        self.peers.entry(src_peer).or_insert_with(|| RemotePeer {
                            id: src_peer,
                            name,
                            interp: InterpBuffer::default(),
                            last_seen_ms: now,
                        });
                        let welcome = Packet::Welcome {
                            peer_id: src_peer,
                            map_name: current_map.to_string(),
                        }
                        .encode();
                        self.transport.send_to(src_peer, &welcome, true);
                    }
                }
                Packet::Welcome { peer_id, map_name } => {
                    if !self.is_host {
                        let first_time = !self.welcomed;
                        self.local_peer_id = peer_id;
                        self.welcomed = true;
                        log::info(&format!(
                            "Connected to host as Peer {} (host map: {})",
                            peer_id, map_name
                        ));
                        if first_time {
                            if map_name.contains("MainMenu") || map_name.is_empty() {
                                crate::ui::notify(&format!(
                                    "Connected to Host (You are Peer {})! Both of you click Continue / New Game to load in.",
                                    peer_id
                                ));
                            } else if current_map.contains("MainMenu") {
                                crate::ui::notify(&format!(
                                    "Connected to Host (You are Peer {} | Host is in '{}')! Click Continue or New Game in the menu so your abilities load properly, then press F5 ('tp')!",
                                    peer_id, map_name
                                ));
                            } else if map_name != current_map {
                                crate::ui::notify(&format!(
                                    "Connected to Host (You are Peer {})! Switching to Host's map '{}' — press F5 (or type 'tp') once loaded!",
                                    peer_id, map_name
                                ));
                            } else {
                                crate::ui::notify(&format!(
                                    "Connected to Host (You are Peer {}) in '{}'! Press F5 (or type 'tp') to teleport to your friend!",
                                    peer_id, map_name
                                ));
                            }
                        }
                        self.peers.entry(1).or_insert_with(|| RemotePeer {
                            id: 1,
                            name: "Host".into(),
                            interp: InterpBuffer::default(),
                            last_seen_ms: now,
                        });
                        if !map_name.is_empty() && map_name != current_map {
                            self.pending_level_change = Some(map_name);
                        }
                    }
                }
                Packet::PlayerSnapshot {
                    peer_id,
                    seq,
                    pos,
                    rot,
                    vel,
                    flags,
                    ..
                } => {
                    let effective_id = if self.is_host { src_peer } else { peer_id };
                    if effective_id == self.local_peer_id || effective_id == 0 {
                        continue;
                    }
                    let peer = self.peers.entry(effective_id).or_insert_with(|| RemotePeer {
                        id: effective_id,
                        name: format!("Peer{}", effective_id),
                        interp: InterpBuffer::default(),
                        last_seen_ms: now,
                    });
                    peer.last_seen_ms = now;
                    peer.interp.push(Snapshot {
                        recv_ms: now,
                        seq,
                        pos,
                        rot,
                        vel,
                        flags,
                    });
                    // Host relays client snapshots to any other connected clients (supports 2-4+ players!)
                    if self.is_host && self.peers.len() > 1 {
                        let relay = Packet::PlayerSnapshot {
                            peer_id: effective_id,
                            seq,
                            timestamp_ms: now,
                            pos,
                            rot,
                            vel,
                            flags,
                        }
                        .encode();
                        self.transport.broadcast(&relay, false, Some(effective_id));
                    }
                }
                Packet::LevelChange { map_name } => {
                    if !self.is_host && !map_name.is_empty() {
                        log::info(&format!("Host changed map -> {}", map_name));
                        self.pending_level_change = Some(map_name);
                    }
                }
                Packet::PeerLeft { peer_id } => {
                    self.peers.remove(&peer_id);
                }
                Packet::Ping { sent_ms } => {
                    let pong = Packet::Pong { sent_ms }.encode();
                    self.transport.send_to(src_peer, &pong, false);
                }
                Packet::Pong { sent_ms } => {
                    self.rtt_ms = now.saturating_sub(sent_ms) as u32;
                }
                Packet::PlayMontage {
                    peer_id,
                    montage_name,
                    play_rate,
                } => {
                    let effective_id = if self.is_host { src_peer } else { peer_id };
                    if effective_id != self.local_peer_id && effective_id != 0 {
                        self.pending_montages
                            .push((effective_id, montage_name.clone(), play_rate));
                        if self.is_host && self.peers.len() > 1 {
                            let relay = Packet::PlayMontage {
                                peer_id: effective_id,
                                montage_name,
                                play_rate,
                            }
                            .encode();
                            self.transport.broadcast(&relay, true, Some(effective_id));
                        }
                    }
                }
                Packet::WorldInteraction {
                    actor_name,
                    func_name,
                } => {
                    self.pending_interactions
                        .push((actor_name.clone(), func_name.clone()));
                    if self.is_host && self.peers.len() > 1 {
                        let relay = Packet::WorldInteraction {
                            actor_name,
                            func_name,
                        }
                        .encode();
                        self.transport.broadcast(&relay, true, Some(src_peer));
                    }
                }
                Packet::EnemyBatch { enemies } => {
                    if !self.is_host {
                        self.pending_enemy_batches.push(enemies);
                    }
                }
                Packet::EnemyDamage {
                    id_hash,
                    damage,
                    killed,
                } => {
                    self.pending_enemy_damage.push((id_hash, damage, killed));
                    if self.is_host && self.peers.len() > 1 {
                        let relay = Packet::EnemyDamage {
                            id_hash,
                            damage,
                            killed,
                        }
                        .encode();
                        self.transport.broadcast(&relay, true, Some(src_peer));
                    }
                }
            }
        }
    }
}
