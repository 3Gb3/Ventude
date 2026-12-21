//! Catálogo do Ventude Shell sem acesso ao sistema: categorias dos apps, fixados iniciais do
//! Iniciar, páginas de Configurações do Windows e textos de tempo. Mesmas regras de
//! `ventude/services/apps.py`.

use chrono::{DateTime, Local, TimeZone};

pub const OTHER: &str = "Outro";

/// Página das Configurações do Windows ou item do sistema que a busca encontra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemItem {
    pub title: &'static str,
    /// ms-settings:..., shell:..., ou um executável do Windows.
    pub target: &'static str,
    /// Ícone de traço do Ventude.
    pub icon: &'static str,
    pub words: &'static [&'static str],
    pub subtitle: &'static str,
}

// Gerado de `ventude/services/apps.py` (mesmas listas).
pub const CATEGORIES: &[(&str, &[&str])] = &[
    ("Inteligência Artificial", &["claude", "chatgpt", "openai", "gemini", "copilot", "grok", "perplexity", "ollama", "lm studio", "antigravity", "codex", "elevenlabs", "midjourney", "jan "]),
    ("Desenvolvimento", &["visual studio", "vs code", "code", "cursor", "pycharm", "intellij", "webstorm", "android studio", "git", "github", "terminal", "powershell", "prompt de comando", "python", "node", "docker", "postman", "wsl", "ubuntu", "debian", "java", "sublime", "notepad++", "windsurf", "zed", "dbeaver", "insomnia", "putty", "filezilla", "unity", "unreal", "godot"]),
    ("Navegadores", &["firefox", "chrome", "edge", "opera", "brave", "vivaldi", "tor browser", "arc", "zen browser"]),
    ("Comunicação", &["discord", "whatsapp", "telegram", "slack", "teams", "zoom", "skype", "signal", "messenger", "linkedin", "outlook", "mail", "e-mail", "thunderbird", "email"]),
    ("Produtividade", &["word", "excel", "powerpoint", "onenote", "office", "microsoft 365", "notion", "obsidian", "acrobat", "pdf", "calendário", "calendar", "to do", "todo", "bloco de notas", "notepad", "sticky", "notas autoadesivas", "libreoffice", "trello", "evernote", "anydesk", "teamviewer"]),
    ("Entretenimento", &["spotify", "netflix", "prime video", "disney", "youtube", "vlc", "media player", "reprodutor", "filmes", "music", "música", "twitch", "deezer", "tidal", "plex", "stremio", "kodi", "crunchyroll", "hbo", "globoplay"]),
    ("Jogos", &["steam", "epic games", "riot", "valorant", "league of legends", "battle.net", "xbox", "roblox", "minecraft", "ea app", "ubisoft", "gog", "game", "jogo", "playnite", "porofessor", "blitz", "overwolf", "fortnite", "counter-strike", "genshin", "rockstar", "solitaire", "paciência"]),
    ("Criatividade", &["photoshop", "illustrator", "premiere", "after effects", "lightroom", "figma", "blender", "gimp", "krita", "paint", "obs", "davinci", "canva", "capcut", "clipchamp", "audacity", "handbrake", "fotos", "photos", "ferramenta de captura", "snipping", "inkscape", "affinity", "câmera", "camera", "gravador", "sound recorder"]),
    ("Utilitários e Ferramentas", &["calculadora", "calculator", "relógio", "clock", "configurações", "settings", "explorador", "explorer", "gerenciador", "painel de controle", "control panel", "store", "loja", "winrar", "7-zip", "ccleaner", "fan control", "fancontrol", "wallpaper", "powertoys", "everything", "nvidia", "amd", "radeon", "logitech", "razer", "corsair", "redragon", "driver", "update", "atualiza", "vpn", "radmin", "bitwarden", "1password", "keepass", "segurança", "security", "defender", "backup", "onedrive", "dropbox", "google drive", "ventude", "mouse", "teclado", "headset", "monitor", "msi", "asus", "gigabyte", "intel", "ferramentas", "tools", "utilit", "terminal", "visualizador", "viewer", "zip", "rar", "java"]),
];

