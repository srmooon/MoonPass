// Instalacao: o MoonPass fica em %ProgramFiles%\MoonPass\MoonPass.exe, com atalhos, "Iniciar com o
// Windows" e entrada em "Aplicativos instalados". O mesmo executavel e o instalador: rodando de
// qualquer outro lugar (MoonPass-Setup.exe, ou um MoonPass.exe velho em Downloads), ele se instala,
// apaga as copias antigas e abre a versao instalada.
use crate::config::log;
use crate::discord::NO_WINDOW;
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

const UNINSTALL_KEY: &str = r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\MoonPass";
/// Texto que so existe no MoonPass (vem do manifesto embutido): prova de que um .exe e nosso.
const MARKER: &[u8] = b"srmoon.MoonPass";

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn message(text: &str, question: bool) -> bool {
    // MB_YESNO|MB_ICONQUESTION ou MB_OK|MB_ICONINFORMATION, sempre na frente (MB_SETFOREGROUND|MB_TOPMOST).
    let flags = if question { 0x04 | 0x20 } else { 0x40 } | 0x0001_0000 | 0x0004_0000;
    let r = unsafe { MessageBoxW(0, wide(text).as_ptr(), wide("MoonPass 🌙").as_ptr(), flags) };
    r == 6 || r == 1 // IDYES / IDOK
}

pub fn install_dir() -> PathBuf {
    std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files")).join("MoonPass")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join("MoonPass.exe")
}

/// Este processo e o MoonPass instalado?
pub fn running_installed() -> bool {
    let me = std::env::current_exe().unwrap_or_default();
    me.to_string_lossy().eq_ignore_ascii_case(&installed_exe().to_string_lossy())
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default()
}

fn start_menu_lnk() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default().join(r"Microsoft\Windows\Start Menu\Programs\MoonPass.lnk")
}

fn desktop_dir() -> PathBuf {
    // A Area de Trabalho pode estar no OneDrive.
    let od = home().join(r"OneDrive\Desktop");
    if od.is_dir() {
        od
    } else {
        home().join("Desktop")
    }
}

fn shortcut(lnk: &Path, target: &Path) {
    let ps = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}'); $s.TargetPath='{}'; $s.WorkingDirectory='{}'; $s.Description='MoonPass by srmoon'; $s.Save()",
        lnk.display().to_string().replace('\'', "''"),
        target.display().to_string().replace('\'', "''"),
        target.parent().unwrap_or(Path::new("")).display().to_string().replace('\'', "''"),
    );
    let _ = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &ps]).creation_flags(NO_WINDOW).output();
}

fn reg_add(name: &str, kind: &str, value: &str) {
    let _ = Command::new("reg")
        .args(["add", UNINSTALL_KEY, "/f", "/v", name, "/t", kind, "/d", value])
        .creation_flags(NO_WINDOW)
        .output();
}

/// Um .exe e o MoonPass? (nome comeca com moonpass, nao e o Admin, e tem a marca no conteudo)
pub fn is_moonpass_exe(p: &Path) -> bool {
    let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !name.starts_with("moonpass") || !name.ends_with(".exe") || name.contains("admin") {
        return false;
    }
    match std::fs::read(p) {
        Ok(b) if b.len() < 64 * 1024 * 1024 => b.windows(MARKER.len()).any(|w| w == MARKER),
        _ => false,
    }
}

/// Pasta de projeto de codigo (tem Cargo.toml acima): nunca apaga nada la (e onde o MoonPass e feito).
pub fn inside_dev_project(p: &Path) -> bool {
    p.ancestors().skip(1).take(5).any(|a| a.join("Cargo.toml").is_file())
}

pub fn find_old_copies(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() && depth > 0 && !ft.is_symlink() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            // Varre tudo (inclusive AppData\Temp, onde navegador e zip deixam copias), menos pastas de
            // codigo e de sistema que nunca teriam o MoonPass.
            if n.starts_with('.') || n == "node_modules" || n == "target" || n == "windowsapps" || n == "$recycle.bin" {
                continue;
            }
            find_old_copies(&p, depth - 1, out);
        } else if ft.is_file() && is_moonpass_exe(&p) {
            out.push(p);
        }
    }
}

