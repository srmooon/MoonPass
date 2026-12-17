// O "cerebro" do MoonPass: liga a lua (VPN so pro Discord), espera a call/live conectar
// e desliga sozinho. Roda numa thread propria; a bandeja so manda comandos e mostra o estado.
use crate::config::{conf_path, log, Settings};
use crate::discord;
use crate::discord_log::{LogEvent, LogTail};
use crate::icons::MoonColor;
use crate::net;
use crate::tunnel::{self, Tunnel};
use std::collections::HashSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Segundos que a lua fica ligada sem ler o log depois de ligar (o Ctrl+R reconecta tudo).
const HOLD_SECS: u64 = 20;

pub enum Cmd {
    /// Ligar a lua e preparar o Discord.
    Enter,
    /// Desligar agora.
    Off,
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
    /// Log do proprio Discord (call/live conectando e por qual IP).
    logtail: LogTail,
    /// IP do servidor da lua (como o Discord aparece quando passa por ela).
    exit_ip: Option<String>,
    voice_active: bool,
    voice_ended_at: Option<Instant>,
    last_rearm: Option<Instant>,
    /// Telas que comecaram a conectar e ainda nao conectaram.
    streams_pending: u32,
    /// Ate quando a lua fica ligada sem decidir nada pelo log (logo depois de ligar).
    hold_until: Option<Instant>,
    stream_during_hold: bool,
    last_stream_start: Option<Instant>,
}

impl<F: Fn(Status)> Engine<F> {
    pub fn new(rx: Receiver<Cmd>, settings: Settings, notify: F) -> Self {
        let mut e = Engine {
            rx,
            notify,
            settings,
            tunnel: Tunnel::new(),
            phase: Phase::Off,
            baseline: HashSet::new(),
            last_log: String::new(),
            logtail: LogTail::new(),
            exit_ip: None,
            voice_active: false,
            voice_ended_at: None,
            last_rearm: None,
            streams_pending: 0,
            hold_until: None,
            stream_during_hold: false,
            last_stream_start: None,
        };
        e.refresh_exit_ip();
        e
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
        self.hold_until = None;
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
        self.streams_pending = 0;
        self.hold_until = None;
    }

    fn enter(&mut self) {
        if !conf_path().exists() {
            self.fail("Escolha o arquivo .conf no menu do MoonPass primeiro (Escolher .conf...).");
            return;
        }
        self.refresh_exit_ip();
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
        if let Err(e) = self.tunnel.start(&exe) {
            return self.fail(&e);
        }
        self.phase = Phase::Ready { since: Instant::now() };
        if procs.all.is_empty() {
            discord::launch_unelevated();
            self.wait_discord_settled();
        } else {
            // Discord aberto: derruba as conexoes IPv4 dele e da Ctrl+R, para tudo (inclusive o que
            // estiver em IPv6) reconectar ja pela lua. Sem janela para o Ctrl+R (Discord na bandeja)
            // e fora de call, reabre o Discord inteiro.
            self.reconnect_through_tunnel(false);
            self.send(MoonColor::On, "Recarregando o Discord pela lua (Ctrl+R)...", None);
            if discord::reload() {
                std::thread::sleep(Duration::from_secs(5));
            } else if !in_call_now {
                self.send(MoonColor::On, "Reabrindo o Discord pela lua...", None);
                discord::kill();
                discord::launch_unelevated();
                self.wait_discord_settled();
            }
        }
        self.baseline = discord::processes().media.iter().copied().collect::<HashSet<u32>>().pipe(|m| net::udp_sockets(&m));
        if in_call_now {
            // Ja estava em call: a voz ja esta no baseline, entao qualquer socket novo e a live.
            self.phase = Phase::InCall { since: Instant::now() };
        }
        // Depois do Ctrl+R / reabrir o Discord: 20 s sem decidir pelo log.
        self.start_hold();
        log(format!("pronto; sockets UDP iniciais do Discord: {}", self.baseline.len()));
        self.send(
            MoonColor::On,
            "Lua ligada — entre na call e abra/assista a live",
            Some(("MoonPass 🌙 lua ligada", "Pronto! Entre na call e transmita ou assista a tela. Eu desligo a VPN sozinho quando a live conectar.")),
        );
    }

