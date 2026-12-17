// MoonPass by srmoon — libera o Go Live do Discord passando pela lua.
// Liga uma VPN WireGuard so para o Discord na hora de entrar na call/live e desliga sozinho
// quando a live conecta, para a call seguir na internet normal (sem lag).
#![windows_subsystem = "windows"]

mod config;
mod discord;
mod discord_log;
mod engine;
mod icons;
mod installer;
mod net;
mod tunnel;
mod updater;

use config::{conf_path, log, Settings};
use engine::{Cmd, Engine, Status};
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use icons::{moon_rgba, MoonColor};
use std::{os::windows::process::CommandExt, process::Command, sync::mpsc};
use tao::{
    event::Event,
    event_loop::{ControlFlow, EventLoopBuilder},
};
use tray_icon::{
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    Icon, TrayIconBuilder,
};

enum UserEvent {
    Status(Status),
    Menu(MenuEvent),
    HotKey,
    /// Tem versao nova no GitHub.
    UpdateAvailable(updater::Release),
    /// Procurou (pelo menu) e nao tem versao nova; ou deu erro (texto).
    UpdateNone(Option<String>),
    /// Versao nova instalada: reabrir.
    UpdateInstalled(std::path::PathBuf),
    UpdateFailed(String),
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *const std::ffi::c_void, owner: i32, name: *const u16) -> isize;
    fn GetLastError() -> u32;
}

fn already_running() -> bool {
    let name: Vec<u16> = "Local\\MoonPass.srmoon".encode_utf16().chain([0]).collect();
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        h != 0 && GetLastError() == 183
    }
}

/// Outro MoonPass aberto de OUTRO arquivo (ex.: a versao antiga em Downloads, aberta pelo
/// "Iniciar com o Windows"): fecha ele e a VPN que ele deixou, para esta versao assumir.
/// Devolve false se o que esta aberto e este mesmo arquivo (ai so avisa e sai).
fn take_over_old_instance(kill_same: bool) -> bool {
    use sysinfo::{ProcessRefreshKind, RefreshKind, System, UpdateKind};
    let me = std::process::id();
    let my_exe = std::env::current_exe().unwrap_or_default();
    let sys = System::new_with_specifics(
        RefreshKind::new().with_processes(ProcessRefreshKind::new().with_exe(UpdateKind::Always).with_cmd(UpdateKind::Always)),
    );
    let mut killed = 0;
    let mut old_exes: Vec<std::path::PathBuf> = Vec::new();
    for (pid, p) in sys.processes() {
        let name = p.name().to_string_lossy().to_lowercase();
        if pid.as_u32() == me || !name.starts_with("moonpass") || name.contains("admin") {
            continue;
        }
        if !kill_same && p.exe().map(|e| e == my_exe).unwrap_or(false) {
            return false;
        }
        log(format!("fechando MoonPass antigo aberto: {:?} (pid {})", p.exe(), pid.as_u32()));
        if p.kill() {
            killed += 1;
            if let Some(old) = p.exe() {
                old_exes.push(old.to_path_buf());
            }
        }
    }
    // A VPN que o antigo deixou ligada (WireSock rodando o nosso perfil).
    let profile = config::profile_path().to_string_lossy().to_lowercase();
    for (pid, p) in sys.processes() {
        if p.name().to_string_lossy().eq_ignore_ascii_case("wiresock-client.exe")
            && p.cmd().iter().any(|a| a.to_string_lossy().to_lowercase().contains(&profile))
        {
            log(format!("fechando WireSock deixado pela versao antiga (pid {})", pid.as_u32()));
            p.kill();
        }
    }
    if killed > 0 {
        std::thread::sleep(std::time::Duration::from_millis(800));
        for old in &old_exes {
            delete_old_exe(old);
        }
        toast("MoonPass 🌙", "Fechei e apaguei a versao antiga do MoonPass. Agora e esta que vale.");
    }
    true
}

