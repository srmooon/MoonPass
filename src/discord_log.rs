// Le em tempo real o log que o proprio Discord grava (%APPDATA%\discord\logs\discord-webrtc_0).
// Ele traz o console do Discord: quando a call e a live conectam, por qual IP, e quando acabam.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
};

#[derive(Debug, Clone, PartialEq)]
pub enum LogEvent {
    /// Voz da call conectou; IP publico que o servidor de midia viu.
    VoiceConnected(String),
    /// Saiu da call (a conexao de voz terminou).
    VoiceEnded,
    /// Uma live (transmitir ou assistir) comecou a conectar.
    StreamStarting,
    /// Live conectou; IP publico que o servidor de midia viu.
    StreamConnected(String),
    /// Uma live terminou.
    StreamEnded,
}

pub struct LogTail {
    path: PathBuf,
    pos: u64,
    /// Data de criacao do arquivo: muda quando o Discord reinicia e comeca um log novo.
    created: Option<std::time::SystemTime>,
    partial: Vec<u8>,
}

impl LogTail {
    pub fn new() -> Self {
        let path = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(r"discord\logs\discord-webrtc_0");
        // Comeca do fim: so interessa o que acontecer daqui pra frente.
        let pos = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let created = std::fs::metadata(&path).and_then(|m| m.created()).ok();
        LogTail { path, pos, created, partial: Vec::new() }
    }

    /// O Discord grava esse log? (se nao, o MoonPass usa a contagem de sockets como reserva)
    pub fn available(&self) -> bool {
        self.path.exists()
    }

    pub fn poll(&mut self) -> Vec<LogEvent> {
        let mut events = Vec::new();
        let Ok(mut f) = File::open(&self.path) else { return events };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let created = f.metadata().and_then(|m| m.created()).ok();
        if len < self.pos || created != self.created {
            self.created = created;
            // O Discord girou o arquivo (o antigo virou _1): le o novo do comeco.
            self.pos = 0;
            self.partial.clear();
        }
        if len == self.pos {
            return events;
        }
        // Nao le mais que 4 MB de uma vez (o log da live escreve bastante).
        let want = (len - self.pos).min(4 * 1024 * 1024);
        if f.seek(SeekFrom::Start(self.pos)).is_err() {
            return events;
        }
        let mut buf = vec![0u8; want as usize];
        let Ok(n) = f.read(&mut buf) else { return events };
        buf.truncate(n);
        self.pos += n as u64;
        self.partial.extend_from_slice(&buf);
        let mut start = 0;
        for i in 0..self.partial.len() {
            if self.partial[i] == b'\n' {
                let line = String::from_utf8_lossy(&self.partial[start..i]).to_string();
                if let Some(e) = parse(&line) {
                    events.push(e);
                }
                start = i + 1;
            }
        }
        self.partial.drain(..start);
        if self.partial.len() > 64 * 1024 {
            self.partial.clear();
        }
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

pub fn parse(line: &str) -> Option<LogEvent> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_real_lines() {
        let l = "[2026-12-15 16:21:33.192] [28656] JS console: [Connection(stream)] Connected with local address 64.176.5.60:55354 and protocol: udp";
        assert_eq!(parse(l), Some(LogEvent::StreamConnected("64.176.5.60".into())));
        let l = "[2026-12-15 16:20:43.398] [28656] JS console: [Connection(default)] Connected with local address 64.176.5.60:54762 and protocol: udp";
        assert_eq!(parse(l), Some(LogEvent::VoiceConnected("64.176.5.60".into())));
        let l = "[2026-12-15 16:46:41.617] [28656] JS console: [RTCConnection(1582514303444197538, stream)] RTC connection state: AWAITING_ENDPOINT => CONNECTING";
        assert_eq!(parse(l), Some(LogEvent::StreamStarting));
        let l = "[2026-12-15 16:46:57.095] [28656] JS console: [RTCConnection(1582514303444197538, stream)] RTC connection state: RTC_DISCONNECTED => DISCONNECTED";
        assert_eq!(parse(l), Some(LogEvent::StreamEnded));
        let l = "[2026-12-15 16:46:57.095] [28656] JS console: [RTCConnection(1523771404120756364, default)] RTC connection state: RTC_DISCONNECTED => DISCONNECTED";
        assert_eq!(parse(l), Some(LogEvent::VoiceEnded));
        let l = "[2026-12-15 16:46:57.095] [28656] JS console: [RTCConnection(1582514303444197538, stream)] RTC connection state: RTC_CONNECTED => RTC_DISCONNECTED";
        assert_eq!(parse(l), None);
    }
}
