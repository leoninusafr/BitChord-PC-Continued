//! BitChord Connect: LAN discovery, P-256 ECDH pairing, AES-256-GCM sealed WebSocket
//! link, and playback handoff/remote control between BitChord PC and BitChord Android.
//!
//! Protocol and cryptography match `TeamBitChord/BitChord-PC` (`shared/src/connect/protocol.ts`,
//! `desktop/src/connect/crypto.ts`, `desktop/src/connect/link.ts`, `desktop/src/connect/discovery.ts`)
//! byte-for-byte.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use futures_util::{SinkExt, StreamExt};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::EncodedPoint;
use p256::PublicKey;
use p256::ecdh::EphemeralSecret;
use p256::elliptic_curve::rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

pub const CONNECT_VERSION: u32 = 1;
pub const CONNECT_SERVICE: &str = "_bitchord._tcp.local";
pub const CONNECT_DEFAULT_PORT: u16 = 47231;
pub const CONNECT_PATH: &str = "/connect";

const PAIR_CONTEXT: &[u8] = b"bitchord-connect/v1 pair";
const KEY_INFO: &[u8] = b"bitchord-connect/v1 key";
const SESSION_INFO: &[u8] = b"bitchord-connect/v1 session";

// ---------------------------------------------------------------------------
// Wire Protocol Types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectTrack {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteState {
    pub active: bool,
    pub playing: bool,
    #[serde(default)]
    pub buffering: bool,
    #[serde(default)]
    pub ended: bool,
    #[serde(default)]
    pub track: Option<ConnectTrack>,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub volume: f32,
    #[serde(default)]
    pub repeat: String,
    #[serde(default)]
    pub shuffle: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteQueue {
    pub tracks: Vec<ConnectTrack>,
    pub index: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum SessionMsg {
    Ready {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Error {
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    Ping {
        at: u64,
    },
    Pong {
        at: u64,
    },
    #[serde(rename_all = "camelCase")]
    State {
        active: bool,
        playing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        buffering: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<ConnectTrack>,
        position_ms: u64,
        duration_ms: u64,
        volume: f32,
        repeat: String,
        shuffle: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rate: Option<f32>,
    },
    #[serde(rename_all = "camelCase")]
    Queue {
        tracks: Vec<ConnectTrack>,
        index: usize,
    },
    #[serde(rename_all = "camelCase")]
    Load {
        tracks: Vec<ConnectTrack>,
        index: usize,
        position_ms: u64,
        playing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shuffle: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    Control {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        volume: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shuffle: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        autoplay: Option<bool>,
    },
    Release {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop: Option<bool>,
    },
    Device {
        name: String,
    },
    Favorite {
        id: String,
        liked: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HelloMsg {
    t: String,
    v: u32,
    id: String,
    name: String,
    platform: String,
    form: String,
    app: String,
    nonce: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    known: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PairOfferWire {
    t: String,
    #[serde(rename = "pub")]
    pub_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireError {
    t: String,
    code: String,
    #[serde(default)]
    message: Option<String>,
}

// ---------------------------------------------------------------------------
// Cryptography (byte-for-byte compatible with ConnectCrypto.kt / crypto.ts)
// ---------------------------------------------------------------------------

mod crypto {
    use super::*;

    pub fn random_bytes<const N: usize>() -> [u8; N] {
        let mut buf = [0u8; N];
        OsRng.fill_bytes(&mut buf);
        buf
    }

    pub fn random_id() -> String {
        let b = random_bytes::<12>();
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    pub fn generate_keypair() -> (EphemeralSecret, Vec<u8>) {
        let secret = EphemeralSecret::random(&mut OsRng);
        let point = EncodedPoint::from(secret.public_key());
        (secret, point.as_bytes().to_vec())
    }

    pub fn agree(secret: EphemeralSecret, peer_pub: &[u8]) -> Result<Vec<u8>> {
        anyhow::ensure!(peer_pub.len() == 65 && peer_pub[0] == 4, "not an uncompressed P-256 point");
        let pk = PublicKey::from_sec1_bytes(peer_pub).context("invalid peer P-256 key")?;
        let shared = secret.diffie_hellman(&pk);
        Ok(shared.raw_secret_bytes().to_vec())
    }

    pub fn transcript(
        client_id: &str,
        server_id: &str,
        client_nonce: &[u8],
        server_nonce: &[u8],
        client_pub: &[u8],
        server_pub: &[u8],
    ) -> Vec<u8> {
        let mut h = Sha256::new();
        h.update(PAIR_CONTEXT);
        h.update([0u8]);
        h.update(client_id.as_bytes());
        h.update([0u8]);
        h.update(server_id.as_bytes());
        h.update([0u8]);
        h.update(client_nonce);
        h.update(server_nonce);
        h.update(client_pub);
        h.update(server_pub);
        h.finalize().to_vec()
    }

    pub fn pairing_code(shared: &[u8], script: &[u8]) -> String {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(shared).expect("HMAC key");
        mac.update(script);
        let bytes = mac.finalize().into_bytes();
        let n = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) & 0x7fff_ffff;
        format!("{:06}", n % 1_000_000)
    }

    pub fn pairing_key(shared: &[u8], script: &[u8]) -> Vec<u8> {
        let hk = Hkdf::<Sha256>::new(Some(script), shared);
        let mut okm = vec![0u8; 32];
        hk.expand(KEY_INFO, &mut okm).expect("HKDF expand");
        okm
    }

    pub fn session_keys(key: &[u8], client_nonce: &[u8], server_nonce: &[u8]) -> ([u8; 32], [u8; 32]) {
        let mut salt = Vec::with_capacity(client_nonce.len() + server_nonce.len());
        salt.extend_from_slice(client_nonce);
        salt.extend_from_slice(server_nonce);
        let hk = Hkdf::<Sha256>::new(Some(&salt), key);
        let mut okm = [0u8; 64];
        hk.expand(SESSION_INFO, &mut okm).expect("HKDF expand");
        let mut c2s = [0u8; 32];
        let mut s2c = [0u8; 32];
        c2s.copy_from_slice(&okm[..32]);
        s2c.copy_from_slice(&okm[32..]);
        (c2s, s2c)
    }

    pub struct Channel {
        send: Aes256Gcm,
        recv: Aes256Gcm,
        sent: u64,
        received: u64,
    }

    impl Channel {
        pub fn new(send_key: &[u8; 32], recv_key: &[u8; 32]) -> Self {
            Self {
                send: Aes256Gcm::new_from_slice(send_key).expect("AES-256 key"),
                recv: Aes256Gcm::new_from_slice(recv_key).expect("AES-256 key"),
                sent: 0,
                received: 0,
            }
        }

        fn iv(counter: u64) -> [u8; 12] {
            let mut out = [0u8; 12];
            out[4..12].copy_from_slice(&counter.to_be_bytes());
            out
        }

        pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>> {
            self.sent += 1;
            let iv_bytes = Self::iv(self.sent);
            let nonce = Nonce::from_slice(&iv_bytes);
            let ct = self.send.encrypt(nonce, plain).map_err(|_| anyhow::anyhow!("AES-GCM encrypt failed"))?;
            let mut frame = Vec::with_capacity(8 + ct.len());
            frame.extend_from_slice(&self.sent.to_be_bytes());
            frame.extend_from_slice(&ct);
            Ok(frame)
        }

        pub fn open(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
            if frame.len() < 8 + 16 {
                return None;
            }
            let counter = u64::from_be_bytes(frame[..8].try_into().ok()?);
            if counter <= self.received {
                return None;
            }
            let iv_bytes = Self::iv(counter);
            let nonce = Nonce::from_slice(&iv_bytes);
            let plain = self.recv.decrypt(nonce, &frame[8..]).ok()?;
            self.received = counter;
            Some(plain)
        }
    }
}

// ---------------------------------------------------------------------------
// mDNS + Gateway Discovery
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct FoundPhone {
    pub id: Option<String>,
    pub name: Option<String>,
    pub host: String,
    pub port: u16,
    pub via: &'static str,
}

fn encode_dns_name(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for part in name.split('.').filter(|p| !p.is_empty()) {
        out.push(part.len() as u8);
        out.extend_from_slice(part.as_bytes());
    }
    out.push(0);
    out
}

fn encode_mdns_query(service: &str) -> Vec<u8> {
    let mut pkt = vec![0u8; 12];
    pkt[4..6].copy_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    pkt.extend_from_slice(&encode_dns_name(service));
    pkt.extend_from_slice(&12u16.to_be_bytes()); // TYPE_PTR
    pkt.extend_from_slice(&(0x8000u16 | 1u16).to_be_bytes()); // QU unicast response | IN
    pkt
}

fn read_dns_name(pkt: &[u8], offset: usize, depth: u8) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut at = offset;
    let mut end: Option<usize> = None;
    while at < pkt.len() {
        let len = pkt[at];
        if len == 0 {
            at += 1;
            break;
        }
        if (len & 0xc0) == 0xc0 {
            if depth > 10 || at + 1 >= pkt.len() {
                return None;
            }
            let ptr = (((len & 0x3f) as usize) << 8) | (pkt[at + 1] as usize);
            if end.is_none() {
                end = Some(at + 2);
            }
            if let Some((rest, _)) = read_dns_name(pkt, ptr, depth + 1)
                && !rest.is_empty()
            {
                labels.push(rest);
            }
            return Some((labels.join("."), end.unwrap_or(at + 2)));
        }
        let next = at + 1 + (len as usize);
        if next > pkt.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&pkt[at + 1..next]).into_owned());
        at = next;
    }
    Some((labels.join("."), end.unwrap_or(at)))
}

fn parse_mdns_response(pkt: &[u8], src_ip: Ipv4Addr) -> Vec<FoundPhone> {
    if pkt.len() < 12 || (pkt[2] & 0x80) == 0 {
        return Vec::new();
    }
    let qd = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let an = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
    let ns = u16::from_be_bytes([pkt[8], pkt[9]]) as usize;
    let ar = u16::from_be_bytes([pkt[10], pkt[11]]) as usize;
    let mut at = 12;
    for _ in 0..qd {
        let Some((_, next)) = read_dns_name(pkt, at, 0) else { return Vec::new() };
        at = next + 4;
        if at > pkt.len() {
            return Vec::new();
        }
    }

    let mut ptr_targets = Vec::new();
    let mut srvs: HashMap<String, (u16, String)> = HashMap::new();
    let mut txts: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut addrs: HashMap<String, String> = HashMap::new();

    for _ in 0..(an + ns + ar) {
        let Some((name, next)) = read_dns_name(pkt, at, 0) else { break };
        if next + 10 > pkt.len() {
            break;
        }
        let rtype = u16::from_be_bytes([pkt[next], pkt[next + 1]]);
        let rdlen = u16::from_be_bytes([pkt[next + 8], pkt[next + 9]]) as usize;
        let data_at = next + 10;
        if data_at + rdlen > pkt.len() {
            break;
        }
        let data = &pkt[data_at..data_at + rdlen];
        match rtype {
            12 if name.eq_ignore_ascii_case(CONNECT_SERVICE) => {
                if let Some((target, _)) = read_dns_name(pkt, data_at, 0) {
                    ptr_targets.push(target);
                }
            }
            33 if rdlen >= 6 => {
                let port = u16::from_be_bytes([data[4], data[5]]);
                if let Some((target, _)) = read_dns_name(pkt, data_at + 6, 0) {
                    srvs.insert(name, (port, target));
                }
            }
            16 => {
                let mut map = HashMap::new();
                let mut p = 0;
                while p < data.len() {
                    let l = data[p] as usize;
                    p += 1;
                    if p + l > data.len() {
                        break;
                    }
                    let kv = String::from_utf8_lossy(&data[p..p + l]);
                    if let Some((k, v)) = kv.split_once('=') {
                        map.insert(k.to_owned(), v.to_owned());
                    }
                    p += l;
                }
                txts.insert(name, map);
            }
            1 if rdlen == 4 => {
                addrs.insert(name, format!("{}.{}.{}.{}", data[0], data[1], data[2], data[3]));
            }
            _ => {}
        }
        at = data_at + rdlen;
    }

    let mut out = Vec::new();
    for instance in ptr_targets {
        let (port, target) = srvs.get(&instance).cloned().unwrap_or((CONNECT_DEFAULT_PORT, String::new()));
        let host = addrs.get(&target).cloned().unwrap_or_else(|| src_ip.to_string());
        let txt = txts.get(&instance);
        let id = txt.and_then(|m| m.get("id")).cloned();
        let name = txt
            .and_then(|m| m.get("name").cloned())
            .or_else(|| instance.split('.').next().map(str::to_owned));
        out.push(FoundPhone { id, name, host, port, via: "mdns" });
    }
    out
}

fn local_ipv4s() -> Vec<Ipv4Addr> {
    let mut ips = Vec::new();
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                let ip = v4.ip;
                if !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() {
                    ips.push(ip);
                }
            }
        }
    }
    if ips.is_empty()
        && let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
        && sock.connect("8.8.8.8:80").is_ok()
        && let Ok(std::net::SocketAddr::V4(addr)) = sock.local_addr()
        && !addr.ip().is_loopback()
        && !addr.ip().is_link_local()
    {
        ips.push(*addr.ip());
    }
    ips
}

fn candidate_gateways() -> Vec<Ipv4Addr> {
    let own: HashSet<Ipv4Addr> = local_ipv4s().into_iter().collect();
    let mut out = HashSet::new();
    for ip in &own {
        let o = ip.octets();
        let gw = Ipv4Addr::new(o[0], o[1], o[2], 1);
        if !own.contains(&gw) {
            out.insert(gw);
        }
    }
    out.into_iter().collect()
}

pub fn browse_network(wait: Duration) -> Vec<FoundPhone> {
    let mut found: HashMap<String, FoundPhone> = HashMap::new();
    let query = encode_mdns_query(CONNECT_SERVICE);
    let mdns_dest = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353);

    let mut sockets = Vec::new();
    for ip in local_ipv4s() {
        if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(ip, 0)) {
            let _ = sock.set_nonblocking(true);
            let _ = sock.set_multicast_ttl_v4(255);
            let _ = sock.send_to(&query, mdns_dest);
            sockets.push(sock);
        }
    }
    if sockets.is_empty()
        && let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
    {
        let _ = sock.set_nonblocking(true);
        let _ = sock.set_multicast_ttl_v4(255);
        let _ = sock.send_to(&query, mdns_dest);
        sockets.push(sock);
    }

    let start = Instant::now();
    let mut second_sent = false;
    let mut buf = [0u8; 4096];
    while start.elapsed() < wait {
        if !second_sent && start.elapsed() >= Duration::from_millis(300) {
            for sock in &sockets {
                let _ = sock.send_to(&query, mdns_dest);
            }
            second_sent = true;
        }
        for sock in &sockets {
            while let Ok((n, std::net::SocketAddr::V4(src))) = sock.recv_from(&mut buf) {
                for entry in parse_mdns_response(&buf[..n], *src.ip()) {
                    let key = entry.id.clone().unwrap_or_else(|| format!("{}:{}", entry.host, entry.port));
                    found.entry(key).or_insert(entry);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(40));
    }

    // Only include a gateway (phone hotspot/tether) if port 47231 actually accepts TCP.
    for gw in candidate_gateways() {
        let addr = std::net::SocketAddr::V4(SocketAddrV4::new(gw, CONNECT_DEFAULT_PORT));
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(220)).is_ok() {
            let gw_str = gw.to_string();
            let key = format!("{gw_str}:{CONNECT_DEFAULT_PORT}");
            found.entry(key).or_insert(FoundPhone {
                id: None,
                name: Some(format!("Phone ({gw_str})")),
                host: gw_str,
                port: CONNECT_DEFAULT_PORT,
                via: "gateway",
            });
        }
    }

    found.into_values().collect()
}

// ---------------------------------------------------------------------------
// Persistent State, Snapshot & Manager
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairedPhone {
    pub id: String,
    pub name: String,
    pub key_b64: String,
    pub last_host: String,
    pub port: u16,
}

#[derive(Clone, Debug)]
pub struct ConnectDevice {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub paired: bool,
    pub connected: bool,
    pub via: String,
    pub state: Option<RemoteState>,
    pub state_at: Option<Instant>,
    pub queue: Option<RemoteQueue>,
}

#[derive(Clone, Debug)]
pub struct PairingStatus {
    pub name: String,
    pub code: Option<String>,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ConnectSnapshot {
    pub scanning: bool,
    pub devices: Vec<ConnectDevice>,
    pub pairing: Option<PairingStatus>,
    pub active_device_id: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ConnectEvent {
    Load {
        tracks: Vec<ConnectTrack>,
        index: usize,
        position_ms: u64,
        playing: bool,
        repeat: Option<String>,
        shuffle: Option<bool>,
    },
    Control {
        action: String,
        position_ms: Option<u64>,
        index: Option<usize>,
        volume: Option<f32>,
        repeat: Option<String>,
        shuffle: Option<bool>,
    },
    Release {
        stop: bool,
    },
    Favorite {
        id: String,
        liked: bool,
    },
    Toast(String),
}

enum Cmd {
    Scan,
    Pair { host: String, port: u16, label: String },
    Connect { device_id: String },
    Disconnect,
    Forget { device_id: String },
    Send(SessionMsg),
}

pub struct ConnectManager {
    pub snapshot: Arc<Mutex<ConnectSnapshot>>,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
}

impl ConnectManager {
    pub fn start(
        data_dir: &Path,
        rt: &crate::backend::Backend,
        on_event: impl Fn(ConnectEvent) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let own_id = load_or_create_id(data_dir);
        let own_name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "BitChord PC".to_owned());
        let paired_path = data_dir.join("connect_devices.json");
        let paired = load_paired(&paired_path);

        let initial_devices: Vec<ConnectDevice> = paired
            .values()
            .map(|p| ConnectDevice {
                id: p.id.clone(),
                name: p.name.clone(),
                host: p.last_host.clone(),
                port: p.port,
                paired: true,
                connected: false,
                via: "saved".to_owned(),
                state: None,
                state_at: None,
                queue: None,
            })
            .collect();

        let snapshot = Arc::new(Mutex::new(ConnectSnapshot {
            devices: initial_devices,
            ..Default::default()
        }));
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let mgr = Arc::new(Self {
            snapshot: snapshot.clone(),
            cmd_tx,
        });

        let on_event = Arc::new(on_event);
        rt.spawn(run_loop(own_id, own_name, paired_path, paired, snapshot, cmd_rx, on_event));
        mgr
    }

    pub fn scan(&self) {
        let _ = self.cmd_tx.send(Cmd::Scan);
    }

    pub fn pair(&self, host: String, port: u16, label: String) {
        let _ = self.cmd_tx.send(Cmd::Pair { host, port, label });
    }

    pub fn connect(&self, device_id: String) {
        let _ = self.cmd_tx.send(Cmd::Connect { device_id });
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(Cmd::Disconnect);
    }

    pub fn forget(&self, device_id: String) {
        let _ = self.cmd_tx.send(Cmd::Forget { device_id });
    }

    pub fn send(&self, msg: SessionMsg) {
        let _ = self.cmd_tx.send(Cmd::Send(msg));
    }
}

fn load_or_create_id(dir: &Path) -> String {
    let p = dir.join("connect_id.txt");
    if let Ok(s) = std::fs::read_to_string(&p) {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_owned();
        }
    }
    let id = crypto::random_id();
    let _ = std::fs::write(&p, &id);
    id
}

fn load_paired(path: &Path) -> HashMap<String, PairedPhone> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<PairedPhone>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect()
}

