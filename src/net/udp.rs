use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};

pub struct UdpTransport {
    socket: UdpSocket,
    is_host: bool,
    host_addr: Option<SocketAddr>,
    peers: HashMap<u8, SocketAddr>,
    addr_to_peer: HashMap<SocketAddr, u8>,
    next_peer_id: u8,
}

impl UdpTransport {
    pub fn host(port: u16) -> Result<Self, String> {
        let addr = format!("0.0.0.0:{}", port);
        let socket = UdpSocket::bind(&addr).map_err(|e| format!("UDP bind {} failed: {}", addr, e))?;
        socket.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Self {
            socket,
            is_host: true,
            host_addr: None,
            peers: HashMap::new(),
            addr_to_peer: HashMap::new(),
            next_peer_id: 2,
        })
    }

    pub fn join(target: &str) -> Result<Self, String> {
        let host_addr: SocketAddr = target
            .parse()
            .map_err(|e| format!("Invalid IP:port '{}': {}", target, e))?;
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("UDP bind failed: {}", e))?;
        socket.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Self {
            socket,
            is_host: false,
            host_addr: Some(host_addr),
            peers: HashMap::new(),
            addr_to_peer: HashMap::new(),
            next_peer_id: 2,
        })
    }

    pub fn poll_recv(&mut self) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        let mut buf = [0u8; 1500];
        loop {
            match self.socket.recv_from(&mut buf) {
                Ok((n, src)) => {
                    let peer_id = if self.is_host {
                        if let Some(&id) = self.addr_to_peer.get(&src) {
                            id
                        } else {
                            let id = self.next_peer_id;
                            self.next_peer_id = self.next_peer_id.wrapping_add(1).max(2);
                            self.peers.insert(id, src);
                            self.addr_to_peer.insert(src, id);
                            id
                        }
                    } else {
                        1 // Host is always peer 1
                    };
                    out.push((peer_id, buf[..n].to_vec()));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        out
    }

    pub fn send_to(&self, peer_id: u8, data: &[u8]) {
        if self.is_host {
            if let Some(&addr) = self.peers.get(&peer_id) {
                let _ = self.socket.send_to(data, addr);
            }
        } else if let Some(addr) = self.host_addr {
            let _ = self.socket.send_to(data, addr);
        }
    }

    pub fn broadcast(&self, data: &[u8], exclude_peer: Option<u8>) {
        if self.is_host {
            for (&id, &addr) in &self.peers {
                if Some(id) != exclude_peer {
                    let _ = self.socket.send_to(data, addr);
                }
            }
        } else if let Some(addr) = self.host_addr {
            let _ = self.socket.send_to(data, addr);
        }
    }

    pub fn peer_count(&self) -> usize {
        if self.is_host {
            self.peers.len()
        } else if self.host_addr.is_some() {
            1
        } else {
            0
        }
    }
}