    /// Heuristica: o Discord ja esta em call? (tem socket UDP nas threads de midia alem do QUIC)
    fn voice_sockets_hint(&self, procs: &discord::DiscordProcs) -> bool {
        // Medido no Windows 11 (Discord 1.0.9274): fora de call o renderer nao tem nenhum socket UDP;
        // a voz abre 1 e cada live (transmitir/assistir) abre mais 1, todos no renderer.
        !net::udp_sockets(&procs.media).is_empty()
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

    /// IP com que o Discord aparece quando passa pela lua (o do servidor no .conf).
    fn refresh_exit_ip(&mut self) {
        let text = std::fs::read_to_string(conf_path()).unwrap_or_default();
        let endpoint = text
            .lines()
            .find(|l| l.trim().to_ascii_lowercase().starts_with("endpoint"))
            .and_then(|l| l.splitn(2, '=').nth(1))
            .map(|s| s.trim().to_string());
        self.exit_ip = endpoint.and_then(|ep| {
            use std::net::ToSocketAddrs;
            ep.to_socket_addrs().ok()?.next().map(|a| a.ip().to_string())
        });
        log(format!("IP da lua: {:?}", self.exit_ip));
    }

    /// A conexao passou pela lua? O Discord classico informa o IP; o novo (phoenix) nao, entao vale
    /// o estado do tunel na hora (ip vazio).
    fn via_moon(&self, ip: &str, tunnel_up: bool) -> bool {
        if ip.is_empty() {
            return tunnel_up;
        }
        self.exit_ip.as_deref().map(|e| e == ip).unwrap_or(true)
    }

    /// Uma live conectou sem passar pela lua (lua desligada, ja na call): religa sozinho para a
    /// proxima tentativa sair pelo Chile.
    fn rearm(&mut self, ip: &str) {
        if self.last_rearm.map(|t| t.elapsed() < Duration::from_secs(10)).unwrap_or(false) {
            return;
        }
        self.last_rearm = Some(Instant::now());
        log(format!("live conectou sem a lua (IP {ip}); religando a lua sozinho"));
        let Some(exe) = tunnel::find_wiresock() else { return };
        if let Err(e) = tunnel::write_profile(&discord::tunnel_apps()) {
            return self.fail(&e);
        }
        if let Err(e) = self.tunnel.start(&exe) {
            return self.fail(&e);
        }
        self.reconnect_through_tunnel(false);
        let procs = discord::processes();
        self.baseline = net::udp_sockets(&procs.media);
        self.phase = Phase::InCall { since: Instant::now() };
        self.start_hold();
        self.send(
            MoonColor::On,
            "Lua religada — feche e abra a live de novo",
            Some(("MoonPass 🌙 religuei a lua", "Essa live saiu sem a lua e pode ficar carregando. Ja religuei: feche a live e abra (ou assista) de novo.")),
        );
    }

    /// Lua acabou de ligar: segura 20 s sem decidir nada pelo log.
    fn holding(&self) -> bool {
        self.hold_until.map(|t| Instant::now() < t).unwrap_or(false)
    }

    fn start_hold(&mut self) {
        self.hold_until = Some(Instant::now() + Duration::from_secs(HOLD_SECS));
        self.stream_during_hold = false;
        self.streams_pending = 0;
        log(format!("lua ligada: segurando {HOLD_SECS} s sem ler o log"));
    }

    fn handle_log(&mut self) {
        let events = self.logtail.poll();
        // Nos primeiros 20 s depois de ligar a lua, o Ctrl+R faz o Discord reconectar a call e as
        // telas que ja estavam abertas; o log mostra isso como "live conectou" e a lua desligaria cedo.
        // Entao so anota se alguma live conectou e decide quando os 20 s acabarem.
        if self.holding() {
            for ev in events {
                log(format!("log do Discord (ignorado, lua segurando): {ev:?}"));
                match ev {
                    LogEvent::StreamConnected(_) => self.stream_during_hold = true,
                    LogEvent::VoiceConnected(_) => {
                        self.voice_active = true;
                        self.voice_ended_at = None;
                    }
                    _ => {}
                }
            }
            return;
        }
        let tunnel_up = self.tunnel.is_up();
        for ev in events {
            log(format!("log do Discord: {ev:?}"));
            let now = Instant::now();
            match ev {
                LogEvent::VoiceConnected(ip) => {
                    self.voice_active = true;
                    self.voice_ended_at = None;
                    if matches!(self.phase, Phase::Ready { .. }) && self.via_moon(&ip, tunnel_up) {
                        self.phase = Phase::InCall { since: now };
                        self.send(MoonColor::On, "Na call pela lua — abra ou assista a live", None);
                    }
                }
                LogEvent::VoiceEnded => {
                    // Pode ser so troca de canal: decide no tick, se a voz nao voltar em alguns segundos.
                    self.voice_active = false;
                    self.voice_ended_at = Some(now);
                }
                LogEvent::StreamConnected(ip) => {
                    self.streams_pending = self.streams_pending.saturating_sub(1);
                    self.on_stream_connected(ip, tunnel_up, now);
                }
                LogEvent::StreamStarting => {
                    self.streams_pending += 1;
                    self.last_stream_start = Some(now);
                    if let Phase::Streaming { .. } = self.phase {
                        self.phase = Phase::Streaming { since: now };
                    }
                }
                LogEvent::StreamEnded => {}
            }
        }
    }

    fn on_stream_connected(&mut self, ip: String, tunnel_up: bool, now: Instant) {
                match self.phase {
                    Phase::Ready { .. } | Phase::InCall { .. } => {
                        if self.via_moon(&ip, tunnel_up) {
                            self.phase = Phase::Streaming { since: now };
                            self.send(MoonColor::On, "Live conectando pela lua...", None);
                        } else {
                            log(format!("live conectou com IP {ip} mesmo com a lua ligada"));
                        }
                    }
                    Phase::Off => {
                        if self.settings.auto_rearm && !self.via_moon(&ip, tunnel_up) && conf_path().exists() {
                            self.rearm(&ip);
                        }
                    }
                    Phase::Streaming { .. } => {
                        // Mais uma tela conectou: segura a lua mais um pouco (gente abre varias de uma vez).
                        self.phase = Phase::Streaming { since: now };
                    }
                }
    }

    /// Ainda tem tela conectando? (limite de 30 s, caso uma tentativa nunca conecte)
    fn streams_still_connecting(&self) -> bool {
        self.streams_pending > 0
            && self.last_stream_start.map(|t| t.elapsed() < Duration::from_secs(30)).unwrap_or(false)
    }

    fn tick(&mut self) {
        self.handle_log();
        let now = Instant::now();
        if self.holding() {
            if !self.tunnel.is_up() {
                return self.fail("O WireSock parou sozinho. Tente ligar de novo.");
            }
            return;
        }
        if self.hold_until.take().is_some() {
            log("fim dos 20 s: voltando a ler o log do Discord");
            if self.stream_during_hold && matches!(self.phase, Phase::Ready { .. } | Phase::InCall { .. }) {
                // Alguma live conectou enquanto segurava: conta os 10 s normais a partir de agora.
                self.phase = Phase::Streaming { since: now };
                self.send(MoonColor::On, "Live conectada pela lua...", None);
            }
        }
        // Saiu da call (a voz acabou e nao voltou em 10 s, entao nao foi troca de canal).
        if let Some(t) = self.voice_ended_at {
            if t.elapsed() > Duration::from_secs(10) {
                self.voice_ended_at = None;
                if !self.voice_active && matches!(self.phase, Phase::InCall { .. } | Phase::Streaming { .. }) {
                    self.turn_off();
                    self.send(MoonColor::Off, "Lua desligada (saiu da call)", Some(("MoonPass", "Voce saiu da call, desliguei a lua.")));
                    return;
                }
            }
        }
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
                let mut new: Vec<&String> = current.difference(&self.baseline).collect();
                new.sort();
                // Sockets que sumiram do baseline (ex.: QUIC/renderer reciclado) nao contam.
                let msg = format!("udp: {} atuais, {} novos {:?}", current.len(), new.len(), new);
                if msg != self.last_log {
                    log(&msg);
                    self.last_log = msg;
                }
                // Com o log do Discord disponivel, ele manda (e preciso). A contagem de sockets e so
                // reserva: ao reconectar o Discord pela lua a voz troca de socket e pareceria uma live.
                let sockets_mode = !self.logtail.available(procs.exes.iter().any(|e| e.to_string_lossy().to_lowercase().contains("phoenix")));
                match self.phase {
                    Phase::Ready { since } if !sockets_mode => {
                        if since.elapsed() > Duration::from_secs(self.settings.idle_timeout_min * 60) {
                            self.turn_off();
                            self.send(MoonColor::Off, "Lua desligada (ninguem entrou em call)", Some(("MoonPass", "Ninguem entrou em call, entao desliguei a lua.")));
                        }
                    }
                    Phase::InCall { .. } if !sockets_mode => {}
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
                            // Com o log, a saida da call vem pelo VoiceEnded.
                            if sockets_mode && new.is_empty() {
                                self.turn_off();
                                self.send(MoonColor::Off, "Lua desligada (saiu da call)", Some(("MoonPass", "Voce saiu da call, desliguei a lua.")));
                            }
                        } else if since.elapsed() >= Duration::from_secs(self.settings.stream_settle_secs) && !self.streams_still_connecting() {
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
        !self.baseline.is_empty()
    }
}

trait Pipe: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> Pipe for T {}