fn save_paired(path: &Path, paired: &HashMap<String, PairedPhone>) {
    let list: Vec<&PairedPhone> = paired.values().collect();
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let _ = std::fs::write(path, json);
    }
}

async fn run_loop(
    own_id: String,
    own_name: String,
    paired_path: PathBuf,
    mut paired: HashMap<String, PairedPhone>,
    snapshot: Arc<Mutex<ConnectSnapshot>>,
    mut cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    on_event: Arc<dyn Fn(ConnectEvent) + Send + Sync>,
) {
    let (link_tx, mut link_rx) = mpsc::unbounded_channel::<(String, SessionMsg)>();
    let (closed_tx, mut closed_rx) = mpsc::unbounded_channel::<String>();
    let mut active_out: Option<mpsc::UnboundedSender<SessionMsg>> = None;

    // Initial scan shortly after startup
    let _ = cmd_tx_self_scan(&snapshot).await;
    let initial = tokio::task::spawn_blocking(|| browse_network(Duration::from_millis(1200))).await.unwrap_or_default();
    merge_found(&snapshot, &paired, initial);

    // Silently auto-connect to a paired phone if it is reachable on the same Wi-Fi.
    let candidates: Vec<(String, u16, Vec<u8>)> = {
        let s = snapshot.lock().unwrap();
        let mut out = Vec::new();
        for d in &s.devices {
            if let Some(p) = paired.get(&d.id)
                && let Ok(k) = B64.decode(&p.key_b64)
            {
                out.push((d.host.clone(), d.port, k));
            }
        }
        for p in paired.values() {
            if !out.iter().any(|(h, port, _)| h == &p.last_host && *port == p.port)
                && let Ok(k) = B64.decode(&p.key_b64)
            {
                out.push((p.last_host.clone(), p.port, k));
            }
        }
        out
    };
    for (host, port, key) in candidates {
        if let Ok((peer_hello, out_tx)) = dial_and_resume(&host, port, &own_id, &own_name, &key, &link_tx, &closed_tx).await {
            active_out = Some(out_tx);
            let mut s = snapshot.lock().unwrap();
            s.active_device_id = Some(peer_hello.id.clone());
            s.last_error = None;
            for d in &mut s.devices {
                d.connected = d.id == peer_hello.id;
            }
            break;
        }
    }

    loop {
        tokio::select! {
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    Cmd::Scan => {
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.scanning = true;
                            s.last_error = None;
                        }
                        let found = tokio::task::spawn_blocking(|| browse_network(Duration::from_millis(1500))).await.unwrap_or_default();
                        merge_found(&snapshot, &paired, found);
                    }
                    Cmd::Pair { host, port, label } => {
                        active_out = None;
                        {
                            let mut s = snapshot.lock().unwrap();
                            s.active_device_id = None;
                            s.pairing = Some(PairingStatus {
                                name: label.clone(),
                                code: None,
                                status: "Connecting…".to_owned(),
                                error: None,
                            });
                        }
                        let res = dial_and_pair(
                            &host,
                            port,
                            &own_id,
                            &own_name,
                            &snapshot,
                            &link_tx,
                            &closed_tx,
                        ).await;
                        match res {
                            Ok((peer_hello, key, out_tx)) => {
                                let phone = PairedPhone {
                                    id: peer_hello.id.clone(),
                                    name: peer_hello.name.clone(),
                                    key_b64: B64.encode(&key),
                                    last_host: host.clone(),
                                    port,
                                };
                                paired.insert(phone.id.clone(), phone.clone());
                                save_paired(&paired_path, &paired);
                                active_out = Some(out_tx);
                                {
                                    let mut s = snapshot.lock().unwrap();
                                    s.pairing = None;
                                    s.active_device_id = Some(phone.id.clone());
                                    if let Some(d) = s.devices.iter_mut().find(|d| d.id == phone.id || (d.host == host && d.port == port)) {
                                        d.id = phone.id.clone();
                                        d.name = phone.name.clone();
                                        d.paired = true;
                                        d.connected = true;
                                    } else {
                                        s.devices.push(ConnectDevice {
                                            id: phone.id.clone(),
                                            name: phone.name.clone(),
                                            host,
                                            port,
                                            paired: true,
                                            connected: true,
                                            via: "paired".to_owned(),
                                            state: None,
                                            state_at: None,
                                            queue: None,
                                        });
                                    }
                                }
                                on_event(ConnectEvent::Toast(format!("Connected to {}", peer_hello.name)));
                            }
                            Err(e) => {
                                let mut s = snapshot.lock().unwrap();
                                s.pairing = Some(PairingStatus {
                                    name: label,
                                    code: None,
                                    status: "Failed".to_owned(),
                                    error: Some(format!("{e:#}")),
                                });
                            }
                        }
                    }
                    Cmd::Connect { device_id } => {
                        let Some(phone) = paired.get(&device_id).cloned() else { continue };
                        let Ok(key) = B64.decode(&phone.key_b64) else { continue };
                        active_out = None;
                        match dial_and_resume(&phone.last_host, phone.port, &own_id, &own_name, &key, &link_tx, &closed_tx).await {
                            Ok((peer_hello, out_tx)) => {
                                active_out = Some(out_tx);
                                let mut s = snapshot.lock().unwrap();
                                s.active_device_id = Some(peer_hello.id.clone());
                                s.last_error = None;
                                for d in &mut s.devices {
                                    d.connected = d.id == peer_hello.id;
                                }
                                on_event(ConnectEvent::Toast(format!("Connected to {}", peer_hello.name)));
                            }
                            Err(e) => {
                                snapshot.lock().unwrap().last_error = Some(format!("{e:#}"));
                                on_event(ConnectEvent::Toast(format!("Connect failed: {e:#}")));
                            }
                        }
                    }
                    Cmd::Disconnect => {
                        active_out = None;
                        let mut s = snapshot.lock().unwrap();
                        s.active_device_id = None;
                        for d in &mut s.devices {
                            d.connected = false;
                        }
                    }
                    Cmd::Forget { device_id } => {
                        if snapshot.lock().unwrap().active_device_id.as_deref() == Some(device_id.as_str()) {
                            active_out = None;
                        }
                        paired.remove(&device_id);
                        save_paired(&paired_path, &paired);
                        let mut s = snapshot.lock().unwrap();
                        if s.active_device_id.as_deref() == Some(device_id.as_str()) {
                            s.active_device_id = None;
                        }
                        s.devices.retain(|d| d.id != device_id);
                    }
                    Cmd::Send(msg) => {
                        if let Some(tx) = &active_out {
                            let _ = tx.send(msg);
                        }
                    }
                }
            }
            Some((peer_id, msg)) = link_rx.recv() => {
                match msg {
                    SessionMsg::State { active, playing, buffering, ended, track, position_ms, duration_ms, volume, repeat, shuffle, .. } => {
                        let mut s = snapshot.lock().unwrap();
                        if let Some(d) = s.devices.iter_mut().find(|d| d.id == peer_id) {
                            d.state = Some(RemoteState {
                                active,
                                playing,
                                buffering: buffering.unwrap_or(false),
                                ended: ended.unwrap_or(false),
                                track,
                                position_ms,
                                duration_ms,
                                volume,
                                repeat,
                                shuffle,
                            });
                            d.state_at = Some(Instant::now());
                        }
                    }
                    SessionMsg::Queue { tracks, index } => {
                        let mut s = snapshot.lock().unwrap();
                        if let Some(d) = s.devices.iter_mut().find(|d| d.id == peer_id) {
                            d.queue = Some(RemoteQueue { tracks, index });
                        }
                    }
                    SessionMsg::Load { tracks, index, position_ms, playing, repeat, shuffle } => {
                        on_event(ConnectEvent::Load { tracks, index, position_ms, playing, repeat, shuffle });
                    }
                    SessionMsg::Control { action, position_ms, index, volume, repeat, shuffle, .. } => {
                        on_event(ConnectEvent::Control { action, position_ms, index, volume, repeat, shuffle });
                    }
                    SessionMsg::Release { stop } => {
                        on_event(ConnectEvent::Release { stop: stop.unwrap_or(false) });
                    }
                    SessionMsg::Favorite { id, liked } => {
                        on_event(ConnectEvent::Favorite { id, liked });
                    }
                    SessionMsg::Ping { at } => {
                        if let Some(tx) = &active_out {
                            let _ = tx.send(SessionMsg::Pong { at });
                        }
                    }
                    _ => {}
                }
            }
            Some(peer_id) = closed_rx.recv() => {
                let mut s = snapshot.lock().unwrap();
                if s.active_device_id.as_deref() == Some(peer_id.as_str()) {
                    s.active_device_id = None;
                    active_out = None;
                }
                if let Some(d) = s.devices.iter_mut().find(|d| d.id == peer_id) {
                    d.connected = false;
                }
            }
        }
    }
}

