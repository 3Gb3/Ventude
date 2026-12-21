//! Manchetes por RSS/Atom público (sem chave).

use chrono::DateTime;
use serde::{Deserialize, Serialize};
use ventude_core::{Store, fmt};
use ventude_limits::net::{Http, Request};

use crate::text::clean;

pub const FEEDS: &[(&str, &str)] = &[
    ("G1", "https://g1.globo.com/rss/g1/"),
    ("BBC Brasil", "https://feeds.bbci.co.uk/portuguese/rss.xml"),
    ("Tecnoblog", "https://tecnoblog.net/feed/"),
];
const TTL: f64 = 15.0 * 60.0;
const ATOM: &str = "http://www.w3.org/2005/Atom";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NewsItem {
    pub title: String,
    pub link: String,
    pub source: String,
    pub published: f64,
    pub summary: String,
}

fn rss_date(text: &str) -> f64 {
    let text = text.trim();
    if text.is_empty() {
        return 0.0;
    }
    // O dia da semana é opcional e muitos feeds erram: o Python ignora, então aqui também.
    let without_weekday = text.split_once(',').filter(|(d, _)| d.trim().len() == 3).map_or(text, |(_, rest)| rest.trim());
    DateTime::parse_from_rfc2822(without_weekday).map(|d| d.timestamp() as f64).ok().or_else(|| fmt::parse_instant_str(text)).unwrap_or(0.0)
}

fn short(text: String) -> String {
    text.chars().take(240).collect()
}

pub fn parse_feed(xml: &str, source: &str, limit: usize) -> Result<Vec<NewsItem>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    let child_text = |node: roxmltree::Node, name: &str, ns: Option<&str>| -> String {
        node.children()
            .find(|c| c.is_element() && c.tag_name().name() == name && ns.is_none_or(|n| c.tag_name().namespace() == Some(n)))
            .map(|c| c.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect::<String>())
            .unwrap_or_default()
    };
    let mut items = Vec::new();
    if let Some(channel) = root.children().find(|c| c.has_tag_name("channel")) {
        for node in channel.children().filter(|c| c.has_tag_name("item")) {
            let title = clean(&child_text(node, "title", None));
            let link = child_text(node, "link", None).trim().to_string();
            if !title.is_empty() && !link.is_empty() {
                items.push(NewsItem {
                    title,
                    link,
                    source: source.into(),
                    published: rss_date(&child_text(node, "pubDate", None)),
                    summary: short(clean(&child_text(node, "description", None))),
                });
            }
        }
    }
    for node in root.children().filter(|c| c.is_element() && c.tag_name().name() == "entry" && c.tag_name().namespace() == Some(ATOM)) {
        let title = clean(&child_text(node, "title", Some(ATOM)));
        let links: Vec<roxmltree::Node> = node.children().filter(|c| c.is_element() && c.tag_name().name() == "link").collect();
        let link = links.iter().find(|l| l.attribute("rel") == Some("alternate")).or(links.first()).and_then(|l| l.attribute("href")).unwrap_or("").to_string();
        if !title.is_empty() && !link.is_empty() {
            let mut when = child_text(node, "updated", Some(ATOM));
            if when.is_empty() {
                when = child_text(node, "published", Some(ATOM));
            }
            items.push(NewsItem {
                title,
                link,
                source: source.into(),
                published: fmt::parse_instant_str(&when).unwrap_or(0.0),
                summary: short(clean(&child_text(node, "summary", Some(ATOM)))),
            });
        }
    }
    items.truncate(limit);
    Ok(items)
}

fn cached(store: Option<&Store>, key: &str, expired: bool) -> Option<Vec<NewsItem>> {
    store.and_then(|s| s.cache_get(key, expired).ok().flatten()).and_then(|v| serde_json::from_value(v).ok())
}

pub fn fetch(http: &dyn Http, store: Option<&Store>, sources: &[String], force: bool) -> Vec<NewsItem> {
    let mut all = Vec::new();
    for name in sources {
        let Some((_, url)) = FEEDS.iter().find(|(n, _)| n == name) else { continue };
        let key = format!("news:{name}");
        if !force && let Some(items) = cached(store, &key, false) {
            all.extend(items);
            continue;
        }
        let parsed = http.send(&Request::get(*url).timeout(12)).map_err(|e| e.to_string()).and_then(|body| parse_feed(&String::from_utf8_lossy(&body), name, 15));
        match parsed {
            Ok(items) => {
                if let (Some(store), Ok(value)) = (store, serde_json::to_value(&items)) {
                    let _ = store.cache_set(&key, &value, TTL);
                }
                all.extend(items);
            }
            Err(_) => all.extend(cached(store, &key, true).unwrap_or_default()),
        }
    }
    let old = ventude_core::store::now_ts() - 86400.0 * 30.0;
    all.sort_by(|a, b| {
        let key = |i: &NewsItem| if i.published > 0.0 { i.published } else { old };
        key(b).total_cmp(&key(a))
    });
    all
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_rss_and_atom() {
        let rss = r#"<?xml version="1.0"?><rss><channel>
<item><title>Notícia &amp; mais</title><link>https://a.com/1</link>
<pubDate>Wed, 19 Nov 2026 10:00:00 -0300</pubDate><description>&lt;p&gt;Resumo&lt;/p&gt;</description></item>
<item><title></title><link>https://a.com/2</link></item>
</channel></rss>"#;
        let items = super::parse_feed(rss, "G1", 15).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].title.as_str(), items[0].summary.as_str()), ("Notícia & mais", "Resumo"));
        assert!(items[0].published > 0.0);
        let atom = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom">
<entry><title>Atom</title><link rel="alternate" href="https://b.com"/><updated>2026-11-19T12:00:00Z</updated>
<summary>Oi</summary></entry></feed>"#;
        let items = super::parse_feed(atom, "X", 15).unwrap();
        assert_eq!(items[0].link, "https://b.com");
        assert!(items[0].published > 0.0);
        assert!(super::parse_feed("<rss", "X", 15).is_err());
    }
}
