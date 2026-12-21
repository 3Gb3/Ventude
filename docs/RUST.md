# Ventude em Rust: análise e plano

Estado (17/12/2026): **fases 0 e 1 prontas, fase 2 avançada, fase 4 começada**. O explorador de arquivos em Rust já é usado pelo Ventude em Python e tem menus e confirmações próprios; o núcleo e os limites das IAs estão sendo portados; a ilha em Rust existe como **prévia** (ver "Ilha em Rust"). A versão em Python continua sendo a que você usa.

| Pasta (`rust/`) | O que tem | Testes |
|---|---|---|
| `crates/ventude-core` | pastas de dados, `ventude.db` (mesmo esquema), **configurações tipadas** (todos os campos do `Settings` do Python, mesmos padrões e limites), **catálogo de apps** (categorias, sementes do Iniciar, itens do sistema), segredos (DPAPI), formatação pt-BR, calculadora, pontuação da busca, cofre da pasta privativa (Argon2id + AES-256-GCM) | 20 |
| `crates/ventude-win` | COM/STA, ícones e miniaturas reais, menu de contexto do Windows, `IFileOperation` silencioso com progresso, arrastar para fora (OLE) e soltar (`IDropTarget`), vidro/cantos/ícone da janela, pastas conhecidas, atalhos `.lnk`, área de transferência | 6 |
| `crates/ventude-surface` | plataforma própria do Slint para a ilha: janelas em camadas (`UpdateLayeredWindowIndirect`) com transparência por pixel, clique atravessando o que é transparente, sem roubar o foco, DPI por monitor | 2 |
| `crates/ventude-limits` | HTTP normal + "cara de Chrome" (`wreq`), modelo dos limites, leitura do que se cola do navegador (cURL/PowerShell/cabeçalhos), datas, **Claude** (Claude Code com renovação do login e claude.ai por sessionKey) | 16 |
| `apps/ventude-explorer` | o explorador (Slint) | 6 |
| `apps/ventude` | a ilha (prévia) | — |

Compilar: `rust\dev.ps1 build --release` (põe o CMake e o LLVM do Visual Studio Build Tools no PATH; o resto é `cargo` normal). Requisitos: Rust estável e Build Tools do VS 2022 com C++ (já trazem CMake e clang). **NASM não é necessário**: a BoringSSL do `wreq` compila sem assembly (`rust/build/boringssl-noasm.cmake`).

## Veredito

Dá. Todo recurso de hoje tem um caminho em Rust: o que o Python faz por `ctypes`/WinRT vira chamada direta pelo crate `windows` (da Microsoft, cobre Win32, COM e WinRT). Nenhum recurso precisa ser cortado, mas **três** mudam de natureza (ver "O que não fica igual") e o projeto é grande: ~38 mil linhas de Python, 43 `paintEvent`, 25 animações, 28 janelas sem moldura. Não é uma conversão arquivo por arquivo, é um app novo que reaproveita o mesmo banco e as mesmas regras.

## Números de hoje (medidos nesta máquina, 17/12/2026)

| | Python + PySide6 (2.1.0) | Rust (estimativa, a confirmar no piloto) |
|---|---|---|
| Memória (working set) | 185 MB (103 MB privada) | 30–60 MB |
| Instalado | 92 MB (PyInstaller) | 10–20 MB (um .exe) |
| Explorador (medido) | — | janela em 334 ms; 38–65 MB (13–19 MB privada) em pastas comuns, 61 MB (26 MB privada) no System32; .exe de 15 MB |
| Ilha (medido, prévia) | — | 37 MB (5 MB privada), fechada ou aberta; .exe de 21 MB |
| Abertura | interpretador + Qt | quase instantânea |
| Varredura da busca | ~4 s, 1 thread | paralela (todas as threads) |

## Pilha proposta

- **Interface: Slint** (linguagem declarativa `.slint`, renderização por software: com OpenGL o explorador gastava 255 MB, com o renderizador de software 42 MB e o mesmo visual; animações e transições nativas, janelas sem moldura/transparentes, várias janelas, arrastar e soltar dentro do app e de outros apps). Acesso ao `HWND` pela janela winit para aplicar vidro (acrylic/mica), cantos do Windows 11, `WS_EX_TOOLWINDOW`/`NOACTIVATE` e miniaturas do DWM.
  - A ilha não usa a winit: roda numa plataforma própria (`ventude-surface`) em que o Slint desenha direto num bitmap de 32 bits entregue ao Windows como janela em camadas. É o que dá a transparência de verdade em volta da pílula, o clique passando para o que está atrás e a janela que nunca rouba o foco. Os ícones SVG pedem o recurso `svg` do `i-slint-core` ligado à mão (o Slint só o liga pela winit).
  - Descartados: **egui** (modo imediato, redesenha sempre, fraco para animação refinada), **Tauri** (WebView2 pesa tanto quanto o Qt; anula o "mais leve"), **iced** (multijanela e transparência menos maduros), **Win32 + Direct2D puro** (o mais leve de todos, mas seria escrever um toolkit inteiro).
  - Licença: o Slint é GPLv3, royalty-free ou comercial. A royalty-free serve para app de desktop, com exigência de atribuição (conferir os termos ao começar; o código do Ventude continua MIT).