async fn cmd_tx_self_scan(snapshot: &Arc<Mutex<ConnectSnapshot>>) {
    snapshot.lock().unwrap().scanning = true;
}

fn merge_found(snapshot: &Arc<Mutex<ConnectSnapshot>>, paired: &HashMap<String, PairedPhone>, found: Vec<FoundPhone>) {
    let mut s = snapshot.lock().unwrap();
    s.scanning = false;
    for f in found {
        let matched_idx = s.devices.iter().position(|d| {
            f.id.as_ref().is_some_and(|id| &d.id == id) || (d.host == f.host && d.port == f.port)
        });
        if let Some(idx) = matched_idx {
            let d = &mut s.devices[idx];
            d.host = f.host;
            d.port = f.port;
            if let Some(n) = f.name
                && (!d.paired || d.name.starts_with("Phone ("))
            {
                d.name = n;
            }
            d.via = f.via.to_owned();
        } else {
            let id = f.id.clone().unwrap_or_else(|| format!("{}:{}", f.host, f.port));
            let is_paired = paired.contains_key(&id);
            s.devices.push(ConnectDevice {
                id,
                name: f.name.unwrap_or_else(|| f.host.clone()),
                host: f.host,
                port: f.port,
                paired: is_paired,
                connected: false,
                via: f.via.to_owned(),
                state: None,
                state_at: None,
                queue: None,
            });
        }
    }
}

