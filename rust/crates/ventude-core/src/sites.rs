//! Sites conhecidos da busca: digitar "youtube", "gmail" ou "netflix" oferece abrir no navegador.
//! Também reconhece endereços digitados ("terra.com.br", "github.com/user", "localhost:3000").
//! Porta de `services/sites.py`: só monta links; quem abre é o navegador padrão.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Site {
    pub name: &'static str,
    pub url: &'static str,
    /// Apelidos ("yt", "zap"...).
    pub words: &'static [&'static str],
}

impl Site {
    pub fn host(&self) -> &'static str {
        let rest = self.url.trim_start_matches("https://").trim_start_matches("http://");
        rest.strip_prefix("www.").unwrap_or(rest).trim_end_matches('/')
    }
}

const fn s(name: &'static str, url: &'static str, words: &'static [&'static str]) -> Site {
    Site { name, url, words }
}

pub const SITES: &[Site] = &[
    s("YouTube", "https://www.youtube.com", &["yt", "videos"]),
    s("YouTube Music", "https://music.youtube.com", &["ytmusic"]),
    s("Google", "https://www.google.com", &["pesquisa"]),
    s("Gmail", "https://mail.google.com", &["email", "e-mail"]),
    s("Google Drive", "https://drive.google.com", &["drive"]),
    s("Google Maps", "https://maps.google.com", &["maps", "mapa", "mapas"]),
    s("Google Agenda", "https://calendar.google.com", &["calendar"]),
    s("Google Fotos", "https://photos.google.com", &["photos"]),
    s("Google Tradutor", "https://translate.google.com", &["tradutor", "translate"]),
    s("Google Docs", "https://docs.google.com", &["docs"]),
    s("WhatsApp Web", "https://web.whatsapp.com", &["whatsapp", "zap", "wpp"]),
    s("Instagram", "https://www.instagram.com", &["insta", "ig"]),
    s("Facebook", "https://www.facebook.com", &["face", "fb"]),
    s("X (Twitter)", "https://x.com", &["twitter"]),
    s("TikTok", "https://www.tiktok.com", &[]),
    s("Reddit", "https://www.reddit.com", &[]),
    s("LinkedIn", "https://www.linkedin.com", &[]),
    s("Pinterest", "https://www.pinterest.com", &[]),
    s("Threads", "https://www.threads.net", &[]),
    s("Bluesky", "https://bsky.app", &[]),
    s("Discord", "https://discord.com/app", &[]),
    s("Twitch", "https://www.twitch.tv", &[]),
    s("Kick", "https://kick.com", &[]),
    s("Netflix", "https://www.netflix.com", &[]),
    s("Prime Video", "https://www.primevideo.com", &["amazon prime"]),
    s("Disney+", "https://www.disneyplus.com", &["disney"]),
    s("Max", "https://www.max.com", &["hbo"]),
    s("Globoplay", "https://globoplay.globo.com", &[]),
    s("Crunchyroll", "https://www.crunchyroll.com", &["anime"]),
    s("Spotify", "https://open.spotify.com", &[]),
    s("Deezer", "https://www.deezer.com", &[]),
    s("ChatGPT", "https://chatgpt.com", &["openai", "gpt"]),
    s("Claude", "https://claude.ai", &["anthropic"]),
    s("Gemini", "https://gemini.google.com", &[]),
    s("Perplexity", "https://www.perplexity.ai", &[]),
    s("Grok", "https://grok.com", &[]),
    s("GitHub", "https://github.com", &["git"]),
    s("Stack Overflow", "https://stackoverflow.com", &[]),
    s("Vercel", "https://vercel.com/dashboard", &[]),
    s("Figma", "https://www.figma.com", &[]),
    s("Canva", "https://www.canva.com", &[]),
    s("Notion", "https://www.notion.so", &[]),
    s("Wikipedia", "https://pt.wikipedia.org", &["wiki"]),
    s("Outlook", "https://outlook.live.com", &["hotmail"]),
    s("Microsoft 365", "https://www.office.com", &["office"]),
    s("OneDrive", "https://onedrive.live.com", &[]),
    s("Amazon", "https://www.amazon.com.br", &[]),
    s("Mercado Livre", "https://www.mercadolivre.com.br", &["ml"]),
    s("Shopee", "https://shopee.com.br", &[]),
    s("AliExpress", "https://pt.aliexpress.com", &[]),
    s("Magalu", "https://www.magazineluiza.com.br", &["magazine luiza"]),
    s("iFood", "https://www.ifood.com.br", &[]),
    s("Steam", "https://store.steampowered.com", &[]),
    s("Epic Games", "https://store.epicgames.com", &["epic"]),
    s("g1", "https://g1.globo.com", &["globo", "noticias", "notícias"]),
    s("UOL", "https://www.uol.com.br", &[]),
    s("Terra", "https://www.terra.com.br", &[]),
    s("ge", "https://ge.globo.com", &["globo esporte"]),
    s("Nubank", "https://app.nubank.com.br", &[]),
    s("Gov.br", "https://www.gov.br", &["gov"]),
];

