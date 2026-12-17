//! Non-blocking Unix datagram client for BaseOS `/run/baseos-led.sock`.

use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::net::UnixDatagram;

pub const DEFAULT_SOCKET_PATH: &str = "/run/baseos-led.sock";

pub struct LedClient {
    socket_path: PathBuf,
    #[cfg(unix)]
    sock: Option<UnixDatagram>,
}

impl LedClient {
    pub fn new<P: AsRef<Path>>(socket_path: P) -> Self {
        #[cfg(unix)]
        let sock = UnixDatagram::unbound()
            .ok()
            .and_then(|s| s.set_nonblocking(true).ok().map(|_| s));
        Self {
            socket_path: socket_path.as_ref().to_path_buf(),
            #[cfg(unix)]
            sock,
        }
    }

    pub fn from_env() -> Self {
        let path = std::env::var("FLUXUI_LED_SOCKET")
            .unwrap_or_else(|_| DEFAULT_SOCKET_PATH.to_string());
        Self::new(path)
    }

    pub fn send_raw(&self, cmd: &str) {
        #[cfg(unix)]
        if let Some(sock) = &self.sock {
            let _ = sock.send_to(cmd.as_bytes(), &self.socket_path);
        }
        #[cfg(not(unix))]
        let _ = (&self.socket_path, cmd);
    }

    pub fn mode(&self, name: &str) {
        self.send_raw(&format!("mode {name}"));
    }

    pub fn brightness(&self, level_1_to_4: u8) {
        self.send_raw(&format!("bri {}", level_1_to_4.min(4)));
    }

    pub fn beat(&self, level_1_to_4: u8, color: &str) {
        self.send_raw(&format!("beat {} {color}", level_1_to_4.clamp(1, 4)));
    }

    pub fn audio(&self, level: u8, bass: u8, mid: u8, treble: u8) {
        self.send_raw(&format!(
            "audio {} {} {} {}",
            level.min(100),
            bass.min(100),
            mid.min(100),
            treble.min(100)
        ));
    }

    pub fn restore(&self) {
        self.send_raw("restore");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_socket_does_not_panic() {
        let client = LedClient::new("/tmp/nonexistent-fluxui-led.sock");
        client.mode("cyan");
        client.beat(4, "blue");
        client.audio(80, 90, 40, 20);
        client.restore();
    }
}