async fn ws_connect(host: &str, port: u16) -> Result<tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>> {
    let url = format!("ws://{host}:{port}{CONNECT_PATH}");
    let addr = format!("{host}:{port}");
    let tcp = tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect(&addr))
        .await
        .context("Connect timed out")?
        .with_context(|| format!("Cannot reach {addr}"))?;
    let (ws, _) = tokio::time::timeout(Duration::from_secs(3), tokio_tungstenite::client_async(url, tcp))
        .await
        .context("WebSocket handshake timed out")??;
    Ok(ws)
}

async fn greet(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    own_id: &str,
    own_name: &str,
) -> Result<(HelloMsg, [u8; 16], Vec<u8>)> {
    let client_nonce = crypto::random_bytes::<16>();
    let hello = HelloMsg {
        t: "hello".to_owned(),
        v: CONNECT_VERSION,
        id: own_id.to_owned(),
        name: own_name.to_owned(),
        platform: std::env::consts::OS.to_owned(),
        form: "desktop".to_owned(),
        app: format!("BitChord PC {}", env!("CARGO_PKG_VERSION")),
        nonce: B64.encode(client_nonce),
        known: None,
    };
    ws.send(Message::Text(serde_json::to_string(&hello)?.into())).await?;

    let msg = tokio::time::timeout(Duration::from_secs(4), ws.next())
        .await
        .context("Hello timed out")?
        .context("Connection closed")??;
    let Message::Text(txt) = msg else { anyhow::bail!("Expected hello text") };
    if let Ok(err) = serde_json::from_str::<WireError>(&txt)
        && err.t == "error"
    {
        anyhow::bail!("{}", err.message.unwrap_or(err.code));
    }
    let back: HelloMsg = serde_json::from_str(&txt).context("Invalid hello")?;
    anyhow::ensure!(back.t == "hello", "Expected hello");
    anyhow::ensure!(back.v == CONNECT_VERSION, "Phone uses Connect v{}", back.v);
    let server_nonce = B64.decode(&back.nonce).context("Invalid server nonce")?;
    Ok((back, client_nonce, server_nonce))
}