/// Apaga todas as copias do MoonPass espalhadas (Downloads, Area de Trabalho, Documentos...),
/// menos a instalada e menos este proprio arquivo (que se apaga ao sair, se for um MoonPass velho).
pub fn delete_old_copies(extra: &[PathBuf]) -> usize {
    let me = std::env::current_exe().unwrap_or_default();
    let keep = installed_exe();
    let mut found = extra.to_vec();
    // A pasta do usuario inteira (Downloads, Area de Trabalho, Documentos, OneDrive, AppData\Temp...)
    // e a raiz dos outros discos (D:, E:...), onde tem gente que guarda downloads.
    find_old_copies(&home(), 10, &mut found);
    for letter in b'D'..=b'Z' {
        let root = PathBuf::from(format!("{}:\\", letter as char));
        if root.is_dir() {
            find_old_copies(&root, 3, &mut found);
        }
    }
    found.sort();
    found.dedup();
    let mut deleted = 0;
    for p in found {
        let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
        if same(&p, &keep) || same(&p, &me) || inside_dev_project(&p) || !is_moonpass_exe(&p) {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            log(format!("copia antiga apagada: {}", p.display()));
            deleted += 1;
        } else {
            log(format!("nao consegui apagar copia antiga: {}", p.display()));
        }
    }
    deleted
}

/// Apaga tudo o que versoes antigas deixaram, menos o .conf (a chave da VPN de cada um):
/// configuracoes velhas, perfil/log antigos da VPN, logs antigos, sobras de atualizacao,
/// atalhos "MoonPass*" que nao sao os da versao instalada e a tarefa auxiliar antiga.
pub fn wipe_old_version_files() {
    let dir = crate::config::app_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            // So o .conf da lua (a chave da VPN de cada um) fica.
            if name == "lua.conf" {
                continue;
            }
            let p = e.path();
            let ok = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            log(format!("sobra de versao antiga apagada: {} ({})", p.display(), if ok.is_ok() { "ok" } else { "falhou" }));
        }
    }
    // Sobras de atualizacao na pasta instalada.
    for f in ["MoonPass.old.exe", "MoonPass.new.exe"] {
        let _ = std::fs::remove_file(install_dir().join(f));
    }
    // Atalhos antigos (ex.: "MoonPass (1).lnk", ou apontando pra uma copia em Downloads).
    let start_menu = start_menu_lnk().parent().map(|p| p.to_path_buf()).unwrap_or_default();
    for d in [desktop_dir(), home().join("Desktop"), start_menu] {
        if let Ok(entries) = std::fs::read_dir(&d) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_lowercase();
                if name.starts_with("moonpass") && name.ends_with(".lnk") && !name.contains("admin") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    // Tarefa auxiliar que versoes antigas usavam pra abrir o Discord.
    let _ = Command::new("schtasks").args(["/Delete", "/F", "/TN", "MoonPassAbrirDiscord"]).creation_flags(NO_WINDOW).output();
}

/// Se este arquivo e um MoonPass solto (o Setup ou um MoonPass.exe velho), apaga ele depois que o processo sair.
fn delete_self_later() {
    let me = std::env::current_exe().unwrap_or_default();
    if inside_dev_project(&me) || running_installed() {
        return;
    }
    let cmd = format!("ping -n 4 127.0.0.1 >nul & del /f /q \"{}\"", me.display());
    let _ = Command::new("cmd").args(["/c", &cmd]).creation_flags(NO_WINDOW).spawn();
}