- **Windows**: `windows` (Win32, COM, WinRT: mídia, OCR, notificações, DWM, Core Audio, Shell).
- **Dados**: `rusqlite` (SQLite embutido) com **o mesmo `ventude.db`** e o mesmo esquema; DPAPI pelo `windows`. Quem atualizar não perde ajustes, atalhos, agenda nem segredos.
- **Rede**: só o `wreq`, com dois clientes: um normal (APIs da Anthropic, GitHub...) e um com emulação do Chrome 137 (TLS/HTTP2/JA3/JA4) no lugar do `curl_cffi` para claude.ai, chatgpt.com, grok.com e cursor.com. Versão fixa (`=6.0.0-rc.31`) porque o 6 ainda é pré-lançamento.
- **Assíncrono**: `tokio` (substitui o pool `ventude-*` e o loop asyncio da mídia); threads dedicadas continuam onde o COM exige (ícones em STA, áudio, hook de teclado).
- **Outros**: `serde`/`serde_json`, `feed-rs` (RSS/Atom), `nvml-wrapper` (GPU NVIDIA), `notify` (vigiar pastas), `jwalk`/`ignore` (varredura paralela), `tiny-skia` (desenhos especiais), `tracing` (logs), `tray-icon` + `muda` (bandeja).

## Mapa: o que vira o quê

| Hoje (Python) | Em Rust | Risco |
|---|---|---|
| `core/store.py`, `config.py`, migrações | `rusqlite`, mesmo esquema | baixo |
| `core/secrets.py` (DPAPI) | `CryptProtectData` via `windows` | baixo |
| `core/net.py` (urllib + curl_cffi) | `wreq` (feito: `ventude-limits/net.rs`) | baixo (conferido) |
| `limits/*` (Claude, Codex, Cursor, Copilot, Grok, Antigravity) | mesmas regras; testes portados com os mesmos exemplos (Claude feito) | baixo |
| `services/indexer.py` + pontuação da busca | varredura paralela + vigia de pastas | baixo (ganho grande) |
| `media.py`, `ocr.py`, `winnotify.py` (WinRT) | `windows::Media::Control`, `Media::Ocr`, `UI::Notifications::Management` | baixo |
| `audio.py` (Core Audio + `IPolicyConfig`) | `windows`; `IPolicyConfig` (não documentada) declarada à mão | baixo |
| `taskbar.py`, `system.py` (hook `WH_KEYBOARD_LL`, área útil) | `windows`, mesma lógica de restauração | médio (testar muito) |
| `hardware.py` (PDH, NVML, `GetIfTable2`, ICMP) | `windows` + `nvml-wrapper` | baixo |
| `dwm.py` (prévias ao vivo, vidro, cantos) | `windows` sobre o `HWND` do Slint | médio |
| `shellicons.py` (`IShellItemImageFactory`) | `windows`, thread STA | baixo |
| `qr.py`, `calc.py`, `sites.py`, `lyrics.py`, `weather.py`, `market.py`, `news.py` | port direto (QR pelo crate `qrcode` ou o gerador próprio) | baixo |
| `ui/` (ilha, Doca, Lançador, Controles, abas, bloqueio, cortina, buraco negro) | componentes `.slint` + lógica em Rust | **médio/alto** (volume de trabalho) |
| 200 testes `pytest` | `cargo test` (serviços) + backend de teste do Slint (interface) | médio |
| PyInstaller + Inno Setup | um .exe + o mesmo Inno Setup | baixo |

## O que não fica igual (aviso antes de implementar)

1. **Arrastar para fora** (da Estante/Doca/ilha para o Explorer, navegador, Discord): **resolvido** no explorador com o `SHDoDragDrop` do OLE numa thread STA (`ventude-win/dragdrop.rs`); serve igual para a ilha.
2. **Soltar coisas de outros apps**: **resolvido** com um `IDropTarget` próprio no lugar do da winit (arquivos movidos/copiados conferidos na tela). Imagem, link e texto do navegador usam o mesmo caminho quando a ilha chegar.
3. **Limites das IAs sem WebView2**: **confirmado que dá**. O `wreq` com cara de Chrome 137 chega ao claude.ai, chatgpt.com e grok.com recebendo as respostas JSON deles (não o desafio do Cloudflare). Fica um aviso: se um dia o Cloudflare passar a barrar mesmo assim, o caminho é o mesmo de hoje no Python, colar o "Copiar como cURL" (com o `cf_clearance`) em Ajustes. As IAs por login local (Claude Code, Codex, Cursor, Copilot, Antigravity) não dependem disso.