async fn dial_and_pair(
    host: &str,
    port: u16,
    own_id: &str,
    own_name: &str,
    snapshot: &Arc<Mutex<ConnectSnapshot>>,
    link_tx: &mpsc::UnboundedSender<(String, SessionMsg)>,
    closed_tx: &mpsc::UnboundedSender<String>,
) -> Result<(HelloMsg, Vec<u8>, mpsc::UnboundedSender<SessionMsg>)> {
    let mut ws = ws_connect(host, port).await?;
    let (peer, client_nonce, server_nonce) = greet(&mut ws, own_id, own_name).await?;

    let (secret, my_pub) = crypto::generate_keypair();
    let offer = PairOfferWire {
        t: "pair".to_owned(),
        pub_key: B64.encode(&my_pub),
    };
    ws.send(Message::Text(serde_json::to_string(&offer)?.into())).await?;

    let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .context("Pair offer timed out")?
        .context("Closed during pair")??;
    let Message::Text(txt) = msg else { anyhow::bail!("Expected pair offer") };
    if let Ok(err) = serde_json::from_str::<WireError>(&txt)
        && err.t == "error"
    {
        anyhow::bail!("{}", err.message.unwrap_or(err.code));
    }
    let theirs: PairOfferWire = serde_json::from_str(&txt).context("Invalid pair offer")?;
    anyhow::ensure!(theirs.t == "pair", "Expected pair message");
    let server_pub = B64.decode(&theirs.pub_key).context("Invalid peer pubkey")?;

    let shared = crypto::agree(secret, &server_pub)?;
    let script = crypto::transcript(own_id, &peer.id, &client_nonce, &server_nonce, &my_pub, &server_pub);
    let code = crypto::pairing_code(&shared, &script);
    {
        let mut s = snapshot.lock().unwrap();
        if let Some(p) = &mut s.pairing {
            p.name = peer.name.clone();
            p.code = Some(code);
            p.status = "Confirm code on your phone…".to_owned();
        }
    }

    let decided = tokio::time::timeout(Duration::from_secs(95), ws.next())
        .await
        .context("Pairing timed out")?
        .context("Phone closed pairing")??;
    let bytes = match decided {
        Message::Binary(b) => b,
        Message::Text(t) => {
            if let Ok(err) = serde_json::from_str::<WireError>(&t) {
                anyhow::bail!("{}", err.message.unwrap_or(err.code));
            }
            anyhow::bail!("Phone declined pairing");
        }
        _ => anyhow::bail!("Unexpected pairing response"),
    };

    let key = crypto::pairing_key(&shared, &script);
    let (c2s, s2c) = crypto::session_keys(&key, &client_nonce, &server_nonce);
    let mut channel = crypto::Channel::new(&c2s, &s2c);
    let plain = channel.open(&bytes).context("Failed to decrypt Ready frame")?;
    let ready: SessionMsg = serde_json::from_slice(&plain)?;
    anyhow::ensure!(matches!(ready, SessionMsg::Ready { .. }), "Expected Ready");

    let my_ready = serde_json::to_vec(&SessionMsg::Ready { name: Some(own_name.to_owned()) })?;
    ws.send(Message::Binary(channel.seal(&my_ready)?.into())).await?;

    let out_tx = spawn_session(ws, channel, peer.id.clone(), link_tx.clone(), closed_tx.clone());
    Ok((peer, key, out_tx))
}

