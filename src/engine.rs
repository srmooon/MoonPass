// O "cerebro" do MoonPass: liga a lua (VPN so pro Discord), espera a call/live conectar
// e desliga sozinho. Roda numa thread propria; a bandeja so manda comandos e mostra o estado.
use crate::config::{conf_path, log, Settings};
use crate::discord;
use crate::icons::MoonColor;
use crate::net;
use crate::tunnel::{self, Tunnel};
use std::collections::HashSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

pub enum Cmd {
    /// Ligar a lua e preparar o Discord.
    Enter,
    /// Desligar agora.
    Off,
    /// Configuracoes mudaram.
    Settings(Settings),
    Quit,
}

#[derive(Clone)]
pub struct Status {
    pub color: MoonColor,
    /// Linha curta para o tooltip/menu.
    pub text: String,
    /// Notificacao a mostrar (titulo, corpo), se houver.
    pub toast: Option<(String, String)>,
    pub tunnel_on: bool,
}

enum Phase {
    Off,
    /// VPN ligada, Discord no tunel, esperando entrar na call.
    Ready { since: Instant },
    /// Na call (voz conectada), esperando a live.
    InCall { since: Instant },
    /// Live conectada; contando os segundos ate desligar.
    Streaming { since: Instant },
}

pub struct Engine<F: Fn(Status)> {
    rx: Receiver<Cmd>,
    notify: F,
    settings: Settings,
    tunnel: Tunnel,
    phase: Phase,
    /// Sockets UDP do Discord que ja existiam antes da call (nao sao voz nem live).
    baseline: HashSet<String>,
    last_log: String,
}

impl<F: Fn(Status)> Engine<F> {
    pub fn new(rx: Receiver<Cmd>, settings: Settings, notify: F) -> Self {
        Engine { rx, notify, settings, tunnel: Tunnel::new(), phase: Phase::Off, baseline: HashSet::new(), last_log: String::new() }
    }

    fn send(&self, color: MoonColor, text: &str, toast: Option<(&str, &str)>) {
        (self.notify)(Status {
            color,
            text: text.to_string(),
            toast: toast.map(|(a, b)| (a.to_string(), b.to_string())),
            tunnel_on: matches!(self.phase, Phase::Ready { .. } | Phase::InCall { .. } | Phase::Streaming { .. }),
        });
    }

    fn fail(&mut self, msg: &str) {
        log(format!("erro: {msg}"));
        self.tunnel.stop();
        self.phase = Phase::Off;
        self.send(MoonColor::Error, "Deu ruim — veja a notificacao", Some(("MoonPass: nao deu", msg)));
    }

    pub fn run(mut self) {
        self.send(MoonColor::Off, "Lua desligada", None);
        loop {
            match self.rx.recv_timeout(Duration::from_millis(700)) {
                Ok(Cmd::Enter) => self.enter(),
                Ok(Cmd::Off) => {
                    let was_on = !matches!(self.phase, Phase::Off);
                    self.turn_off();
                    if was_on {
                        self.send(MoonColor::Off, "Lua desligada", Some(("MoonPass", "Lua desligada. Discord na internet normal.")));
                    }
                }
                Ok(Cmd::Settings(s)) => self.settings = s,
                Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => {
                    self.turn_off();
                    return;
                }
                Err(RecvTimeoutError::Timeout) => self.tick(),
            }
        }
    }

    fn turn_off(&mut self) {
        self.tunnel.stop();
        self.phase = Phase::Off;
    }

