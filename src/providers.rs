use crate::instruments::{
    finite_number, infer_instrument, instrument_key, is_valid_crypto_symbol, normalize_crypto_code,
    normalize_instrument, parse_explicit_crypto_pair, same_instrument, search_crypto_catalog,
    strip_yahoo_crypto_cmc_suffix, Instrument, Market, RawInstrument, MAX_SEARCH_RESULTS,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use wox_plugin::types::{HttpFetchBatchOption, HttpFetchOption};
use wox_plugin::{Context, WoxApi};

pub const QUOTE_TTL_SECS: u64 = 60;
const REQUEST_TIMEOUT_MS: i32 = 8000;
// Yahoo rejects the entire request when more than 20 symbols are supplied.
const YAHOO_SPARK_LIMIT: usize = 20;
// Interactive queries and widget-only refreshes can expire after 5 seconds.
// Leave time for Chart to recover a stalled Spark batch.
const SPARK_TIMEOUT_MS: i32 = 2500;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    Tencent,
    Yahoo,
    Binance,
}

impl ProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderId::Tencent => "tencent",
            ProviderId::Yahoo => "yahoo",
            ProviderId::Binance => "binance",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            ProviderId::Tencent => "source_tencent",
            ProviderId::Yahoo => "source_yahoo",
            ProviderId::Binance => "source_binance",
        }
    }

    pub fn markets(self) -> &'static [Market] {
        match self {
            ProviderId::Tencent => &[Market::A, Market::Hk, Market::Us],
            ProviderId::Yahoo => &[Market::Us, Market::Hk, Market::A, Market::Crypto],
            ProviderId::Binance => &[Market::Crypto],
        }
    }

    pub fn symbol_for(self, instrument: &Instrument) -> String {
        match self {
            ProviderId::Tencent => match instrument.market {
                Market::A => {
                    let prefix = if instrument.quote_id.starts_with("0.")
                        || instrument.code.starts_with('0')
                        || instrument.code.starts_with('3')
                    {
                        "sz"
                    } else {
                        "sh"
                    };
                    format!("{prefix}{}", instrument.code)
                }
                Market::Hk => format!("hk{}", instrument.code),
                Market::Us => format!("us{}", instrument.code),
                Market::Crypto => String::new(),
            },
            ProviderId::Yahoo => match instrument.market {
                // Yahoo separates US share classes with a hyphen (e.g. BRK-B).
                Market::Us => instrument.code.replace('.', "-"),
                Market::Hk => {
                    let num: u64 = instrument.code.parse().unwrap_or(0);
                    format!("{:04}.HK", num)
                }
                Market::A => {
                    let suffix = if instrument.quote_id.starts_with("0.")
                        || instrument.code.starts_with('0')
                        || instrument.code.starts_with('3')
                    {
                        "SZ"
                    } else {
                        "SS"
                    };
                    format!("{}.{}", instrument.code, suffix)
                }
                Market::Crypto => {
                    if instrument.quote_id.ends_with("-USD") {
                        instrument.quote_id.clone()
                    } else {
                        format!("{}-USD", instrument.code)
                    }
                }
            },
            ProviderId::Binance => match instrument.market {
                Market::Crypto => {
                    if instrument.code.eq_ignore_ascii_case("USDT") {
                        String::new()
                    } else {
                        format!("{}USDT", instrument.code)
                    }
                }
                _ => String::new(),
            },
        }
    }

    pub fn page_url(self, instrument: &Instrument) -> String {
        match self {
            ProviderId::Tencent => {
                let sym = self.symbol_for(instrument);
                if sym.is_empty() {
                    String::new()
                } else {
                    format!("https://gu.qq.com/{sym}")
                }
            }
            ProviderId::Yahoo => format!(
                "https://finance.yahoo.com/quote/{}",
                url_encode(&self.symbol_for(instrument))
            ),
            ProviderId::Binance => format!(
                "https://www.binance.com/en/trade/{}_USDT",
                url_encode(&instrument.code)
            ),
        }
    }
}

pub fn market_provider_order(market: Market) -> &'static [ProviderId] {
    match market {
        // One Tencent batch covers a market. Only unresolved symbols need Yahoo.
        Market::A | Market::Hk => &[ProviderId::Tencent, ProviderId::Yahoo],
        // Yahoo includes regular and extended prices in one response. Query it
        // once, then batch any misses without repeating the failed session lookup.
        Market::Us => &[ProviderId::Yahoo, ProviderId::Tencent],
        Market::Crypto => &[ProviderId::Binance, ProviderId::Yahoo],
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtendedSession {
    pub session: String,
    pub price: f64,
    pub change: Option<f64>,
    pub change_percent: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    pub provider_id: ProviderId,
    pub symbol: String,
    pub market: Market,
    pub quote_id: String,
    pub code: String,
    pub name: String,
    pub price: f64,
    pub change: Option<f64>,
    pub change_percent: Option<f64>,
    pub currency: String,
    pub time: u64,
    pub page_url: String,
    pub extended: Option<ExtendedSession>,
}

#[derive(Debug, Clone)]
enum CachedEntry {
    Quote(Quote),
    Search(Vec<Instrument>),
    History(crate::history::HistorySeries),
}

pub struct TtlCache {
    ttl_secs: u64,
    entries: HashMap<String, (u64, CachedEntry)>,
}

impl TtlCache {
    pub fn new(ttl_secs: u64) -> Self {
        Self {
            ttl_secs,
            entries: HashMap::new(),
        }
    }

    pub fn get_quote(&mut self, key: &str, now_secs: u64) -> Option<Quote> {
        match self.get_raw(key, now_secs) {
            Some(CachedEntry::Quote(q)) => Some(q),
            _ => None,
        }
    }

    pub fn set_quote(&mut self, key: String, quote: Quote, now_secs: u64) {
        self.entries
            .insert(key, (now_secs + self.ttl_secs, CachedEntry::Quote(quote)));
    }

    pub fn get_search(&mut self, key: &str, now_secs: u64) -> Option<Vec<Instrument>> {
        match self.get_raw(key, now_secs) {
            Some(CachedEntry::Search(v)) => Some(v),
            _ => None,
        }
    }

    pub fn set_search(&mut self, key: String, items: Vec<Instrument>, now_secs: u64) {
        self.entries
            .insert(key, (now_secs + self.ttl_secs, CachedEntry::Search(items)));
    }

    pub fn get_history(&mut self, key: &str, now_secs: u64) -> Option<crate::history::HistorySeries> {
        match self.get_raw(key, now_secs) {
            Some(CachedEntry::History(h)) => Some(h),
            _ => None,
        }
    }

    pub fn set_history(
        &mut self,
        key: String,
        history: crate::history::HistorySeries,
        now_secs: u64,
    ) {
        self.entries.insert(
            key,
            (now_secs + self.ttl_secs, CachedEntry::History(history)),
        );
    }

    fn get_raw(&mut self, key: &str, now_secs: u64) -> Option<CachedEntry> {
        let Some((expires, _)) = self.entries.get(key) else {
            return None;
        };
        if *expires <= now_secs {
            self.entries.remove(key);
            return None;
        }
        self.entries.get(key).map(|(_, v)| v.clone())
    }
}

pub fn quote_cache_key(provider_id: ProviderId, symbol: &str) -> String {
    format!("quote:{}:{}", provider_id.as_str(), symbol)
}

pub fn currency_for_market(market: Market) -> &'static str {
    match market {
        Market::Hk => "HKD",
        Market::Us | Market::Crypto => "USD",
        Market::A => "CNY",
    }
}