/// Instala (ou atualiza a instalacao) e abre a versao instalada. `silent`: sem perguntar (vindo
/// da atualizacao automatica de uma copia solta).
pub fn install(silent: bool, old_task_exe: Option<PathBuf>) -> Result<PathBuf, String> {
    let version = crate::updater::current_version();
    if !silent
        && !message(
            &format!(
                "Instalar o MoonPass {version}?\n\nVai ficar em {}, com atalho no Menu Iniciar e na Area de Trabalho, abrindo junto com o Windows.\n\nAs copias antigas do MoonPass (Downloads, Area de Trabalho...) serao apagadas.",
                install_dir().display()
            ),
            true,
        )
    {
        return Err("cancelado".into());
    }
    log(format!("instalando MoonPass {version} em {}", install_dir().display()));
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(install_dir()).map_err(|e| format!("nao consegui criar a pasta: {e}"))?;
    let target = installed_exe();
    // Se a versao instalada estiver em uso (foi fechada antes), o rename libera o nome.
    if target.exists() {
        let old = target.with_file_name("MoonPass.old.exe");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&target, &old);
    }
    std::fs::copy(&me, &target).map_err(|e| format!("nao consegui copiar o MoonPass: {e}"))?;

    // Primeiro apaga tudo o que versoes antigas deixaram; depois cria tudo de novo.
    wipe_old_version_files();
    finish_install(true);
    let mut extra = Vec::new();
    if let Some(p) = old_task_exe {
        extra.push(p);
    }
    let n = delete_old_copies(&extra);
    log(format!("{n} copia(s) antiga(s) apagada(s)"));
    delete_self_later();
    Ok(target)
}

/// Cria (ou refaz) o que a versao instalada precisa: "Iniciar com o Windows" (se `autostart`),
/// atalhos e a entrada em "Aplicativos instalados" com a versao atual.
pub fn finish_install(autostart: bool) {
    let version = crate::updater::current_version();
    let target = installed_exe();
    if autostart {
        let _ = Command::new("schtasks")
            .args(["/Create", "/F", "/TN", "MoonPass", "/TR", &format!("\"{}\"", target.display()), "/SC", "ONLOGON", "/RL", "HIGHEST"])
            .creation_flags(NO_WINDOW)
            .output();
    }
    shortcut(&start_menu_lnk(), &target);
    shortcut(&desktop_dir().join("MoonPass.lnk"), &target);
    reg_add("DisplayName", "REG_SZ", "MoonPass");
    reg_add("DisplayVersion", "REG_SZ", version);
    reg_add("Publisher", "REG_SZ", "srmoon");
    reg_add("DisplayIcon", "REG_SZ", &target.display().to_string());
    reg_add("InstallLocation", "REG_SZ", &install_dir().display().to_string());
    reg_add("UninstallString", "REG_SZ", &format!("\"{}\" --uninstall", target.display()));
    reg_add("URLInfoAbout", "REG_SZ", "https://github.com/srmooon/MoonPass");
    reg_add("NoModify", "REG_DWORD", "1");
    reg_add("NoRepair", "REG_DWORD", "1");
}

/// Remove o MoonPass: tarefa, atalhos, registro e a pasta instalada. Mantem %APPDATA%\MoonPass
/// (o .conf) se o usuario quiser reinstalar.
pub fn uninstall() {
    if !message("Desinstalar o MoonPass?\n\nA lua desliga e o MoonPass sai do computador.", true) {
        return;
    }
    let _ = Command::new("schtasks").args(["/Delete", "/F", "/TN", "MoonPass"]).creation_flags(NO_WINDOW).output();
    let _ = std::fs::remove_file(start_menu_lnk());
    let _ = std::fs::remove_file(desktop_dir().join("MoonPass.lnk"));
    let _ = Command::new("reg").args(["delete", UNINSTALL_KEY, "/f"]).creation_flags(NO_WINDOW).output();
    let keep_conf = message(
        "Guardar o seu arquivo .conf para reinstalar depois?\n\nSim: guarda (nao precisa escolher de novo).\nNao: apaga tudo do MoonPass.",
        true,
    );
    if !keep_conf {
        let _ = std::fs::remove_dir_all(crate::config::app_dir());
    }
    let cmd = format!("ping -n 4 127.0.0.1 >nul & rmdir /s /q \"{}\"", install_dir().display());
    let _ = Command::new("cmd").args(["/c", &cmd]).creation_flags(NO_WINDOW).spawn();
    message("MoonPass desinstalado. Valeu! 🌙", false);
}
