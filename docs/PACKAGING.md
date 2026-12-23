# Empacotar e publicar o Ventude

## Automático (recomendado)

O workflow [`.github/workflows/release.yml`](../.github/workflows/release.yml) roda a cada push na `main`, num Windows do GitHub. Os testes (passo 1) e a compilação (passos 2 a 5) rodam ao mesmo tempo, em jobs separados, e a publicação só acontece se os dois passarem:

1. `cargo test` e `cargo clippy -- -D warnings` no workspace, com `--profile ci` (dependências sem otimizar: compila mais rápido).
2. Calcula a versão com [`scripts/stamp_version.ps1`](../scripts/stamp_version.ps1): o primeiro build de uma linha X.Y usa a versão de `[workspace.package]` em `rust/Cargo.toml` (ex.: 4.0.0); os seguintes sobem só o último número, olhando as tags `vX.Y.*` que já existem.
3. Compila `Ventude.exe` e `ventude-explorer.exe` em modo release (`--locked`), com a versão em `VENTUDE_VERSION` (aparece em Ajustes > Sobre e no log).
4. Testa se o `Ventude.exe` abre: roda 12 s numa pasta de dados vazia e confere no log a linha "Ventude X.Y.Z iniciado" e a ausência de pânico.
5. Gera `dist\Ventude-Setup.exe` com o Inno Setup (`packaging/installer.iss`).
6. Publica a Release `vX.Y.Z` com o instalador e as mudanças desde a versão anterior.

Só a `main` publica versões. Pull requests rodam o [`ci.yml`](../.github/workflows/ci.yml) (os mesmos testes e clippy, sem compilar em release nem publicar). O cache de dependências é gravado só pela `main` e reaproveitado pelos pull requests; quando o `Cargo.lock` ou a versão do Rust muda, a primeira rodada demora mais. O app instalado consulta `releases/latest` ao iniciar, oferece a atualização e confere o SHA-256 do instalador (o `digest` que o GitHub calcula para o arquivo) antes de rodá-lo.

## Manual (no Windows)

```powershell
cd rust
$env:VENTUDE_VERSION = "4.0.0"
.\dev.ps1 build --release --locked -p ventude -p ventude-explorer
cd ..
New-Item -ItemType Directory -Force dist\Ventude | Out-Null
Copy-Item rust\target\release\ventude.exe dist\Ventude\Ventude.exe
Copy-Item rust\target\release\ventude-explorer.exe dist\Ventude\ventude-explorer.exe
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" /DAppVersion=4.0.0 packaging\installer.iss
```

Resultado: `dist\Ventude\` (pasta portátil com os dois `.exe`) e `dist\Ventude-Setup.exe` (instalador).

Requisitos: Rust estável (`msvc`), Visual Studio 2022 Build Tools com "Desenvolvimento para desktop com C++" e "Ferramentas Clang do C++ para Windows" (CMake e clang para a BoringSSL do `wreq`; o assembly fica desligado por `rust/build/boringssl-noasm.cmake`, então não precisa de NASM) e o Inno Setup 6 para o instalador.

## O instalador

- Instala em `%LOCALAPPDATA%\Programs\Ventude`, sem pedir administrador.
- Cria atalhos na área de trabalho e no menu Iniciar.
- Aparece em "Aplicativos instalados" para desinstalar. A desinstalação remove o "Iniciar com o Windows" e mantém seus dados em `%APPDATA%\Ventude`.
- Na atualização, roda em silêncio (`/VERYSILENT`), fecha o Ventude e o explorador, troca os arquivos e reabre o Ventude.
- Apaga a pasta `_internal` que as versões em Python (até a 3.0) deixavam, para quem atualiza da 3.0 para a 4.0 não ficar com 90 MB sobrando.

## Os executáveis

- `Ventude.exe` e `ventude-explorer.exe` usam os ícones de `packaging/ventude.ico` e `rust/apps/ventude-explorer/icon/explorer.ico`, embutidos pelo `build.rs` de cada app, e abrem sem console.
- Ícones SVG, imagens e fontes da interface vão dentro do `.exe`: não há pasta de recursos.
- Só dependem do que já vem no Windows 10/11: o runtime do C/C++ é ligado estático (`+crt-static` em `rust/.cargo/config.toml`, e a BoringSSL com `/MT` por `rust/build/boringssl-noasm.cmake`), então não precisam do Visual C++ Redistributable. Para conferir: `dumpbin /dependents Ventude.exe` não pode listar `VCRUNTIME140.dll` nem `MSVCP140.dll`.

## Observações

- O SmartScreen avisa porque nem o instalador nem os `.exe` são assinados: **Mais informações > Executar assim mesmo**.
