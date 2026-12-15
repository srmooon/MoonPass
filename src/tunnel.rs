// Tunel WireGuard so para o Discord, via WireSock (filtro por aplicativo no Windows).
use crate::config::{conf_path, log, profile_path};
use crate::discord::NO_WINDOW;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

// Mesmo release do WireSock Secure Connect SDK que tem a correcao de fragmentos IPv4 (3.8.2.1),
// baixado do site oficial e conferido pelo SHA-256 antes de instalar.
const WIRESOCK_URL: &str =
    "https://wiresock.net/_api/download-release.php?product=wiresock-secure-connect-sdk&platform=x64&version=3.8.2.1&channel=winget";
const WIRESOCK_SHA256_X64: &str = "3fa1ca6e595ff64ee638ccda8c14c8c5c6b65099130c4345f94464bcc3a0469c";

pub fn find_wiresock() -> Option<PathBuf> {
    let mut roots = Vec::new();
    for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(dir) = std::env::var_os(var) {
            roots.push(PathBuf::from(dir).join("WireSock Secure Connect"));
        }
    }
    roots.push(PathBuf::from(r"C:\Program Files\WireSock Secure Connect"));
    for root in roots {
        if let Some(found) = find_file(&root, "wiresock-client.exe", 3) {
            return Some(found);
        }
    }
    None
}

fn find_file(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(f) = find_file(&p, name, depth - 1) {
                return Some(f);
            }
        }
    }
    None
}

