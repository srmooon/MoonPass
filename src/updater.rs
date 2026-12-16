// Atualizacao automatica: confere a release mais nova no GitHub do srmoon, baixa o
// MoonPass.exe, confere o SHA-256 informado pelo GitHub e troca o executavel.
use crate::config::log;
use sha2::{Digest, Sha256};
use std::{io::Read, path::PathBuf, time::Duration};

const API: &str = "https://api.github.com/repos/srmooon/MoonPass/releases/latest";
const DOWNLOAD_PREFIX: &str = "https://github.com/srmooon/MoonPass/releases/download/";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    url: String,
    sha256: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn parse_version(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches('v').split('.').map(|x| x.parse().unwrap_or(0)).collect()
}

fn newer(remote: &str, local: &str) -> bool {
    parse_version(remote) > parse_version(local)
}

/// Some(release) se tiver versao mais nova que a atual.
pub fn check() -> Result<Option<Release>, String> {
    let resp = ureq::get(API)
        .set("User-Agent", "MoonPass-updater")
        .set("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(20))
        .call()
        .map_err(|e| format!("nao consegui ver a versao nova: {e}"))?;
    let text = resp.into_string().map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let tag = json["tag_name"].as_str().unwrap_or("").to_string();
    if tag.is_empty() || !newer(&tag, current_version()) {
        return Ok(None);
    }
    let asset = json["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"].as_str() == Some("MoonPass.exe")))
        .ok_or("a versao nova nao tem MoonPass.exe")?;
    let url = asset["browser_download_url"].as_str().unwrap_or("").to_string();
    if !url.starts_with(DOWNLOAD_PREFIX) {
        return Err("link de download inesperado".into());
    }
    // Hash do arquivo: o GitHub informa no "digest" do arquivo; se nao tiver, vale o das notas.
    let mut sha = asset["digest"].as_str().unwrap_or("").trim_start_matches("sha256:").to_lowercase();
    if sha.len() != 64 {
        let body = json["body"].as_str().unwrap_or("");
        sha = body
            .split("SHA-256 do MoonPass.exe:")
            .nth(1)
            .map(|s| s.trim().trim_matches('`').chars().take(64).collect::<String>().to_lowercase())
            .unwrap_or_default();
    }
    if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("a versao nova nao informa o SHA-256; nao vou instalar".into());
    }
    Ok(Some(Release { version: tag.trim_start_matches('v').to_string(), url, sha256: sha }))
}

fn exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

fn old_path(exe: &std::path::Path) -> PathBuf {
    exe.with_file_name("MoonPass.old.exe")
}

/// Baixa, confere e troca o executavel. Depois disso e so reabrir o MoonPass.exe.
pub fn install(r: &Release) -> Result<PathBuf, String> {
    log(format!("atualizando para {} ({})", r.version, r.url));
    let resp = ureq::get(&r.url)
        .set("User-Agent", "MoonPass-updater")
        .timeout(Duration::from_secs(120))
        .call()
        .map_err(|e| format!("download falhou: {e}"))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("download falhou: {e}"))?;
    let got = format!("{:x}", Sha256::digest(&bytes));
    if got != r.sha256 {
        log(format!("SHA-256 nao confere: esperado {}, veio {got}", r.sha256));
        return Err("o arquivo baixado nao confere com o SHA-256 do GitHub; nada foi trocado".into());
    }
    let exe = exe_path()?;
    let new = exe.with_file_name("MoonPass.new.exe");
    std::fs::write(&new, &bytes).map_err(|e| format!("nao consegui salvar a versao nova: {e}"))?;
    let old = old_path(&exe);
    let _ = std::fs::remove_file(&old);
    // O Windows deixa renomear um .exe em uso: o antigo vira .old e o novo assume o nome.
    std::fs::rename(&exe, &old).map_err(|e| format!("nao consegui trocar o executavel: {e}"))?;
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(format!("nao consegui trocar o executavel: {e}"));
    }
    log(format!("versao {} instalada em {}", r.version, exe.display()));
    Ok(exe)
}

/// Apaga o executavel antigo que sobrou da ultima atualizacao.
pub fn cleanup() {
    if let Ok(exe) = exe_path() {
        let old = old_path(&exe);
        if old.exists() {
            let _ = std::fs::remove_file(old);
        }
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn WaitForSingleObject(h: isize, ms: u32) -> u32;
    fn CloseHandle(h: isize) -> i32;
}

/// Espera o MoonPass antigo fechar (usado pela versao nova logo depois de atualizar).
pub fn wait_for_pid(pid: u32) {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        let h = OpenProcess(SYNCHRONIZE, 0, pid);
        if h != 0 {
            WaitForSingleObject(h, 15_000);
            CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::newer;
    #[test]
    fn versions() {
        assert!(newer("v1.3.0", "1.2.2"));
        assert!(newer("1.10.0", "1.9.9"));
        assert!(!newer("v1.2.2", "1.2.2"));
        assert!(!newer("v1.2.1", "1.2.2"));
    }
}
