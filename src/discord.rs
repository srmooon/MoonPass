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
    // Discord novo (phoenix-2.x): o app e o processo de midia dele.
    if let Ok(entries) = std::fs::read_dir(local_appdata().join("Discord")) {
        for e in entries.flatten() {
            let dir = e.path();
            if dir.file_name().map(|n| n.to_string_lossy().starts_with("phoenix-")).unwrap_or(false) {
                for name in ["Discord.exe", "discord_media.exe"] {
                    if dir.join(name).exists() {
                        push(dir.join(name));
                    }
                }
            }
        }
    }
    let upd = update_exe();
    if upd.exists() {
        push(upd);
    }
    out
}

#[link(name = "user32")]
extern "system" {
    fn EnumWindows(cb: extern "system" fn(isize, isize) -> i32, lparam: isize) -> i32;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn IsIconic(hwnd: isize) -> i32;
    fn GetWindowTextLengthW(hwnd: isize) -> i32;
    fn GetForegroundWindow() -> isize;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize);
}

struct FindCtx {
    pids: HashSet<u32>,
    found: isize,
}

extern "system" fn find_cb(hwnd: isize, lparam: isize) -> i32 {
    let ctx = unsafe { &mut *(lparam as *mut FindCtx) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if ctx.pids.contains(&pid) && unsafe { IsWindowVisible(hwnd) } != 0 && unsafe { GetWindowTextLengthW(hwnd) } > 0 {
        ctx.found = hwnd;
        return 0;
    }
    1
}

/// Recarrega o Discord (Ctrl+R) para todas as conexoes dele nascerem de novo, ja pela lua.
/// Devolve false se nao achou a janela (ex.: Discord minimizado na bandeja).
pub fn reload() -> bool {
    let procs = processes();
    let mut ctx = FindCtx { pids: procs.all, found: 0 };
    unsafe { EnumWindows(find_cb, &mut ctx as *mut FindCtx as isize) };
    if ctx.found == 0 {
        log("Ctrl+R: janela do Discord nao encontrada (talvez na bandeja)");
        return false;
    }
    const VK_CONTROL: u8 = 0x11;
    const VK_MENU: u8 = 0x12;
    const VK_R: u8 = 0x52;
    const KEYUP: u32 = 2;
    unsafe {
        let previous = GetForegroundWindow();
        if IsIconic(ctx.found) != 0 {
            ShowWindow(ctx.found, 9); // SW_RESTORE
        }
        // Um Alt "falso" libera o SetForegroundWindow vindo de um app em segundo plano.
        keybd_event(VK_MENU, 0, 0, 0);
        keybd_event(VK_MENU, 0, KEYUP, 0);
        SetForegroundWindow(ctx.found);
        std::thread::sleep(std::time::Duration::from_millis(250));
        if GetForegroundWindow() != ctx.found {
            log("Ctrl+R: o Windows nao deixou trazer o Discord para frente");
            return false;
        }
        keybd_event(VK_CONTROL, 0, 0, 0);
        keybd_event(VK_R, 0, 0, 0);
        keybd_event(VK_R, 0, KEYUP, 0);
        keybd_event(VK_CONTROL, 0, KEYUP, 0);
        std::thread::sleep(std::time::Duration::from_millis(150));
        if previous != 0 && previous != ctx.found {
            keybd_event(VK_MENU, 0, 0, 0);
            keybd_event(VK_MENU, 0, KEYUP, 0);
            SetForegroundWindow(previous);
        }
    }
    log("Ctrl+R enviado ao Discord");
    true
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