4. **Menus e confirmações próprios no explorador**: feitos (ver "Explorador de arquivos"), mas três telas **continuam sendo do Windows**: o "Mais opções do Windows" (é o menu clássico, onde ficam 7-Zip, VS Code etc.; abrir isso desenhado por nós perderia essas extensões), o pedido de permissão de administrador (UAC, protegido pelo sistema) e o seletor de pasta do "Salvar uma cópia em..." da pasta privativa.

Além disso, os efeitos desenhados à mão (buraco negro, cortina, cascata do Iniciar, anéis) serão **refeitos**, não copiados: o resultado deve ficar igual ou melhor, mas não idêntico pixel a pixel. As prévias do DWM continuam exigindo janela opaca, como hoje.

## Explorador de arquivos

**Feito e conferido na tela**: lista e grade com miniaturas reais, seleção (clique, setas, Shift) com totais na barra de status, renomear no lugar (F2, só o nome selecionado), painel de prévia (imagem com dimensões, texto), nova pasta, filtro instantâneo (Ctrl+F) e busca recursiva (Enter), abas com Início (Acesso rápido, discos com espaço livre, Recentes), arrastar e soltar entre pastas e com outros programas, atualização ao vivo da pasta, ícone próprio (pasta com o tornado do Ventude, no .exe e na barra de tarefas).

**Menus e confirmações próprios** (no lugar dos do Windows):

- Botão direito em arquivo, pasta, fundo da pasta, lateral, discos e Lixeira abre o menu do Ventude: barra de ícones no topo (recortar, copiar, colar, renomear, excluir), linhas com ícone e atalho, submenus (Exibir, Ordenar), itens perigosos em vermelho. Teclado: setas, Enter, Esc, ← volta do submenu.
- "Mais opções do Windows" no fim abre o menu clássico (com 7-Zip, VS Code etc.); **Shift + botão direito** vai direto para ele.
- Confirmações próprias: mandar para a Lixeira (com "Não perguntar de novo"), excluir de vez (Shift + Del), esvaziar a Lixeira, conflito ao colar/soltar (Pular, Manter os dois, Substituir), tentar de novo como administrador quando o Windows nega, e avisos de falha listando os itens.
- Copiar, mover e excluir rodam pelo `IFileOperation` sem as janelas do Windows, com barra de progresso e Cancelar no próprio explorador.

**Pasta privativa** (lateral, acima da Lixeira): arquivos guardados cifrados, que só abrem com senha.

- Na primeira vez pede uma senha nova (6 ou mais caracteres, repetida); depois, a senha a cada abertura. Tranca de novo no botão Bloquear, depois de 5 minutos sem mexer nela e ao fechar a janela. Dá para trocar a senha (botão direito > Trocar a senha); os arquivos não são cifrados de novo, só a chave.
- Guardar: arrastar para dentro, Adicionar, Ctrl+V de arquivos copiados ou "Guardar na pasta privativa" no menu de qualquer arquivo/pasta. Pastas entram inteiras. Ao terminar, pergunta se apaga os originais (excluídos de vez, não vão para a Lixeira, para não sobrar cópia aberta).
- Dentro: subpastas, nova pasta, renomear (F2), excluir (com confirmação, de vez), filtro, prévia de texto. Botão direito: Restaurar (volta para a pasta de origem ou Downloads e sai da pasta privativa) e Salvar uma cópia em...
- Abrir um arquivo cria uma cópia decifrada em `%TEMP%\Ventude\privado-<processo>`, apagada ao bloquear/fechar (e, se a janela cair, na próxima vez que o explorador abrir).
- Disco: `%APPDATA%\Ventude\privado` com `cofre.json` (parâmetros do Argon2id e a chave mestra cifrada pela senha), `indice.bin` (nomes, pastas e datas, cifrado) e `dados\<id aleatório>` (conteúdo em blocos de 1 MiB, AES-256-GCM). Nada de nome ou conteúdo fica legível (conferido procurando o texto dos arquivos de teste no cofre).
- Limites: **senha esquecida não tem recuperação**; sem miniaturas nem prévia de imagem lá dentro (só ícone do tipo e prévia de texto); não dá para arrastar para fora nem copiar/recortar (use Restaurar ou Salvar uma cópia); o app que abrir a cópia temporária pode guardar o nome dela nos recentes dele; em SSD, apagar o original não garante que os bytes antigos sumam do disco.