/// Baixa o instalador oficial, confere o hash e instala em silencio.
pub fn install_wiresock() -> Result<PathBuf, String> {
    if std::env::consts::ARCH != "x86_64" {
        return Err("O MoonPass so funciona em Windows 64 bits (x64).".into());
    }
    log("baixando instalador oficial do WireSock");
    let resp = ureq::get(WIRESOCK_URL)
        .timeout(Duration::from_secs(180))
        .call()
        .map_err(|e| format!("Nao consegui baixar o WireSock: {e}"))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(512 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Download do WireSock falhou: {e}"))?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    if hash != WIRESOCK_SHA256_X64 {
        log(format!("hash do WireSock nao confere: {hash}"));
        return Err("O instalador do WireSock baixado nao e o oficial (hash diferente). Nada foi instalado.".into());
    }
    let dir = std::env::temp_dir().join(format!("moonpass-wiresock-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let installer = dir.join("wiresock-secure-connect-setup.exe");
    fs::write(&installer, &bytes).map_err(|e| format!("Nao consegui salvar o instalador: {e}"))?;
    log("instalando WireSock (silencioso)");
    let status = Command::new(&installer)
        .args(["/quiet", "/norestart"])
        .creation_flags(NO_WINDOW)
        .status()
        .map_err(|e| format!("Nao consegui rodar o instalador do WireSock: {e}"))?;
    let _ = fs::remove_dir_all(&dir);
    let code = status.code().unwrap_or(-1);
    if code == 3010 || code == 1641 {
        return Err("O WireSock foi instalado mas pediu para reiniciar o Windows. Reinicie e tente de novo.".into());
    }
    if code != 0 {
        return Err(format!("O instalador do WireSock terminou com erro (codigo {code})."));
    }
    // O Windows Installer pode terminar de gravar alguns segundos depois.
    for _ in 0..45 {
        if let Some(exe) = find_wiresock() {
            log(format!("WireSock instalado em {}", exe.display()));
            return Ok(exe);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err("O WireSock foi instalado mas nao achei o wiresock-client.exe.".into())
}

/// Monta o perfil do WireSock a partir do .conf: sem DNS nem comandos, IPv6 tambem pelo
/// tunel (o servidor nao tem IPv6, entao o Discord cai para IPv4 em vez de vazar o IP do
/// Brasil por IPv6) e AllowedApps dentro de [Peer] com os caminhos do Discord.
pub fn write_profile(apps: &[String]) -> Result<(), String> {
    let raw = fs::read_to_string(conf_path()).map_err(|_| "Nenhum arquivo .conf escolhido ainda.".to_string())?;
    let mut lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        let key = t.split('=').next().unwrap_or("").trim().trim_start_matches("#@ws:").to_ascii_lowercase();
        if matches!(key.as_str(), "dns" | "allowedapps" | "disallowedapps" | "preup" | "postup" | "predown" | "postdown" | "saveconfig") {
            continue;
        }
        if key == "allowedips" {
            let mut ips: Vec<String> = t.splitn(2, '=').nth(1).unwrap_or("").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            if !ips.iter().any(|s| s == "::/0") {
                ips.push("::/0".into());
            }
            lines.push(format!("AllowedIPs = {}", ips.join(", ")));
            continue;
        }
        lines.push(line.to_string());
    }
    if !lines.iter().any(|l| l.trim().eq_ignore_ascii_case("[Peer]")) {
        return Err("O arquivo .conf nao parece um WireGuard valido (sem [Peer]).".into());
    }
    let allowed = if apps.is_empty() { "Discord, Discord.exe".to_string() } else { apps.join(", ") };
    let peer = lines.iter().position(|l| l.trim().eq_ignore_ascii_case("[Peer]")).unwrap();
    let mut end = lines.iter().enumerate().skip(peer + 1).find(|(_, l)| l.trim().starts_with('[')).map(|(i, _)| i).unwrap_or(lines.len());
    while end > peer + 1 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    lines.insert(end, format!("#@ws:AllowedApps = {allowed}"));
    fs::write(profile_path(), lines.join("\r\n")).map_err(|e| format!("Nao consegui gravar o perfil: {e}"))?;
    log(format!("perfil gravado; AllowedApps = {allowed}"));
    Ok(())
}

pub struct Tunnel {
    child: Option<Child>,
}

impl Tunnel {
    pub fn new() -> Self {
        Tunnel { child: None }
    }

    pub fn is_up(&mut self) -> bool {
        match self.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    pub fn start(&mut self, exe: &Path) -> Result<(), String> {
        self.stop();
        // Outro WireSock rodando (de outro app) pegaria o mesmo driver: melhor avisar que brigar.
        if other_wiresock_running() {
            return Err("Ja tem outro WireSock rodando (talvez o GoLiveBypass). Feche ele e tente de novo.".into());
        }
        let log_file = crate::config::app_dir().join("wiresock.log");
        let out = fs::File::create(&log_file).map_err(|e| e.to_string())?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let child = Command::new(exe)
            .args(["run", "-config"])
            .arg(profile_path())
            .args(["-log-level", "info", "-network-lock", "disabled"])
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .stdin(Stdio::null())
            .creation_flags(NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Nao consegui iniciar o WireSock: {e}"))?;
        self.child = Some(child);
        std::thread::sleep(Duration::from_secs(3));
        if !self.is_up() {
            let tail = fs::read_to_string(&log_file).unwrap_or_default();
            let tail: String = tail.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
            log(format!("WireSock saiu logo depois de iniciar: {tail}"));
            self.child = None;
            return Err("O WireSock fechou logo depois de iniciar. Veja o moonpass.log / wiresock.log.".into());
        }
        log("WireSock iniciado");
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
            let _ = Command::new("ipconfig").arg("/flushdns").creation_flags(NO_WINDOW).output();
            log("WireSock parado");
        }
    }

    /// O WireSock ja recebeu dados do servidor (handshake feito)?
    pub fn handshake_seen(&self) -> bool {
        let text = fs::read_to_string(crate::config::app_dir().join("wiresock.log")).unwrap_or_default().to_lowercase();
        text.contains("handshake") && (text.contains("response") || text.contains("complete") || text.contains("received"))
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

fn other_wiresock_running() -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq wiresock-client.exe", "/NH"])
        .creation_flags(NO_WINDOW)
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_lowercase().contains("wiresock-client.exe"),
        Err(_) => false,
    }
}