pub trait HttpFetcher {
    fn get_text(&self, url: &str) -> Result<String, String>;
    fn get_batch_text(&self, urls: &[String], _timeout_ms: i32) -> Vec<Result<String, String>> {
        urls.iter().map(|u| self.get_text(u)).collect()
    }
}

pub struct WoxHttpFetcher<'a> {
    pub ctx: &'a Context,
    pub api: &'a WoxApi,
}

fn build_fetch_option(url: &str) -> HttpFetchOption {
    let response_binary = url.to_ascii_lowercase().contains("qt.gtimg.cn");
    HttpFetchOption::new(url)
        .method("GET")
        .header("User-Agent", USER_AGENT)
        .header("Accept", "*/*")
        .timeout_ms(REQUEST_TIMEOUT_MS)
        .response_binary(response_binary)
}

fn decode_http_result(url: &str, res: wox_plugin::types::HttpFetchResult) -> Result<String, String> {
    if !res.success {
        return Err(if res.err_msg.is_empty() {
            format!("HTTP {} for {url}", res.status_code)
        } else {
            res.err_msg
        });
    }
    if res.status_code >= 400 {
        return Err(format!("HTTP {} for {url}", res.status_code));
    }
    if !res.body_base64.is_empty() {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(res.body_base64.as_bytes())
            .map_err(|e| format!("base64 decode error for {url}: {e}"))?;
        let ct = res
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.to_ascii_lowercase())
            .unwrap_or_default();
        if ct.contains("gbk") || ct.contains("gb2312") || url.to_ascii_lowercase().contains("gtimg.cn")
        {
            let (cow, _, _) = encoding_rs::GBK.decode(&bytes);
            return Ok(cow.into_owned());
        }
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    Ok(res.body)
}

impl HttpFetcher for WoxHttpFetcher<'_> {
    fn get_text(&self, url: &str) -> Result<String, String> {
        let res = self.api.http_fetch(self.ctx, build_fetch_option(url));
        match decode_http_result(url, res) {
            Ok(v) => Ok(v),
            Err(err) if is_transient_error(&err) => {
                let retry = self.api.http_fetch(self.ctx, build_fetch_option(url));
                decode_http_result(url, retry)
            }
            Err(err) => Err(err),
        }
    }

    fn get_batch_text(&self, urls: &[String], timeout_ms: i32) -> Vec<Result<String, String>> {
        if urls.is_empty() {
            return Vec::new();
        }
        let requests: Vec<HttpFetchOption> = urls
            .iter()
            .map(|u| build_fetch_option(u).timeout_ms(timeout_ms))
            .collect();
        let batch = self.api.http_fetch_batch(
            self.ctx,
            HttpFetchBatchOption::new(requests).max_concurrency(12),
        );
        if !batch.success && batch.results.is_empty() {
            return urls.iter().map(|_| Err(batch.err_msg.clone())).collect();
        }
        urls.iter()
            .zip(batch.results)
            .map(|(url, res)| decode_http_result(url, res))
            .collect()
    }
}

fn is_transient_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("timeout")
        || lower.contains("econnreset")
        || lower.contains("socket hang up")
        || lower.contains("eof")
}

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => {
                out.push('%');
                out.push(hex_upper(byte >> 4));
                out.push(hex_upper(byte & 0x0f));
            }
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        _ => (b'A' + (nibble - 10)) as char,
    }
}

/// Parses a Tencent exchange timestamp (`20250401153000` or `2025-04-01 15:30:00` in UTC+8).
/// US dashed strings without an explicit zone return 0 so a wrong offset is never shown.
pub fn parse_exchange_time(text: &str, symbol: &str) -> u64 {
    let trimmed = text.trim();
    if trimmed.len() == 14 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let year: i64 = trimmed[0..4].parse().unwrap_or(0);
        let month: u32 = trimmed[4..6].parse().unwrap_or(0);
        let day: u32 = trimmed[6..8].parse().unwrap_or(0);
        let hour: u32 = trimmed[8..10].parse().unwrap_or(0);
        let minute: u32 = trimmed[10..12].parse().unwrap_or(0);
        let second: u32 = trimmed[12..14].parse().unwrap_or(0);
        return unix_from_utc8(year, month, day, hour, minute, second);
    }
    if trimmed.len() == 19 && !symbol.to_ascii_lowercase().starts_with("us") {
        let b = trimmed.as_bytes();
        if b[4] == b'-' && b[7] == b'-' && (b[10] == b' ' || b[10] == b'T') && b[13] == b':' && b[16] == b':' {
            let year: i64 = trimmed[0..4].parse().unwrap_or(0);
            let month: u32 = trimmed[5..7].parse().unwrap_or(0);
            let day: u32 = trimmed[8..10].parse().unwrap_or(0);
            let hour: u32 = trimmed[11..13].parse().unwrap_or(0);
            let minute: u32 = trimmed[14..16].parse().unwrap_or(0);
            let second: u32 = trimmed[17..19].parse().unwrap_or(0);
            return unix_from_utc8(year, month, day, hour, minute, second);
        }
    }
    0
}

fn unix_from_utc8(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> u64 {
    if !(1970..=2100).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return 0;
    }
    let days = days_from_civil(year, month, day);
    let secs = days * 86400 + (hour as i64) * 3600 + (minute as i64) * 60 + (second as i64) - 8 * 3600;
    if secs > 0 { secs as u64 } else { 0 }
}

