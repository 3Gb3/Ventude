//! Clima pelo Open-Meteo (gratuito, sem chave). Mesmo formato de cache do Python (`wx2:`).

use chrono::{Duration, Local, NaiveDateTime};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ventude_core::Store;
use ventude_limits::net::{Http, Request, url};

const GEOCODE: &str = "https://geocoding-api.open-meteo.com/v1/search";
const IP_LOOKUPS: [&str; 2] = ["https://ipinfo.io/json", "https://ipwho.is/"];
/// % de chance de chuva que acende o aviso na ilha.
pub const RAIN_ALERT: i64 = 60;
const FORECAST: &str = "https://api.open-meteo.com/v1/forecast";
const TTL: f64 = 20.0 * 60.0;
const HOURLY: &str = "temperature_2m,apparent_temperature,relative_humidity_2m,precipitation_probability,precipitation,weather_code,wind_speed_10m,is_day,uv_index";
const DAILY: &str = "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max,precipitation_sum,apparent_temperature_max,apparent_temperature_min,sunrise,sunset,uv_index_max,wind_speed_10m_max,wind_gusts_10m_max,wind_direction_10m_dominant";
const WIND_DIRECTIONS: [&str; 8] = ["N", "NE", "L", "SE", "S", "SO", "O", "NO"];

pub fn describe(code: i64) -> &'static str {
    match code {
        0 => "Céu limpo",
        1 => "Quase limpo",
        2 => "Parcialmente nublado",
        3 => "Nublado",
        45 => "Neblina",
        48 => "Neblina com geada",
        51 => "Garoa fraca",
        53 => "Garoa",
        55 => "Garoa forte",
        56 | 57 => "Garoa congelante",
        61 => "Chuva fraca",
        63 => "Chuva",
        65 => "Chuva forte",
        66 | 67 => "Chuva congelante",
        71 => "Neve fraca",
        73 => "Neve",
        75 => "Neve forte",
        77 => "Grãos de neve",
        80 => "Pancadas fracas",
        81 => "Pancadas de chuva",
        82 => "Pancadas fortes",
        85 | 86 => "Pancadas de neve",
        95 => "Tempestade",
        96 | 99 => "Tempestade com granizo",
        _ => "—",
    }
}

pub fn icon_for(code: i64, is_day: bool) -> &'static str {
    match code {
        0 => {
            if is_day {
                "sun"
            } else {
                "moon"
            }
        }
        1 | 2 => {
            if is_day {
                "cloud-sun"
            } else {
                "cloud-moon"
            }
        }
        45 | 48 => "fog",
        71 | 73 | 75 | 77 | 85 | 86 => "snow",
        95 | 96 | 99 => "storm",
        51..=82 => "rain",
        _ => "cloud",
    }
}

pub fn wind_direction(degrees: Option<f64>) -> String {
    degrees.map(|d| WIND_DIRECTIONS[(((d.rem_euclid(360.0)) + 22.5) / 45.0) as usize % 8].to_string()).unwrap_or_default()
}