/// Sites cujo nome ou apelido começa com o texto (mínimo 2 letras).
pub fn matching(text: &str, limit: usize) -> Vec<&'static Site> {
    let lowered = text.trim().to_lowercase();
    if lowered.chars().count() < 2 {
        return Vec::new();
    }
    let mut ranked: Vec<(u8, usize, &'static Site)> = Vec::new();
    for (order, site) in SITES.iter().enumerate() {
        let name = site.name.to_lowercase();
        let host = site.host().to_lowercase();
        let rank = if name == lowered || site.words.contains(&lowered.as_str()) {
            0
        } else if name.starts_with(&lowered) || host.starts_with(&lowered) {
            1
        } else if site.words.iter().any(|w| w.starts_with(&lowered)) || name.split_whitespace().any(|p| p.starts_with(&lowered)) {
            2
        } else {
            continue;
        };
        ranked.push((rank, order, site));
    }
    ranked.sort_by_key(|(rank, order, _)| (*rank, *order));
    ranked.into_iter().take(limit).map(|(_, _, site)| site).collect()
}

fn is_label(part: &str) -> bool {
    !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Parece um endereço? Domínio com TLD de 2+ letras, `localhost` ou IPv4, porta opcional e
/// caminho opcional (o mesmo que a expressão regular do Python).
fn looks_like_address(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")).unwrap_or(&lower);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host_port, path) = rest.split_at(end);
    if path.chars().any(char::is_whitespace) {
        return false;
    }
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if let Some(p) = port
        && (!(2..=5).contains(&p.len()) || !p.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    if host == "localhost" {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| (1..=3).contains(&p.len()) && p.chars().all(|c| c.is_ascii_digit())) {
        return true;
    }
    let Some(tld) = parts.last() else { return false };
    parts.len() >= 2 && tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()) && parts.iter().all(|p| is_label(p))
}

/// "terra.com.br" → "https://terra.com.br"; vazio se o texto não parece um endereço.
pub fn as_url(text: &str) -> String {
    let raw = text.trim();
    if raw.is_empty() || raw.contains(' ') || !looks_like_address(raw) {
        return String::new();
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return raw.to_string();
    }
    if ["localhost", "127.", "192.168.", "10."].iter().any(|p| lower.starts_with(p)) {
        return format!("http://{raw}");
    }
    format!("https://{raw}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_nicknames() {
        assert_eq!(matching("yt", 3)[0].name, "YouTube");
        assert_eq!(matching("zap", 3)[0].name, "WhatsApp Web");
        assert_eq!(matching("netf", 3)[0].name, "Netflix");
        assert!(matching("y", 3).is_empty());
        let google = matching("google", 10);
        assert_eq!(google[0].name, "Google");
        assert!(google.len() > 3);
        assert_eq!(SITES[0].host(), "youtube.com");
    }

    #[test]
    fn addresses() {
        assert_eq!(as_url("terra.com.br"), "https://terra.com.br");
        assert_eq!(as_url("github.com/user/repo"), "https://github.com/user/repo");
        assert_eq!(as_url("localhost:3000"), "http://localhost:3000");
        assert_eq!(as_url("192.168.0.1"), "http://192.168.0.1");
        assert_eq!(as_url("https://x.com"), "https://x.com");
        assert_eq!(as_url("hello world"), "");
        assert_eq!(as_url("arquivo"), "");
        assert_eq!(as_url("1450.5"), "");
        assert_eq!(as_url("relatorio.pdf2"), "");
    }
}