    fn enter(&mut self) {
        if !conf_path().exists() {
            self.fail("Escolha o arquivo .conf no menu do MoonPass primeiro (Escolher .conf...).");
            return;
        }
        if !matches!(self.phase, Phase::Off) {
            // Ja ligado: so reforca a reconexao do Discord pela lua.
            self.reconnect_through_tunnel(true);
            return;
        }
        self.send(MoonColor::On, "Preparando a lua...", None);
        let exe = match tunnel::find_wiresock() {
            Some(e) => e,
            None => {
                self.send(MoonColor::On, "Instalando o WireSock (so na primeira vez)...", Some(("MoonPass", "Instalando o WireSock, so na primeira vez. Leva uns segundos...")));
                match tunnel::install_wiresock() {
                    Ok(e) => e,
                    Err(e) => return self.fail(&e),
                }
            }
        };
        let procs = discord::processes();
        let in_call_now = !procs.all.is_empty() && self.voice_sockets_hint(&procs);
        if let Err(e) = tunnel::write_profile(&discord::tunnel_apps()) {
            return self.fail(&e);
        }
        // Discord aberto e fora de call: reinicia dentro da lua (o jeito mais garantido de a
        // conexao principal dele ja nascer pelo Chile). Em call: nao derruba a call, so
        // reconecta as conexoes dele pela lua.
        let restart = !procs.all.is_empty() && !in_call_now;
        if restart {
            self.send(MoonColor::On, "Reabrindo o Discord pela lua...", None);
            discord::kill();
        }
        if let Err(e) = self.tunnel.start(&exe) {
            if restart {
                discord::launch_unelevated();
            }
            return self.fail(&e);
        }
        self.phase = Phase::Ready { since: Instant::now() };
        if procs.all.is_empty() || restart {
            discord::launch_unelevated();
            self.wait_discord_settled();
        } else {
            self.reconnect_through_tunnel(false);
        }
        self.baseline = discord::processes().media.iter().copied().collect::<HashSet<u32>>().pipe(|m| net::udp_sockets(&m));
        if in_call_now {
            // Ja estava em call: a voz ja esta no baseline, entao qualquer socket novo e a live.
            self.phase = Phase::InCall { since: Instant::now() };
        }
        log(format!("pronto; sockets UDP iniciais do Discord: {}", self.baseline.len()));
        self.send(
            MoonColor::On,
            "Lua ligada — entre na call e abra/assista a live",
            Some(("MoonPass 🌙 lua ligada", "Pronto! Entre na call e transmita ou assista a tela. Eu desligo a VPN sozinho quando a live conectar.")),
        );
    }

    /// Heuristica: o Discord ja esta em call? (tem socket UDP nas threads de midia alem do QUIC)
    fn voice_sockets_hint(&self, procs: &discord::DiscordProcs) -> bool {
        // Sem baseline confiavel aqui; o Discord parado em call tem a voz em UDP nos processos de midia.
        // Fora de call o renderer pode ter alguns sockets ociosos, entao so contamos como call se houver
        // trafego de voz: aproximamos por "mais de 3 sockets", calibrado no Windows 11 com o Discord estavel.
        net::udp_sockets(&procs.media).len() > 3
    }

