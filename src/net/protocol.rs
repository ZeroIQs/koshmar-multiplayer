pub const PROTOCOL_VERSION: u16 = 1;
pub const MAGIC: [u8; 2] = [0x4B, 0x4D]; // "KM"

#[derive(Clone, Copy, Debug)]
pub struct EnemyNetState {
    pub id_hash: u32,
    pub pos: [f32; 3],
    pub yaw: f32,
    pub vel: [f32; 3],
    pub alive: bool,
}

#[derive(Clone, Debug)]
pub enum Packet {
    Hello {
        version: u16,
        name: String,
    },
    Welcome {
        peer_id: u8,
        map_name: String,
    },
    PlayerSnapshot {
        peer_id: u8,
        seq: u32,
        timestamp_ms: u64,
        pos: [f64; 3],
        rot: [f64; 3],
        vel: [f64; 3],
        flags: u16,
    },
    LevelChange {
        map_name: String,
    },
    PeerLeft {
        peer_id: u8,
    },
    Ping {
        sent_ms: u64,
    },
    Pong {
        sent_ms: u64,
    },
    PlayMontage {
        peer_id: u8,
        montage_name: String,
        play_rate: f32,
    },
    WorldInteraction {
        actor_name: String,
        func_name: String,
    },
    EnemyBatch {
        enemies: Vec<EnemyNetState>,
    },
    EnemyDamage {
        id_hash: u32,
        damage: f32,
        killed: bool,
    },
}

const TAG_HELLO: u8 = 1;
const TAG_WELCOME: u8 = 2;
const TAG_SNAPSHOT: u8 = 3;
const TAG_LEVEL: u8 = 4;
const TAG_PEER_LEFT: u8 = 5;
const TAG_PING: u8 = 6;
const TAG_PONG: u8 = 7;
const TAG_MONTAGE: u8 = 8;
const TAG_INTERACTION: u8 = 9;
const TAG_ENEMY_BATCH: u8 = 10;
const TAG_ENEMY_DAMAGE: u8 = 11;

fn write_str(buf: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let len = bytes.len().min(255) as u8;
    buf.push(len);
    buf.extend_from_slice(&bytes[..len as usize]);
}

fn read_str(data: &[u8], off: &mut usize) -> Option<String> {
    let len = *data.get(*off)? as usize;
    *off += 1;
    let slice = data.get(*off..*off + len)?;
    *off += len;
    Some(String::from_utf8_lossy(slice).into_owned())
}

