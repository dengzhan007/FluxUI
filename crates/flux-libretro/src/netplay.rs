//! Multi-device LAN Netplay for FluxUI (UDP discovery, TCP room protocol,
//! lockstep input sync with `lz4_flex` StateSync, grace window, HostRomSwap,
//! and GBA Netpacket relay).
//!
//! Each device collects only its own single local controller input; remote
//! players' synchronized inputs are routed into libretro ports `1..4`.

use crate::core::JoypadState;
use crate::ffi::{
    RETRO_DEVICE_ID_JOYPAD_A, RETRO_DEVICE_ID_JOYPAD_B, RETRO_DEVICE_ID_JOYPAD_DOWN,
    RETRO_DEVICE_ID_JOYPAD_L, RETRO_DEVICE_ID_JOYPAD_L2, RETRO_DEVICE_ID_JOYPAD_L3,
    RETRO_DEVICE_ID_JOYPAD_LEFT, RETRO_DEVICE_ID_JOYPAD_R, RETRO_DEVICE_ID_JOYPAD_R2,
    RETRO_DEVICE_ID_JOYPAD_R3, RETRO_DEVICE_ID_JOYPAD_RIGHT, RETRO_DEVICE_ID_JOYPAD_SELECT,
    RETRO_DEVICE_ID_JOYPAD_START, RETRO_DEVICE_ID_JOYPAD_UP, RETRO_DEVICE_ID_JOYPAD_X,
    RETRO_DEVICE_ID_JOYPAD_Y, RETRO_NETPACKET_BROADCAST,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const NETPLAY_PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_DISCOVERY_PORT: u16 = 55435;
pub const DEFAULT_TCP_PORT: u16 = 55436;
pub const MAX_NETPLAY_FRAME_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_PLAYERS: u8 = 4;
pub const DEFAULT_INPUT_DELAY: u8 = 2;
pub const MAX_INPUT_DELAY: u8 = 6;
pub const DEFAULT_GRACE_WINDOW: Duration = Duration::from_secs(5);
pub const BEACON_INTERVAL: Duration = Duration::from_secs(1);
pub const BEACON_TIMEOUT: Duration = Duration::from_secs(4);
pub const DEFAULT_DESYNC_CHECK_INTERVAL: u64 = 120;
pub const BG_POLL_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetplayMode {
    #[default]
    Lockstep,
    Netpacket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetplayState {
    #[default]
    Idle,
    Hosting,
    Connected,
    GraceWait,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatInfo {
    pub seat: u8,
    pub nickname: String,
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomBeacon {
    pub protocol_version: u32,
    pub room_id: String,
    pub host_name: String,
    pub tcp_port: u16,
    pub platform_id: String,
    pub game_title: String,
    pub rom_sha256: String,
    pub core_name: String,
    pub mode: NetplayMode,
    pub players_count: u8,
    pub max_players: u8,
    pub seats: Vec<SeatInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredRoom {
    pub host_ip: String,
    pub beacon: RoomBeacon,
    pub last_seen_ms: u64,
}

/// Compact 10-byte equivalent Joypad + analog stick state for wire transport.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoypadWire {
    pub buttons: u16,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

impl JoypadWire {
    pub fn from_joypad(j: &JoypadState) -> Self {
        let mut buttons = 0u16;
        let bits = [
            (RETRO_DEVICE_ID_JOYPAD_B, j.b),
            (RETRO_DEVICE_ID_JOYPAD_Y, j.y),
            (RETRO_DEVICE_ID_JOYPAD_SELECT, j.select),
            (RETRO_DEVICE_ID_JOYPAD_START, j.start),
            (RETRO_DEVICE_ID_JOYPAD_UP, j.up),
            (RETRO_DEVICE_ID_JOYPAD_DOWN, j.down),
            (RETRO_DEVICE_ID_JOYPAD_LEFT, j.left),
            (RETRO_DEVICE_ID_JOYPAD_RIGHT, j.right),
            (RETRO_DEVICE_ID_JOYPAD_A, j.a),
            (RETRO_DEVICE_ID_JOYPAD_X, j.x),
            (RETRO_DEVICE_ID_JOYPAD_L, j.l),
            (RETRO_DEVICE_ID_JOYPAD_R, j.r),
            (RETRO_DEVICE_ID_JOYPAD_L2, j.l2),
            (RETRO_DEVICE_ID_JOYPAD_R2, j.r2),
            (RETRO_DEVICE_ID_JOYPAD_L3, j.l3),
            (RETRO_DEVICE_ID_JOYPAD_R3, j.r3),
        ];
        for (id, pressed) in bits {
            if pressed {
                buttons |= 1u16 << id;
            }
        }
        Self {
            buttons,
            lx: j.lx,
            ly: j.ly,
            rx: j.rx,
            ry: j.ry,
        }
    }

    pub fn to_joypad(self) -> JoypadState {
        let b = |id: u32| (self.buttons & (1u16 << id)) != 0;
        JoypadState {
            b: b(RETRO_DEVICE_ID_JOYPAD_B),
            y: b(RETRO_DEVICE_ID_JOYPAD_Y),
            select: b(RETRO_DEVICE_ID_JOYPAD_SELECT),
            start: b(RETRO_DEVICE_ID_JOYPAD_START),
            up: b(RETRO_DEVICE_ID_JOYPAD_UP),
            down: b(RETRO_DEVICE_ID_JOYPAD_DOWN),
            left: b(RETRO_DEVICE_ID_JOYPAD_LEFT),
            right: b(RETRO_DEVICE_ID_JOYPAD_RIGHT),
            a: b(RETRO_DEVICE_ID_JOYPAD_A),
            x: b(RETRO_DEVICE_ID_JOYPAD_X),
            l: b(RETRO_DEVICE_ID_JOYPAD_L),
            r: b(RETRO_DEVICE_ID_JOYPAD_R),
            l2: b(RETRO_DEVICE_ID_JOYPAD_L2),
            r2: b(RETRO_DEVICE_ID_JOYPAD_R2),
            l3: b(RETRO_DEVICE_ID_JOYPAD_L3),
            r3: b(RETRO_DEVICE_ID_JOYPAD_R3),
            lx: self.lx,
            ly: self.ly,
            rx: self.rx,
            ry: self.ry,
            l2_analog: if b(RETRO_DEVICE_ID_JOYPAD_L2) { 32_767 } else { 0 },
            r2_analog: if b(RETRO_DEVICE_ID_JOYPAD_R2) { 32_767 } else { 0 },
        }
    }
}

/// Active safety guardrails enforced while a netplay session is running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetplayGuardrails {
    pub cheats_disabled: bool,
    pub cloud_sync_disabled: bool,
    pub ff_rewind_disabled: bool,
    pub guest_sram_write_blocked: bool,
}

impl NetplayGuardrails {
    pub fn for_state(state: NetplayState, is_client: bool) -> Self {
        let active = !matches!(state, NetplayState::Idle);
        Self {
            cheats_disabled: active,
            cloud_sync_disabled: active,
            ff_rewind_disabled: active,
            guest_sram_write_blocked: active && is_client,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetplayStatus {
    pub state: NetplayState,
    pub mode: NetplayMode,
    pub room_id: String,
    pub local_seat: Option<u8>,
    pub seats: Vec<SeatInfo>,
    pub platform_id: String,
    pub game_title: String,
    pub rom_sha256: String,
    pub core_name: String,
    pub tcp_port: u16,
    pub discovery_port: u16,
    pub input_delay: u8,
    pub frame: u64,
    pub rtt_ms: Option<u64>,
    pub cheats_disabled: bool,
    pub cloud_sync_disabled: bool,
    pub ff_rewind_disabled: bool,
    pub guest_sram_write_blocked: bool,
    pub last_event: String,
}

impl Default for NetplayStatus {
    fn default() -> Self {
        Self {
            state: NetplayState::Idle,
            mode: NetplayMode::Lockstep,
            room_id: String::new(),
            local_seat: None,
            seats: Vec::new(),
            platform_id: String::new(),
            game_title: String::new(),
            rom_sha256: String::new(),
            core_name: String::new(),
            tcp_port: DEFAULT_TCP_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            input_delay: DEFAULT_INPUT_DELAY,
            frame: 0,
            rtt_ms: None,
            cheats_disabled: false,
            cloud_sync_disabled: false,
            ff_rewind_disabled: false,
            guest_sram_write_blocked: false,
            last_event: "idle".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireMessage {
    JoinRequest {
        protocol_version: u32,
        client_id: String,
        nickname: String,
        rom_sha256: String,
        core_name: String,
        requested_seat: Option<u8>,
    },
    JoinAccepted {
        assigned_seat: u8,
        client_id: String,
        mode: NetplayMode,
        input_delay: u8,
        current_frame: u64,
        seats: Vec<SeatInfo>,
    },
    JoinRejected {
        reason: String,
        expected_rom_sha256: String,
        expected_core_name: String,
    },
    RoomRosterUpdate {
        seats: Vec<SeatInfo>,
        players_count: u8,
    },
    StateSync {
        frame: u64,
        lz4_bytes: Vec<u8>,
    },
    StateSyncRequest {
        frame: u64,
    },
    InputFrame {
        frame: u64,
        seat: u8,
        input: JoypadWire,
    },
    FrameBundle {
        frame: u64,
        inputs: [JoypadWire; 4],
        state_checksum: Option<u64>,
    },
    PeerGraceWait {
        seat: u8,
        remaining_ms: u64,
    },
    HostRomSwap {
        platform_id: String,
        game_title: String,
        rom_sha256: String,
        core_name: String,
    },
    NetpacketFrame {
        from_id: u16,
        to_id: u16,
        flags: u32,
        payload: Vec<u8>,
    },
    Ping {
        seq: u64,
        sent_ms: u64,
    },
    Pong {
        seq: u64,
        sent_ms: u64,
    },
    Leave {
        client_id: String,
    },
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn normalize_sha256(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

pub fn normalize_core_name(raw: &str) -> String {
    let trimmed = raw.trim();
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn compress_state_lz4(raw: &[u8]) -> Vec<u8> {
    lz4_flex::compress_prepend_size(raw)
}

pub fn decompress_state_lz4(compressed: &[u8]) -> Result<Vec<u8>, String> {
    lz4_flex::decompress_size_prepended(compressed)
        .map_err(|e| format!("lz4 decompress failed: {e}"))
}

pub fn generate_short_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id() as u128;
    let mixed = nanos ^ (pid << 32);
    format!("{prefix}-{:08x}", (mixed & 0xFFFF_FFFF) as u32)
}

pub fn write_frame<W: Write>(writer: &mut W, msg: &WireMessage) -> io::Result<()> {
    let json = serde_json::to_vec(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if json.len() > MAX_NETPLAY_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "netplay frame exceeds 32 MiB limit",
        ));
    }
    let len = json.len() as u32;
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(&json)?;
    writer.flush()
}

pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<WireMessage> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_NETPLAY_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid netplay frame length: {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    serde_json::from_slice(&buf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn bind_udp_reusable(addr: SocketAddr) -> io::Result<UdpSocket> {
    #[cfg(unix)]
    {
        let fd = unsafe {
            libc::socket(
                if addr.is_ipv4() {
                    libc::AF_INET
                } else {
                    libc::AF_INET6
                },
                libc::SOCK_DGRAM,
                0,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let yes: libc::c_int = 1;
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_REUSEADDR,
                &yes as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
            #[cfg(target_os = "linux")]
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_REUSEPORT,
                &yes as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
        use std::os::unix::io::FromRawFd;
        let sock = unsafe { UdpSocket::from_raw_fd(fd) };
        match addr {
            SocketAddr::V4(v4) => {
                let raw = libc::sockaddr_in {
                    sin_family: libc::AF_INET as libc::sa_family_t,
                    sin_port: v4.port().to_be(),
                    sin_addr: libc::in_addr {
                        s_addr: u32::from_ne_bytes(v4.ip().octets()),
                    },
                    sin_zero: [0; 8],
                };
                let rc = unsafe {
                    libc::bind(
                        fd,
                        &raw as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    )
                };
                if rc != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            SocketAddr::V6(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "IPv6 UDP discovery not supported",
                ));
            }
        }
        sock.set_nonblocking(true)?;
        Ok(sock)
    }
    #[cfg(not(unix))]
    {
        let sock = UdpSocket::bind(addr)?;
        sock.set_nonblocking(true)?;
        Ok(sock)
    }
}

/// Non-blocking LAN UDP room beacon listener with automatic TTL expiry.
pub struct RoomDiscovery {
    sock: UdpSocket,
    rooms: HashMap<String, (DiscoveredRoom, Instant)>,
    timeout: Duration,
}

impl RoomDiscovery {
    pub fn bind(port: u16) -> io::Result<Self> {
        Self::bind_with_timeout("0.0.0.0".parse().unwrap(), port, BEACON_TIMEOUT)
    }

    pub fn bind_with_timeout(ip: IpAddr, port: u16, timeout: Duration) -> io::Result<Self> {
        let sock = bind_udp_reusable(SocketAddr::new(ip, port))?;
        let _ = sock.set_broadcast(true);
        Ok(Self {
            sock,
            rooms: HashMap::new(),
            timeout,
        })
    }

    pub fn poll(&mut self) -> Vec<DiscoveredRoom> {
        let mut buf = [0u8; 4096];
        loop {
            match self.sock.recv_from(&mut buf) {
                Ok((n, src)) => {
                    if let Ok(beacon) = serde_json::from_slice::<RoomBeacon>(&buf[..n]) {
                        if beacon.protocol_version == NETPLAY_PROTOCOL_VERSION {
                            let host_ip = src.ip().to_string();
                            let key = format!("{host_ip}:{}:{}", beacon.tcp_port, beacon.room_id);
                            self.rooms.insert(
                                key,
                                (
                                    DiscoveredRoom {
                                        host_ip,
                                        beacon,
                                        last_seen_ms: now_unix_ms(),
                                    },
                                    Instant::now(),
                                ),
                            );
                        }
                    }
                }
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        let now = Instant::now();
        self.rooms
            .retain(|_, (_, seen)| now.duration_since(*seen) <= self.timeout);
        self.rooms.values().map(|(r, _)| r.clone()).collect()
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
    }
}

pub fn send_beacon_once(sock: &UdpSocket, target: SocketAddr, beacon: &RoomBeacon) -> io::Result<()> {
    let payload = serde_json::to_vec(beacon)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    sock.send_to(&payload, target)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub room_id: String,
    pub host_name: String,
    pub nickname: String,
    pub platform_id: String,
    pub game_title: String,
    pub rom_sha256: String,
    pub core_name: String,
    pub mode: NetplayMode,
    pub max_players: u8,
    pub input_delay: u8,
    pub tcp_port: u16,
    pub discovery_port: u16,
    pub beacon_target: Option<SocketAddr>,
    pub grace_window: Duration,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            room_id: generate_short_id("room"),
            host_name: "Pocket-AIS".to_string(),
            nickname: "Host".to_string(),
            platform_id: String::new(),
            game_title: String::new(),
            rom_sha256: String::new(),
            core_name: String::new(),
            mode: NetplayMode::Lockstep,
            max_players: 2,
            input_delay: DEFAULT_INPUT_DELAY,
            tcp_port: DEFAULT_TCP_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            beacon_target: None,
            grace_window: DEFAULT_GRACE_WINDOW,
        }
    }
}

#[derive(Debug, Clone)]
pub struct JoinConfig {
    pub host_ip: String,
    pub tcp_port: u16,
    pub client_id: String,
    pub nickname: String,
    pub rom_sha256: String,
    pub core_name: String,
    pub requested_seat: Option<u8>,
}

/// Non-blocking length-prefixed frame reader that preserves partial TCP reads across polls.
#[derive(Default)]
struct FrameReader {
    expected_len: Option<usize>,
    buf: Vec<u8>,
}

impl FrameReader {
    fn try_read<R: Read>(&mut self, reader: &mut R) -> io::Result<Option<WireMessage>> {
        loop {
            match self.expected_len {
                None => {
                    let mut tmp = [0u8; 4];
                    let rem = 4 - self.buf.len();
                    match reader.read(&mut tmp[..rem]) {
                        Ok(0) => {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "peer closed connection",
                            ));
                        }
                        Ok(n) => {
                            self.buf.extend_from_slice(&tmp[..n]);
                            if self.buf.len() == 4 {
                                let len = u32::from_be_bytes([
                                    self.buf[0],
                                    self.buf[1],
                                    self.buf[2],
                                    self.buf[3],
                                ]) as usize;
                                self.buf.clear();
                                if len == 0 || len > MAX_NETPLAY_FRAME_BYTES {
                                    return Err(io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        format!("invalid netplay frame length: {len}"),
                                    ));
                                }
                                self.expected_len = Some(len);
                                self.buf.reserve(len);
                            }
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                        Err(e) => return Err(e),
                    }
                }
                Some(target) => {
                    let rem = target - self.buf.len();
                    let mut chunk = vec![0u8; rem.min(64 * 1024)];
                    match reader.read(&mut chunk) {
                        Ok(0) => {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "peer closed connection mid-frame",
                            ));
                        }
                        Ok(n) => {
                            self.buf.extend_from_slice(&chunk[..n]);
                            if self.buf.len() == target {
                                let msg = serde_json::from_slice(&self.buf)
                                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                                self.buf.clear();
                                self.expected_len = None;
                                return Ok(Some(msg));
                            }
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                        Err(e) => return Err(e),
                    }
                }
            }
        }
    }
}

struct PeerSlot {
    seat: u8,
    client_id: String,
    nickname: String,
    stream: Option<TcpStream>,
    reader: FrameReader,
    grace_deadline: Option<Instant>,
    last_grace_broadcast: Option<Instant>,
}

/// Active LAN Netplay Host (authoritative room coordinator).
pub struct NetplayHost {
    config: HostConfig,
    listener: TcpListener,
    beacon_sock: UdpSocket,
    beacon_target: SocketAddr,
    last_beacon: Option<Instant>,
    peers: Vec<PeerSlot>,
    frame: u64,
    pending_inputs: HashMap<u64, [Option<JoypadWire>; 4]>,
    pending_state_sync: Option<Vec<u8>>,
    netpacket_rx: VecDeque<(u16, u16, u32, Vec<u8>)>,
    last_event: String,
}

impl NetplayHost {
    pub fn start(mut config: HostConfig) -> io::Result<Self> {
        config.max_players = config.max_players.clamp(2, MAX_PLAYERS);
        config.input_delay = config.input_delay.min(MAX_INPUT_DELAY);
        config.rom_sha256 = normalize_sha256(&config.rom_sha256);
        config.core_name = normalize_core_name(&config.core_name);
        if config.room_id.trim().is_empty() {
            config.room_id = generate_short_id("room");
        }

        let listener = TcpListener::bind(("0.0.0.0", config.tcp_port))?;
        listener.set_nonblocking(true)?;
        config.tcp_port = listener.local_addr()?.port();

        let beacon_sock = UdpSocket::bind("0.0.0.0:0")?;
        let _ = beacon_sock.set_broadcast(true);
        let _ = beacon_sock.set_nonblocking(true);

        let beacon_target = config
            .beacon_target
            .unwrap_or_else(|| SocketAddr::new("255.255.255.255".parse().unwrap(), config.discovery_port));

        let host_slot = PeerSlot {
            seat: 0,
            client_id: "host".to_string(),
            nickname: if config.nickname.is_empty() {
                "Host".to_string()
            } else {
                config.nickname.clone()
            },
            stream: None,
            reader: FrameReader::default(),
            grace_deadline: None,
            last_grace_broadcast: None,
        };

        let mut host = Self {
            config,
            listener,
            beacon_sock,
            beacon_target,
            last_beacon: None,
            peers: vec![host_slot],
            frame: 0,
            pending_inputs: HashMap::new(),
            pending_state_sync: None,
            netpacket_rx: VecDeque::new(),
            last_event: "hosting".to_string(),
        };
        host.maybe_send_beacon(true);
        Ok(host)
    }

    pub fn tcp_port(&self) -> u16 {
        self.config.tcp_port
    }

    pub fn beacon(&self) -> RoomBeacon {
        let seats = self.seat_infos();
        let players_count = seats.iter().filter(|s| s.connected).count() as u8;
        RoomBeacon {
            protocol_version: NETPLAY_PROTOCOL_VERSION,
            room_id: self.config.room_id.clone(),
            host_name: self.config.host_name.clone(),
            tcp_port: self.config.tcp_port,
            platform_id: self.config.platform_id.clone(),
            game_title: self.config.game_title.clone(),
            rom_sha256: self.config.rom_sha256.clone(),
            core_name: self.config.core_name.clone(),
            mode: self.config.mode,
            players_count,
            max_players: self.config.max_players,
            seats,
        }
    }

    pub fn seat_infos(&self) -> Vec<SeatInfo> {
        let mut out: Vec<SeatInfo> = self
            .peers
            .iter()
            .map(|p| SeatInfo {
                seat: p.seat,
                nickname: p.nickname.clone(),
                connected: p.seat == 0 || p.stream.is_some(),
            })
            .collect();
        out.sort_by_key(|s| s.seat);
        out
    }

    pub fn is_in_grace_wait(&self) -> bool {
        self.peers
            .iter()
            .any(|p| p.seat != 0 && p.grace_deadline.is_some())
    }

    pub fn status(&self) -> NetplayStatus {
        let state = if self.is_in_grace_wait() {
            NetplayState::GraceWait
        } else {
            NetplayState::Hosting
        };
        let g = NetplayGuardrails::for_state(state, false);
        NetplayStatus {
            state,
            mode: self.config.mode,
            room_id: self.config.room_id.clone(),
            local_seat: Some(0),
            seats: self.seat_infos(),
            platform_id: self.config.platform_id.clone(),
            game_title: self.config.game_title.clone(),
            rom_sha256: self.config.rom_sha256.clone(),
            core_name: self.config.core_name.clone(),
            tcp_port: self.config.tcp_port,
            discovery_port: self.config.discovery_port,
            input_delay: self.config.input_delay,
            frame: self.frame,
            rtt_ms: Some(0),
            cheats_disabled: g.cheats_disabled,
            cloud_sync_disabled: g.cloud_sync_disabled,
            ff_rewind_disabled: g.ff_rewind_disabled,
            guest_sram_write_blocked: g.guest_sram_write_blocked,
            last_event: self.last_event.clone(),
        }
    }

    pub fn set_latest_state_raw(&mut self, raw_state: &[u8]) {
        self.pending_state_sync = Some(compress_state_lz4(raw_state));
    }

    pub fn maybe_send_beacon(&mut self, force: bool) {
        let due = force
            || self
                .last_beacon
                .is_none_or(|t| t.elapsed() >= BEACON_INTERVAL);
        if due {
            let beacon = self.beacon();
            let _ = send_beacon_once(&self.beacon_sock, self.beacon_target, &beacon);
            self.last_beacon = Some(Instant::now());
        }
    }

    fn allocate_seat(&self, requested: Option<u8>) -> Option<u8> {
        if let Some(req) = requested {
            if req >= 1
                && req < self.config.max_players
                && !self.peers.iter().any(|p| p.seat == req)
            {
                return Some(req);
            }
        }
        (1..self.config.max_players).find(|seat| !self.peers.iter().any(|p| p.seat == *seat))
    }

    fn broadcast(&mut self, msg: &WireMessage, skip_seat: Option<u8>) {
        let mut disconnected = Vec::new();
        for peer in &mut self.peers {
            if peer.seat == 0 || skip_seat == Some(peer.seat) {
                continue;
            }
            if let Some(ref mut stream) = peer.stream {
                if write_frame(stream, msg).is_err() {
                    disconnected.push(peer.seat);
                }
            }
        }
        for seat in disconnected {
            self.mark_peer_disconnected(seat);
        }
    }

    fn mark_peer_disconnected(&mut self, seat: u8) {
        if let Some(peer) = self.peers.iter_mut().find(|p| p.seat == seat) {
            peer.stream = None;
            peer.grace_deadline = Some(Instant::now() + self.config.grace_window);
            peer.last_grace_broadcast = Some(Instant::now());
            let remaining_ms = self.config.grace_window.as_millis() as u64;
            self.last_event = format!("peer_grace_wait:seat={seat}");
            let msg = WireMessage::PeerGraceWait { seat, remaining_ms };
            self.broadcast(&msg, Some(seat));
        }
    }

    fn handle_new_connection(&mut self, mut stream: TcpStream) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));

        let req = match read_frame(&mut stream) {
            Ok(WireMessage::JoinRequest {
                protocol_version,
                client_id,
                nickname,
                rom_sha256,
                core_name,
                requested_seat,
            }) => (
                protocol_version,
                client_id,
                nickname,
                rom_sha256,
                core_name,
                requested_seat,
            ),
            _ => return,
        };

        let (proto, client_id, nickname, rom_sha256, core_name, requested_seat) = req;
        if proto != NETPLAY_PROTOCOL_VERSION {
            let _ = write_frame(
                &mut stream,
                &WireMessage::JoinRejected {
                    reason: "protocol_mismatch".to_string(),
                    expected_rom_sha256: self.config.rom_sha256.clone(),
                    expected_core_name: self.config.core_name.clone(),
                },
            );
            return;
        }

        let norm_sha = normalize_sha256(&rom_sha256);
        if !self.config.rom_sha256.is_empty() && norm_sha != self.config.rom_sha256 {
            let _ = write_frame(
                &mut stream,
                &WireMessage::JoinRejected {
                    reason: "rom_mismatch".to_string(),
                    expected_rom_sha256: self.config.rom_sha256.clone(),
                    expected_core_name: self.config.core_name.clone(),
                },
            );
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
            self.last_event = "rejected:rom_mismatch".to_string();
            return;
        }

        let norm_core = normalize_core_name(&core_name);
        if !self.config.core_name.is_empty() && norm_core != self.config.core_name {
            let _ = write_frame(
                &mut stream,
                &WireMessage::JoinRejected {
                    reason: "core_mismatch".to_string(),
                    expected_rom_sha256: self.config.rom_sha256.clone(),
                    expected_core_name: self.config.core_name.clone(),
                },
            );
            self.last_event = "rejected:core_mismatch".to_string();
            return;
        }

        // Check reconnect within grace window first.
        let _ = stream.set_nonblocking(true);
        if let Some(pos) = self
            .peers
            .iter()
            .position(|p| p.seat != 0 && p.client_id == client_id && p.grace_deadline.is_some())
        {
            let seat = self.peers[pos].seat;
            self.peers[pos].stream = Some(stream);
            self.peers[pos].reader = FrameReader::default();
            self.peers[pos].grace_deadline = None;
            self.peers[pos].last_grace_broadcast = None;
            if !nickname.is_empty() {
                self.peers[pos].nickname = nickname;
            }
            let seats = self.seat_infos();
            let accepted = WireMessage::JoinAccepted {
                assigned_seat: seat,
                client_id,
                mode: self.config.mode,
                input_delay: self.config.input_delay,
                current_frame: self.frame,
                seats: seats.clone(),
            };
            if let Some(ref mut s) = self.peers[pos].stream {
                let _ = write_frame(s, &accepted);
                if let Some(ref lz4) = self.pending_state_sync {
                    let _ = write_frame(
                        s,
                        &WireMessage::StateSync {
                            frame: self.frame,
                            lz4_bytes: lz4.clone(),
                        },
                    );
                }
            }
            self.last_event = format!("peer_reconnected:seat={seat}");
            let count = seats.iter().filter(|s| s.connected).count() as u8;
            self.broadcast(
                &WireMessage::RoomRosterUpdate {
                    seats,
                    players_count: count,
                },
                None,
            );
            return;
        }

        let Some(assigned_seat) = self.allocate_seat(requested_seat) else {
            let _ = write_frame(
                &mut stream,
                &WireMessage::JoinRejected {
                    reason: "room_full".to_string(),
                    expected_rom_sha256: self.config.rom_sha256.clone(),
                    expected_core_name: self.config.core_name.clone(),
                },
            );
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
            self.last_event = "rejected:room_full".to_string();
            return;
        };

        let nick = if nickname.trim().is_empty() {
            format!("Player{}", assigned_seat + 1)
        } else {
            nickname
        };

        let mut peer_stream = stream;
        let _ = peer_stream.set_nonblocking(false);
        let slot = PeerSlot {
            seat: assigned_seat,
            client_id: client_id.clone(),
            nickname: nick,
            stream: None,
            reader: FrameReader::default(),
            grace_deadline: None,
            last_grace_broadcast: None,
        };
        self.peers.push(slot);
        let seats = self.seat_infos();
        let accepted = WireMessage::JoinAccepted {
            assigned_seat,
            client_id,
            mode: self.config.mode,
            input_delay: self.config.input_delay,
            current_frame: self.frame,
            seats: seats.clone(),
        };
        if write_frame(&mut peer_stream, &accepted).is_ok() {
            if let Some(ref lz4) = self.pending_state_sync {
                let _ = write_frame(
                    &mut peer_stream,
                    &WireMessage::StateSync {
                        frame: self.frame,
                        lz4_bytes: lz4.clone(),
                    },
                );
            }
            let _ = peer_stream.set_nonblocking(true);
            if let Some(p) = self.peers.iter_mut().find(|p| p.seat == assigned_seat) {
                p.stream = Some(peer_stream);
            }
            self.last_event = format!("peer_joined:seat={assigned_seat}");
            let count = seats.iter().filter(|s| s.connected).count() as u8;
            self.broadcast(
                &WireMessage::RoomRosterUpdate {
                    seats,
                    players_count: count,
                },
                None,
            );
        } else {
            self.peers.retain(|p| p.seat != assigned_seat);
        }
    }

    /// Poll listener, incoming peer messages, grace window timers, and UDP beacon.
    pub fn poll(&mut self) {
        self.maybe_send_beacon(false);

        loop {
            match self.listener.accept() {
                Ok((stream, _)) => self.handle_new_connection(stream),
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }

        let mut incoming: Vec<(u8, WireMessage)> = Vec::new();
        let mut disconnected: Vec<u8> = Vec::new();
        let mut explicit_leave: Vec<u8> = Vec::new();

        for peer in &mut self.peers {
            if peer.seat == 0 {
                continue;
            }
            let Some(ref mut stream) = peer.stream else {
                continue;
            };
            loop {
                match peer.reader.try_read(stream) {
                    Ok(Some(msg)) => incoming.push((peer.seat, msg)),
                    Ok(None) => break,
                    Err(_) => {
                        disconnected.push(peer.seat);
                        break;
                    }
                }
            }
        }

        for (seat, msg) in incoming {
            match msg {
                WireMessage::InputFrame { frame, input, .. } => {
                    let entry = self
                        .pending_inputs
                        .entry(frame)
                        .or_insert([None, None, None, None]);
                    if (seat as usize) < 4 {
                        entry[seat as usize] = Some(input);
                    }
                }
                WireMessage::StateSyncRequest { .. } => {
                    if let Some(ref lz4) = self.pending_state_sync {
                        let sync = WireMessage::StateSync {
                            frame: self.frame,
                            lz4_bytes: lz4.clone(),
                        };
                        if let Some(peer) = self.peers.iter_mut().find(|p| p.seat == seat) {
                            if let Some(ref mut s) = peer.stream {
                                let _ = write_frame(s, &sync);
                            }
                        }
                    }
                }
                WireMessage::NetpacketFrame {
                    to_id,
                    flags,
                    payload,
                    ..
                } => {
                    let from_id = seat as u16;
                    self.relay_netpacket(from_id, to_id, flags, payload);
                }
                WireMessage::Ping { seq, sent_ms } => {
                    if let Some(peer) = self.peers.iter_mut().find(|p| p.seat == seat) {
                        if let Some(ref mut s) = peer.stream {
                            let _ = write_frame(s, &WireMessage::Pong { seq, sent_ms });
                        }
                    }
                }
                WireMessage::Leave { .. } => {
                    explicit_leave.push(seat);
                }
                _ => {}
            }
        }

        for seat in explicit_leave {
            self.peers.retain(|p| p.seat != seat);
            self.last_event = format!("peer_left:seat={seat}");
            let seats = self.seat_infos();
            let count = seats.iter().filter(|s| s.connected).count() as u8;
            self.broadcast(
                &WireMessage::RoomRosterUpdate {
                    seats,
                    players_count: count,
                },
                None,
            );
        }

        for seat in disconnected {
            if self.peers.iter().any(|p| p.seat == seat && p.grace_deadline.is_none()) {
                self.mark_peer_disconnected(seat);
            }
        }

        // Expire grace windows that have passed their deadline.
        let now = Instant::now();
        let mut expired = Vec::new();
        for peer in &self.peers {
            if peer.seat != 0 {
                if let Some(dl) = peer.grace_deadline {
                    if now >= dl {
                        expired.push(peer.seat);
                    }
                }
            }
        }
        if !expired.is_empty() {
            for seat in &expired {
                self.peers.retain(|p| p.seat != *seat);
                self.last_event = format!("peer_grace_expired:seat={seat}");
            }
            let seats = self.seat_infos();
            let count = seats.iter().filter(|s| s.connected).count() as u8;
            self.broadcast(
                &WireMessage::RoomRosterUpdate {
                    seats,
                    players_count: count,
                },
                None,
            );
        }
    }

    pub fn relay_netpacket(&mut self, from_id: u16, to_id: u16, flags: u32, payload: Vec<u8>) {
        if to_id == RETRO_NETPACKET_BROADCAST {
            if from_id != 0 {
                self.netpacket_rx.push_back((from_id, 0, flags, payload.clone()));
            }
            let msg = WireMessage::NetpacketFrame {
                from_id,
                to_id,
                flags,
                payload,
            };
            self.broadcast(&msg, if from_id <= u8::MAX as u16 { Some(from_id as u8) } else { None });
        } else if to_id == 0 {
            self.netpacket_rx.push_back((from_id, 0, flags, payload));
        } else {
            let msg = WireMessage::NetpacketFrame {
                from_id,
                to_id,
                flags,
                payload,
            };
            if let Some(peer) = self.peers.iter_mut().find(|p| p.seat as u16 == to_id) {
                if let Some(ref mut s) = peer.stream {
                    let _ = write_frame(s, &msg);
                }
            }
        }
    }

    pub fn drain_netpacket_rx(&mut self) -> Vec<(u16, u16, u32, Vec<u8>)> {
        self.netpacket_rx.drain(..).collect()
    }

    /// Submit host's local input and attempt to advance one lockstep frame.
    /// Returns `Some([JoypadState; 4])` when all connected peers' inputs for `self.frame` are ready.
    pub fn try_step_lockstep(
        &mut self,
        local_input: &JoypadState,
        state_checksum: Option<u64>,
    ) -> Option<[JoypadState; 4]> {
        self.poll();
        if self.is_in_grace_wait() {
            return None;
        }
        let target_frame = self.frame;
        let entry = self
            .pending_inputs
            .entry(target_frame)
            .or_insert([None, None, None, None]);
        entry[0] = Some(JoypadWire::from_joypad(local_input));

        let active_seats: Vec<u8> = self
            .peers
            .iter()
            .filter(|p| p.seat == 0 || p.stream.is_some())
            .map(|p| p.seat)
            .collect();

        let all_ready = active_seats
            .iter()
            .all(|&seat| entry[seat as usize].is_some());
        if !all_ready {
            return None;
        }

        let filled = self.pending_inputs.remove(&target_frame)?;
        let wires = [
            filled[0].unwrap_or_default(),
            filled[1].unwrap_or_default(),
            filled[2].unwrap_or_default(),
            filled[3].unwrap_or_default(),
        ];

        let bundle = WireMessage::FrameBundle {
            frame: target_frame,
            inputs: wires,
            state_checksum,
        };
        self.broadcast(&bundle, None);
        self.frame += 1;

        Some([
            wires[0].to_joypad(),
            wires[1].to_joypad(),
            wires[2].to_joypad(),
            wires[3].to_joypad(),
        ])
    }

    /// Notify all connected peers that the host switched ROMs.
    pub fn broadcast_rom_swap(
        &mut self,
        platform_id: String,
        game_title: String,
        rom_sha256: String,
        core_name: String,
    ) {
        self.config.platform_id = platform_id.clone();
        self.config.game_title = game_title.clone();
        self.config.rom_sha256 = normalize_sha256(&rom_sha256);
        self.config.core_name = normalize_core_name(&core_name);
        self.last_event = format!("host_rom_swap:{game_title}");
        let msg = WireMessage::HostRomSwap {
            platform_id,
            game_title,
            rom_sha256: self.config.rom_sha256.clone(),
            core_name: self.config.core_name.clone(),
        };
        self.broadcast(&msg, None);
        self.maybe_send_beacon(true);
    }
}

/// Active LAN Netplay Client.
pub struct NetplayClient {
    stream: TcpStream,
    reader: FrameReader,
    client_id: String,
    assigned_seat: u8,
    mode: NetplayMode,
    input_delay: u8,
    frame: u64,
    seats: Vec<SeatInfo>,
    rom_sha256: String,
    core_name: String,
    rtt_ms: Option<u64>,
    state: NetplayState,
    last_event: String,
    last_state_sync: Option<(u64, Vec<u8>)>,
    last_rom_swap: Option<(String, String, String, String)>,
    frame_bundles: VecDeque<(u64, [JoypadWire; 4], Option<u64>)>,
    netpacket_rx: VecDeque<(u16, u16, u32, Vec<u8>)>,
}

impl NetplayClient {
    pub fn connect(config: JoinConfig) -> Result<Self, (String, String)> {
        let addr = format!("{}:{}", config.host_ip, config.tcp_port);
        let mut stream = TcpStream::connect_timeout(
            &addr
                .parse()
                .map_err(|e| ("invalid_addr".to_string(), format!("{e}")))?,
            Duration::from_secs(3),
        )
        .map_err(|e| ("connect_failed".to_string(), format!("{e}")))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

        let norm_sha = normalize_sha256(&config.rom_sha256);
        let norm_core = normalize_core_name(&config.core_name);
        let req = WireMessage::JoinRequest {
            protocol_version: NETPLAY_PROTOCOL_VERSION,
            client_id: config.client_id.clone(),
            nickname: config.nickname,
            rom_sha256: norm_sha.clone(),
            core_name: norm_core.clone(),
            requested_seat: config.requested_seat,
        };
        write_frame(&mut stream, &req)
            .map_err(|e| ("send_failed".to_string(), format!("{e}")))?;

        match read_frame(&mut stream) {
            Ok(WireMessage::JoinAccepted {
                assigned_seat,
                client_id,
                mode,
                input_delay,
                current_frame,
                seats,
            }) => {
                let _ = stream.set_nonblocking(true);
                Ok(Self {
                    stream,
                    reader: FrameReader::default(),
                    client_id,
                    assigned_seat,
                    mode,
                    input_delay,
                    frame: current_frame,
                    seats,
                    rom_sha256: norm_sha,
                    core_name: norm_core,
                    rtt_ms: None,
                    state: NetplayState::Connected,
                    last_event: format!("connected:seat={assigned_seat}"),
                    last_state_sync: None,
                    last_rom_swap: None,
                    frame_bundles: VecDeque::new(),
                    netpacket_rx: VecDeque::new(),
                })
            }
            Ok(WireMessage::JoinRejected {
                reason,
                expected_rom_sha256,
                expected_core_name,
            }) => Err((
                reason,
                format!("expected_rom={expected_rom_sha256}, expected_core={expected_core_name}"),
            )),
            Ok(_) => Err(("protocol_error".to_string(), "unexpected handshake response".to_string())),
            Err(e) => Err(("read_failed".to_string(), format!("{e}"))),
        }
    }

    pub fn assigned_seat(&self) -> u8 {
        self.assigned_seat
    }

    pub fn send_input(&mut self, frame: u64, input: &JoypadState) -> io::Result<()> {
        let msg = WireMessage::InputFrame {
            frame,
            seat: self.assigned_seat,
            input: JoypadWire::from_joypad(input),
        };
        write_frame(&mut self.stream, &msg)
    }

    pub fn send_netpacket(&mut self, to_id: u16, flags: u32, payload: Vec<u8>) -> io::Result<()> {
        let msg = WireMessage::NetpacketFrame {
            from_id: self.assigned_seat as u16,
            to_id,
            flags,
            payload,
        };
        write_frame(&mut self.stream, &msg)
    }

    pub fn poll(&mut self) {
        loop {
            match self.reader.try_read(&mut self.stream) {
                Ok(Some(WireMessage::RoomRosterUpdate { seats, .. })) => {
                    self.seats = seats;
                    self.state = NetplayState::Connected;
                    self.last_event = "roster_updated".to_string();
                }
                Ok(Some(WireMessage::StateSync { frame, lz4_bytes })) => {
                    if let Ok(raw) = decompress_state_lz4(&lz4_bytes) {
                        self.frame = frame;
                        self.last_state_sync = Some((frame, raw));
                        self.last_event = format!("state_sync:frame={frame}");
                    }
                }
                Ok(Some(WireMessage::FrameBundle {
                    frame,
                    inputs,
                    state_checksum,
                })) => {
                    self.frame = frame + 1;
                    self.frame_bundles.push_back((frame, inputs, state_checksum));
                }
                Ok(Some(WireMessage::PeerGraceWait { seat, remaining_ms })) => {
                    self.state = NetplayState::GraceWait;
                    self.last_event = format!("peer_grace_wait:seat={seat},ms={remaining_ms}");
                }
                Ok(Some(WireMessage::HostRomSwap {
                    platform_id,
                    game_title,
                    rom_sha256,
                    core_name,
                })) => {
                    self.last_event = format!("host_rom_swap:{game_title}");
                    self.last_rom_swap = Some((platform_id, game_title, rom_sha256, core_name));
                }
                Ok(Some(WireMessage::NetpacketFrame {
                    from_id,
                    to_id,
                    flags,
                    payload,
                })) => {
                    self.netpacket_rx.push_back((from_id, to_id, flags, payload));
                }
                Ok(Some(WireMessage::Pong { sent_ms, .. })) => {
                    self.rtt_ms = Some(now_unix_ms().saturating_sub(sent_ms));
                }
                Ok(None) => break,
                Err(_) => break,
                _ => {}
            }
        }
    }

    pub fn take_state_sync(&mut self) -> Option<(u64, Vec<u8>)> {
        self.last_state_sync.take()
    }

    pub fn pop_frame_bundle(&mut self) -> Option<(u64, [JoypadState; 4], Option<u64>)> {
        self.frame_bundles.pop_front().map(|(f, w, cs)| {
            (
                f,
                [
                    w[0].to_joypad(),
                    w[1].to_joypad(),
                    w[2].to_joypad(),
                    w[3].to_joypad(),
                ],
                cs,
            )
        })
    }

    pub fn take_rom_swap(&mut self) -> Option<(String, String, String, String)> {
        self.last_rom_swap.take()
    }

    pub fn drain_netpacket_rx(&mut self) -> Vec<(u16, u16, u32, Vec<u8>)> {
        self.netpacket_rx.drain(..).collect()
    }

    pub fn leave(&mut self) {
        let _ = write_frame(
            &mut self.stream,
            &WireMessage::Leave {
                client_id: self.client_id.clone(),
            },
        );
    }

    pub fn status(&self) -> NetplayStatus {
        let g = NetplayGuardrails::for_state(self.state, true);
        NetplayStatus {
            state: self.state,
            mode: self.mode,
            room_id: String::new(),
            local_seat: Some(self.assigned_seat),
            seats: self.seats.clone(),
            platform_id: String::new(),
            game_title: String::new(),
            rom_sha256: self.rom_sha256.clone(),
            core_name: self.core_name.clone(),
            tcp_port: 0,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            input_delay: self.input_delay,
            frame: self.frame,
            rtt_ms: self.rtt_ms,
            cheats_disabled: g.cheats_disabled,
            cloud_sync_disabled: g.cloud_sync_disabled,
            ff_rewind_disabled: g.ff_rewind_disabled,
            guest_sram_write_blocked: g.guest_sram_write_blocked,
            last_event: self.last_event.clone(),
        }
    }
}

enum SessionInner {
    Idle,
    Host(NetplayHost),
    Client(NetplayClient),
}

/// Shared thread-safe Netplay manager used by both `flux-web` and `flux-app`.
#[derive(Clone)]
pub struct NetplayManager {
    inner: Arc<Mutex<SessionInner>>,
    discovery: Arc<Mutex<Option<RoomDiscovery>>>,
    discovery_port: Arc<Mutex<u16>>,
    bg_poll_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl Default for NetplayManager {
    fn default() -> Self {
        Self::new()
    }
}

impl NetplayManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SessionInner::Idle)),
            discovery: Arc::new(Mutex::new(None)),
            discovery_port: Arc::new(Mutex::new(DEFAULT_DISCOVERY_PORT)),
            bg_poll_stop: Arc::new(Mutex::new(None)),
        }
    }

    fn stop_bg_poller(&self) {
        if let Some(flag) = self.bg_poll_stop.lock().unwrap().take() {
            flag.store(true, Ordering::Release);
        }
    }

    fn spawn_bg_poller(&self) {
        self.stop_bg_poller();
        let stop = Arc::new(AtomicBool::new(false));
        *self.bg_poll_stop.lock().unwrap() = Some(Arc::clone(&stop));
        let weak_inner = Arc::downgrade(&self.inner);
        let _ = std::thread::Builder::new()
            .name("flux-netplay-poll".to_string())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let Some(inner) = weak_inner.upgrade() else {
                        break;
                    };
                    let active = {
                        let mut guard = inner.lock().unwrap();
                        match &mut *guard {
                            SessionInner::Idle => false,
                            SessionInner::Host(h) => {
                                h.poll();
                                true
                            }
                            SessionInner::Client(c) => {
                                c.poll();
                                true
                            }
                        }
                    };
                    if !active {
                        break;
                    }
                    std::thread::sleep(BG_POLL_INTERVAL);
                }
            });
    }

    pub fn status(&self) -> NetplayStatus {
        let mut guard = self.inner.lock().unwrap();
        match &mut *guard {
            SessionInner::Idle => NetplayStatus::default(),
            SessionInner::Host(h) => {
                h.poll();
                h.status()
            }
            SessionInner::Client(c) => {
                c.poll();
                c.status()
            }
        }
    }

    pub fn is_active(&self) -> bool {
        !matches!(*self.inner.lock().unwrap(), SessionInner::Idle)
    }

    pub fn guardrails(&self) -> NetplayGuardrails {
        let st = self.status();
        NetplayGuardrails {
            cheats_disabled: st.cheats_disabled,
            cloud_sync_disabled: st.cloud_sync_disabled,
            ff_rewind_disabled: st.ff_rewind_disabled,
            guest_sram_write_blocked: st.guest_sram_write_blocked,
        }
    }

    pub fn list_rooms(&self, port: Option<u16>) -> Vec<DiscoveredRoom> {
        let target_port = port.unwrap_or_else(|| *self.discovery_port.lock().unwrap());
        let mut disc = self.discovery.lock().unwrap();
        let need_bind = disc.is_none() || *self.discovery_port.lock().unwrap() != target_port;
        if need_bind {
            *self.discovery_port.lock().unwrap() = target_port;
            *disc = RoomDiscovery::bind(target_port).ok();
        }
        if let Some(ref mut d) = *disc {
            d.poll()
        } else {
            Vec::new()
        }
    }

    pub fn start_host(&self, config: HostConfig) -> io::Result<NetplayStatus> {
        let port = config.discovery_port;
        *self.discovery_port.lock().unwrap() = port;
        let host = NetplayHost::start(config)?;
        let st = host.status();
        *self.inner.lock().unwrap() = SessionInner::Host(host);
        self.spawn_bg_poller();
        Ok(st)
    }

    pub fn join_room(&self, config: JoinConfig) -> Result<NetplayStatus, (String, String)> {
        let client = NetplayClient::connect(config)?;
        let st = client.status();
        *self.inner.lock().unwrap() = SessionInner::Client(client);
        self.spawn_bg_poller();
        Ok(st)
    }

    pub fn stop(&self) {
        self.stop_bg_poller();
        let mut guard = self.inner.lock().unwrap();
        if let SessionInner::Client(c) = &mut *guard {
            c.leave();
        }
        *guard = SessionInner::Idle;
    }

    pub fn swap_rom(
        &self,
        platform_id: String,
        game_title: String,
        rom_sha256: String,
        core_name: String,
    ) -> bool {
        let mut guard = self.inner.lock().unwrap();
        if let SessionInner::Host(h) = &mut *guard {
            h.broadcast_rom_swap(platform_id, game_title, rom_sha256, core_name);
            true
        } else {
            false
        }
    }

    pub fn set_host_state_raw(&self, raw_state: &[u8]) {
        let mut guard = self.inner.lock().unwrap();
        if let SessionInner::Host(h) = &mut *guard {
            h.set_latest_state_raw(raw_state);
        }
    }

    pub fn step_lockstep_host(
        &self,
        local_input: &JoypadState,
        state_checksum: Option<u64>,
    ) -> Option<[JoypadState; 4]> {
        let mut guard = self.inner.lock().unwrap();
        match &mut *guard {
            SessionInner::Host(h) => h.try_step_lockstep(local_input, state_checksum),
            _ => None,
        }
    }

    pub fn step_lockstep_client(
        &self,
        local_input: &JoypadState,
    ) -> Option<[JoypadState; 4]> {
        let mut guard = self.inner.lock().unwrap();
        match &mut *guard {
            SessionInner::Client(c) => {
                let target = c.frame;
                let _ = c.send_input(target, local_input);
                c.poll();
                c.pop_frame_bundle().map(|(_, inputs, _)| inputs)
            }
            _ => None,
        }
    }

    pub fn send_netpacket(&self, to_id: u16, flags: u32, payload: Vec<u8>) {
        let mut guard = self.inner.lock().unwrap();
        match &mut *guard {
            SessionInner::Host(h) => h.relay_netpacket(0, to_id, flags, payload),
            SessionInner::Client(c) => {
                let _ = c.send_netpacket(to_id, flags, payload);
            }
            SessionInner::Idle => {}
        }
    }

    pub fn drain_netpacket_rx(&self) -> Vec<(u16, u16, u32, Vec<u8>)> {
        let mut guard = self.inner.lock().unwrap();
        match &mut *guard {
            SessionInner::Host(h) => {
                h.poll();
                h.drain_netpacket_rx()
            }
            SessionInner::Client(c) => {
                c.poll();
                c.drain_netpacket_rx()
            }
            SessionInner::Idle => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn udp_discovery_receives_beacon_and_expires() {
        let mut disc = RoomDiscovery::bind_with_timeout(
            "127.0.0.1".parse().unwrap(),
            0,
            Duration::from_millis(120),
        )
        .unwrap();
        let addr = disc.local_addr().unwrap();

        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let beacon = RoomBeacon {
            protocol_version: NETPLAY_PROTOCOL_VERSION,
            room_id: "r1".to_string(),
            host_name: "Pocket-AIS".to_string(),
            tcp_port: 55436,
            platform_id: "fc".to_string(),
            game_title: "Contra".to_string(),
            rom_sha256: "a".repeat(64),
            core_name: "fceumm_libretro.so".to_string(),
            mode: NetplayMode::Lockstep,
            players_count: 1,
            max_players: 2,
            seats: vec![SeatInfo {
                seat: 0,
                nickname: "Host".to_string(),
                connected: true,
            }],
        };

        send_beacon_once(&sender, addr, &beacon).unwrap();
        let found = disc.poll();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].host_ip, "127.0.0.1");
        assert_eq!(found[0].beacon.room_id, "r1");

        thread::sleep(Duration::from_millis(160));
        assert!(disc.poll().is_empty());
    }

    #[test]
    fn tcp_handshake_enforces_sha256_and_max_players() {
        let sha = "1234".repeat(16);
        let mut host = NetplayHost::start(HostConfig {
            rom_sha256: sha.clone(),
            core_name: "fceumm_libretro.so".to_string(),
            max_players: 2,
            tcp_port: 0,
            discovery_port: 0,
            beacon_target: Some("127.0.0.1:0".parse().unwrap()),
            ..Default::default()
        })
        .unwrap();
        let port = host.tcp_port();

        let h_thread = thread::spawn(move || {
            for _ in 0..80 {
                host.poll();
                thread::sleep(Duration::from_millis(5));
            }
            host
        });

        // 1. Mismatched SHA-256 rejected
        let err = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: port,
            client_id: "bad".to_string(),
            nickname: "Bad".to_string(),
            rom_sha256: "f".repeat(64),
            core_name: "fceumm_libretro.so".to_string(),
            requested_seat: None,
        })
        .err()
        .unwrap();
        assert_eq!(err.0, "rom_mismatch");

        // 2. Matching SHA-256 accepted as 2P (seat 1)
        let c1 = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: port,
            client_id: "p2".to_string(),
            nickname: "P2".to_string(),
            rom_sha256: sha.clone(),
            core_name: "fceumm_libretro.so".to_string(),
            requested_seat: None,
        })
        .unwrap();
        assert_eq!(c1.assigned_seat(), 1);

        // 3. Third device rejected as room_full
        let full = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: port,
            client_id: "p3".to_string(),
            nickname: "P3".to_string(),
            rom_sha256: sha,
            core_name: "fceumm_libretro.so".to_string(),
            requested_seat: None,
        })
        .err()
        .unwrap();
        assert_eq!(full.0, "room_full");

        drop(c1);
        let _ = h_thread.join().unwrap();
    }

    #[test]
    fn lockstep_and_lz4_state_sync_roundtrip() {
        let sha = "abcd".repeat(16);
        let mut host = NetplayHost::start(HostConfig {
            rom_sha256: sha.clone(),
            core_name: "fceumm_libretro.so".to_string(),
            max_players: 2,
            tcp_port: 0,
            discovery_port: 0,
            beacon_target: Some("127.0.0.1:0".parse().unwrap()),
            ..Default::default()
        })
        .unwrap();
        let raw_state = b"FLUXUI-SAVESTATE-PAYLOAD-0123456789".repeat(8);
        host.set_latest_state_raw(&raw_state);
        let port = host.tcp_port();

        let h_thread = thread::spawn(move || {
            let mut stepped = None;
            for _ in 0..400 {
                host.poll();
                if host.status().seats.len() >= 2 {
                    let mut host_in = JoypadState::default();
                    host_in.a = true;
                    if let Some(res) = host.try_step_lockstep(&host_in, Some(fnv1a_64(&raw_state))) {
                        stepped = Some(res);
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(5));
            }
            stepped
        });

        let mut client = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: port,
            client_id: "c1".to_string(),
            nickname: "Client".to_string(),
            rom_sha256: sha,
            core_name: "fceumm_libretro.so".to_string(),
            requested_seat: None,
        })
        .unwrap();

        let mut p2_in = JoypadState::default();
        p2_in.b = true;
        client.send_input(0, &p2_in).unwrap();

        let mut got_sync = false;
        let mut got_bundle = false;
        for _ in 0..100 {
            client.poll();
            if let Some((_, data)) = client.take_state_sync() {
                assert_eq!(data, b"FLUXUI-SAVESTATE-PAYLOAD-0123456789".repeat(8));
                got_sync = true;
            }
            if let Some((f, inputs, cs)) = client.pop_frame_bundle() {
                assert_eq!(f, 0);
                assert!(inputs[0].a);
                assert!(inputs[1].b);
                assert!(cs.is_some());
                got_bundle = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        let host_stepped = h_thread.join().unwrap().expect("host should step frame 0");
        assert!(host_stepped[0].a);
        assert!(host_stepped[1].b);
        assert!(got_sync);
        assert!(got_bundle);
    }

    #[test]
    fn grace_window_reconnect_and_expiry_plus_rom_swap() {
        let sha = "5678".repeat(16);
        let mut host = NetplayHost::start(HostConfig {
            rom_sha256: sha.clone(),
            core_name: "fceumm_libretro.so".to_string(),
            max_players: 2,
            tcp_port: 0,
            discovery_port: 0,
            beacon_target: Some("127.0.0.1:0".parse().unwrap()),
            grace_window: Duration::from_millis(250),
            ..Default::default()
        })
        .unwrap();
        let port = host.tcp_port();

        let (tx, rx) = std::sync::mpsc::channel();
        let h_thread = thread::spawn(move || {
            let mut saw_grace = false;
            let mut sent_swap = false;
            for _ in 0..200 {
                host.poll();
                if host.is_in_grace_wait() {
                    saw_grace = true;
                }
                if rx.try_recv().is_ok() && !sent_swap {
                    host.broadcast_rom_swap(
                        "fc".to_string(),
                        "Mario".to_string(),
                        "9999".repeat(16),
                        "fceumm_libretro.so".to_string(),
                    );
                    sent_swap = true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            (saw_grace, host.status().seats.len())
        });

        let c1 = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: port,
            client_id: "reconn".to_string(),
            nickname: "R1".to_string(),
            rom_sha256: sha.clone(),
            core_name: "fceumm_libretro.so".to_string(),
            requested_seat: None,
        })
        .unwrap();
        assert_eq!(c1.assigned_seat(), 1);
        // Simulate abrupt TCP disconnect
        drop(c1);
        thread::sleep(Duration::from_millis(40));

        // Reconnect within grace window -> restores seat 1
        let mut c2 = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: port,
            client_id: "reconn".to_string(),
            nickname: "R1".to_string(),
            rom_sha256: sha,
            core_name: "fceumm_libretro.so".to_string(),
            requested_seat: None,
        })
        .unwrap();
        assert_eq!(c2.assigned_seat(), 1);

        // Trigger HostRomSwap
        tx.send(()).unwrap();
        let mut saw_swap = false;
        for _ in 0..60 {
            c2.poll();
            if let Some((_, title, _, _)) = c2.take_rom_swap() {
                assert_eq!(title, "Mario");
                saw_swap = true;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(saw_swap);

        // Disconnect again and let grace window expire
        drop(c2);
        let (saw_grace, final_seats) = h_thread.join().unwrap();
        assert!(saw_grace);
        assert_eq!(final_seats, 1);
    }

    #[test]
    fn netpacket_broadcast_and_unicast_relay() {
        let sha = "ef01".repeat(16);
        let mut host = NetplayHost::start(HostConfig {
            rom_sha256: sha.clone(),
            core_name: "gpsp_libretro.so".to_string(),
            mode: NetplayMode::Netpacket,
            max_players: 3,
            tcp_port: 0,
            discovery_port: 0,
            beacon_target: Some("127.0.0.1:0".parse().unwrap()),
            ..Default::default()
        })
        .unwrap();
        let port = host.tcp_port();

        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_bg = Arc::clone(&done);
        let h_thread = thread::spawn(move || {
            for _ in 0..600 {
                host.poll();
                if done_bg.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            host.drain_netpacket_rx()
        });

        let mut c1 = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: port,
            client_id: "g1".to_string(),
            nickname: "G1".to_string(),
            rom_sha256: sha.clone(),
            core_name: "gpsp_libretro.so".to_string(),
            requested_seat: None,
        })
        .unwrap();
        let mut c2 = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: port,
            client_id: "g2".to_string(),
            nickname: "G2".to_string(),
            rom_sha256: sha,
            core_name: "gpsp_libretro.so".to_string(),
            requested_seat: None,
        })
        .unwrap();

        // Broadcast from seat 1 -> should reach host (0) and seat 2
        c1.send_netpacket(RETRO_NETPACKET_BROADCAST, 1, b"hello-all".to_vec())
            .unwrap();
        // Unicast from seat 1 -> seat 2
        c1.send_netpacket(c2.assigned_seat() as u16, 1, b"hello-p3".to_vec())
            .unwrap();

        let mut got_broadcast = false;
        let mut got_unicast = false;
        for _ in 0..100 {
            c2.poll();
            for (from_id, to_id, _, payload) in c2.drain_netpacket_rx() {
                assert_eq!(from_id, 1);
                if to_id == RETRO_NETPACKET_BROADCAST && payload == b"hello-all" {
                    got_broadcast = true;
                } else if to_id == c2.assigned_seat() as u16 && payload == b"hello-p3" {
                    got_unicast = true;
                }
            }
            if got_broadcast && got_unicast {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        done.store(true, std::sync::atomic::Ordering::Release);
        let host_rx = h_thread.join().unwrap();
        assert!(got_broadcast);
        assert!(got_unicast);
        assert!(host_rx.iter().any(|(_, _, _, p)| p == b"hello-all"));
    }

    #[test]
    fn guardrails_activate_on_session_and_clear_on_stop() {
        let mgr = NetplayManager::new();
        assert!(!mgr.guardrails().cheats_disabled);
        assert!(!mgr.guardrails().cloud_sync_disabled);

        let st = mgr
            .start_host(HostConfig {
                rom_sha256: "0".repeat(64),
                core_name: "fceumm_libretro.so".to_string(),
                tcp_port: 0,
                discovery_port: 0,
                beacon_target: Some("127.0.0.1:0".parse().unwrap()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(st.state, NetplayState::Hosting);
        assert!(st.cheats_disabled);
        assert!(st.cloud_sync_disabled);
        assert!(st.ff_rewind_disabled);
        assert!(!st.guest_sram_write_blocked);

        mgr.stop();
        let after = mgr.status();
        assert_eq!(after.state, NetplayState::Idle);
        assert!(!after.cheats_disabled);
        assert!(!after.cloud_sync_disabled);
    }

    #[test]
    fn manager_background_poller_handles_handshake_and_grace_without_manual_poll() {
        let sha = "2468".repeat(16);
        let mgr = NetplayManager::new();
        let st = mgr
            .start_host(HostConfig {
                rom_sha256: sha.clone(),
                core_name: "fceumm_libretro.so".to_string(),
                max_players: 2,
                tcp_port: 0,
                discovery_port: 0,
                beacon_target: Some("127.0.0.1:0".parse().unwrap()),
                grace_window: Duration::from_millis(120),
                ..Default::default()
            })
            .unwrap();

        // Connect directly without any manual mgr.status() / host.poll() call;
        // the 20ms background poller must accept the handshake on its own.
        let client = NetplayClient::connect(JoinConfig {
            host_ip: "127.0.0.1".to_string(),
            tcp_port: st.tcp_port,
            client_id: "bg-c1".to_string(),
            nickname: "BG".to_string(),
            rom_sha256: sha,
            core_name: "fceumm_libretro.so".to_string(),
            requested_seat: None,
        })
        .unwrap();
        assert_eq!(client.assigned_seat(), 1);

        // Drop client and let background poller detect disconnect + expire grace window.
        drop(client);
        thread::sleep(Duration::from_millis(260));
        let after = mgr.status();
        assert_eq!(after.state, NetplayState::Hosting);
        assert_eq!(after.seats.len(), 1);
        assert_eq!(after.last_event, "peer_grace_expired:seat=1");

        mgr.stop();
    }
}
