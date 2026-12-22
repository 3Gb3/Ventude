<div align="center">

<img src="docs/icon.png" alt="Ícone do Ventude: um tornadinho" width="96">

# Ventude

**Uma Dynamic Island e um shell completo para o Windows 10 e 11.**

Seus limites de IA, sua música, seu clima e sua agenda numa pílula discreta no topo da tela,
e uma nova barra de tarefas, Menu Iniciar e Pesquisa embaixo.

[![Última versão](https://img.shields.io/github/v/release/3Gb3/Ventude?label=vers%C3%A3o&color=7c5cff)](https://github.com/3Gb3/Ventude/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/3Gb3/Ventude/total?label=downloads&color=2ea44f)](https://github.com/3Gb3/Ventude/releases)
![Windows 10 | 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078d4?logo=windows)
![Feito em Rust](https://img.shields.io/badge/feito%20em-Rust-b7410e?logo=rust&logoColor=white)
[![Licença MIT](https://img.shields.io/badge/licen%C3%A7a-MIT-informational)](LICENSE)

### [⬇ Baixar o Ventude para Windows](https://github.com/3Gb3/Ventude/releases/latest/download/Ventude-Setup.exe)

<sub>Grátis · instala sem administrador · atualiza sozinho</sub>

<br>

<img src="docs/screens/shell-iniciar.webp" alt="Ventude Shell: Lançador com fixados e recentes, a ilha no topo e a Doca embaixo" width="100%">

</div>

---

## Novo no Ventude 4.0: agora em Rust

O Ventude foi reescrito do zero em **Rust**, com a interface em [Slint](https://slint.dev). Mesma cara da 3.0, mesmos recursos, os mesmos dados, só que muito mais leve:

| | 3.0 (Python + Qt) | 4.0 (Rust) |
|---|---|---|
| Memória com a ilha aberta | 185 MB ou mais | **~85 MB** (19 MB privados) |
| Instalado | ~92 MB (pasta `_internal` do PyInstaller) | **~48 MB** (dois `.exe`, sem pasta de bibliotecas) |
| Abertura | interpretador + Qt | quase instantânea |
| Busca no PC | 1 thread | todas as threads |

- 🦀 **Um executável só**: ilha, Doca, Lançador, Controles, Ajustes, tela de bloqueio e efeitos num único `Ventude.exe`, com ícones e imagens embutidos. Nada de Python, Qt, WebView2 ou Visual C++ Redistributable.
- 🗂️ **Explorador de arquivos próprio** (`ventude-explorer.exe`): abas, miniaturas, prévia, menus e confirmações do Ventude no lugar dos do Windows e uma **pasta privativa** cifrada com senha.
- ✅ **Tudo da 3.0 continua**: visual "Brisa", abas em grupos, Controles em todo lugar, letra sincronizada, pontos de privacidade, Central de Energia, Eco nos outros monitores e os gestos da pílula.
- 🔄 **Atualiza sozinho a partir da 3.0**: quem já usa o Ventude recebe a 4.0 pelo próprio app. Ajustes, atalhos, agenda, tarefas, Estante e segredos continuam onde estavam (`%APPDATA%\Ventude`).

## Por que o Ventude?

Quem usa várias IAs no dia a dia vive abrindo abas só para descobrir quanto ainda sobra do limite. O Ventude junta tudo num lugar só, sempre à vista e sem atrapalhar:

- 🤖 **Limites de 6 IAs em tempo real** — Claude, Gemini (Antigravity), Grok, Codex (ChatGPT), Cursor e GitHub Copilot, com previsão de quando o limite acaba.
- 🏝️ **Dynamic Island no topo** — hora, música, clima, avisos e anéis de uso. Passe o mouse e ela vira um painel completo.
- 🪟 **Ventude Shell** — substitui a barra de tarefas, o Menu Iniciar e a Pesquisa do Windows por uma Doca flutuante e um Lançador rápido.
- 🔒 **Privado por padrão** — lê os limites direto das suas contas. Nada passa por servidores de terceiros e os segredos ficam protegidos pelo próprio Windows.
- ⚡ **Leve e sem configuração** — feito em Rust, detecta as IAs instaladas, abre com o Windows e se atualiza sozinho.

## Instalação

1. Baixe o **[`Ventude-Setup.exe`](https://github.com/3Gb3/Ventude/releases/latest/download/Ventude-Setup.exe)** da [última versão](https://github.com/3Gb3/Ventude/releases/latest).
2. Abra o instalador. Ele não pede administrador, instala em `%LOCALAPPDATA%\Programs\Ventude`, cria os atalhos e já abre o Ventude.
3. Pronto. As IAs que você já usa no PC são detectadas sozinhas; as outras se ligam em **Ajustes > Limites das IAs**.

> [!NOTE]
> Como o instalador ainda não é assinado digitalmente, o Windows pode mostrar "O Windows protegeu o PC". Clique em **Mais informações > Executar assim mesmo**.

**Atualizações:** ao iniciar, o Ventude confere se há uma versão nova e pergunta se você quer atualizar. Se aceitar, ele baixa, confere o arquivo, instala em silêncio e reabre. Para conferir na hora, use **Procurar atualização** nos Ajustes.

---

## A ilha

<p align="center">
  <img src="docs/screens/ilha.webp" alt="Ilha fechada com data, clima, hora e anéis de uso das IAs" height="60">
  <img src="docs/screens/ilha-musica.webp" alt="Ilha fechada tocando música" height="60">
</p>
<p align="center">
  <img src="docs/screens/ilha-timer.webp" alt="Ilha com música, Pomodoro, estante, clima e anéis" height="60">
  <img src="docs/screens/aviso-na-ilha.webp" alt="Aviso de limite na própria ilha" height="60">
</p>
<p align="center">
  <img src="docs/screens/inicio.webp" alt="Painel Início" width="49%">
  <img src="docs/screens/ias.webp" alt="Limites das IAs" width="49%">
</p>

Fechada, a ilha é uma pílula com hora, clima, música e um anel por IA. Aberta, vira um painel com 8 abas; as que juntam duas páginas mostram os dois nomes quando estão ativas:

| Aba | O que faz |
|-----|-----------|
| **Início** | Relógio, semana, próximo compromisso, clima, anéis das IAs, player e tarefas pendentes. |
| **IAs** | Cada limite, janela por janela, com % usado, quando renova, mini-gráfico das últimas horas e previsão ("Acaba em ~1h 40min"). |
| **Sistema · Áudio** | CPU (com os processos que mais usam), GPU NVIDIA, RAM, rede, disco e bateria ao vivo. No Áudio: troca saída e microfone com 1 clique, volume master e mixer por aplicativo. |
| **Estante · Atalhos** | Guarda arquivos, imagens, links, textos e cores soltos na ilha, além do histórico da área de transferência. Nos Atalhos: apps, pastas, arquivos e sites a um clique (com o Shell ligado, isso mora no Lançador). |
| **Calendário · Tarefas** | O mês com os dias marcados, compromissos de cada dia (criar e apagar, com aviso 10 e 5 minutos antes) e listas rápidas. |
| **Clima** | Agora e próximos 7 dias, hora a hora, pelo Open-Meteo. |
| **Mercado · Notícias** | Ações, índices, moedas e cripto com gráfico do mês; G1, BBC Brasil e Tecnoblog. |
| **Ajustes** | Tudo salvo na hora, com atalhos para cada seção. Páginas desligadas somem e param de rodar. |

<p align="center">
  <img src="docs/screens/sistema.webp" alt="Sistema: CPU, GPU, RAM, rede, disco e bateria ao vivo" width="49%">
  <img src="docs/screens/audio.webp" alt="Áudio: saídas, microfone e mixer por aplicativo" width="49%">
</p>
<p align="center">
  <img src="docs/screens/agenda.webp" alt="Calendário" width="32%">
  <img src="docs/screens/clima.webp" alt="Clima" width="32%">
  <img src="docs/screens/mercado.webp" alt="Mercado" width="32%">
</p>
<p align="center">
  <img src="docs/screens/estante.webp" alt="Estante temporária" width="32%">
  <img src="docs/screens/comandos.webp" alt="Barra de comandos criando uma tarefa" width="32%">
  <img src="docs/screens/clima-dia.webp" alt="Detalhes do clima de um dia, hora a hora" width="32%">
</p>

<details>
<summary><b>Ver todos os recursos da ilha</b></summary>

- **Na ilha fechada**: clique nos anéis abre as IAs, no clima abre o Clima, na data abre o Calendário. Clique do meio toca/pausa, a roda do mouse muda o volume (a barra aparece dentro da pílula) e Shift + roda troca de faixa.
- **Central de Energia** no cabeçalho do painel (quando o Shell está desligado): bloquear, suspender, hibernar, reiniciar e desligar, com a cortina "Até logo!".
- **Eco**: nos outros monitores, uma pílula pequena só com o relógio (Ajustes > Ilha).
- **Avisos na própria ilha**: limites das IAs, música nova e lembretes da Agenda aparecem por alguns segundos.
- **Timer e Pomodoro**, com a contagem na ilha e um pulso ao terminar.
- **Barra de comandos** (Ctrl + K no painel ou direto no Lançador): cria tarefas (`t: revisar PR`), compromissos (`a: dentista amanhã 9h-10h`) e timers (`timer 15m`, `pomodoro`).
- **Conta-gotas** (copia a cor em HEX) e **captura de texto** (OCR do próprio Windows), nos Controles ou digitando `cor` / `ocr`.
- **Busca universal**: apps (inclusive da Loja), pastas e arquivos. Entende apelidos e abreviações: `lol` acha League of Legends, `vava` o Valorant, `zap` o WhatsApp, `vsc` o Visual Studio Code. `/nome` busca pastas, `1450 * 5,85` calcula e copia, `qr texto` gera um QR Code.
- **Modo Cafeína**: o Windows não apaga a tela nem suspende.
- **Privacidade**: ponto laranja com o microfone em uso, verde com a câmera, com o nome do app.
- **Letra sincronizada** da música (lrclib.net) e player do Spotify ou de qualquer player do Windows.
- Some sozinha em tela cheia, funciona em vários monitores e abre com **Ctrl + Alt + Espaço**.

</details>

## Ventude Shell

<p align="center">
  <img src="docs/screens/shell-doca.webp" alt="Doca flutuante com fixados e apps abertos" width="70%">
</p>
<p align="center">
  <img src="docs/screens/shell-pesquisa.webp" alt="Lançador: pesquisa com a melhor correspondência e ações" width="49%">
  <img src="docs/screens/shell-projeto-git.webp" alt="Lançador: projeto Git com Terminal, Editor e Agente aqui" width="49%">
</p>
<p align="center">
  <img src="docs/screens/shell-iniciar-todos.webp" alt="Todos os apps por categoria com trilho A–Z" width="49%">
  <img src="docs/screens/shell-previas.webp" alt="Prévias ao vivo das janelas acima da Doca" width="49%">
</p>
<p align="center">
  <img src="docs/screens/controles.webp" alt="Controles na ilha: rede, Cafeína, microfone, Foco, Luz noturna, Silêncio, Conta-gotas e Texto da tela" width="32%">
  <img src="docs/screens/shell-ate-logo.webp" alt="Interruptor de energia: Até logo!" width="66%">
</p>

| Parte | O que faz |
|-------|-----------|
| **Doca flutuante** | Fixados e apps abertos numa cápsula centralizada, com prévias ao vivo das janelas, arrastar para reordenar e **Win + 1..9** para alternar. Na ponta direita: apps em segundo plano, Notificações e Controles. Modos: esquivar janelas, sempre visível ou oculta. |
| **Lançador (`Win` / `Win + S`)** | Início, Pesquisa instantânea e Todos os apps numa só folha, mais as páginas Em segundo plano e Notificações. Escopos: `>` Configurações do Windows, `@` sites, `/` pastas, `=` calculadora, `?` web, `!` energia. |
| **Controles (`Win + A`)** | Rede, Cafeína, microfone, Foco 25, Luz noturna, Silêncio, Conta-gotas e Texto da tela, direto na ilha. Também pela Doca, pelo Lançador e pelo cabeçalho da ilha. |
| **Energia** | Desligar, reiniciar, suspender e bloquear com a animação "Até logo!" em todas as telas (Esc cancela) e uma saudação ao ligar. |
| **Tela de bloqueio** | Relógio, clima, música e notificações novas depois de alguns minutos parado. O primeiro toque chama o bloqueio do Windows (senha, PIN ou Hello). |
| **Notificações** | Avisos do Ventude e as notificações dos outros apps do Windows num lugar só, com Não perturbe. |
| **Explorador do Ventude** | "Mostrar na pasta" e as pastas abertas pelo Ventude usam o explorador próprio (Ajustes > Ventude Shell desliga). |

> [!TIP]
> O Shell é opcional e seguro: a barra de tarefas do Windows volta ao desligá-lo, ao fechar o Ventude, em qualquer erro e até depois de um fechamento forçado.

## Explorador de arquivos

O Ventude tem o próprio explorador (`ventude-explorer.exe`, instalado junto), usado pelo "Mostrar na pasta" da busca, da Doca e do Lançador:

- Abas, Início com Acesso rápido, discos e Recentes, lista e grade com as miniaturas reais, painel de prévia (imagem e texto), filtro instantâneo (Ctrl + F) e busca nas subpastas (Enter).
- **Menus e confirmações do Ventude**: botão direito com barra de ícones, submenus e itens perigosos em vermelho; confirmações próprias para Lixeira, excluir de vez, conflito ao colar (Pular, Manter os dois, Substituir) e tentar como administrador. Copiar, mover e excluir mostram o progresso no próprio explorador. "Mais opções do Windows" (ou Shift + botão direito) abre o menu clássico, com 7-Zip, VS Code e companhia.
- Arrastar e soltar entre pastas e com outros programas, renomear no lugar (F2) e a pasta atualizando sozinha.
- **Pasta privativa**: arquivos guardados cifrados (Argon2id + AES-256-GCM, nomes inclusive) que só abrem com a sua senha. Tranca no botão, depois de 5 minutos sem uso e ao fechar a janela.

> [!WARNING]
> A senha da pasta privativa não tem recuperação: esqueceu, os arquivos lá dentro ficam ilegíveis.

## Limites das IAs

O Ventude lê os limites direto das contas que você já usa e nunca altera seus logins.

| IA | De onde lê | O que você precisa fazer |
|----|-----------|--------------------------|
| **Claude** | Login do **Claude Code**: sessão de 5h, semana e limites por modelo (os números do `/usage`). | Nada, se usa o Claude Code. Usando só o app ou o site, cole a `sessionKey` do claude.ai em **Ajustes > Claude**. |
| **Gemini (Antigravity)** | Servidor local do **Antigravity**: cota de cada modelo, agrupada por família. | Deixar o Antigravity aberto e logado. |
| **Codex (ChatGPT)** | Login do **Codex**: janela de 5h e semanal do plano. | Ligar em Ajustes. Sem o Codex, colar o cURL do chatgpt.com. |
| **Cursor** | Login do **Cursor** instalado: uso incluído no ciclo. | Ligar em Ajustes. Sem o Cursor, colar o cookie do cursor.com. |
| **GitHub Copilot** | Login da extensão do **Copilot**: requisições premium, chat e autocompletar do mês. | Ligar em Ajustes. Sem a extensão, colar um token `ghu_…`. |
| **Grok** | Login do **Grok CLI** ou cookie do **grok.com**: o limite semanal do plano, o mesmo da tela **Utilização** do site. | Colar o "Copiar como cURL" (ou o cookie) do grok.com em **Ajustes > Grok**. |

<details>
<summary><b>Como copiar o cookie ou o cURL do navegador</b></summary>

- **sessionKey do claude.ai**: F12 > Aplicativo (Application) > Cookies > `https://claude.ai` > copie o valor de `sessionKey`.
- **"Copiar como cURL"** (claude.ai, grok.com, chatgpt.com): F12 > Rede (Network) > atualize a página > botão direito numa requisição para o site > Copiar > **Copiar como cURL**. Funciona com as versões bash, cmd e PowerShell.

Esses valores ficam protegidos pelo Windows (DPAPI): só a sua conta do Windows consegue lê-los. Como o claude.ai e o grok.com ficam atrás do Cloudflare, o Ventude conversa com eles com uma conexão igual à do Chrome (`wreq`), sem abrir navegador nem WebView2.

</details>

> [!IMPORTANT]
> Os endpoints de uso do Claude, do Antigravity e do grok.com não são APIs públicas documentadas. Se um deles mudar, o card daquela IA mostra o aviso e o último valor conhecido, e o resto do Ventude continua funcionando.

## Privacidade e dados

- Nada é enviado para servidores do Ventude: não existem servidores do Ventude.
- Tudo fica em `%APPDATA%\Ventude`: `ventude.db` (SQLite com ajustes, atalhos, agenda, tarefas, cache e segredos protegidos pelo DPAPI), `ventude.log` (rotativo de 1 MB) e a pasta `privado` da pasta privativa.
- Serviços usados, todos sem conta e sem chave: Open-Meteo (clima), Yahoo Finance (mercado), RSS das fontes de notícias, lrclib.net (letras) e a API de Releases do GitHub (atualização).
- Para remover, desinstale pelo Windows e apague essa pasta.

## Atalhos úteis

| Atalho | Ação |
|--------|------|
| `Ctrl + Alt + Espaço` | Abre e fecha a ilha |
| `Win` / `Win + S` | Lançador e Pesquisa (com o Shell ligado) |
| `Win + A` | Controles |
| `Win + 1..9` | Alterna os apps da Doca |
| `Ctrl + K` | Barra de comandos |
| `Ctrl + 1..9` / `Ctrl + ,` | Troca de aba / Ajustes |

---

## Para desenvolvedores

O Ventude é um workspace Cargo em [`rust/`](rust): o app (`apps/ventude`), o explorador (`apps/ventude-explorer`) e as bibliotecas em `crates/` (núcleo, camada do Windows, limites das IAs, serviços on-line e a plataforma de janelas da ilha). Detalhes em [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

**Requisitos:** Windows 10 ou 11 x64, [Rust estável](https://rustup.rs) (toolchain `msvc`) e o Visual Studio 2022 Build Tools com a carga "Desenvolvimento para desktop com C++" e o componente "Ferramentas Clang do C++ para Windows" (o CMake e o clang que a BoringSSL dos limites das IAs precisa; NASM não é necessário).

```powershell
git clone https://github.com/3Gb3/Ventude.git
cd Ventude\rust
.\dev.ps1 run -p ventude                     # a ilha, a Doca e o Lançador
.\dev.ps1 run -p ventude-explorer            # o explorador
```

```powershell
.\dev.ps1 test --workspace                                     # testes
.\dev.ps1 clippy --workspace --all-targets -- -D warnings      # lint (o CI exige zero avisos)
.\dev.ps1 build --release -p ventude -p ventude-explorer       # executáveis em rust\target\release
```

O `dev.ps1` só coloca o CMake e o LLVM do Visual Studio no PATH e chama o `cargo` com os mesmos argumentos.

Para testar sem mexer nos seus dados, aponte o Ventude para pastas de teste: `VENTUDE_HOME` (onde fica o `ventude.db`) e `VENTUDE_USER_HOME` (a pasta pessoal que ele enxerga). `VENTUDE_NO_UPDATE=1` desliga a procura de atualização.

Cada push na `main` testa, compila, gera o instalador e publica uma versão nova pelo GitHub Actions; pull requests rodam os testes e o clippy. Veja [docs/PACKAGING.md](docs/PACKAGING.md).

## Contribuindo

Encontrou um bug ou tem uma ideia? [Abra uma issue](https://github.com/3Gb3/Ventude/issues). Pull requests são bem-vindos.

Se o Ventude te ajudou, deixe uma ⭐ no repositório e compartilhe com quem também vive de olho nos limites das IAs.

## Licença

Distribuído sob a [licença MIT](LICENSE): use, modifique e redistribua à vontade, mantendo o aviso de copyright.

<div align="center">
<sub>Feito no Brasil 🇧🇷 para o Windows.</sub>
</div>
