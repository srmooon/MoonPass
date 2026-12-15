// Tudo sobre o processo do Discord: achar, fechar, reabrir sem administrador.
use crate::config::log;
use std::{
    collections::HashSet,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
};
use sysinfo::{ProcessRefreshKind, RefreshKind, System, UpdateKind};

pub const NO_WINDOW: u32 = 0x0800_0000;

pub struct DiscordProcs {
    /// Todos os processos Discord.exe.
    pub all: HashSet<u32>,
    /// Os que podem ter a voz/live (tudo menos o servico de rede, que guarda o QUIC, gpu e crashpad).
    pub media: HashSet<u32>,
    /// Caminhos dos executaveis em execucao.
    pub exes: Vec<PathBuf>,
}

pub fn processes() -> DiscordProcs {
    let sys = System::new_with_specifics(
        RefreshKind::new().with_processes(
            ProcessRefreshKind::new().with_cmd(UpdateKind::Always).with_exe(UpdateKind::Always),
        ),
    );
    let mut procs = DiscordProcs { all: HashSet::new(), media: HashSet::new(), exes: Vec::new() };
    for (pid, p) in sys.processes() {
        if !p.name().eq_ignore_ascii_case("Discord.exe") {
            continue;
        }
        let pid = pid.as_u32();
        procs.all.insert(pid);
        if let Some(exe) = p.exe() {
            if !procs.exes.iter().any(|e| e == exe) {
                procs.exes.push(exe.to_path_buf());
            }
        }
        let cmd: Vec<String> = p.cmd().iter().map(|s| s.to_string_lossy().to_lowercase()).collect();
        let is_network = cmd.iter().any(|a| a.contains("network.mojom.networkservice"));
        let is_other = cmd.iter().any(|a| a.contains("--type=gpu-process") || a.contains("--type=crashpad-handler"));
        if !is_network && !is_other {
            procs.media.insert(pid);
        }
    }
    procs
}

fn local_appdata() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default()
}

pub fn update_exe() -> PathBuf {
    local_appdata().join("Discord").join("Update.exe")
}

/// Discord.exe da versao mais nova instalada (app-x.y.z).
pub fn installed_exe() -> Option<PathBuf> {
    let dir = local_appdata().join("Discord");
    let mut apps: Vec<PathBuf> = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("app-")).unwrap_or(false))
        .filter(|p| p.join("Discord.exe").exists())
        .collect();
    apps.sort_by_key(|p| {
        p.file_name()
            .map(|n| {
                n.to_string_lossy()
                    .trim_start_matches("app-")
                    .split('.')
                    .map(|x| x.parse::<u64>().unwrap_or(0))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    apps.last().map(|p| p.join("Discord.exe"))
}

/// Caminhos que entram no tunel: o(s) Discord.exe e o Update.exe.
pub fn tunnel_apps() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |p: PathBuf| {
        let s = p.to_string_lossy().to_string();
        if !s.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&s)) {
            out.push(s);
        }
    };
    for exe in processes().exes {
        push(exe);
    }
    if let Some(exe) = installed_exe() {
        push(exe);
    }
    let upd = update_exe();
    if upd.exists() {
        push(upd);
    }
    out
}

pub fn is_running() -> bool {
    !processes().all.is_empty()
}

pub fn kill() {
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/IM", "Discord.exe"])
        .creation_flags(NO_WINDOW)
        .output();
    for _ in 0..40 {
        if !is_running() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// Abre o Discord como usuario normal (o MoonPass roda como administrador, e um Discord
/// aberto direto por ele herdaria isso). O explorer.exe entrega o atalho para o shell
/// ja aberto, que roda sem elevacao.
pub fn launch_unelevated() {
    let start_menu = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(r"Microsoft\Windows\Start Menu\Programs\Discord Inc\Discord.lnk");
    if start_menu.exists() {
        log(format!("abrindo Discord pelo atalho {}", start_menu.display()));
        let _ = Command::new("explorer.exe").arg(&start_menu).spawn();
        return;
    }
    // Sem atalho: uma tarefa agendada de uso unico roda como o usuario, sem elevacao.
    let upd = update_exe();
    let tr = format!("\"{}\" --processStart Discord.exe", upd.display());
    log("abrindo Discord por tarefa agendada (sem atalho do menu iniciar)");
    let run = |args: &[&str]| {
        let _ = Command::new("schtasks").args(args).creation_flags(NO_WINDOW).output();
    };
    run(&["/Create", "/F", "/TN", "MoonPassAbrirDiscord", "/TR", &tr, "/SC", "ONCE", "/ST", "00:00", "/RL", "LIMITED", "/IT"]);
    run(&["/Run", "/TN", "MoonPassAbrirDiscord"]);
    std::thread::sleep(std::time::Duration::from_secs(2));
    run(&["/Delete", "/F", "/TN", "MoonPassAbrirDiscord"]);
}