/// Apaga um executavel antigo do MoonPass (nunca este, nunca o Admin, so .exe com "moonpass" no nome).
fn delete_old_exe(old: &std::path::Path) {
    let my_exe = std::env::current_exe().unwrap_or_default();
    let name = old.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let same = old.to_string_lossy().eq_ignore_ascii_case(&my_exe.to_string_lossy());
    if same || !name.starts_with("moonpass") || name.contains("admin") || !name.ends_with(".exe") || !old.is_file()
        || installer::inside_dev_project(old) || !installer::is_moonpass_exe(old)
    {
        return;
    }
    for _ in 0..10 {
        if std::fs::remove_file(old).is_ok() {
            log(format!("versao antiga apagada: {}", old.display()));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    log(format!("nao consegui apagar a versao antiga: {}", old.display()));
}

/// Saida do schtasks pode vir em UTF-16.
fn decode_text(b: &[u8]) -> String {
    if b.len() >= 2 && (b.starts_with(&[0xFF, 0xFE]) || b.iter().skip(1).step_by(2).take(64).all(|&x| x == 0)) {
        let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(b).to_string()
    }
}

/// O "Iniciar com o Windows" aponta para o arquivo que estava aberto quando foi marcado.
/// Se o MoonPass mudou de lugar ou de nome, atualiza para este arquivo.
/// Arquivo que o "Iniciar com o Windows" abre hoje (se a tarefa existir).
fn autostart_target() -> Option<std::path::PathBuf> {
    let xml = Command::new("schtasks")
        .args(["/Query", "/TN", TASK, "/XML"])
        .creation_flags(discord::NO_WINDOW)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| decode_text(&o.stdout))?;
    xml.split("<Command>")
        .nth(1)
        .and_then(|s| s.split("</Command>").next())
        .map(|s| std::path::PathBuf::from(s.replace("&quot;", "").trim_matches('"').trim()))
}

fn fix_autostart_path() {
    if !autostart_enabled() {
        return;
    }
    let exe = std::env::current_exe().unwrap_or_default().to_string_lossy().to_lowercase();
    let xml = Command::new("schtasks")
        .args(["/Query", "/TN", TASK, "/XML"])
        .creation_flags(discord::NO_WINDOW)
        .output()
        .map(|o| decode_text(&o.stdout))
        .unwrap_or_default();
    if !xml.to_lowercase().contains(&exe) {
        // Caminho antigo: <Command>"C:\...\MoonPass.exe"</Command>
        let old = xml
            .split("<Command>")
            .nth(1)
            .and_then(|s| s.split("</Command>").next())
            .map(|s| s.replace("&quot;", "").trim_matches('"').trim().to_string());
        log(format!("iniciar com o Windows apontava para {old:?}; atualizando"));
        set_autostart(true);
        if let Some(old) = old {
            delete_old_exe(std::path::Path::new(&old));
        }
    }
}

/// Baixa e instala a versao nova numa thread; avisa o loop quando terminar.
fn spawn_install(r: updater::Release, proxy: tao::event_loop::EventLoopProxy<UserEvent>) {
    log(format!("atualizando sozinho para {}", r.version));
    std::thread::spawn(move || {
        let ev = match updater::install(&r) {
            Ok(exe) => UserEvent::UpdateInstalled(exe),
            Err(e) => UserEvent::UpdateFailed(e),
        };
        let _ = proxy.send_event(ev);
    });
}

fn icon(color: MoonColor) -> Icon {
    Icon::from_rgba(moon_rgba(32, color), 32, 32).expect("icone")
}

fn toast(title: &str, body: &str) {
    let _ = tauri_winrt_notification::Toast::new(tauri_winrt_notification::Toast::POWERSHELL_APP_ID)
        .title(title)
        .text1(body)
        .show();
}

const TASK: &str = "MoonPass";

fn autostart_enabled() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK])
        .creation_flags(discord::NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn set_autostart(on: bool) {
    let exe = std::env::current_exe().unwrap_or_default();
    let args: Vec<String> = if on {
        vec![
            "/Create".into(), "/F".into(), "/TN".into(), TASK.into(),
            "/TR".into(), format!("\"{}\"", exe.display()),
            "/SC".into(), "ONLOGON".into(), "/RL".into(), "HIGHEST".into(),
        ]
    } else {
        vec!["/Delete".into(), "/F".into(), "/TN".into(), TASK.into()]
    };
    let r = Command::new("schtasks").args(&args).creation_flags(discord::NO_WINDOW).output();
    log(format!("iniciar com o Windows = {on}: {:?}", r.map(|o| o.status.code())));
}

fn pick_conf() -> bool {
    let Some(file) = rfd::FileDialog::new()
        .set_title("MoonPass — escolha o seu arquivo .conf da lua")
        .add_filter("WireGuard", &["conf"])
        .pick_file()
    else {
        return false;
    };
    match std::fs::read_to_string(&file) {
        Ok(text) if text.contains("[Peer]") && text.contains("PrivateKey") => {
            if std::fs::write(conf_path(), text).is_ok() {
                log(format!("conf escolhido: {}", file.display()));
                toast("MoonPass 🌙", "Arquivo .conf salvo! Agora e so clicar na lua > Ligar a lua (ou o atalho) antes de entrar na call.");
                return true;
            }
            toast("MoonPass", "Nao consegui salvar o arquivo .conf.");
        }
        _ => toast("MoonPass", "Esse arquivo nao parece um .conf do WireGuard."),
    }
    false
}

fn main() {
    // Logo depois de uma atualizacao: espera a versao antiga fechar antes de seguir.
    let args: Vec<String> = std::env::args().collect();
    if let Some(pid) = args.iter().position(|a| a == "--wait-pid").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()) {
        updater::wait_for_pid(pid);
    }
    let just_updated = args.iter().any(|a| a == "--updated");

    // Desinstalar (pelo "Aplicativos instalados" do Windows).
    if args.iter().any(|a| a == "--uninstall") {
        take_over_old_instance(true);
        installer::uninstall();
        return;
    }

    // Fora da pasta de instalacao (MoonPass-Setup.exe, ou um MoonPass.exe velho que se atualizou
    // sozinho em Downloads): instala, apaga as copias antigas e abre a versao instalada.
    if !installer::running_installed() && !args.iter().any(|a| a == "--portable") {
        let old_task = autostart_target();
        take_over_old_instance(true);
        match installer::install(just_updated, old_task) {
            Ok(target) => {
                let pid = std::process::id().to_string();
                let flag = if just_updated { "--updated" } else { "--installed" };
                let _ = Command::new(&target).args(["--wait-pid", &pid, flag]).spawn();
                return;
            }
            Err(e) if e == "cancelado" => return,
            Err(e) => {
                log(format!("instalacao falhou: {e}"));
                if !just_updated {
                    installer::message(&format!("Nao consegui instalar o MoonPass:\n\n{e}"), false);
                    return;
                }
                // Atualizacao automatica: se nao deu pra instalar, segue rodando daqui mesmo.
            }
        }
    }

    if already_running() && !take_over_old_instance(false) {
        toast("MoonPass", "O MoonPass ja esta aberto — procure a lua perto do relogio.");
        return;
    }
    updater::cleanup();
    fix_autostart_path();
    log(format!("MoonPass {} iniciado", updater::current_version()));
    if just_updated && installer::running_installed() {
        // Atualizou sozinho: apaga as sobras da versao antiga e refaz atalhos/registro com a versao nova
        // (o "Iniciar com o Windows" so volta se ja estava ligado).
        let had_autostart = autostart_enabled();
        installer::wipe_old_version_files();
        installer::finish_install(had_autostart);
    }
    if just_updated {
        toast("MoonPass 🌙 atualizado", &format!("Agora voce esta na versao {}.", updater::current_version()));
    }
    // Faxina: apaga copias soltas do MoonPass que ainda tenham sobrado (Setup, versoes antigas).
    if installer::running_installed() {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(15));
            let n = installer::delete_old_copies(&[]);
            if n > 0 {
                log(format!("faxina: {n} copia(s) antiga(s) do MoonPass apagada(s)"));
            }
        });
    }
    if args.iter().any(|a| a == "--installed") {
        toast("MoonPass 🌙 instalado", "Pronto! A lua fica perto do relogio e abre junto com o Windows.");
    }
    let settings = Settings::load();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // Motor numa thread propria.
    let (tx, rx) = mpsc::channel::<Cmd>();
    {
        let proxy = proxy.clone();
        let settings = settings.clone();
        std::thread::spawn(move || {
            Engine::new(rx, settings, move |s| {
                let _ = proxy.send_event(UserEvent::Status(s));
            })
            .run();
        });
    }

    // Menu da bandeja.
    let status_item = MenuItem::new("🌙 Lua desligada", false, None);
    let enter_item = MenuItem::new("Ligar a lua", true, None);
    let off_item = MenuItem::new("Desligar agora", false, None);
    let conf_item = MenuItem::new("Escolher arquivo .conf...", true, None);
    let auto_item = CheckMenuItem::new("Iniciar com o Windows", true, autostart_enabled(), None);
    let folder_item = MenuItem::new("Abrir pasta do MoonPass (logs)", true, None);
    let update_item = MenuItem::new(format!("Procurar atualizacao (versao {})", updater::current_version()), true, None);
    let quit_item = MenuItem::new("Sair", true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[
        &status_item,
        &PredefinedMenuItem::separator(),
        &enter_item,
        &off_item,
        &PredefinedMenuItem::separator(),
        &conf_item,
        &auto_item,
        &folder_item,
        &update_item,
        &PredefinedMenuItem::separator(),
        &quit_item,
    ]);

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(true)
        .with_tooltip("MoonPass — lua desligada")
        .with_icon(icon(MoonColor::Off))
        .build()
        .expect("bandeja");

    {
        let proxy = proxy.clone();
        MenuEvent::set_event_handler(Some(move |e| {
            let _ = proxy.send_event(UserEvent::Menu(e));
        }));
    }
    // Primeiro atalho livre da lista (outro programa pode ja usar o Ctrl+Alt+M).
    let hotkeys = GlobalHotKeyManager::new().ok();
    let candidates = [
        (Modifiers::CONTROL | Modifiers::ALT, Code::KeyM, "Ctrl+Alt+M"),
        (Modifiers::CONTROL | Modifiers::ALT, Code::KeyL, "Ctrl+Alt+L"),
        (Modifiers::CONTROL | Modifiers::SHIFT | Modifiers::ALT, Code::KeyM, "Ctrl+Shift+Alt+M"),
        (Modifiers::CONTROL | Modifiers::ALT, Code::F9, "Ctrl+Alt+F9"),
    ];
    let mut hotkey_label = String::new();
    if let Some(m) = &hotkeys {
        for (mods, code, label) in candidates {
            if m.register(HotKey::new(Some(mods), code)).is_ok() {
                hotkey_label = label.to_string();
                break;
            }
            log(format!("atalho {label} ja em uso por outro programa"));
        }
    }
    if !hotkey_label.is_empty() {
        log(format!("atalho: {hotkey_label}"));
    }
    let with_key = move |text: &str| {
        if hotkey_label.is_empty() { text.to_string() } else { format!("{text}  ({hotkey_label})") }
    };
    enter_item.set_text(with_key("Ligar a lua"));
    {
        let proxy = proxy.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                let _ = proxy.send_event(UserEvent::HotKey);
            }
        }));
    }

    if !conf_path().exists() {
        toast("MoonPass 🌙", "Bem-vindo! Escolha o arquivo .conf que o srmoon te mandou.");
        pick_conf();
    }

    // Procura versao nova logo depois de abrir e depois a cada 1 hora; instala sozinho.
    {
        let proxy = proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(10));
            loop {
                match updater::check() {
                    Ok(Some(r)) => {
                        let _ = proxy.send_event(UserEvent::UpdateAvailable(r));
                    }
                    Ok(None) => {}
                    Err(e) => log(format!("checagem de atualizacao: {e}")),
                }
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        });
    }
    let mut pending_update: Option<updater::Release> = None;
    let mut update_busy = false;
    let mut tunnel_on_now = false;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let _keep_alive = (&hotkeys, &tray);
        match event {
            Event::UserEvent(UserEvent::UpdateAvailable(r)) => {
                let new_version = pending_update.as_ref().map(|p| p.version != r.version).unwrap_or(true);
                if new_version {
                    log(format!("versao nova disponivel: {}", r.version));
                }
                update_item.set_text(format!("⬆ Atualizar para a versao {}", r.version));
                pending_update = Some(r.clone());
                // Atualiza sozinho, sem clique; se a lua estiver ligada, espera ela desligar.
                if !update_busy {
                    if tunnel_on_now {
                        if new_version {
                            toast("MoonPass 🌙 versao nova", &format!("Tem a versao {} — atualizo sozinho quando a lua desligar.", r.version));
                        }
                    } else {
                        update_busy = true;
                        update_item.set_text(format!("Atualizando para {}...", r.version));
                        spawn_install(r, proxy.clone());
                    }
                }
            }
            Event::UserEvent(UserEvent::UpdateNone(err)) => {
                update_busy = false;
                match err {
                    None => toast("MoonPass", &format!("Voce ja esta na versao mais nova ({}).", updater::current_version())),
                    Some(e) => toast("MoonPass", &format!("Nao consegui procurar atualizacao: {e}")),
                }
            }
            Event::UserEvent(UserEvent::UpdateFailed(e)) => {
                update_busy = false;
                // Nao fica tentando em loop: a proxima checagem (1 h) tenta de novo.
                pending_update = None;
                log(format!("atualizacao falhou: {e}"));
                toast("MoonPass: atualizacao falhou", &e);
            }
            Event::UserEvent(UserEvent::UpdateInstalled(exe)) => {
                // Desliga a lua, abre a versao nova (que espera esta fechar) e sai.
                let _ = tx.send(Cmd::Quit);
                std::thread::sleep(std::time::Duration::from_millis(1500));
                let pid = std::process::id().to_string();
                let r = Command::new(&exe).args(["--wait-pid", &pid, "--updated"]).spawn();
                log(format!("reabrindo versao nova: {:?}", r.as_ref().map(|_| ())));
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::HotKey) => {
                let _ = tx.send(Cmd::Enter);
            }
            Event::UserEvent(UserEvent::Status(s)) => {
                tunnel_on_now = s.tunnel_on;
                if !s.tunnel_on && !update_busy {
                    if let Some(r) = pending_update.clone() {
                        update_busy = true;
                        update_item.set_text(format!("Atualizando para {}...", r.version));
                        spawn_install(r, proxy.clone());
                    }
                }
                let _ = tray.set_icon(Some(icon(s.color)));
                let _ = tray.set_tooltip(Some(format!("MoonPass — {}", s.text)));
                status_item.set_text(format!("🌙 {}", s.text));
                off_item.set_enabled(s.tunnel_on);
                enter_item.set_text(with_key(if s.tunnel_on { "Reconectar pela lua" } else { "Ligar a lua" }));
                if let Some((t, b)) = s.toast {
                    toast(&t, &b);
                }
            }
            Event::UserEvent(UserEvent::Menu(e)) => {
                if e.id == enter_item.id() {
                    let _ = tx.send(Cmd::Enter);
                } else if e.id == off_item.id() {
                    let _ = tx.send(Cmd::Off);
                } else if e.id == conf_item.id() {
                    pick_conf();
                } else if e.id == auto_item.id() {
                    set_autostart(auto_item.is_checked());
                    auto_item.set_checked(autostart_enabled());
                } else if e.id == folder_item.id() {
                    let _ = Command::new("explorer.exe").arg(config::app_dir()).spawn();
                } else if e.id == update_item.id() && !update_busy {
                    update_busy = true;
                    let proxy = proxy.clone();
                    match pending_update.clone() {
                        Some(r) => {
                            update_item.set_text(format!("Atualizando para {}...", r.version));
                            spawn_install(r, proxy);
                        }
                        None => {
                            std::thread::spawn(move || {
                                let ev = match updater::check() {
                                    Ok(Some(r)) => UserEvent::UpdateAvailable(r),
                                    Ok(None) => UserEvent::UpdateNone(None),
                                    Err(e) => UserEvent::UpdateNone(Some(e)),
                                };
                                let _ = proxy.send_event(ev);
                            });
                        }
                    }
                } else if e.id == quit_item.id() {
                    let _ = tx.send(Cmd::Quit);
                    // Da tempo do motor desligar o tunel.
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    log("MoonPass fechado");
                    *control_flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    });
}