impl Packet {
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(96);
        buf.extend_from_slice(&MAGIC);
        match self {
            Packet::Hello { version, name } => {
                buf.push(TAG_HELLO);
                buf.extend_from_slice(&version.to_le_bytes());
                write_str(&mut buf, name);
            }
            Packet::Welcome { peer_id, map_name } => {
                buf.push(TAG_WELCOME);
                buf.push(*peer_id);
                write_str(&mut buf, map_name);
            }
            Packet::PlayerSnapshot {
                peer_id,
                seq,
                timestamp_ms,
                pos,
                rot,
                vel,
                flags,
            } => {
                buf.push(TAG_SNAPSHOT);
                buf.push(*peer_id);
                buf.extend_from_slice(&seq.to_le_bytes());
                buf.extend_from_slice(&timestamp_ms.to_le_bytes());
                for v in pos.iter().chain(rot.iter()).chain(vel.iter()) {
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                buf.extend_from_slice(&flags.to_le_bytes());
            }
            Packet::LevelChange { map_name } => {
                buf.push(TAG_LEVEL);
                write_str(&mut buf, map_name);
            }
            Packet::PeerLeft { peer_id } => {
                buf.push(TAG_PEER_LEFT);
                buf.push(*peer_id);
            }
            Packet::Ping { sent_ms } => {
                buf.push(TAG_PING);
                buf.extend_from_slice(&sent_ms.to_le_bytes());
            }
            Packet::Pong { sent_ms } => {
                buf.push(TAG_PONG);
                buf.extend_from_slice(&sent_ms.to_le_bytes());
            }
            Packet::PlayMontage {
                peer_id,
                montage_name,
                play_rate,
            } => {
                buf.push(TAG_MONTAGE);
                buf.push(*peer_id);
                buf.extend_from_slice(&play_rate.to_le_bytes());
                write_str(&mut buf, montage_name);
            }
            Packet::WorldInteraction {
                actor_name,
                func_name,
            } => {
                buf.push(TAG_INTERACTION);
                write_str(&mut buf, actor_name);
                write_str(&mut buf, func_name);
            }
            Packet::EnemyBatch { enemies } => {
                buf.push(TAG_ENEMY_BATCH);
                let count = enemies.len().min(32) as u8;
                buf.push(count);
                for e in enemies.iter().take(count as usize) {
                    buf.extend_from_slice(&e.id_hash.to_le_bytes());
                    for v in e.pos.iter().chain(std::iter::once(&e.yaw)).chain(e.vel.iter()) {
                        buf.extend_from_slice(&v.to_le_bytes());
                    }
                    buf.push(if e.alive { 1 } else { 0 });
                }
            }
            Packet::EnemyDamage {
                id_hash,
                damage,
                killed,
            } => {
                buf.push(TAG_ENEMY_DAMAGE);
                buf.extend_from_slice(&id_hash.to_le_bytes());
                buf.extend_from_slice(&damage.to_le_bytes());
                buf.push(if *killed { 1 } else { 0 });
            }
        }
        buf
    }

    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() < 3 || data[0..2] != MAGIC {
            return None;
        }
        let tag = data[2];
        let mut off = 3usize;
        match tag {
            TAG_HELLO => {
                let version = u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?);
                off += 2;
                let name = read_str(data, &mut off)?;
                Some(Packet::Hello { version, name })
            }
            TAG_WELCOME => {
                let peer_id = *data.get(off)?;
                off += 1;
                let map_name = read_str(data, &mut off)?;
                Some(Packet::Welcome { peer_id, map_name })
            }
            TAG_SNAPSHOT => {
                let peer_id = *data.get(off)?;
                off += 1;
                let seq = u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?);
                off += 4;
                let timestamp_ms = u64::from_le_bytes(data.get(off..off + 8)?.try_into().ok()?);
                off += 8;
                let mut vals = [0.0f64; 9];
                for v in &mut vals {
                    *v = f64::from_le_bytes(data.get(off..off + 8)?.try_into().ok()?);
                    off += 8;
                }
                let flags = u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?);
                Some(Packet::PlayerSnapshot {
                    peer_id,
                    seq,
                    timestamp_ms,
                    pos: [vals[0], vals[1], vals[2]],
                    rot: [vals[3], vals[4], vals[5]],
                    vel: [vals[6], vals[7], vals[8]],
                    flags,
                })
            }
            TAG_LEVEL => {
                let map_name = read_str(data, &mut off)?;
                Some(Packet::LevelChange { map_name })
            }
            TAG_PEER_LEFT => {
                let peer_id = *data.get(off)?;
                Some(Packet::PeerLeft { peer_id })
            }
            TAG_PING => {
                let sent_ms = u64::from_le_bytes(data.get(off..off + 8)?.try_into().ok()?);
                Some(Packet::Ping { sent_ms })
            }
            TAG_PONG => {
                let sent_ms = u64::from_le_bytes(data.get(off..off + 8)?.try_into().ok()?);
                Some(Packet::Pong { sent_ms })
            }
            TAG_MONTAGE => {
                let peer_id = *data.get(off)?;
                off += 1;
                let play_rate = f32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?);
                off += 4;
                let montage_name = read_str(data, &mut off)?;
                Some(Packet::PlayMontage {
                    peer_id,
                    montage_name,
                    play_rate,
                })
            }
            TAG_INTERACTION => {
                let actor_name = read_str(data, &mut off)?;
                let func_name = read_str(data, &mut off)?;
                Some(Packet::WorldInteraction {
                    actor_name,
                    func_name,
                })
            }
            TAG_ENEMY_BATCH => {
                let count = *data.get(off)? as usize;
                off += 1;
                let mut enemies = Vec::with_capacity(count);
                for _ in 0..count {
                    let id_hash = u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?);
                    off += 4;
                    let mut vals = [0.0f32; 7];
                    for v in &mut vals {
                        *v = f32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?);
                        off += 4;
                    }
                    let alive = *data.get(off)? != 0;
                    off += 1;
                    enemies.push(EnemyNetState {
                        id_hash,
                        pos: [vals[0], vals[1], vals[2]],
                        yaw: vals[3],
                        vel: [vals[4], vals[5], vals[6]],
                        alive,
                    });
                }
                Some(Packet::EnemyBatch { enemies })
            }
            TAG_ENEMY_DAMAGE => {
                let id_hash = u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?);
                off += 4;
                let damage = f32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?);
                off += 4;
                let killed = *data.get(off)? != 0;
                Some(Packet::EnemyDamage {
                    id_hash,
                    damage,
                    killed,
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_snapshot() {
        let pkt = Packet::PlayerSnapshot {
            peer_id: 2,
            seq: 42,
            timestamp_ms: 123456,
            pos: [100.5, -250.25, 88.0],
            rot: [0.0, 179.5, 0.0],
            vel: [300.0, 0.0, 12.5],
            flags: 3,
        };
        let bytes = pkt.encode();
        let decoded = Packet::decode(&bytes).expect("decode snapshot");
        match decoded {
            Packet::PlayerSnapshot { peer_id, seq, pos, rot, vel, flags, .. } => {
                assert_eq!(peer_id, 2);
                assert_eq!(seq, 42);
                assert_eq!(pos, [100.5, -250.25, 88.0]);
                assert_eq!(rot, [0.0, 179.5, 0.0]);
                assert_eq!(vel, [300.0, 0.0, 12.5]);
                assert_eq!(flags, 3);
            }
            _ => panic!("wrong packet variant"),
        }
    }

    #[test]
    fn roundtrip_montage_and_interaction() {
        let m = Packet::PlayMontage {
            peer_id: 2,
            montage_name: "AM_Attack_01".into(),
            play_rate: 1.25,
        };
        match Packet::decode(&m.encode()).expect("decode montage") {
            Packet::PlayMontage { peer_id, montage_name, play_rate } => {
                assert_eq!(peer_id, 2);
                assert_eq!(montage_name, "AM_Attack_01");
                assert!((play_rate - 1.25).abs() < 1e-6);
            }
            _ => panic!("wrong variant"),
        }

        let w = Packet::WorldInteraction {
            actor_name: "BP_SideLock_C_2".into(),
            func_name: "Unlock".into(),
        };
        match Packet::decode(&w.encode()).expect("decode interaction") {
            Packet::WorldInteraction { actor_name, func_name } => {
                assert_eq!(actor_name, "BP_SideLock_C_2");
                assert_eq!(func_name, "Unlock");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn roundtrip_enemy_sync_packets() {
        let b = Packet::EnemyBatch {
            enemies: vec![EnemyNetState {
                id_hash: 0xDEAD_BEEF,
                pos: [10.0, 20.0, 30.0],
                yaw: 90.0,
                vel: [150.0, 0.0, 0.0],
                alive: true,
            }],
        };
        match Packet::decode(&b.encode()).expect("decode enemy batch") {
            Packet::EnemyBatch { enemies } => {
                assert_eq!(enemies.len(), 1);
                assert_eq!(enemies[0].id_hash, 0xDEAD_BEEF);
                assert!(enemies[0].alive);
            }
            _ => panic!("wrong variant"),
        }

        let d = Packet::EnemyDamage {
            id_hash: 0x1234_5678,
            damage: 45.5,
            killed: false,
        };
        match Packet::decode(&d.encode()).expect("decode enemy damage") {
            Packet::EnemyDamage { id_hash, damage, killed } => {
                assert_eq!(id_hash, 0x1234_5678);
                assert!((damage - 45.5).abs() < 1e-6);
                assert!(!killed);
            }
            _ => panic!("wrong variant"),
        }
    }
}
