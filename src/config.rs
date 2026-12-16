// Pasta do app, configuracoes salvas e log.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn app_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("MoonPass");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Copia do .conf WireGuard do usuario.
pub fn conf_path() -> PathBuf {
    app_dir().join("lua.conf")
}

/// Perfil que o WireSock recebe (gerado a cada ativacao).
pub fn profile_path() -> PathBuf {
    app_dir().join("wiresock-discord.conf")
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    /// Deixa a VPN ligada a call inteira em vez de desligar quando a live conecta.
    pub keep_on_whole_call: bool,
    /// Segundos que a live precisa ficar conectada antes de desligar a VPN.
    pub stream_settle_secs: u64,
    /// Minutos esperando entrar na call antes de desligar sozinho.
    pub idle_timeout_min: u64,
    /// Religa a lua sozinho quando uma live conecta sem passar por ela (lua desligada, ja na call).
    pub auto_rearm: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { keep_on_whole_call: false, stream_settle_secs: 10, idle_timeout_min: 15, auto_rearm: true }
    }
}

impl Settings {
    fn path() -> PathBuf {
        app_dir().join("settings.json")
    }
    pub fn load() -> Self {
        let mut s: Settings = fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Ate a 1.2.0 a espera era 4 s: pouco para quem abre varias telas seguidas.
        if s.stream_settle_secs < 10 {
            s.stream_settle_secs = 10;
        }
        // A opcao "Manter ligada a call toda" saiu na 1.2.2: a lua sempre desliga 10 s depois da ultima tela.
        s.keep_on_whole_call = false;
        s
    }
}

static LOG: Mutex<()> = Mutex::new(());

pub fn log(msg: impl AsRef<str>) {
    let _guard = LOG.lock();
    let path = app_dir().join("moonpass.log");
    // Corta o log quando passa de 1 MB.
    if fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = fs::rename(&path, app_dir().join("moonpass.old.log"));
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{secs}] {}", msg.as_ref());
    }
}