// Howard Hinnant's civil-from-days / days-from-civil algorithm.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn parse_tencent_quotes(text: &str) -> Vec<Quote> {
    let mut quotes = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find("v_") {
        rest = &rest[pos + 2..];
        let Some(eq_quote) = rest.find("=\"") else {
            break;
        };
        let symbol = &rest[..eq_quote];
        if symbol.is_empty()
            || !symbol
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            continue;
        }
        let after = &rest[eq_quote + 2..];
        let Some(end_quote) = after.find('"') else {
            break;
        };
        let payload = &after[..end_quote];
        rest = &after[end_quote + 1..];

        let parts: Vec<&str> = payload.split('~').collect();
        let price = parts
            .get(3)
            .and_then(|s| s.trim().replace(',', "").parse::<f64>().ok())
            .filter(|p| p.is_finite() && *p > 0.0);
        let Some(price) = price else {
            continue;
        };
        let lower_sym = symbol.to_ascii_lowercase();
        let currency = if lower_sym.starts_with("hk") {
            "HKD"
        } else if lower_sym.starts_with("us") {
            "USD"
        } else {
            "CNY"
        };
        let raw_code = parts.get(2).copied().unwrap_or("");
        let code = raw_code.split('.').next().unwrap_or(raw_code).to_string();
        let time_text = parts.get(30).copied().unwrap_or("");
        let parse_part = |idx: usize| -> Option<f64> {
            parts
                .get(idx)
                .and_then(|s| s.trim().replace(',', "").parse::<f64>().ok())
                .filter(|v| v.is_finite())
        };
        quotes.push(Quote {
            provider_id: ProviderId::Tencent,
            symbol: symbol.to_string(),
            market: Market::A,
            quote_id: String::new(),
            code,
            name: parts.get(1).copied().unwrap_or("").to_string(),
            price,
            change: parse_part(31),
            change_percent: parse_part(32),
            currency: currency.to_string(),
            time: parse_exchange_time(time_text, symbol),
            page_url: String::new(),
            extended: None,
        });
    }
    quotes
}

pub fn extended_session(meta: &serde_json::Value, now_secs: u64) -> Option<ExtendedSession> {
    let regular = finite_number(&meta["regularMarketPrice"]).filter(|v| *v > 0.0)?;
    let price = finite_number(&meta["fulldayPrice"]).filter(|v| *v > 0.0)?;
    if (price - regular).abs() < 0.01_f64.max(regular * 0.00005) {
        return None;
    }
    let period = &meta["currentTradingPeriod"];
    let reg_start = finite_number(&period["regular"]["start"]).unwrap_or(0.0) as u64;
    let reg_end = finite_number(&period["regular"]["end"]).unwrap_or(0.0) as u64;
    if now_secs >= reg_start && now_secs < reg_end {
        return None;
    }
    let pre_start = finite_number(&period["pre"]["start"]).unwrap_or(0.0) as u64;
    let pre_end = finite_number(&period["pre"]["end"]).unwrap_or(0.0) as u64;
    let session = if now_secs >= pre_start && now_secs < pre_end {
        "pre"
    } else {
        "post"
    };
    Some(ExtendedSession {
        session: session.to_string(),
        price,
        change: finite_number(&meta["fulldayChange"]),
        change_percent: finite_number(&meta["fulldayChangePercent"]),
    })
}

pub fn parse_yahoo_chart(
    payload: &str,
    requested_symbol: &str,
    now_secs: u64,
) -> Result<Quote, String> {
    let body: serde_json::Value =
        serde_json::from_str(payload).map_err(|e| format!("yahoo json: {e}"))?;
    let result = body["chart"]["result"]
        .as_array()
        .and_then(|arr| arr.first());
    let Some(meta) = result.and_then(|r| r.get("meta")).filter(|m| m.is_object()) else {
        let msg = if body["chart"]["error"].is_null() {
            "yahoo quote missing"
        } else {
            "yahoo quote failed"
        };
        return Err(msg.to_string());
    };
    parse_yahoo_meta(meta, requested_symbol, now_secs)
}

// Chart and Spark expose the same pricing and trading-period fields under meta.
fn parse_yahoo_meta(
    meta: &serde_json::Value,
    requested_symbol: &str,
    now_secs: u64,
) -> Result<Quote, String> {
    let price = finite_number(&meta["regularMarketPrice"])
        .filter(|p| *p > 0.0)
        .ok_or_else(|| "yahoo price missing".to_string())?;
    let is_crypto = meta["instrumentType"].as_str() == Some("CRYPTOCURRENCY");
    let prev_close = finite_number(&meta["chartPreviousClose"])
        .or_else(|| finite_number(&meta["previousClose"]));
    let change = finite_number(&meta["regularMarketChange"])
        .or_else(|| {
            if is_crypto {
                finite_number(&meta["fulldayChange"])
            } else {
                None
            }
        })
        .or_else(|| prev_close.filter(|p| *p > 0.0).map(|p| price - p));
    let meta_sym = meta["symbol"].as_str().unwrap_or(requested_symbol);
    let symbol = if requested_symbol.is_empty() {
        meta_sym.to_string()
    } else {
        requested_symbol.to_string()
    };
    let code = meta_sym.split('.').next().unwrap_or(meta_sym).to_string();
    let raw_name = meta["shortName"]
        .as_str()
        .or_else(|| meta["longName"].as_str())
        .or_else(|| meta["symbol"].as_str())
        .unwrap_or(&code);
    let name = if is_crypto {
        raw_name
            .strip_suffix(" USD")
            .filter(|s| !s.is_empty())
            .unwrap_or(raw_name)
            .to_string()
    } else {
        raw_name.to_string()
    };
    Ok(Quote {
        provider_id: ProviderId::Yahoo,
        symbol,
        market: if is_crypto {
            Market::Crypto
        } else {
            Market::Us
        },
        quote_id: String::new(),
        code,
        name,
        price,
        change,
        // A one-day response may omit the percentage while still giving the close.
        change_percent: finite_number(&meta["regularMarketChangePercent"]).or_else(|| {
            let close = prev_close.filter(|v| *v > 0.0 && !is_crypto)?;
            Some((price - close) / close * 100.0).filter(|v| v.is_finite())
        }),
        currency: meta["currency"].as_str().unwrap_or("").to_string(),
        time: finite_number(&meta["regularMarketTime"])
            .map(|v| v.max(0.0) as u64)
            .unwrap_or(0),
        page_url: String::new(),
        extended: extended_session(meta, now_secs),
    })
}

pub fn parse_binance_ticker(payload: &str) -> Result<Quote, String> {
    let body: serde_json::Value =
        serde_json::from_str(payload).map_err(|e| format!("binance json: {e}"))?;
    let price = finite_number(&body["lastPrice"])
        .filter(|p| *p > 0.0)
        .ok_or_else(|| "binance price missing".to_string())?;
    let symbol = body["symbol"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "binance symbol missing".to_string())?;
    let code = symbol.strip_suffix("USDT").unwrap_or(symbol).to_string();
    let time = finite_number(&body["closeTime"])
        .map(|v| (v.max(0.0) as u64) / 1000)
        .unwrap_or(0);
    Ok(Quote {
        provider_id: ProviderId::Binance,
        symbol: symbol.to_string(),
        market: Market::Crypto,
        quote_id: String::new(),
        code,
        name: String::new(),
        price,
        change: finite_number(&body["priceChange"]),
        change_percent: finite_number(&body["priceChangePercent"]),
        currency: "USD".to_string(),
        time,
        page_url: String::new(),
        extended: None,
    })
}