**Ligado ao Ventude em Python**: "Mostrar na pasta" (Lançador, busca, Doca) e abrir pastas usam o explorador do Ventude quando o `ventude-explorer.exe` existe; Ajustes > Ventude Shell > "Explorador do Ventude" desliga. Sem o .exe, tudo continua no Explorer do Windows.

**Ainda não**: prévia de PDF e de vídeo, busca pelo índice do Ventude (filtros `img:`, `doc:`), Projetos com branch do git, Estante, Win + E. Abaixo, a proposta original completa.

### Proposta original

Começar por ele em Rust serve de **piloto da pilha**: testa justamente o que é arriscado na migração (lista com 100 mil itens, ícones reais, arrastar e soltar, menu de contexto, vidro) sem mexer no Ventude que já funciona.

- **Janela**: vidro e cantos do Windows 11, abas, barra de endereço em migalhas (clicável e editável), voltar/avançar/acima, painel lateral com Início, Fixados, Recentes, Discos (com barra de espaço), Projetos (pastas com `.git`, com o branch) e Estante.
- **Lista**: virtualizada, Detalhes/Grade/Ícones grandes, ordenar e agrupar, ícones e miniaturas reais (`IShellItemImageFactory`) carregados em segundo plano, atualização ao vivo (`ReadDirectoryChangesW`).
- **Busca**: filtro instantâneo na pasta + busca no PC inteiro pelo mesmo índice do Ventude (filtros `img:`, `doc:`...).
- **Operações**: `IFileOperation` (Lixeira, desfazer do Windows, progresso e conflitos nativos), renomear no lugar, novo arquivo/pasta, copiar caminho.
- **Menu de contexto real do Windows** (`IContextMenu`, mantém 7-Zip, VS Code etc.) + ações do Ventude: Terminal, editor, Claude Code na pasta, QR do arquivo, mandar para a Estante.
- **Prévia (Espaço)**: imagens, texto/código, PDF (`Windows.Data.Pdf`), miniatura de vídeo/áudio.
- **Integração**: "Mostrar na pasta" e o botão Explorador do Lançador abrem o do Ventude; Win + E opcional (o hook da tecla Windows já existe).
- **Fora da primeira versão**: virar o gerenciador de pastas padrão do sistema (registro), celulares por MTP, FTP/rede avançada.

## Ilha em Rust (prévia)

`rust\target\release\ventude.exe` (compilar com `rust\dev.ps1 build --release -p ventude`). Usa o mesmo `ventude.db` e as mesmas configurações do Python.

- **Já faz**: pílula no topo do monitor escolhido em Ajustes com data e hora; abre ao passar o mouse (com o atraso de Ajustes) ou ao clicar e fecha ao sair (com o atraso de Ajustes), animando tamanho e cantos; abas Início, IAs, Agenda e Tarefas conforme os módulos ligados. Início: saudação com o nome, relógio grande, semana com bolinhas nos dias com compromisso, próximo compromisso, tarefas (marcar/desmarcar grava no banco) e os limites. IAs: limite do Claude com barras e anel, atualizando no intervalo de Ajustes e no botão. Agenda: próximos 14 dias. Acompanha troca de monitor/resolução.
- **Conferido na tela** (fora da tela, sem roubar o foco): pílula, abrir pelo clique, fechar ao sair, as quatro abas, marcar tarefa.
- **Ainda não**: os outros provedores de IA, mídia, clima, notificações, ícone na bandeja (por isso o × no painel fecha a prévia), esconder em tela cheia, reservar a área útil, Doca, Lançador, Controles, Ajustes e o resto do Shell.
- **Não roda junto com o Ventude em Python**: as duas ilhas ficariam uma em cima da outra. Se o Python estiver aberto, a prévia avisa e não abre (`--junto` força).

## Fases

0. **Ferramentas** (feito): rustup + Build Tools do Visual Studio (C++), workspace Cargo em `rust/`, CI no GitHub Actions (`windows-latest`, testes + clippy sem avisos).
1. **Explorador** (feito): piloto da pilha, aberto pelo Ventude em Python.
2. **Núcleo sem interface** (em andamento): feitos store, segredos, rede, calculadora, pontuação da busca, configurações tipadas, catálogo de apps e o limite do Claude. Faltam índice/varredura da busca, os outros 5 provedores de limites, QR, clima/mercado/notícias.
3. **Camada do Windows**: barra/área útil, hook, DWM, áudio, mídia, notificações, OCR, ícones, hardware.
4. **Interface** (começada): ilha (pílula, painel, abas; prévia feita), depois o Shell (Doca, Lançador, Controles), bloqueio, cortina e efeitos.
5. **Troca**: instalador com o .exe novo, atualizador, migração automática; o Python sai quando tudo da lista de recursos estiver conferido.

Até a fase 5, a versão em Python continua sendo a que você usa.