async fn dial_and_resume(
    host: &str,
    port: u16,
    own_id: &str,
    own_name: &str,
    key: &[u8],
    link_tx: &mpsc::UnboundedSender<(String, SessionMsg)>,
    closed_tx: &mpsc::UnboundedSender<String>,
) -> Result<(HelloMsg, mpsc::UnboundedSender<SessionMsg>)> {
    let mut ws = ws_connect(host, port).await?;
    let (peer, client_nonce, server_nonce) = greet(&mut ws, own_id, own_name).await?;
    anyhow::ensure!(peer.known == Some(true), "Phone no longer recognizes pairing; please pair again");

    let (c2s, s2c) = crypto::session_keys(key, &client_nonce, &server_nonce);
    let mut channel = crypto::Channel::new(&c2s, &s2c);
    let my_ready = serde_json::to_vec(&SessionMsg::Ready { name: Some(own_name.to_owned()) })?;
    ws.send(Message::Binary(channel.seal(&my_ready)?.into())).await?;

    let answer = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .context("Resume timed out")?
        .context("Phone closed connection")??;
    let Message::Binary(bytes) = answer else { anyhow::bail!("Phone rejected resume") };
    let plain = channel.open(&bytes).context("Invalid Ready frame")?;
    let ready: SessionMsg = serde_json::from_slice(&plain)?;
    anyhow::ensure!(matches!(ready, SessionMsg::Ready { .. }), "Expected Ready");

    let out_tx = spawn_session(ws, channel, peer.id.clone(), link_tx.clone(), closed_tx.clone());
    Ok((peer, out_tx))
}

