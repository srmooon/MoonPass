// Le em tempo real os logs que o proprio Discord grava. Sao dois clientes diferentes:
// - Discord classico (app-1.0.x): %APPDATA%\discord\logs\discord-webrtc_0, texto com o console do
//   Discord, inclusive o IP com que a call/live conectou.
// - Discord novo (phoenix-2.x): %LOCALAPPDATA%\Discord\phoenix\logs\libdiscord.log, JSON por linha.
//   Diz quando a call/live conecta, mas nao o IP (o MoonPass deduz pelo estado da lua).
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    time::SystemTime,
};

#[derive(Debug, Clone, PartialEq)]
pub enum LogEvent {
    /// Voz da call conectou; IP publico que o servidor de midia viu ("" = o log nao informa).
    VoiceConnected(String),
    /// A conexao de voz terminou (saiu da call ou trocou de canal).
    VoiceEnded,
    /// Uma live (transmitir ou assistir) comecou a conectar.
    StreamStarting,
    /// Live conectou; IP publico que o servidor de midia viu ("" = o log nao informa).
    StreamConnected(String),
    /// Uma live terminou.
    StreamEnded,
}

struct FileTail {
    path: PathBuf,
    pos: u64,
    /// Data de criacao: muda quando o Discord comeca um arquivo novo (reiniciou ou girou o log).
    created: Option<SystemTime>,
    partial: Vec<u8>,
    parser: fn(&str) -> Option<LogEvent>,
}

impl FileTail {
    fn new(path: PathBuf, parser: fn(&str) -> Option<LogEvent>) -> Self {
        // Comeca do fim: so interessa o que acontecer daqui pra frente.
        let meta = std::fs::metadata(&path).ok();
        let pos = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let created = meta.and_then(|m| m.created().ok());
        FileTail { path, pos, created, partial: Vec::new(), parser }
    }

    fn poll(&mut self, events: &mut Vec<LogEvent>) {
        let Ok(mut f) = File::open(&self.path) else { return };
        let meta = f.metadata().ok();
        let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let created = meta.and_then(|m| m.created().ok());
        if len < self.pos || created != self.created {
            // Arquivo novo: le do comeco.
            self.created = created;
            self.pos = 0;
            self.partial.clear();
        }
        if len == self.pos {
            return;
        }
        // Nao le mais que 4 MB de uma vez (o log da live escreve bastante).
        let want = (len - self.pos).min(4 * 1024 * 1024);
        if f.seek(SeekFrom::Start(self.pos)).is_err() {
            return;
        }
        let mut buf = vec![0u8; want as usize];
        let Ok(n) = f.read(&mut buf) else { return };
        buf.truncate(n);
        self.pos += n as u64;
        self.partial.extend_from_slice(&buf);
        let mut start = 0;
        for i in 0..self.partial.len() {
            if self.partial[i] == b'\n' {
                let line = String::from_utf8_lossy(&self.partial[start..i]);
                if let Some(e) = (self.parser)(&line) {
                    events.push(e);
                }
                start = i + 1;
            }
        }
        self.partial.drain(..start);
        if self.partial.len() > 64 * 1024 {
            self.partial.clear();
        }
    }
}

pub struct LogTail {
    classic: FileTail,
    phoenix: FileTail,
}

impl LogTail {
    pub fn new() -> Self {
        let roaming = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
        LogTail {
            classic: FileTail::new(roaming.join(r"discord\logs\discord-webrtc_0"), parse_classic),
            phoenix: FileTail::new(local.join(r"Discord\phoenix\logs\libdiscord.log"), parse_phoenix),
        }
    }

    /// O Discord em uso grava o log dele? (se nao, o MoonPass usa a contagem de sockets como reserva)
    pub fn available(&self, phoenix_running: bool) -> bool {
        if phoenix_running {
            self.phoenix.path.exists()
        } else {
            self.classic.path.exists()
        }
    }

    pub fn poll(&mut self) -> Vec<LogEvent> {
        let mut events = Vec::new();
        self.classic.poll(&mut events);
        self.phoenix.poll(&mut events);
        events
    }
}

fn address(line: &str) -> Option<String> {
    let rest = line.split("Connected with local address ").nth(1)?;
    let addr = rest.split_whitespace().next()?;
    // "1.2.3.4:5678" ou "[::1]:5678"
    let host = match addr.rfind(':') {
        Some(i) => &addr[..i],
        None => addr,
    };
    Some(host.trim_matches(|c| c == '[' || c == ']').to_string())
}

/// Discord classico: linhas "JS console: [...]".
pub fn parse_classic(line: &str) -> Option<LogEvent> {
    if !line.contains("JS console:") {
        return None;
    }
    if line.contains("[Connection(stream)] Connected with local address") {
        return address(line).map(LogEvent::StreamConnected);
    }
    if line.contains("[Connection(default)] Connected with local address") {
        return address(line).map(LogEvent::VoiceConnected);
    }
    let is_stream = line.contains(", stream)] RTC connection state:");
    let is_voice = line.contains(", default)] RTC connection state:");
    if is_stream && line.contains("AWAITING_ENDPOINT => CONNECTING") {
        return Some(LogEvent::StreamStarting);
    }
    // Fim de verdade: "RTC_DISCONNECTED => DISCONNECTED" (as quedas 1006 so reconectam e nao passam por aqui).
    if line.contains("RTC_DISCONNECTED => DISCONNECTED") {
        if is_stream {
            return Some(LogEvent::StreamEnded);
        }
        if is_voice {
            return Some(LogEvent::VoiceEnded);
        }
    }
    None
}