pub const START_SEEDS: &[&[&str]] = &[
    &["Microsoft Edge", "Google Chrome", "Firefox", "Mozilla Firefox"],
    &["Explorador de Arquivos", "File Explorer"],
    &["Configurações", "Settings"],
    &["Microsoft Store"],
    &["Fotos", "Photos"],
    &["Calculadora", "Calculator"],
    &["Bloco de Notas", "Notepad"],
    &["Ferramenta de Captura", "Snipping Tool"],
    &["Spotify"],
    &["Discord"],
    &["WhatsApp"],
    &["Steam"],
    &["Visual Studio Code", "Cursor"],
    &["Terminal", "Windows PowerShell"],
    &["Paint"],
    &["Relógio", "Clock"],
    &["Outlook", "Outlook (new)", "Outlook (novo)"],
    &["Xbox"],
];

pub const SYSTEM_ITEMS: &[SystemItem] = &[
    SystemItem { title: "Configurações", target: "ms-settings:", icon: "settings", words: &["config", "settings", "ajustes do windows"], subtitle: "Sistema" },
    SystemItem { title: "Wi-Fi", target: "ms-settings:network-wifi", icon: "wifi", words: &["wifi", "wi-fi", "rede sem fio", "internet"], subtitle: "Sistema" },
    SystemItem { title: "Rede e Internet", target: "ms-settings:network", icon: "globe", words: &["rede", "internet", "ethernet", "ip"], subtitle: "Sistema" },
    SystemItem { title: "Bluetooth e dispositivos", target: "ms-settings:bluetooth", icon: "bluetooth", words: &["bluetooth", "fone"], subtitle: "Sistema" },
    SystemItem { title: "Som", target: "ms-settings:sound", icon: "volume", words: &["som", "áudio", "audio", "volume", "microfone"], subtitle: "Sistema" },
    SystemItem { title: "Tela", target: "ms-settings:display", icon: "monitor", words: &["tela", "monitor", "resolução", "escala", "brilho"], subtitle: "Sistema" },
    SystemItem { title: "Luz noturna", target: "ms-settings:nightlight", icon: "moon", words: &["luz noturna", "night light", "noturno"], subtitle: "Sistema" },
    SystemItem { title: "Personalização", target: "ms-settings:personalization", icon: "edit", words: &["papel de parede", "tema", "cores"], subtitle: "Sistema" },
    SystemItem { title: "Plano de fundo", target: "ms-settings:personalization-background", icon: "monitor", words: &["wallpaper", "fundo"], subtitle: "Sistema" },
    SystemItem { title: "Energia e bateria", target: "ms-settings:powersleep", icon: "battery", words: &["energia", "bateria", "suspensão"], subtitle: "Sistema" },
    SystemItem { title: "Armazenamento", target: "ms-settings:storagesense", icon: "hard-drive", words: &["armazenamento", "disco", "espaço"], subtitle: "Sistema" },
    SystemItem { title: "Apps instalados", target: "ms-settings:appsfeatures", icon: "apps", words: &["apps", "desinstalar", "programas"], subtitle: "Sistema" },
    SystemItem { title: "Aplicativos padrão", target: "ms-settings:defaultapps", icon: "apps", words: &["padrão", "abrir com"], subtitle: "Sistema" },
    SystemItem { title: "Inicialização", target: "ms-settings:startupapps", icon: "power", words: &["inicialização", "startup", "iniciar com"], subtitle: "Sistema" },
    SystemItem { title: "Contas", target: "ms-settings:accounts", icon: "home", words: &["conta", "usuário", "senha", "login"], subtitle: "Sistema" },
    SystemItem { title: "Data e hora", target: "ms-settings:dateandtime", icon: "clock", words: &["data", "hora", "fuso", "relógio"], subtitle: "Sistema" },
    SystemItem { title: "Idioma e região", target: "ms-settings:regionlanguage", icon: "globe", words: &["idioma", "região", "language"], subtitle: "Sistema" },
    SystemItem { title: "Teclado", target: "ms-settings:typing", icon: "keyboard", words: &["teclado", "digitação", "keyboard"], subtitle: "Sistema" },
    SystemItem { title: "Mouse", target: "ms-settings:mousetouchpad", icon: "dot", words: &["mouse", "cursor", "touchpad"], subtitle: "Sistema" },
    SystemItem { title: "Notificações", target: "ms-settings:notifications", icon: "bell", words: &["notificações", "avisos", "foco"], subtitle: "Sistema" },
    SystemItem { title: "Privacidade e segurança", target: "ms-settings:privacy", icon: "lock", words: &["privacidade", "permissões"], subtitle: "Sistema" },
    SystemItem { title: "Segurança do Windows", target: "windowsdefender:", icon: "lock", words: &["antivírus", "defender", "segurança"], subtitle: "Sistema" },
    SystemItem { title: "Windows Update", target: "ms-settings:windowsupdate", icon: "refresh", words: &["update", "atualizações"], subtitle: "Sistema" },
    SystemItem { title: "Impressoras", target: "ms-settings:printers", icon: "file", words: &["impressora", "scanner", "imprimir"], subtitle: "Sistema" },
    SystemItem { title: "Jogos", target: "ms-settings:gaming-gamebar", icon: "monitor", words: &["game bar", "modo de jogo", "jogos"], subtitle: "Sistema" },
    SystemItem { title: "Acessibilidade", target: "ms-settings:easeofaccess", icon: "info", words: &["acessibilidade", "lupa", "narrador"], subtitle: "Sistema" },
    SystemItem { title: "Sobre o PC", target: "ms-settings:about", icon: "info", words: &["sobre", "nome do pc", "especificações"], subtitle: "Sistema" },
    SystemItem { title: "Lixeira", target: "shell:RecycleBinFolder", icon: "trash", words: &["lixeira", "recycle", "lixo"], subtitle: "Sistema" },
    SystemItem { title: "Este Computador", target: "shell:MyComputerFolder", icon: "monitor", words: &["este computador", "meu computador"], subtitle: "Sistema" },
    SystemItem { title: "Painel de Controle", target: "control.exe", icon: "settings", words: &["painel de controle", "control panel"], subtitle: "Sistema" },
    SystemItem { title: "Gerenciador de Tarefas", target: "taskmgr.exe", icon: "activity", words: &["gerenciador de tarefas", "task manager"], subtitle: "Sistema" },
    SystemItem { title: "Prompt de Comando", target: "cmd.exe", icon: "terminal", words: &["cmd", "prompt", "comando"], subtitle: "Sistema" },
    SystemItem { title: "Executar", target: "shell:::{2559a1f3-21d7-11d4-bdaf-00c04f60b9f0}", icon: "external", words: &["executar", "run"], subtitle: "Sistema" },
];