fn yahoo_search_hit(hit: &serde_json::Value) -> Option<RawInstrument> {
    let quote_type = hit["quoteType"].as_str().unwrap_or("");
    let symbol = hit["symbol"].as_str().unwrap_or("").to_ascii_uppercase();
    let raw_name = hit["shortname"]
        .as_str()
        .or_else(|| hit["longname"].as_str())
        .or_else(|| hit["shortName"].as_str())
        .unwrap_or(&symbol);

    if quote_type == "CRYPTOCURRENCY" {
        let raw_base = symbol.strip_suffix("-USD")?;
        let clean_code = strip_yahoo_crypto_cmc_suffix(raw_base);
        if !is_valid_crypto_symbol(clean_code) {
            return None;
        }
        let quote_id = if symbol == format!("{clean_code}-USD") {
            String::new()
        } else {
            symbol.clone()
        };
        let name = raw_name
            .strip_suffix(" USD")
            .filter(|s| !s.is_empty())
            .unwrap_or(raw_name)
            .to_string();
        return Some(RawInstrument {
            market: "crypto".to_string(),
            code: serde_json::Value::String(clean_code.to_string()),
            name,
            quote_id,
            ..Default::default()
        });
    }

    if !quote_type.is_empty() && quote_type != "EQUITY" {
        return None;
    }
    let name = raw_name.to_string();
    if let Some(code) = symbol.strip_suffix(".SS") {
        return Some(RawInstrument {
            market: "a".to_string(),
            code: serde_json::Value::String(code.to_string()),
            name,
            quote_id: format!("1.{code}"),
            ..Default::default()
        });
    }
    if let Some(code) = symbol.strip_suffix(".SZ") {
        return Some(RawInstrument {
            market: "a".to_string(),
            code: serde_json::Value::String(code.to_string()),
            name,
            quote_id: format!("0.{code}"),
            ..Default::default()
        });
    }
    if let Some(code) = symbol.strip_suffix(".HK") {
        return Some(RawInstrument {
            market: "hk".to_string(),
            code: serde_json::Value::String(code.to_string()),
            name,
            quote_id: format!("116.{:0>5}", code.trim_start_matches('0')),
            ..Default::default()
        });
    }
    if crate::instruments::is_valid_us_symbol(&symbol) {
        return Some(RawInstrument {
            market: "us".to_string(),
            code: serde_json::Value::String(symbol),
            name,
            ..Default::default()
        });
    }
    None
}

fn tencent_search_url(text: &str) -> String {
    format!("https://smartbox.gtimg.cn/s3/?t=all&q={}", url_encode(text))
}

// Smartbox returns a quoted string containing escaped names, not a JSON object.
// Parse the string as data and admit only equity rows for the requested markets.
fn parse_tencent_search_body(
    body: &str,
    query: &str,
    markets: &[Market],
) -> Result<Vec<Instrument>, String> {
    let payload = body
        .trim()
        .trim_end_matches(';')
        .strip_prefix("v_hint=")
        .ok_or("invalid Tencent search response")?;
    let rows: String = serde_json::from_str(payload).map_err(|e| e.to_string())?;
    let mut exact = Vec::new();
    let mut partial = Vec::new();
    for row in rows.split('^') {
        let mut fields = row.split('~');
        let (Some(exchange), Some(symbol), Some(name), Some(pinyin), Some(kind)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        let (market, code) = match (exchange, kind) {
            ("sh" | "sz", "GP-A" | "GP-A-KCB" | "GP-A-CYB") => (Market::A, symbol),
            ("hk", "GP") => (Market::Hk, symbol),
            // Only the final suffix describes the exchange, e.g. brk.b.n.
            ("us", "GP") => (
                Market::Us,
                symbol.rsplit_once('.').map_or(symbol, |(code, _)| code),
            ),
            _ => continue,
        };
        if !markets.contains(&market) || blocked_security(name) {
            continue;
        }
        let Some(mut item) = infer_instrument(code).filter(|item| item.market == market) else {
            continue;
        };
        if !name.is_empty() {
            item.name = name.to_string();
        }
        let matches = item.code.eq_ignore_ascii_case(query)
            || item.name.eq_ignore_ascii_case(query)
            || pinyin.eq_ignore_ascii_case(query)
            || (market == Market::Hk
                && item.code.trim_start_matches('0') == query.trim_start_matches('0'));
        if matches {
            exact.push(item);
        } else {
            partial.push(item);
        }
    }
    Ok(if exact.is_empty() { partial } else { exact })
}

fn blocked_security(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "债",
        "指数",
        "基金",
        "窝轮",
        "牛熊",
        "权证",
        "界内证",
        "notes",
        "bond",
        "warrant",
        "preferred",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|token| token == "etf")
        || lower.ends_with("-r")
}

fn yahoo_search_url(text: &str) -> String {
    format!(
        "https://query1.finance.yahoo.com/v1/finance/search?q={}&quotesCount=10&newsCount=0&enableFuzzyQuery=false",
        url_encode(text)
    )
}

fn parse_yahoo_search_body(body: &str) -> Result<Vec<Instrument>, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("yahoo search json: {e}"))?;
    let hits = parsed["quotes"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(yahoo_search_hit)
                .filter_map(|r| normalize_instrument(&r))
                .collect()
        })
        .unwrap_or_default();
    Ok(hits)
}

// Borrow each record from the response so the WASM heap holds only one
// decoded metadata tree at a time, even for a full batch.
#[derive(Deserialize)]
struct SparkResponse<'a> {
    #[serde(borrow)]
    spark: SparkRows<'a>,
}

#[derive(Deserialize)]
struct SparkRows<'a> {
    #[serde(borrow)]
    result: Vec<&'a serde_json::value::RawValue>,
}

// Spark may reorder or omit symbols even on HTTP 200. Match each result to
// its own batch and leave unresolved rows for the single-symbol Chart pass.
fn fetch_yahoo_spark(symbols: &[&str], fetcher: &dyn HttpFetcher, now_secs: u64) -> Vec<Quote> {
    let chunks = symbols.chunks(YAHOO_SPARK_LIMIT);
    let urls: Vec<_> = chunks.clone()
        .map(|chunk| {
            let codes = chunk
                .iter()
                .map(|s| url_encode(s))
                .collect::<Vec<_>>()
                .join(",");
            format!("https://query1.finance.yahoo.com/v7/finance/spark?symbols={codes}&range=1d&interval=1d&includePrePost=true")
        })
        .collect();
    let mut quotes = Vec::new();
    for (chunk, response) in chunks.zip(fetcher.get_batch_text(&urls, SPARK_TIMEOUT_MS)) {
        let Ok(body) = response else { continue };
        let Ok(data) = serde_json::from_str::<SparkResponse>(&body) else {
            continue;
        };
        for raw in data.spark.result {
            let Ok(row) = serde_json::from_str::<serde_json::Value>(raw.get()) else {
                continue;
            };
            let Some(symbol) = row["symbol"].as_str() else {
                continue;
            };
            let meta = &row["response"][0]["meta"];
            if !chunk.contains(&symbol) || meta["symbol"].as_str() != Some(symbol) {
                continue;
            }
            if let Ok(quote) = parse_yahoo_meta(meta, symbol, now_secs) {
                quotes.push(quote);
            }
        }
    }
    quotes
}

