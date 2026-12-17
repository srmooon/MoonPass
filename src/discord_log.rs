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

fn modified(p: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

struct FileTail {
    /// Lugares onde o Discord ja gravou esse log (ele muda de pasta entre versoes).
    candidates: fn() -> Vec<PathBuf>,
    path: PathBuf,
    pos: u64,
    /// Data de criacao: muda quando o Discord comeca um arquivo novo (reiniciou ou girou o log).
    created: Option<SystemTime>,
    partial: Vec<u8>,
    parser: fn(&str) -> Option<LogEvent>,
    last_pick: Option<std::time::Instant>,
}

impl FileTail {
    fn new(candidates: fn() -> Vec<PathBuf>, parser: fn(&str) -> Option<LogEvent>) -> Self {
        let mut t = FileTail { candidates, path: PathBuf::new(), pos: 0, created: None, partial: Vec::new(), parser, last_pick: None };
        t.pick();
        t
    }

    /// Escolhe o arquivo: fica no atual enquanto ele estiver sendo escrito; troca para outro
    /// candidato se o atual sumiu ou parou e o outro foi escrito mais recentemente.
    fn pick(&mut self) {
        self.last_pick = Some(std::time::Instant::now());
        let cur_mod = modified(&self.path);
        let best = (self.candidates)()
            .into_iter()
            .filter_map(|p| modified(&p).map(|m| (m, p)))
            .max_by_key(|(m, _)| *m);
        let Some((best_mod, best)) = best else { return };
        if best == self.path {
            return;
        }
        let stale = match cur_mod {
            None => true,
            Some(m) => m.elapsed().map(|e| e.as_secs() > 60).unwrap_or(false) && best_mod > m,
        };
        if stale {
            crate::config::log(format!("lendo o log do Discord em {}", best.display()));
            // Comeca do fim: so interessa o que acontecer daqui pra frente.
            let meta = std::fs::metadata(&best).ok();
            self.pos = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            self.created = meta.and_then(|m| m.created().ok());
            self.partial.clear();
            self.path = best;
        }
    }

    fn exists(&self) -> bool {
        self.path.is_file()
    }

    fn poll(&mut self, events: &mut Vec<LogEvent>) {
        if self.last_pick.map(|t| t.elapsed().as_secs() >= 10).unwrap_or(true) {
            self.pick();
        }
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

fn env_dir(var: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_default()
}

/// Discord classico (e PTB/Canary): o console vai para discord-webrtc_0 e, nas versoes mais
/// novas, tambem para renderer_js.log.
fn classic_candidates() -> Vec<PathBuf> {
    let roaming = env_dir("APPDATA");
    let mut out = Vec::new();
    for app in ["discord", "discordptb", "discordcanary"] {
        out.push(roaming.join(app).join(r"logs\discord-webrtc_0"));
        out.push(roaming.join(app).join(r"logs\renderer_js.log"));
    }
    out
}

/// Discord novo (phoenix): ja gravou em %LOCALAPPDATA%\Discord\phoenix\logs e, depois de mudar de
/// pasta, em %LOCALAPPDATA%\Discord-PhoenixData\logs. Procura em qualquer pasta "Discord*".
fn phoenix_candidates() -> Vec<PathBuf> {
    let local = env_dir("LOCALAPPDATA");
    let mut out = Vec::new();
    // Regra do proprio Discord (texto no Discord.exe): "Logs in <data dir>/logs". O <data dir> e
    // %LOCALAPPDATA%\<Discord|Discord PTB|Discord Canary>-PhoenixData, ou o que estiver em
    // LIBDISCORD_DATA_DIR; a pasta de log pode ser trocada por DISCORD_DESKTOP_LOG_DIR.
    if let Some(d) = std::env::var_os("DISCORD_DESKTOP_LOG_DIR") {
        out.push(PathBuf::from(d).join("libdiscord.log"));
    }
    if let Some(d) = std::env::var_os("LIBDISCORD_DATA_DIR") {
        out.push(PathBuf::from(d).join(r"logs\libdiscord.log"));
    }
    if let Ok(entries) = std::fs::read_dir(&local) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !name.starts_with("discord") {
                continue;
            }
            let dir = e.path();
            out.push(dir.join(r"logs\libdiscord.log"));
            out.push(dir.join(r"phoenix\logs\libdiscord.log"));
        }
    }
    out
}

impl LogTail {
    pub fn new() -> Self {
        LogTail {
            classic: FileTail::new(classic_candidates, parse_classic),
            phoenix: FileTail::new(phoenix_candidates, parse_phoenix),
        }
    }

    /// O Discord em uso grava o log dele? (se nao, o MoonPass usa a contagem de sockets como reserva)
    pub fn available(&self, phoenix_running: bool) -> bool {
        if phoenix_running {
            self.phoenix.exists()
        } else {
            self.classic.exists()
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
    // discord-webrtc_0 tem "JS console: [...]"; o renderer_js.log tem "[info]  [...]" (mesmo texto depois).
    if !line.contains("Connection(") {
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

#[cfg(test)]
mod tests_renderer {
    use super::*;

    #[test]
    fn renderer_js_lines() {
        let l = "[2026-12-16 21:27:15.694] [info]  [Connection(stream)] Connected with local address 24.125.169.198:53333 and protocol: udp";
        assert_eq!(parse_classic(l), Some(LogEvent::StreamConnected("24.125.169.198".into())));
        let l = "[2026-12-16 21:27:14.955] [info]  [RTCConnection(1582946449518497933, stream)] RTC connection state: AWAITING_ENDPOINT => CONNECTING";
        assert_eq!(parse_classic(l), Some(LogEvent::StreamStarting));
        let l = "[2026-12-16 21:28:54.089] [info]  [RTCConnection(1582946449518497933, stream)] RTC connection state: RTC_DISCONNECTED => DISCONNECTED";
        assert_eq!(parse_classic(l), Some(LogEvent::StreamEnded));
        let l = "[2026-12-16 21:31:28.259] [info]  [RTCControlSocket(stream)] Sending heartbeat with last received sequence number: 109";
        assert_eq!(parse_classic(l), None);
    }
}