/// Ordem das categorias no Iniciar.
pub fn category_order() -> impl Iterator<Item = &'static str> {
    CATEGORIES.iter().map(|(name, _)| *name).chain(std::iter::once(OTHER))
}

/// Palavras como a regex `[\w+#.-]+` do Python.
fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '+' | '#' | '.' | '-'))).filter(|w| !w.is_empty()).collect()
}

fn category_of(name: &str) -> &'static str {
    let text = format!(" {} ", name.to_lowercase());
    let found = words(&text);
    for (title, keys) in CATEGORIES {
        for key in *keys {
            if (key.contains(' ') || key.contains('-') || key.chars().count() > 4) && text.contains(key) {
                return title;
            }
            if found.contains(key) {
                return title;
            }
        }
    }
    OTHER
}

/// Categoria do app pelo nome (e pelo .exe, se o nome não disser nada: "App" -> discord.exe).
pub fn category(name: &str, target: &str) -> &'static str {
    let found = category_of(name);
    if found == OTHER && !target.is_empty() {
        let target = target.replace('!', "\\");
        let file = target.rsplit(['\\', '/']).next().unwrap_or(&target);
        let stem = match file.rfind('.') {
            Some(dot) if dot > 0 => &file[..dot],
            _ => file,
        };
        return category_of(stem);
    }
    found
}

/// Quais apps instalados entram nos fixados iniciais do Iniciar (nomes como estão no índice).
pub fn pick_start_seeds<'a>(names: impl IntoIterator<Item = &'a str>, limit: usize) -> Vec<String> {
    let available: std::collections::HashMap<String, &str> = names.into_iter().map(|n| (n.to_lowercase(), n)).collect();
    let mut chosen = Vec::new();
    for options in START_SEEDS {
        if let Some(name) = options.iter().find_map(|o| available.get(&o.to_lowercase())) {
            chosen.push(name.to_string());
        }
        if chosen.len() >= limit {
            break;
        }
    }
    chosen
}