// Each provider pass contains one market. Single lookups and non-US markets
// keep their existing Chart requests without an extra network round trip.
fn fetch_yahoo_quotes(
    items: &[(Instrument, String)],
    fetcher: &dyn HttpFetcher,
    now_secs: u64,
) -> Result<Vec<Quote>, String> {
    let mut pending: Vec<_> = items.iter().map(|(_, s)| s.as_str()).collect();
    let mut quotes = Vec::new();
    if items.len() > 1 && items[0].0.market == Market::Us {
        quotes = fetch_yahoo_spark(&pending, fetcher, now_secs);
        let resolved: HashSet<_> = quotes.iter().map(|q| q.symbol.as_str()).collect();
        pending.retain(|s| !resolved.contains(s));
        if pending.is_empty() {
            return Ok(quotes);
        }
    }
    let urls: Vec<_> = pending
        .iter()
        .map(|sym| {
            format!(
                "https://query1.finance.yahoo.com/v8/finance/chart/{}?interval=1d&range=1d&includePrePost=true",
                url_encode(sym)
            )
        })
        .collect();
    let mut first_err = None;
    for (symbol, response) in pending
        .into_iter()
        .zip(fetcher.get_batch_text(&urls, REQUEST_TIMEOUT_MS))
    {
        match response.and_then(|body| parse_yahoo_chart(&body, symbol, now_secs)) {
            Ok(quote) => quotes.push(quote),
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    if quotes.is_empty() {
        Err(first_err.unwrap_or_else(|| "yahoo quote failed".to_string()))
    } else {
        Ok(quotes)
    }
}

fn fetch_provider_quotes(
    provider: ProviderId,
    items: &[(Instrument, String)],
    fetcher: &dyn HttpFetcher,
    now_secs: u64,
) -> Result<Vec<Quote>, String> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    match provider {
        ProviderId::Tencent => {
            let joined: String = items
                .iter()
                .map(|(_, s)| s.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let url = format!("https://qt.gtimg.cn/q={joined}");
            let body = fetcher.get_text(&url)?;
            let parsed = parse_tencent_quotes(&body);
            let by_sym: HashMap<String, Quote> = parsed
                .into_iter()
                .map(|q| (q.symbol.to_ascii_lowercase(), q))
                .collect();
            Ok(items
                .iter()
                .filter_map(|(_, sym)| {
                    let mut quote = by_sym.get(&sym.to_ascii_lowercase())?.clone();
                    // The outer lookup uses the exact requested symbol.
                    quote.symbol = sym.clone();
                    Some(quote)
                })
                .collect())
        }
        ProviderId::Yahoo => fetch_yahoo_quotes(items, fetcher, now_secs),
        ProviderId::Binance => {
            let urls: Vec<String> = items
                .iter()
                .map(|(_, sym)| {
                    format!(
                        "https://data-api.binance.vision/api/v3/ticker/24hr?symbol={}",
                        url_encode(sym)
                    )
                })
                .collect();
            let responses = fetcher.get_batch_text(&urls, REQUEST_TIMEOUT_MS);
            let mut quotes = Vec::new();
            let mut first_err: Option<String> = None;
            for ((_, sym), resp) in items.iter().zip(responses) {
                match resp.and_then(|body| parse_binance_ticker(&body)) {
                    Ok(mut q) if q.price > 0.0 => {
                        q.symbol = sym.clone();
                        quotes.push(q);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
            }
            if !quotes.is_empty() {
                Ok(quotes)
            } else {
                Err(first_err.unwrap_or_else(|| "binance quote failed".to_string()))
            }
        }
    }
}

pub struct SearchOutcome {
    pub provider_id: String,
    pub instruments: Vec<Instrument>,
}

fn narrow_yahoo_crypto_hits(hits: Vec<Instrument>, query: &str) -> Vec<Instrument> {
    let mut deduped: Vec<Instrument> = Vec::new();
    for item in hits {
        if item.market != Market::Crypto {
            continue;
        }
        if !deduped.iter().any(|existing| same_instrument(existing, &item)) {
            deduped.push(item);
        }
    }
    let needle = query.trim();
    let exact: Vec<Instrument> = deduped
        .iter()
        .filter(|item| {
            item.code.eq_ignore_ascii_case(needle) || item.name.eq_ignore_ascii_case(needle)
        })
        .cloned()
        .collect();
    if !exact.is_empty() {
        exact
    } else {
        deduped
    }
}

pub fn search_with_fallback(
    text: &str,
    markets: &[Market],
    cache: &mut TtlCache,
    now_secs: u64,
    fetcher: &dyn HttpFetcher,
    failures: &mut Vec<String>,
) -> Result<SearchOutcome, String> {
    let trimmed = text.trim();
    let stock_markets: Vec<Market> = markets
        .iter()
        .copied()
        .filter(|m| *m != Market::Crypto)
        .collect();
    let want_crypto = markets.contains(&Market::Crypto);
    let explicit_crypto = parse_explicit_crypto_pair(trimmed);
    let (catalog_hits, catalog_exact) = if want_crypto {
        search_crypto_catalog(trimmed)
    } else {
        (Vec::new(), false)
    };

    let initial_failures = failures.len();
    let want_stocks = !stock_markets.is_empty()
        && explicit_crypto.is_none()
        && !(catalog_exact && !trimmed.is_ascii());
    let mut stock_hits = Vec::new();
    let mut stock_provider = None;
    if want_stocks {
        let key = format!(
            "search:tencent:{}:{}",
            stock_markets
                .iter()
                .map(|m| m.as_str())
                .collect::<Vec<_>>()
                .join(","),
            trimmed.to_ascii_lowercase()
        );
        if let Some(cached) = cache.get_search(&key, now_secs) {
            stock_hits = cached;
        } else {
            match fetcher
                .get_text(&tencent_search_url(trimmed))
                .and_then(|body| parse_tencent_search_body(&body, trimmed, &stock_markets))
            {
                Ok(items) => {
                    if !items.is_empty() {
                        cache.set_search(key, items.clone(), now_secs);
                    }
                    stock_hits = items;
                }
                Err(err) => failures.push(format!("tencent: {err}")),
            }
        }
        if !stock_hits.is_empty() {
            stock_provider = Some(ProviderId::Tencent.as_str());
        }
    }

    // One Yahoo result can cover both stock fallback and non-catalog crypto.
    let need_crypto = want_crypto
        && !catalog_exact
        && !trimmed.bytes().all(|b| b.is_ascii_digit())
        && stock_hits.is_empty();
    let mut yahoo_all_hits = None;
    if !trimmed.is_empty()
        && trimmed.is_ascii()
        && ((want_stocks && stock_hits.is_empty()) || need_crypto)
    {
        let key = format!("search:yahoo:all:{}", trimmed.to_ascii_lowercase());
        if let Some(cached) = cache.get_search(&key, now_secs) {
            yahoo_all_hits = Some(cached);
        } else {
            match fetcher
                .get_text(&yahoo_search_url(trimmed))
                .and_then(|body| parse_yahoo_search_body(&body))
            {
                Ok(items) => {
                    if !items.is_empty() {
                        cache.set_search(key, items.clone(), now_secs);
                    }
                    yahoo_all_hits = Some(items);
                }
                Err(err) => failures.push(format!("yahoo: {err}")),
            }
        }
        if stock_hits.is_empty() && want_stocks {
            if let Some(hits) = &yahoo_all_hits {
                stock_hits = hits
                    .iter()
                    .filter(|item| stock_markets.contains(&item.market))
                    .take(MAX_SEARCH_RESULTS)
                    .cloned()
                    .collect();
                if !stock_hits.is_empty() {
                    stock_provider = Some(ProviderId::Yahoo.as_str());
                }
            }
        }
    }

    let mut crypto_hits: Vec<Instrument> = Vec::new();
    let mut crypto_provider: Option<&'static str> = None;
    if want_crypto {
        if !catalog_hits.is_empty() {
            crypto_provider = Some("crypto");
            for item in &catalog_hits {
                if !crypto_hits.iter().any(|h| same_instrument(h, item)) {
                    crypto_hits.push(item.clone());
                }
            }
        }
        if let Some(all) = yahoo_all_hits {
            let yh_crypto = narrow_yahoo_crypto_hits(all, trimmed);
            if !yh_crypto.is_empty() && crypto_provider.is_none() {
                crypto_provider = Some(ProviderId::Yahoo.as_str());
            }
            for item in yh_crypto {
                if !crypto_hits.iter().any(|h| same_instrument(h, &item)) {
                    crypto_hits.push(item);
                }
            }
        }
    }

    let mut merged: Vec<Instrument> = Vec::new();
    for item in crypto_hits.into_iter().chain(stock_hits) {
        if !merged.iter().any(|h| same_instrument(h, &item)) {
            merged.push(item);
        }
    }

    if !merged.is_empty() {
        let mut ranked: Vec<(u8, usize, Instrument)> = merged
            .into_iter()
            .enumerate()
            .map(|(idx, item)| {
                let exact = item.code.eq_ignore_ascii_case(trimmed)
                    || item.name.eq_ignore_ascii_case(trimmed)
                    || (item.market == Market::Crypto
                        && catalog_exact
                        && catalog_hits.iter().any(|c| same_instrument(c, &item)));
                let rank = match (exact, item.market == Market::Crypto) {
                    (true, true) => 0,
                    (true, false) => 1,
                    (false, _) => 2,
                };
                (rank, idx, item)
            })
            .collect();
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let instruments: Vec<Instrument> = ranked
            .into_iter()
            .take(MAX_SEARCH_RESULTS)
            .map(|(_, _, item)| item)
            .collect();
        let provider_id = stock_provider
            .or(crypto_provider)
            .unwrap_or("symbol")
            .to_string();
        return Ok(SearchOutcome {
            provider_id,
            instruments,
        });
    }

    if let Some(inferred) = infer_instrument(trimmed) {
        if markets.contains(&inferred.market) {
            return Ok(SearchOutcome {
                provider_id: "symbol".to_string(),
                instruments: vec![inferred],
            });
        }
    }
    if markets == [Market::Crypto] {
        if let Some(code) = normalize_crypto_code(trimmed) {
            return Ok(SearchOutcome {
                provider_id: "symbol".to_string(),
                instruments: vec![Instrument {
                    market: Market::Crypto,
                    code: code.clone(),
                    name: code,
                    quote_id: String::new(),
                    avg_cost: String::new(),
                    shares: String::new(),
                }],
            });
        }
    }
    if failures.len() > initial_failures {
        return Err(failures[initial_failures..].join("; "));
    }
    Ok(SearchOutcome {
        provider_id: String::new(),
        instruments: Vec::new(),
    })
}

pub fn quotes_with_fallback(
    instruments: &[Instrument],
    cache: &mut TtlCache,
    now_secs: u64,
    fetcher: &dyn HttpFetcher,
    failures: &mut Vec<String>,
) -> Vec<Option<Quote>> {
    let mut resolved: HashMap<String, Quote> = HashMap::new();
    let mut by_market: HashMap<Market, Vec<Instrument>> = HashMap::new();
    for inst in instruments {
        by_market
            .entry(inst.market)
            .or_default()
            .push(inst.clone());
    }
    for (market, items) in by_market {
        let mut rest = items;
        for &provider in market_provider_order(market) {
            if rest.is_empty() {
                break;
            }
            if !provider.markets().contains(&market) {
                continue;
            }
            let mut fetch_items: Vec<(Instrument, String)> = Vec::new();
            let mut skipped: Vec<Instrument> = Vec::new();
            for inst in rest {
                let sym = provider.symbol_for(&inst);
                if sym.is_empty() {
                    skipped.push(inst);
                    continue;
                }
                if let Some(cached) = cache.get_quote(&quote_cache_key(provider, &sym), now_secs) {
                    resolved.insert(instrument_key(&inst), cached);
                    continue;
                }
                fetch_items.push((inst, sym));
            }
            rest = skipped;
            if fetch_items.is_empty() {
                continue;
            }
            match fetch_provider_quotes(provider, &fetch_items, fetcher, now_secs) {
                Ok(quotes) => {
                    let mut by_sym: HashMap<String, Quote> = HashMap::new();
                    for q in quotes {
                        if !q.symbol.is_empty() && q.price > 0.0 {
                            by_sym.insert(q.symbol.clone(), q);
                        }
                    }
                    for (inst, sym) in fetch_items {
                        if let Some(mut q) = by_sym.remove(&sym) {
                            q.provider_id = provider;
                            q.symbol = sym.clone();
                            q.market = inst.market;
                            if q.currency.is_empty() {
                                q.currency = currency_for_market(inst.market).to_string();
                            }
                            q.quote_id = inst.quote_id.clone();
                            q.code = inst.code.clone();
                            if q.name.is_empty() {
                                q.name = inst.name.clone();
                            }
                            q.page_url = provider.page_url(&inst);
                            cache.set_quote(
                                quote_cache_key(provider, &sym),
                                q.clone(),
                                now_secs,
                            );
                            resolved.insert(instrument_key(&inst), q);
                        } else {
                            rest.push(inst);
                        }
                    }
                }
                Err(err) => {
                    failures.push(format!("{}: {err}", provider.as_str()));
                    for (inst, _) in fetch_items {
                        rest.push(inst);
                    }
                }
            }
        }
    }

    instruments
        .iter()
        .map(|inst| resolved.get(&instrument_key(inst)).cloned())
        .collect()
}

#[cfg(test)]
mod quote_tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct CountingFetcher(RefCell<Vec<String>>);

    impl HttpFetcher for CountingFetcher {
        fn get_text(&self, url: &str) -> Result<String, String> {
            self.0.borrow_mut().push(url.to_owned());
            if url.contains("smartbox.gtimg.cn") {
                return Ok(r#"v_hint="sh~600519~贵州茅台~gzmt~GP-A""#.into());
            }
            if url.contains("/chart/300750.SZ?") {
                return Ok(r#"{"chart":{"result":[{"meta":{"regularMarketPrice":200}}]}}"#.into());
            }
            if url.contains("/spark?symbols=AAPL,MSFT&") {
                return Ok(r#"{"spark":{"result":[{"symbol":"AAPL","response":[{"meta":{"symbol":"AAPL","regularMarketPrice":110,"chartPreviousClose":100,"fulldayPrice":112}}]}]}}"#.into());
            }
            if url.contains("/chart/AAPL?") {
                return Ok(r#"{"chart":{"result":[{"meta":{"regularMarketPrice":110,"chartPreviousClose":100,"fulldayPrice":112}}]}}"#.into());
            }
            if url.contains("qt.gtimg.cn") {
                return Ok(
                    r#"v_usmsft="1~Microsoft~MSFT~200";v_hk00700="100~Tencent~00700.HK~300";v_sh600519="1~Moutai~600519~100";"#
                        .into(),
                );
            }
            Err("EOF".into())
        }
    }

    #[test]
    fn tencent_suggestions_decode_names_and_filter_markets_and_security_types() {
        let body = r#"v_hint="sh~000847~指数~tx~ZS^hk~00700~\u817e\u8baf控股~txkg~GP^hk~01698~腾讯音乐~txyy~GP^us~test.n~腾讯ETF~txetf~GP";"#;
        let markets = crate::instruments::MARKETS;
        for query in ["txkg", "腾讯控股", "700", "00700"] {
            let hits = parse_tencent_search_body(body, query, markets).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].name, "腾讯控股");
            assert_eq!(hits[0].quote_id, "116.00700");
        }
        assert_eq!(
            parse_tencent_search_body(body, "腾讯", markets)
                .unwrap()
                .len(),
            2
        );
        assert!(parse_tencent_search_body(body, "腾讯", &[Market::Us])
            .unwrap()
            .is_empty());
        assert!(parse_tencent_search_body(r#"v_hint="N";"#, "x", markets)
            .unwrap()
            .is_empty());
        assert!(parse_tencent_search_body("invalid", "x", markets).is_err());
        let body = r#"v_hint="us~brk.b.n~Berkshire~bk~GP^us~nflx.oq~Netflix~nf~GP""#;
        let hits = parse_tencent_search_body(body, "x", markets).unwrap();
        assert_eq!(hits[0].code, "BRK.B");
        assert_eq!(hits[1].code, "NFLX");
    }

    #[test]
    fn tencent_search_reuses_pinyin_results_and_avoids_extra_lookups() {
        let fetcher = CountingFetcher::default();
        let mut cache = TtlCache::new(60);
        for query in ["gzmt", "GZMT"] {
            let hits = search_with_fallback(
                query,
                crate::instruments::MARKETS,
                &mut cache,
                42,
                &fetcher,
                &mut Vec::new(),
            )
            .unwrap();
            assert_eq!(hits.provider_id, "tencent");
            assert_eq!(hits.instruments[0].code, "600519");
        }
        assert_eq!(fetcher.0.borrow().len(), 1);
    }

    #[test]
    fn mainland_quotes_use_tencent_then_yahoo_for_missing_symbols() {
        let items = [
            infer_instrument("600519").unwrap(),
            infer_instrument("300750").unwrap(),
        ];
        let fetcher = CountingFetcher::default();
        let out = quotes_with_fallback(
            &items,
            &mut TtlCache::new(60),
            42,
            &fetcher,
            &mut Vec::new(),
        );
        assert_eq!(out[0].as_ref().unwrap().provider_id, ProviderId::Tencent);
        let fallback = out[1].as_ref().unwrap();
        assert_eq!(fallback.provider_id, ProviderId::Yahoo);
        assert_eq!(fallback.market, Market::A);
        assert_eq!(fallback.currency, "CNY");
        let calls = fetcher.0.borrow();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].ends_with("q=sh600519,sz300750"));
        assert!(calls[1].contains("/chart/300750.SZ?"));
    }

    #[test]
    fn us_price_and_extended_session_share_one_request_and_only_missing_symbols_fall_back() {
        let mut items = [
            infer_instrument("AAPL").unwrap(),
            infer_instrument("MSFT").unwrap(),
        ];
        for item in &mut items {
            item.quote_id = format!("105.{}", item.code);
        }
        let fetcher = CountingFetcher::default();
        let mut cache = TtlCache::new(60);
        let quotes = quotes_with_fallback(&items, &mut cache, 100, &fetcher, &mut Vec::new());
        let first = quotes[0].as_ref().unwrap();
        assert_eq!(first.provider_id, ProviderId::Yahoo);
        assert_eq!(first.price, 110.0);
        assert_eq!(first.change_percent, Some(10.0));
        assert_eq!(first.extended.as_ref().unwrap().price, 112.0);
        assert_eq!(quotes[1].as_ref().unwrap().provider_id, ProviderId::Tencent);
        let calls = fetcher.0.borrow();
        assert_eq!(calls.len(), 3);
        assert!(calls[0].contains("/spark?symbols=AAPL,MSFT&"));
        assert!(calls[1].contains("/chart/MSFT?"));
        assert!(calls[2].ends_with("q=usMSFT"));
    }

    // One script entry represents a complete network round, including concurrent requests.
    struct ScriptedFetcher {
        rounds: RefCell<std::collections::VecDeque<Vec<Result<String, String>>>>,
        calls: RefCell<Vec<Vec<String>>>,
    }

    impl HttpFetcher for ScriptedFetcher {
        fn get_text(&self, url: &str) -> Result<String, String> {
            panic!("unexpected single request: {url}")
        }

        fn get_batch_text(&self, urls: &[String], timeout_ms: i32) -> Vec<Result<String, String>> {
            if urls[0].contains("/spark?") {
                assert_eq!(timeout_ms, 2500);
            } else {
                assert_eq!(timeout_ms, REQUEST_TIMEOUT_MS);
            }
            self.calls.borrow_mut().push(urls.to_vec());
            let responses = self
                .rounds
                .borrow_mut()
                .pop_front()
                .expect("unexpected round");
            assert_eq!(responses.len(), urls.len());
            responses
        }
    }

    #[test]
    fn spark_chunks_in_parallel_and_maps_reordered_share_classes_to_original_rows() {
        let codes = "AAPL MSFT TSLA NVDA AMD GOOG AMZN META GOOGL AVGO BRK.B TSM JPM V MA COST NFLX ORCL WMT DIS PFE INTC QQQ SPY PLTR";
        let items: Vec<_> = codes
            .split_whitespace()
            .map(|c| infer_instrument(c).unwrap())
            .collect();
        let responses = items.chunks(20).map(|group| {
            let rows: Vec<_> = group.iter().enumerate().rev().map(|(n, inst)| {
                let sym = inst.code.replace('.', "-");
                serde_json::json!({"symbol":sym,"response":[{"meta":{
                    "symbol":sym,"regularMarketPrice":100+n,"regularMarketChangePercent":1.25,
                    "regularMarketTime":90,"fulldayPrice":130,"fulldayChangePercent":2.5,
                    "currentTradingPeriod":{"pre":{"start":95,"end":110},"regular":{"start":110,"end":200}}
                }}]})
            }).collect();
            Ok(serde_json::json!({"spark":{"result":rows}}).to_string())
        }).collect();
        let fetcher = ScriptedFetcher {
            rounds: RefCell::new([responses].into()),
            calls: RefCell::default(),
        };
        let mut cache = TtlCache::new(60);
        let out = quotes_with_fallback(&items, &mut cache, 100, &fetcher, &mut Vec::new());
        for (i, quote) in out.iter().enumerate() {
            let q = quote.as_ref().unwrap();
            assert_eq!(q.code, items[i].code);
            assert_eq!(q.price, (100 + i % 20) as f64);
            assert_eq!(q.change_percent, Some(1.25));
            assert_eq!(q.time, 90);
            let pre = q.extended.as_ref().unwrap();
            assert_eq!(pre.session, "pre");
            assert_eq!(pre.change_percent, Some(2.5));
        }
        assert_eq!(
            out,
            quotes_with_fallback(&items, &mut cache, 101, &fetcher, &mut Vec::new())
        );
        let calls = fetcher.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert!(calls[0][0].contains("symbols=AAPL,MSFT,TSLA,NVDA,AMD,GOOG,AMZN,META,GOOGL,AVGO,BRK-B,TSM,JPM,V,MA,COST,NFLX,ORCL,WMT,DIS&"));
        assert!(calls[0][1]
            .ends_with("symbols=PFE,INTC,QQQ,SPY,PLTR&range=1d&interval=1d&includePrePost=true"));
    }

    #[test]
    fn chart_recovers_invalid_spark_rows_without_refetching_successes() {
        let spark = r#"{"spark":{"result":[
            {"symbol":"AAPL","response":[{"meta":{"symbol":"AAPL","regularMarketPrice":11}}]},
            {"symbol":"MSFT","response":[{"meta":{"symbol":"MSFT","regularMarketPrice":0}}]},
            {"symbol":"AMD","response":[{"meta":{"symbol":"TSLA","regularMarketPrice":88}}]},
            {"symbol":"META","response":[]}
        ]}}"#;
        let items = ["AAPL", "MSFT", "AMD", "META"].map(|c| infer_instrument(c).unwrap());
        let charts = [22, 33, 44].map(|price| {
            Ok(
                serde_json::json!({"chart":{"result":[{"meta":{"regularMarketPrice":price}}]}})
                    .to_string(),
            )
        });
        let fetcher = ScriptedFetcher {
            rounds: RefCell::new([vec![Ok(spark.into())], charts.into()].into()),
            calls: RefCell::default(),
        };
        let out = quotes_with_fallback(
            &items,
            &mut TtlCache::new(60),
            100,
            &fetcher,
            &mut Vec::new(),
        );
        assert_eq!(
            out.into_iter()
                .map(|q| q.unwrap().price)
                .collect::<Vec<_>>(),
            [11., 22., 33., 44.]
        );
        let calls = fetcher.calls.borrow();
        for (url, code) in calls[1].iter().zip(["MSFT", "AMD", "META"]) {
            assert!(url.ends_with(&format!(
                "/chart/{code}?interval=1d&range=1d&includePrePost=true"
            )));
        }
    }

    #[test]
    fn failed_spark_batch_uses_chart_and_a_single_lookup_skips_spark() {
        let items = ["AAPL", "MSFT"].map(|c| infer_instrument(c).unwrap());
        let chart = Ok(r#"{"chart":{"result":[{"meta":{"regularMarketPrice":100}}]}}"#.to_string());
        for error in [
            Err("timeout".into()),
            Ok("invalid".into()),
            Ok(r#"{"spark":{"result":null}}"#.into()),
        ] {
            let fetcher = ScriptedFetcher {
                rounds: RefCell::new(
                    [vec![error], vec![chart.clone(); 2], vec![chart.clone()]].into(),
                ),
                calls: RefCell::default(),
            };
            for rows in [&items[..], &items[..1]] {
                let quotes = quotes_with_fallback(
                    rows,
                    &mut TtlCache::new(60),
                    100,
                    &fetcher,
                    &mut Vec::new(),
                );
                assert!(quotes.iter().all(Option::is_some));
            }
            let calls = fetcher.calls.borrow();
            assert!(calls[0][0].contains("/spark?"));
            assert!(calls[1][0].contains("/chart/AAPL?"));
            assert!(calls[1][1].contains("/chart/MSFT?"));
            assert_eq!(calls[1][0], calls[2][0]);
        }
    }

    #[test]
    fn hk_uses_one_batch_then_falls_back_only_for_missing_rows() {
        let items = [
            infer_instrument("00700").unwrap(),
            infer_instrument("09988").unwrap(),
        ];
        let fetcher = CountingFetcher::default();
        let out = quotes_with_fallback(
            &items,
            &mut TtlCache::new(60),
            100,
            &fetcher,
            &mut Vec::new(),
        );
        assert_eq!(out[0].as_ref().unwrap().price, 300.0);
        assert!(out[1].is_none());
        let calls = fetcher.0.borrow();
        assert_eq!(calls.len(), 2);
        assert!(calls[0].ends_with("q=hk00700,hk09988"));
        assert!(calls[1].contains("/chart/9988.HK?"));
    }
}