pub fn uv_level(uv: Option<f64>) -> &'static str {
    match uv {
        None => "",
        Some(u) if u < 3.0 => "Baixo",
        Some(u) if u < 6.0 => "Moderado",
        Some(u) if u < 8.0 => "Alto",
        Some(u) if u < 11.0 => "Muito alto",
        Some(_) => "Extremo",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Place {
    pub name: String,
    pub country: String,
    pub lat: f64,
    pub lon: f64,
    pub admin1: String,
}

impl Place {
    pub fn label(&self) -> String {
        [&self.name, &self.admin1, &self.country].iter().filter(|p| !p.is_empty()).map(|p| p.as_str()).collect::<Vec<_>>().join(", ")
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_json(raw: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(raw).ok()?;
        if !value.get("name").is_some_and(Value::is_string) || value.get("lat").is_none() {
            return None;
        }
        serde_json::from_value(value).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Hour {
    pub time: String,
    pub temp: f64,
    pub feels: Option<f64>,
    pub humidity: Option<f64>,
    pub rain: i64,
    pub precip: Option<f64>,
    pub code: i64,
    pub is_day: bool,
    pub wind: Option<f64>,
    pub uv: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Day {
    pub date: String,
    pub code: i64,
    pub max: f64,
    pub min: f64,
    pub rain: i64,
    pub precip: Option<f64>,
    pub feels_max: Option<f64>,
    pub feels_min: Option<f64>,
    pub sunrise: String,
    pub sunset: String,
    pub uv: Option<f64>,
    pub wind_max: Option<f64>,
    pub gusts: Option<f64>,
    pub wind_dir: Option<f64>,
    pub hum_mean: Option<i64>,
    pub hum_min: Option<i64>,
    pub hum_max: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Forecast {
    pub place: String,
    pub temp: f64,
    pub feels: f64,
    pub humidity: i64,
    pub wind: f64,
    pub code: i64,
    pub is_day: bool,
    pub days: Vec<Day>,
    pub hours: Vec<Hour>,
}

impl Forecast {
    pub fn description(&self) -> &'static str {
        describe(self.code)
    }

    pub fn icon(&self) -> &'static str {
        icon_for(self.code, self.is_day)
    }

    /// As 24 horas de um dia (data ISO, ex.: 2026-11-19).
    pub fn hours_of(&self, day: &str) -> Vec<&Hour> {
        self.hours.iter().filter(|h| h.time.starts_with(day)).collect()
    }

    /// Chance de chuva (%) nesta hora ou na próxima, se for alta.
    pub fn rain_soon(&self, now: NaiveDateTime) -> Option<i64> {
        let wanted: Vec<String> = (0..2).map(|h| (now + Duration::hours(h)).format("%Y-%m-%dT%H:00").to_string()).collect();
        let best = self.hours.iter().filter(|h| wanted.contains(&h.time)).map(|h| h.rain).max().unwrap_or(0);
        (best >= RAIN_ALERT).then_some(best)
    }

    pub fn rain_soon_now(&self) -> Option<i64> {
        self.rain_soon(Local::now().naive_local())
    }
}

fn series<'a>(block: &'a Value, name: &str, index: usize) -> Option<&'a Value> {
    block.get(name).and_then(Value::as_array).and_then(|v| v.get(index)).filter(|v| !v.is_null())
}

fn num(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

pub fn parse_forecast(data: &Value, place_label: &str) -> Option<Forecast> {
    let cur = data.get("current")?;
    let empty = Value::Null;
    let daily = data.get("daily").unwrap_or(&empty);
    let hourly = data.get("hourly").unwrap_or(&empty);
    let times = |block: &Value| block.get("time").and_then(Value::as_array).cloned().unwrap_or_default();
    let hours: Vec<Hour> = times(hourly)
        .iter()
        .enumerate()
        .map(|(i, moment)| Hour {
            time: moment.as_str().unwrap_or("").to_string(),
            temp: num(series(hourly, "temperature_2m", i)).unwrap_or(0.0),
            feels: num(series(hourly, "apparent_temperature", i)),
            humidity: num(series(hourly, "relative_humidity_2m", i)),
            rain: num(series(hourly, "precipitation_probability", i)).unwrap_or(0.0) as i64,
            precip: Some(num(series(hourly, "precipitation", i)).unwrap_or(0.0)),
            code: num(series(hourly, "weather_code", i)).unwrap_or(0.0) as i64,
            is_day: num(series(hourly, "is_day", i)).unwrap_or(1.0) != 0.0,
            wind: num(series(hourly, "wind_speed_10m", i)),
            uv: num(series(hourly, "uv_index", i)),
        })
        .collect();
    let mut days = Vec::new();
    for (i, day) in times(daily).iter().enumerate() {
        let date = day.as_str().unwrap_or("").to_string();
        let humidity: Vec<f64> = hours.iter().filter(|h| h.time.starts_with(&date)).filter_map(|h| h.humidity).collect();
        let (mean, lo, hi) = if humidity.is_empty() {
            (None, None, None)
        } else {
            let sum: f64 = humidity.iter().sum();
            let lo = humidity.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = humidity.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            (Some((sum / humidity.len() as f64).round() as i64), Some(lo.round() as i64), Some(hi.round() as i64))
        };
        let text = |name: &str| series(daily, name, i).and_then(Value::as_str).unwrap_or("").to_string();
        days.push(Day {
            date,
            code: num(series(daily, "weather_code", i))? as i64,
            max: num(series(daily, "temperature_2m_max", i))?,
            min: num(series(daily, "temperature_2m_min", i))?,
            rain: num(series(daily, "precipitation_probability_max", i)).unwrap_or(0.0) as i64,
            precip: num(series(daily, "precipitation_sum", i)),
            feels_max: num(series(daily, "apparent_temperature_max", i)),
            feels_min: num(series(daily, "apparent_temperature_min", i)),
            sunrise: text("sunrise"),
            sunset: text("sunset"),
            uv: num(series(daily, "uv_index_max", i)),
            wind_max: num(series(daily, "wind_speed_10m_max", i)),
            gusts: num(series(daily, "wind_gusts_10m_max", i)),
            wind_dir: num(series(daily, "wind_direction_10m_dominant", i)),
            hum_mean: mean,
            hum_min: lo,
            hum_max: hi,
        });
    }
    Some(Forecast {
        place: place_label.into(),
        temp: num(cur.get("temperature_2m"))?,
        feels: num(cur.get("apparent_temperature"))?,
        humidity: num(cur.get("relative_humidity_2m"))? as i64,
        wind: num(cur.get("wind_speed_10m"))?,
        code: num(cur.get("weather_code"))? as i64,
        is_day: num(cur.get("is_day")).unwrap_or(1.0) != 0.0,
        days,
        hours,
    })
}

/// Resposta do ipinfo.io (`{"loc": "lat,lon"}`) ou do ipwho.is (`{"latitude": ...}`).
pub fn parse_ip_location(data: &Value) -> Option<Place> {
    if !data.is_object() || data.get("success") == Some(&Value::Bool(false)) {
        return None;
    }
    let (mut lat, mut lon) = (num(data.get("latitude")), num(data.get("longitude")));
    if (lat.is_none() || lon.is_none())
        && let Some((a, b)) = data.get("loc").and_then(Value::as_str).and_then(|l| l.split_once(','))
    {
        lat = a.trim().parse().ok();
        lon = b.trim().parse().ok();
    }
    let city = data.get("city").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if city.is_empty() {
        return None;
    }
    let text = |k: &str| data.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    Some(Place { name: city, country: text("country"), lat: lat?, lon: lon?, admin1: text("region") })
}

pub fn search(http: &dyn Http, query: &str, limit: usize) -> Vec<Place> {
    let query = query.trim();
    if query.chars().count() < 2 {
        return Vec::new();
    }
    let address = url(GEOCODE, &[("name", query.into()), ("count", limit.to_string()), ("language", "pt".into()), ("format", "json".into())]);
    let Ok(data) = http.json(&Request::get(address)) else { return Vec::new() };
    data.get("results")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|i| {
                    let text = |k: &str| i.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    Some(Place { name: text("name"), country: text("country"), lat: num(i.get("latitude"))?, lon: num(i.get("longitude"))?, admin1: text("admin1") })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Cidade aproximada pelo IP, para o clima funcionar sem configurar nada.
pub fn locate(http: &dyn Http) -> Option<Place> {
    IP_LOOKUPS.iter().find_map(|u| http.json(&Request::get(*u).timeout(8)).ok().and_then(|d| parse_ip_location(&d)))
}

fn cache_key(place: &Place) -> String {
    format!("wx2:{:.3},{:.3}", place.lat, place.lon)
}

/// Previsão guardada (até 20 min), sem rede.
pub fn cached(store: &Store, place: &Place) -> Option<Forecast> {
    store.cache_get(&cache_key(place), false).ok().flatten().and_then(|v| serde_json::from_value(v).ok())
}

pub fn forecast(http: &dyn Http, store: Option<&Store>, place: &Place, force: bool) -> Result<Forecast, String> {
    if !force
        && let Some(f) = store.and_then(|s| cached(s, place))
    {
        return Ok(f);
    }
    let address = url(
        FORECAST,
        &[
            ("latitude", place.lat.to_string()),
            ("longitude", place.lon.to_string()),
            ("current", "temperature_2m,relative_humidity_2m,apparent_temperature,weather_code,wind_speed_10m,is_day".into()),
            ("hourly", HOURLY.into()),
            ("daily", DAILY.into()),
            ("timezone", "auto".into()),
            ("forecast_days", "7".into()),
        ],
    );
    let data = http.json(&Request::get(address)).map_err(|e| e.to_string())?;
    let forecast = parse_forecast(&data, &place.label()).ok_or("Resposta inesperada do Open-Meteo.")?;
    if let (Some(store), Ok(value)) = (store, serde_json::to_value(&forecast)) {
        let _ = store.cache_set(&cache_key(place), &value, TTL);
    }
    Ok(forecast)
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use serde_json::json;

    use super::*;

    fn data() -> Value {
        json!({
            "current": {"temperature_2m": 26.4, "apparent_temperature": 28.1, "relative_humidity_2m": 60, "wind_speed_10m": 11.2, "weather_code": 2, "is_day": 0},
            "daily": {"time": ["2026-11-19", "2026-11-20"], "weather_code": [2, 61], "temperature_2m_max": [30, 25], "temperature_2m_min": [19, 18], "precipitation_probability_max": [10, 70]},
        })
    }

    #[test]
    fn parse_and_icons() {
        let f = parse_forecast(&data(), "São Paulo").unwrap();
        assert_eq!((f.temp, f.description(), f.icon()), (26.4, "Parcialmente nublado", "cloud-moon"));
        assert_eq!(f.days[1].rain, 70);
        assert_eq!((icon_for(0, true), icon_for(63, true), icon_for(95, true)), ("sun", "rain", "storm"));
        let place = Place { name: "Cachoeirinha".into(), country: "Brasil".into(), lat: -29.9, lon: -51.1, admin1: "RS".into() };
        assert_eq!(Place::from_json(&place.to_json()), Some(place.clone()));
        assert_eq!(place.label(), "Cachoeirinha, RS, Brasil");
        assert!(Place::from_json("").is_none() && Place::from_json("{bad").is_none());
        // O JSON gravado pelo Python (json.dumps(asdict)) também serve.
        let python = r#"{"name": "Porto", "country": "PT", "lat": 41.1, "lon": -8.6, "admin1": ""}"#;
        assert_eq!(Place::from_json(python).unwrap().lon, -8.6);
    }

    #[test]
    fn hourly_and_day_details() {
        let mut d = data();
        d["hourly"] = json!({
            "time": ["2026-11-19T00:00", "2026-11-19T01:00", "2026-11-20T00:00"],
            "temperature_2m": [20.0, 19.5, 18.0], "apparent_temperature": [21.0, 20.0, 17.0],
            "relative_humidity_2m": [80, 90, 70], "precipitation_probability": [10, null, 60],
            "precipitation": [0, 0.2, 1.4], "weather_code": [2, 3, 61], "wind_speed_10m": [5, 6, 12],
            "is_day": [0, 0, 0], "uv_index": [0, 0, 0],
        });
        d["daily"]["sunrise"] = json!(["2026-11-19T05:12", "2026-11-20T05:11"]);
        d["daily"]["uv_index_max"] = json!([9.2, 4.0]);
        d["daily"]["wind_direction_10m_dominant"] = json!([90, 225]);
        let f = parse_forecast(&d, "X").unwrap();
        assert_eq!(f.hours_of("2026-11-19").len(), 2);
        assert_eq!(f.hours_of("2026-11-19")[1].rain, 0);
        let today = &f.days[0];
        assert_eq!((today.hum_mean, today.hum_min, today.hum_max), (Some(85), Some(80), Some(90)));
        assert_eq!((today.sunrise.as_str(), today.uv), ("2026-11-19T05:12", Some(9.2)));
        assert_eq!((today.precip, today.gusts), (None, None)); // campo ausente não quebra
        assert_eq!((wind_direction(Some(90.0)), wind_direction(Some(225.0)), wind_direction(Some(359.0))), ("L".into(), "SO".into(), "N".into()));
        assert_eq!((uv_level(Some(9.2)), uv_level(Some(1.0)), uv_level(None)), ("Muito alto", "Baixo", ""));
        let old = parse_forecast(&data(), "X").unwrap();
        assert!(old.hours.is_empty() && old.days[0].hum_mean.is_none());
        // Ida e volta pelo cache (mesmo formato do Python).
        let back: Forecast = serde_json::from_value(serde_json::to_value(&f).unwrap()).unwrap();
        assert_eq!(back, f);
    }

    #[test]
    fn rain_soon_and_ip_location() {
        let hours = [(13, 10), (14, 30), (15, 75), (16, 90)].iter().map(|(h, r)| Hour { time: format!("2026-11-20T{h:02}:00"), rain: *r, ..Default::default() }).collect();
        let f = Forecast { hours, ..Default::default() };
        let at = |h, m| NaiveDate::from_ymd_opt(2026, 11, 20).unwrap().and_hms_opt(h, m, 0).unwrap();
        assert_eq!(f.rain_soon(at(13, 40)), None); // 13h e 14h: chance baixa
        assert_eq!(f.rain_soon(at(14, 5)), Some(75));
        let ipinfo = parse_ip_location(&json!({"city": "Cachoeirinha", "region": "RS", "country": "BR", "loc": "-29.9,-51.1"})).unwrap();
        assert_eq!((ipinfo.name.as_str(), ipinfo.lat, ipinfo.admin1.as_str()), ("Cachoeirinha", -29.9, "RS"));
        assert_eq!(parse_ip_location(&json!({"success": true, "city": "Porto", "latitude": 41.1, "longitude": -8.6})).unwrap().lon, -8.6);
        assert!(parse_ip_location(&json!({"success": false})).is_none() && parse_ip_location(&json!({"loc": "1,2"})).is_none());
    }
}