/// Configurações do Windows que combinam com o texto (título primeiro, depois palavras).
pub fn match_system(text: &str, limit: usize) -> Vec<&'static SystemItem> {
    let lowered = text.trim().to_lowercase();
    if lowered.chars().count() < 2 {
        return Vec::new();
    }
    let mut ranked: Vec<(u8, &SystemItem)> = Vec::new();
    for item in SYSTEM_ITEMS {
        let title = item.title.to_lowercase();
        let rank = if title.starts_with(&lowered) {
            0
        } else if item.words.iter().any(|w| w.starts_with(&lowered)) || title.contains(&lowered) {
            1
        } else if lowered.chars().count() >= 4 && item.words.iter().any(|w| w.contains(&lowered)) {
            2
        } else {
            continue;
        };
        ranked.push((rank, item));
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().take(limit).map(|(_, item)| item).collect()
}

/// Como o Windows: "agora", "há 5 minutos", "há 16 horas", "Ontem às 10:12", "há 9 dias".
pub fn relative_time(ts: f64, now: f64) -> String {
    let delta = (now - ts).max(0.0);
    let at = |t: f64| -> DateTime<Local> { Local.timestamp_opt(t as i64, 0).single().unwrap_or_else(Local::now) };
    let (moment, today) = (at(ts), at(now));
    if delta < 60.0 {
        return "agora".into();
    }
    if delta < 3600.0 {
        let minutes = (delta / 60.0) as i64;
        return format!("há {minutes} minuto{}", if minutes > 1 { "s" } else { "" });
    }
    if moment.date_naive() == today.date_naive() || delta < 6.0 * 3600.0 {
        let hours = (delta / 3600.0) as i64;
        return format!("há {hours} hora{}", if hours > 1 { "s" } else { "" });
    }
    let days = (today.date_naive() - moment.date_naive()).num_days();
    if days == 1 {
        return format!("Ontem às {}", moment.format("%H:%M"));
    }
    format!("há {days} dias")
}

pub fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or("Você")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories() {
        assert_eq!(category("Visual Studio Code", ""), "Desenvolvimento");
        assert_eq!(category("Claude", ""), "Inteligência Artificial");
        assert_eq!(category("Antigravity", ""), "Inteligência Artificial");
        assert_eq!(category("Microsoft Edge", ""), "Navegadores");
        assert_eq!(category("WhatsApp", ""), "Comunicação");
        assert_eq!(category("League of Legends", ""), "Jogos");
        assert_eq!(category("Spotify", ""), "Entretenimento");
        assert_eq!(category("Paint", ""), "Criatividade");
        assert_eq!(category("Calculadora", ""), "Utilitários e Ferramentas");
        assert_eq!(category("Bloco de Notas", ""), "Produtividade");
        assert_eq!(category("Codex", ""), "Inteligência Artificial"); // "code" não pega "codex"
        assert_eq!(category("Xyzzy", ""), OTHER);
        assert_eq!(category("App", r"C:\Users\x\AppData\Local\Discord\discord.exe"), "Comunicação");
        assert_eq!(category_order().last(), Some(OTHER));
    }

    #[test]
    fn seeds_and_system_items() {
        let names = ["Spotify", "Calculadora", "Firefox", "Steam", "Paint", "Configurações", "Algo"];
        assert_eq!(pick_start_seeds(names, 12), ["Firefox", "Configurações", "Calculadora", "Spotify", "Steam", "Paint"]);
        assert_eq!(pick_start_seeds(names, 2), ["Firefox", "Configurações"]);
        assert_eq!(match_system("wi", 4)[0].title, "Wi-Fi");
        assert_eq!(match_system("lixeira", 4)[0].target, "shell:RecycleBinFolder");
        assert!(match_system("x", 4).is_empty());
        assert_eq!(first_name("Fulano de Tal"), "Fulano");
        assert_eq!(first_name(""), "Você");
    }

    #[test]
    fn relative_times() {
        let now = Local.with_ymd_and_hms(2026, 12, 17, 15, 0, 0).unwrap().timestamp() as f64;
        assert_eq!(relative_time(now - 30.0, now), "agora");
        assert_eq!(relative_time(now - 60.0, now), "há 1 minuto");
        assert_eq!(relative_time(now - 300.0, now), "há 5 minutos");
        assert_eq!(relative_time(now - 2.0 * 3600.0, now), "há 2 horas");
        let yesterday = Local.with_ymd_and_hms(2026, 12, 16, 8, 5, 0).unwrap().timestamp() as f64;
        assert_eq!(relative_time(yesterday, now), "Ontem às 08:05");
        assert_eq!(relative_time(now - 9.0 * 86400.0, now), "há 9 dias");
    }
}