/// Discord novo (phoenix): uma linha JSON por evento.
pub fn parse_phoenix(line: &str) -> Option<LogEvent> {
    if !line.starts_with('{') {
        return None;
    }
    let ctx_stream = line.contains("\"context\":\"stream\"");
    let ctx_voice = line.contains("\"context\":\"default\"");
    if line.contains("\"message\":\"voice: call state\"") && line.contains("\"state\":\"connected\"") {
        if ctx_stream {
            return Some(LogEvent::StreamConnected(String::new()));
        }
        if ctx_voice {
            return Some(LogEvent::VoiceConnected(String::new()));
        }
    }
    if line.contains("\"message\":\"voice: call ended\"") {
        if ctx_stream {
            return Some(LogEvent::StreamEnded);
        }
        if ctx_voice {
            return Some(LogEvent::VoiceEnded);
        }
    }
    if line.contains("\"message\":\"stream state\"") && line.contains("\"before\":\"None\",\"now\":\"Some(Connecting)\"") {
        return Some(LogEvent::StreamStarting);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_lines() {
        let l = "[2026-12-15 16:21:33.192] [28656] JS console: [Connection(stream)] Connected with local address 64.176.5.60:55354 and protocol: udp";
        assert_eq!(parse_classic(l), Some(LogEvent::StreamConnected("64.176.5.60".into())));
        let l = "[2026-12-15 16:20:43.398] [28656] JS console: [Connection(default)] Connected with local address 64.176.5.60:54762 and protocol: udp";
        assert_eq!(parse_classic(l), Some(LogEvent::VoiceConnected("64.176.5.60".into())));
        let l = "[2026-12-15 16:46:41.617] [28656] JS console: [RTCConnection(1582514303444197538, stream)] RTC connection state: AWAITING_ENDPOINT => CONNECTING";
        assert_eq!(parse_classic(l), Some(LogEvent::StreamStarting));
        let l = "[2026-12-15 16:46:57.095] [28656] JS console: [RTCConnection(1582514303444197538, stream)] RTC connection state: RTC_DISCONNECTED => DISCONNECTED";
        assert_eq!(parse_classic(l), Some(LogEvent::StreamEnded));
        let l = "[2026-12-15 16:46:57.095] [28656] JS console: [RTCConnection(1523771404120756364, default)] RTC connection state: RTC_DISCONNECTED => DISCONNECTED";
        assert_eq!(parse_classic(l), Some(LogEvent::VoiceEnded));
        let l = "[2026-12-15 16:46:57.095] [28656] JS console: [RTCConnection(1582514303444197538, stream)] RTC connection state: RTC_CONNECTED => RTC_DISCONNECTED";
        assert_eq!(parse_classic(l), None);
    }

    #[test]
    fn phoenix_lines() {
        let l = r#"{"v":1,"timestamp":"2026-12-14T19:34:31.235Z","level":"INFO","target":"libdiscord::ops::voice","message":"voice: call state","fields":{"context":"stream","state":"connected"},"spans":[{"name":"client","fields":{"account":1}}],"account":1,"feature":"go-live","thread":"libdiscord"}"#;
        assert_eq!(parse_phoenix(l), Some(LogEvent::StreamConnected(String::new())));
        let l = r#"{"v":1,"timestamp":"2026-12-14T19:35:06.186Z","level":"INFO","target":"libdiscord::ops::voice","message":"voice: call state","fields":{"context":"default","state":"connected"},"spans":[{"name":"client","fields":{"account":1}}],"account":1,"feature":"voice","thread":"libdiscord"}"#;
        assert_eq!(parse_phoenix(l), Some(LogEvent::VoiceConnected(String::new())));
        let l = r#"{"v":1,"timestamp":"2026-12-14T19:34:30.950Z","level":"INFO","target":"libdiscord::ops::voice","message":"voice: call state","fields":{"context":"stream","state":"connecting_media"},"spans":[],"account":1,"feature":"go-live","thread":"libdiscord"}"#;
        assert_eq!(parse_phoenix(l), None);
        let l = r#"{"v":1,"timestamp":"2026-12-13T11:55:29.759Z","level":"INFO","target":"libdiscord::ops::voice","message":"voice: call ended","fields":{"context":"stream"},"spans":[],"account":1,"feature":"go-live","thread":"libdiscord"}"#;
        assert_eq!(parse_phoenix(l), Some(LogEvent::StreamEnded));
        let l = r#"{"v":1,"timestamp":"2026-12-14T19:25:22.693Z","level":"INFO","target":"libdiscord::ops::voice","message":"voice: call ended","fields":{"context":"default"},"spans":[],"account":1,"feature":"voice","thread":"libdiscord"}"#;
        assert_eq!(parse_phoenix(l), Some(LogEvent::VoiceEnded));
        let l = r#"{"v":1,"timestamp":"2026-12-14T19:34:29.795Z","level":"INFO","target":"discord_desktop_voice::voice::milestones","message":"stream state","fields":{"stream":"guild:1:2:3","before":"None","now":"Some(Connecting)","milestone":"stream watch: state"},"feature":"libdiscord-platform","thread":"main"}"#;
        assert_eq!(parse_phoenix(l), Some(LogEvent::StreamStarting));
    }
}
