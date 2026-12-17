# MoonPass 🌙

**by srmoon** — libera o Go Live (transmitir e assistir tela) do Discord no Brasil passando pela lua.

O MoonPass liga uma VPN WireGuard **só para o Discord** e **só na hora certa**: você liga a lua antes de
entrar na call, o Discord reconecta por um servidor fora do Brasil, a live é liberada e, assim que ela
conecta, o MoonPass desliga a VPN sozinho. A call continua na sua internet normal, sem lag.

- Fica na bandeja do Windows, perto do relógio (uma lua que muda de cor).
- Leve: escrito em Rust, sem navegador embutido (~2 MB, poucos MB de RAM).
- O resto do computador (navegador, jogos) nunca passa pela VPN.

## Instalar

Baixe o **`MoonPass-Setup.exe`** da [última release](https://github.com/srmooon/MoonPass/releases/latest) e abra. Ele instala em
`C:\Program Files\MoonPass`, cria atalhos, abre junto com o Windows, aparece em "Aplicativos instalados"
(com desinstalar) e **apaga tudo das versões antigas**: todos os `MoonPass.exe` velhos (em qualquer pasta do usuário,
inclusive temporárias, e na raiz dos outros discos), atalhos antigos e configurações/logs antigos em
`%APPDATA%\MoonPass`. Só o `.conf` (a chave da VPN) fica. Só apaga `.exe` que são mesmo o MoonPass
(confere a identificação dentro do arquivo). Ao atualizar sozinho, faz a mesma limpeza.

## Como funciona

1. **Ligar a lua** (menu da bandeja ou atalho): o MoonPass sobe o túnel WireGuard com filtro por
   aplicativo (WireSock) valendo só para o `Discord.exe` e o `Update.exe`, e reabre o Discord já dentro
   do túnel. Se você já estiver em call, ele só reconecta as conexões do Discord pelo túnel, sem tirar
   você da call.
2. Você entra na call e transmite ou assiste a tela. O Discord vê um IP de fora do Brasil e libera.
3. O MoonPass acompanha as conexões de mídia do Discord (a voz abre uma, cada live abre outra). Quando a
   live conecta e fica estável por alguns segundos, ele desliga o túnel.

Quando a lua liga, ela fica **pelo menos 20 segundos ligada sem ler o log do Discord**: o Ctrl+R faz o
Discord reconectar a call e as telas que já estavam abertas, e isso aparecia no log como "live nova",
desligando a lua cedo demais. Depois dos 20 segundos ela espera **10 segundos sem nenhuma tela nova**
antes de desligar (dá pra abrir várias telas seguidas), e religa sozinha se uma live conectar sem
passar pela lua.

**Atualização automática:** ao abrir e a cada 1 hora o MoonPass confere a release mais nova deste
repositório e **se atualiza sozinho**, sem clique, quando a lua está desligada (nunca no meio da call):
baixa o `MoonPass.exe`, confere o SHA-256 informado pelo GitHub e se reabre. Ao abrir, também apaga
cópias soltas que tenham sobrado (inclusive o `MoonPass-Setup.exe`).

Opções no menu: **Escolher arquivo .conf**, **Iniciar com o Windows** e a pasta de logs.

## O que precisa

- Windows 10/11 64 bits.
- Um arquivo `.conf` WireGuard de um servidor **fora do Brasil**. Cada pessoa usa o seu próprio `.conf`.
  O servidor precisa redirecionar o DNS do túnel para um resolvedor público (o DNS do provedor brasileiro
  não responde consultas vindas de fora e o Discord fica carregando).
- Na primeira vez o MoonPass baixa o **WireSock Secure Connect** do site oficial (wiresock.net), confere o
  SHA-256 do instalador e instala em silêncio. É ele que faz o filtro por aplicativo.
- Roda como administrador (o túnel e a reconexão do Discord precisam disso). Com "Iniciar com o Windows"
  ele abre pelo Agendador de Tarefas, sem aviso a cada boot.

## Compilar

```powershell
cargo build --release
```

O executável sai em `target\release\moonpass.exe`. Configurações e logs ficam em `%APPDATA%\MoonPass`.

## Avisos

- Usar VPN para contornar a restrição pode violar os Termos de Serviço do Discord. Use por sua conta.
- O comportamento depende de como o Discord checa a região hoje e pode mudar a qualquer momento.
- O `.conf` é a chave da sua VPN: não compartilhe.

Inspirado na pesquisa do projeto [GoLiveBypass](https://github.com/bezumiya/GoLiveBypass), que descobriu
como o bloqueio funciona. O MoonPass é uma implementação própria, do zero.

## Licença

**Todos os direitos reservados.** O código está público só para leitura: não é permitido copiar,
modificar, reutilizar em outros projetos, redistribuir nem usar sem autorização de srmoon.
Veja o arquivo [LICENSE](LICENSE).
