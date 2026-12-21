//! Cotações pelo Yahoo Finance (sem chave), com histórico curto para o gráfico.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ventude_core::Store;
use ventude_limits::net::{Http, Request, url};

const CHART: &str = "https://query1.finance.yahoo.com/v8/finance/chart/";
const TTL: f64 = 5.0 * 60.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Quote {
    pub symbol: String,
    pub name: String,
    pub price: f64,
    pub change_pct: Option<f64>,
    pub currency: String,
    pub history: Vec<f64>,
}

/// `"AAPL:Apple, ^BVSP"` → `[("AAPL", "Apple"), ("^BVSP", "^BVSP")]`, sem repetir.
pub fn parse_watchlist(raw: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in raw.split(',') {
        let (symbol, name) = part.trim().split_once(':').unwrap_or((part.trim(), ""));
        let symbol = symbol.trim().to_uppercase();
        if !symbol.is_empty() && !out.iter().any(|(s, _)| *s == symbol) {
            let name = if name.trim().is_empty() { symbol.clone() } else { name.trim().to_string() };
            out.push((symbol, name));
        }
    }
    out
}

pub fn dump_watchlist(items: &[(String, String)]) -> String {
    items.iter().map(|(s, n)| if !n.is_empty() && n != s { format!("{s}:{n}") } else { s.clone() }).collect::<Vec<_>>().join(",")
}

pub fn parse_chart(data: &Value, symbol: &str, name: &str) -> Option<Quote> {
    let result = data.get("chart")?.get("result")?.as_array()?.first()?;
    let meta = result.get("meta").cloned().unwrap_or(Value::Null);
    let mut closes: Vec<f64> = result
        .pointer("/indicators/quote/0/close")
        .and_then(Value::as_array)
        .map(|c| c.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    let price = meta.get("regularMarketPrice").and_then(Value::as_f64).or_else(|| closes.last().copied())?;
    let previous = if closes.len() >= 2 { Some(closes[closes.len() - 2]) } else { meta.get("chartPreviousClose").and_then(Value::as_f64) };
    let change = previous.filter(|p| *p != 0.0).map(|p| (price - p) / p * 100.0);
    if let Some(last) = closes.last_mut() {
        *last = price;
    }
    let start = closes.len().saturating_sub(30);
    Some(Quote {
        symbol: symbol.into(),
        name: name.into(),
        price,
        change_pct: change,
        currency: meta.get("currency").and_then(Value::as_str).unwrap_or("").into(),
        history: closes[start..].to_vec(),
    })
}

/// Número com milhar em ponto e decimais em vírgula.
fn br_number(value: f64, decimals: usize) -> String {
    let text = format!("{:.*}", decimals, value.abs());
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let mut grouped = String::new();
    for (i, ch) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(ch);
    }
    let sign = if value < 0.0 { "-" } else { "" };
    if frac.is_empty() { format!("{sign}{grouped}") } else { format!("{sign}{grouped},{frac}") }
}

pub fn format_price(quote: &Quote) -> String {
    if quote.symbol.starts_with('^') {
        return format!("{} pts", br_number(quote.price, 0));
    }
    let decimals = if quote.price >= 1.0 { 2 } else { 4 };
    let prefix = if quote.symbol.ends_with("=X") {
        "R$ " // câmbio: BRL=X é o dólar em reais
    } else {
        match quote.currency.as_str() {
            "BRL" => "R$ ",
            "USD" => "US$ ",
            "EUR" => "€ ",
            _ => "",
        }
    };
    format!("{prefix}{}", br_number(quote.price, decimals))
}

pub fn quote(http: &dyn Http, store: Option<&Store>, symbol: &str, name: &str, force: bool) -> Option<Quote> {
    let key = format!("mkt:{symbol}");
    if !force
        && let Some(q) = store.and_then(|s| s.cache_get(&key, false).ok().flatten()).and_then(|v| serde_json::from_value(v).ok())
    {
        return Some(q);
    }
    let address = url(&format!("{CHART}{}", ventude_limits::net::encode(symbol)), &[("interval", "1d".into()), ("range", "1mo".into())]);
    let data = http.json(&Request::get(address).browser().timeout(12)).ok()?;
    let quote = parse_chart(&data, symbol, name)?;
    if let (Some(store), Ok(value)) = (store, serde_json::to_value(&quote)) {
        let _ = store.cache_set(&key, &value, TTL);
    }
    Some(quote)
}

pub fn quotes(http: &dyn Http, store: Option<&Store>, watchlist: &[(String, String)], force: bool) -> Vec<Quote> {
    watchlist.iter().filter_map(|(s, n)| quote(http, store, s, n, force)).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parse_and_format() {
        let chart = json!({"chart": {"result": [{"meta": {"regularMarketPrice": 110.0, "currency": "USD"}, "indicators": {"quote": [{"close": [90.0, null, 100.0, 109.0]}]}}]}});
        let q = parse_chart(&chart, "AAPL", "Apple").unwrap();
        assert_eq!(q.price, 110.0);
        assert_eq!((q.change_pct.unwrap() * 100.0).round() / 100.0, 10.0);
        assert_eq!(q.history, vec![90.0, 100.0, 110.0]);
        assert!(parse_chart(&json!({"chart": {"result": []}}), "X", "X").is_none());
        let q = |symbol: &str, price: f64, currency: &str| Quote { symbol: symbol.into(), price, currency: currency.into(), ..Default::default() };
        assert_eq!(format_price(&q("AAPL", 1234.5, "USD")), "US$ 1.234,50");
        assert_eq!(format_price(&q("^BVSP", 158432.4, "BRL")), "158.432 pts");
        assert_eq!(format_price(&q("BRL=X", 5.3123, "BRL")), "R$ 5,31");
        let items = parse_watchlist(" aapl:Apple, ^BVSP , aapl:dup,");
        assert_eq!(items, vec![("AAPL".into(), "Apple".into()), ("^BVSP".into(), "^BVSP".into())]);
        assert_eq!(dump_watchlist(&items), "AAPL:Apple,^BVSP");
    }
}