fn spawn_session(
    ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    mut channel: crypto::Channel,
    peer_id: String,
    link_tx: mpsc::UnboundedSender<(String, SessionMsg)>,
    closed_tx: mpsc::UnboundedSender<String>,
) -> mpsc::UnboundedSender<SessionMsg> {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<SessionMsg>();
    tokio::spawn(async move {
        let (mut tx, mut rx) = ws.split();
        let mut ping = tokio::time::interval(Duration::from_secs(20));
        ping.tick().await;
        loop {
            tokio::select! {
                _ = ping.tick() => {
                    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
                    if let Ok(raw) = serde_json::to_vec(&SessionMsg::Ping { at })
                        && let Ok(sealed) = channel.seal(&raw)
                    {
                        if tx.send(Message::Binary(sealed.into())).await.is_err() {
                            break;
                        }
                    }
                }
                Some(msg) = out_rx.recv() => {
                    if let Ok(raw) = serde_json::to_vec(&msg)
                        && let Ok(sealed) = channel.seal(&raw)
                    {
                        if tx.send(Message::Binary(sealed.into())).await.is_err() {
                            break;
                        }
                    }
                }
                frame = rx.next() => {
                    match frame {
                        Some(Ok(Message::Binary(b))) => {
                            if let Some(plain) = channel.open(&b)
                                && let Ok(msg) = serde_json::from_slice::<SessionMsg>(&plain)
                            {
                                let _ = link_tx.send((peer_id.clone(), msg));
                            }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        _ => {}
                    }
                }
            }
        }
        let _ = closed_tx.send(peer_id);
    });
    out_tx
}
