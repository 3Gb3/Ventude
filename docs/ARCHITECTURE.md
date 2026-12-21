# Arquitetura

O Ventude é um workspace Cargo em [`rust/`](../rust) com dois executáveis e cinco bibliotecas. A interface é feita em [Slint](https://slint.dev) (arquivos `.slint`, compilados junto com o Rust) com o renderizador por software: nada de OpenGL, WebView2 ou runtime externo.

```
rust/
├── apps/
│   ├── ventude/            Ventude.exe: ilha, Doca, Lançador, Controles, Ajustes, bloqueio e efeitos
│   └── ventude-explorer/   ventude-explorer.exe: o explorador de arquivos
├── crates/
│   ├── ventude-core/       núcleo sem interface (banco, ajustes, busca, segredos, cofre)
│   ├── ventude-win/        tudo o que o Ventude pede ao Windows (Win32, COM, WinRT)
│   ├── ventude-surface/    plataforma do Slint para janelas em camadas (a ilha e companhia)
│   ├── ventude-limits/     limites de uso das 6 IAs
│   └── ventude-services/   serviços on-line: clima, mercado, notícias, letras e atualização
├── build/boringssl-noasm.cmake
└── dev.ps1
```

## Bibliotecas

| Crate | O que tem |
|---|---|
| `ventude-core` | Pastas de dados (`paths`), o banco único `ventude.db` (`store`, SQLite pelo `rusqlite`), ajustes tipados com padrões e limites (`config`), segredos com DPAPI (`secrets`), log rotativo (`logs`), busca universal com apelidos e pontuação (`search`), catálogo do Shell (`apps`), sites conhecidos (`sites`), calculadora (`calc`), timer e Pomodoro (`timer`), Estante (`shelf`), central de notificações (`notices`), datas e tamanhos em pt-BR (`fmt`) e o cofre da pasta privativa (`vault`, Argon2id + AES-256-GCM). |
| `ventude-win` | Áudio (Core Audio e a `IPolicyConfig` para trocar o dispositivo padrão), mídia (GlobalSystemMediaTransportControls), OCR (`Windows.Media.Ocr`), notificações dos outros apps (`UserNotificationListener`), hardware (PDH, NVML, rede, ping), janelas abertas e a barra de tarefas (`taskbar`), tecla Windows e Win + 1..9 por hook de baixo nível (`keys`), tela cheia (`window`), energia (`power`), luz noturna, rádios, privacidade (microfone e câmera em uso), bandeja, ícones e miniaturas reais (`IShellItemImageFactory`), menu de contexto e operações com arquivos (`IFileOperation`), arrastar e soltar por OLE, área de transferência, captura de tela, atalhos `.lnk`, registro e DWM. |
| `ventude-surface` | Plataforma própria do Slint: cada superfície é uma janela em camadas (`UpdateLayeredWindowIndirect`) com transparência por pixel, clique atravessando o que é transparente, sem roubar o foco e com DPI por monitor. O Slint desenha num bitmap de 32 bits que vai direto para o Windows. Também traz o teclado (incluindo emoji fora do BMP) e as janelas comuns que precisam de miniatura ao vivo do DWM. |
| `ventude-limits` | Um módulo por IA (`claude`, `antigravity`, `codex`, `copilot`, `cursor`, `grok`) sobre um modelo comum (`model`: janelas de uso, relatório e erros). `net` tem dois clientes do `wreq`: um normal e um com a cara do Chrome (TLS/HTTP2) para os sites atrás do Cloudflare. `web` entende o que se cola do navegador (cookie, cabeçalhos, "Copiar como cURL" bash/cmd/PowerShell). |
| `ventude-services` | Clima (Open-Meteo), mercado (Yahoo Finance), notícias (RSS/Atom), letras sincronizadas (lrclib.net) e a atualização automática (Releases do GitHub, com conferência do SHA-256 do instalador). Tudo com cache no `ventude.db`. |

## O app (`apps/ventude`)

Uma única thread de interface roda o laço do Slint; o trabalho pesado vai para threads (rede, índice da busca, ícones em STA, áudio, hook de teclado) e volta para a interface por `slint::invoke_from_event_loop`.

| Módulo | Papel |
|---|---|
| `main.rs` | Começo: instância única pelo canal local, log, ajustes, superfícies e o laço. |
| `island.rs` | A ilha: pílula (hora, data, música, clima, métricas, anéis, pontos de privacidade, volume), painel com abas em grupos, Controles, menus, avisos e o relógio interno (`tick`). Os módulos abaixo são filhos dele (`#[path]`). |
| `pages.rs` | Atalhos, Estante, soltar coisas na ilha e o histórico da área de transferência. |
| `limits.rs` | Agenda as consultas das IAs, guarda o último valor e avisa quando algo muda. |
| `launcher.rs`, `command.rs`, `finder.rs` | O Lançador (Menu Iniciar), o motor da busca e o índice em segundo plano (atalhos do Menu Iniciar, apps da Loja, pastas e arquivos). |
| `dock.rs`, `dock_model.rs`, `previews.rs` | A Doca no lugar da barra de tarefas, agrupando janelas por app, prévias ao vivo do DWM e arrastar para reordenar. |
| `center.rs` | Notificações e a página Em segundo plano. |
| `fx.rs`, `hole.rs` | Cortina de energia ("Até logo!" / "Bom dia!"), tela de bloqueio e o "buraco negro" (Windows 3×). |
| `echo.rs` | Eco: o relógio nos monitores secundários. |
| `tools.rs` | Conta-gotas e captura de texto (OCR). |
| `prefs.rs` | A janela de Ajustes. |
| `host.rs`, `ipc.rs` | Janela escondida (atalho global, ícone da bandeja, mudanças de tela) e o canal `\\.\pipe\ventude-<usuário>`. |
| `upgrade.rs` | Procura, baixa, confere e instala a atualização. |

A interface fica em `apps/ventude/ui/` (`island.slint`, `launcher.slint`, `dock.slint`, `settings.slint`, `fx.slint`, `menu.slint`, `preview.slint`, `tools.slint`, `echo.slint`), reunidos em `app.slint`. Cores, fontes e curvas de animação ficam no global `T` (paleta "Brisa"); os ícones SVG e as imagens são embutidos no executável pelo `build.rs`.

## O explorador (`apps/ventude-explorer`)

Janela comum do Slint (winit), com vidro e cantos do Windows 11 pelo DWM. `listing.rs` lê as pastas numa thread, ordena como o Explorer e faz o filtro e a busca; `app.rs` cuida de abas, histórico, seleção, ícones sob demanda, menus próprios, confirmações, arrastar e soltar e da pasta privativa (sobre o `vault` do núcleo). As preferências ficam no mesmo `ventude.db` (`meta`, chave `explorer`).

## Dados

- `%APPDATA%\Ventude\ventude.db`: ajustes (`LAYOUT_VERSION` 9), atalhos, fixados, histórico, agenda, tarefas, Estante, notificações, cache dos serviços e segredos protegidos pelo DPAPI. É o mesmo esquema da 3.0 em Python: quem atualiza não perde nada.
- `%APPDATA%\Ventude\ventude.log`: log rotativo de 1 MB.
- `%APPDATA%\Ventude\privado`: a pasta privativa cifrada.
- `VENTUDE_HOME` e `VENTUDE_USER_HOME` trocam essas pastas (testes e desenvolvimento).

## Shell seguro

Com o Ventude Shell ligado, a Doca esconde a barra de tarefas do Windows e reserva a área útil. Um marcador em disco garante que a barra volta ao desligar o Shell, ao fechar o Ventude, em qualquer pânico e até depois de um fechamento forçado (o próximo início restaura).

## Testes

`cargo test --workspace` roda os testes de cada crate e dos dois apps. Os provedores de limites recebem o HTTP por injeção, então os testes nunca leem logins reais da máquina. Para ver o app na tela sem mexer nos dados reais, use `VENTUDE_HOME`/`VENTUDE_USER_HOME` com pastas de teste.