    fn wait_discord_settled(&mut self) {
        // Espera o Discord abrir e logar (as conexoes TCP aparecerem e estabilizarem).
        let start = Instant::now();
        let mut stable_since: Option<Instant> = None;
        let mut last = 0usize;
        while start.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(500));
            let procs = discord::processes();
            if procs.all.is_empty() {
                continue;
            }
            let t = net::tcp_summary(&procs.all);
            let n = t.v4_established + t.v6_established;
            if n > 0 && n == last {
                if stable_since.map(|s| s.elapsed() > Duration::from_secs(4)).unwrap_or(false) {
                    break;
                }
                stable_since.get_or_insert(Instant::now());
            } else {
                stable_since = None;
            }
            last = n;
        }
        log(format!("Discord aberto em {:.1}s", start.elapsed().as_secs_f32()));
    }

    /// Fecha as conexoes TCP do Discord para ele reconectar ja pela lua (sem fechar o app).
    fn reconnect_through_tunnel(&mut self, announce: bool) {
        let procs = discord::processes();
        let killed = net::kill_tcp_v4(&procs.all);
        let t = net::tcp_summary(&procs.all);
        log(format!("reconexao pela lua: {killed} conexoes IPv4 fechadas; {} IPv6 abertas", t.v6_established));
        if announce {
            self.send(MoonColor::On, "Lua ligada — reconectando o Discord", Some(("MoonPass 🌙", "Reconectei o Discord pela lua. Pode abrir/assistir a live.")));
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        match self.phase {
            Phase::Off => {}
            Phase::Ready { since } | Phase::InCall { since } | Phase::Streaming { since } => {
                if !self.tunnel.is_up() {
                    return self.fail("O WireSock parou sozinho. Tente ligar de novo.");
                }
                let procs = discord::processes();
                if procs.all.is_empty() {
                    if since.elapsed() > Duration::from_secs(90) {
                        self.turn_off();
                        self.send(MoonColor::Off, "Lua desligada (Discord fechado)", Some(("MoonPass", "O Discord fechou, entao desliguei a lua.")));
                    }
                    return;
                }
                let current = net::udp_sockets(&procs.media);
                let new: Vec<&String> = current.difference(&self.baseline).collect();
                // Sockets que sumiram do baseline (ex.: QUIC/renderer reciclado) nao contam.
                let msg = format!("udp: {} atuais, {} novos {:?}", current.len(), new.len(), new);
                if msg != self.last_log {
                    log(&msg);
                    self.last_log = msg;
                }
                match self.phase {
                    Phase::Ready { since } => {
                        if new.len() >= 2 {
                            // Voz e live de uma vez (entrou ja assistindo/transmitindo).
                            self.phase = Phase::Streaming { since: now };
                        } else if new.len() == 1 {
                            self.phase = Phase::InCall { since: now };
                            self.send(MoonColor::On, "Na call pela lua — abra ou assista a live", None);
                        } else if since.elapsed() > Duration::from_secs(self.settings.idle_timeout_min * 60) {
                            self.turn_off();
                            self.send(MoonColor::Off, "Lua desligada (ninguem entrou em call)", Some(("MoonPass", "Ninguem entrou em call, entao desliguei a lua.")));
                        }
                    }
                    Phase::InCall { .. } => {
                        let voice_in_baseline = self.baseline_has_voice();
                        let needed = if voice_in_baseline { 1 } else { 2 };
                        if new.is_empty() && !voice_in_baseline {
                            // Saiu da call antes da live.
                            self.phase = Phase::Ready { since: now };
                            self.send(MoonColor::On, "Lua ligada — entre na call e abra/assista a live", None);
                        } else if new.len() >= needed {
                            self.phase = Phase::Streaming { since: now };
                            self.send(MoonColor::On, "Live conectando pela lua...", None);
                        }
                    }
                    Phase::Streaming { since } => {
                        if self.settings.keep_on_whole_call {
                            if new.is_empty() {
                                self.turn_off();
                                self.send(MoonColor::Off, "Lua desligada (saiu da call)", Some(("MoonPass", "Voce saiu da call, desliguei a lua.")));
                            }
                        } else if since.elapsed() >= Duration::from_secs(self.settings.stream_settle_secs) {
                            self.tunnel.stop();
                            self.phase = Phase::Off;
                            log("live conectada; lua desligada, Discord na rede direta");
                            self.send(
                                MoonColor::Passed,
                                "Live liberada ✓ — Discord na internet normal",
                                Some(("MoonPass ✓ live liberada", "A live conectou e eu desliguei a lua. Sua call segue na internet normal, sem lag.")),
                            );
                        }
                    }
                    Phase::Off => {}
                }
            }
        }
    }

    fn baseline_has_voice(&self) -> bool {
        // Quando o MoonPass foi ligado com a pessoa ja na call, a voz ja esta no baseline.
        self.baseline.len() > 3
    }
}

trait Pipe: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> Pipe for T {}
