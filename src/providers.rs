use crate::instruments::{
    finite_number, infer_instrument, instrument_key, is_valid_crypto_symbol, normalize_crypto_code,
    normalize_instrument, parse_explicit_crypto_pair, same_instrument, search_crypto_catalog,
    select_search_hits, strip_yahoo_crypto_cmc_suffix, EastMoneySuggestRow, Instrument, Market,
    RawInstrument, MAX_SEARCH_RESULTS,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use wox_plugin::types::{HttpFetchBatchOption, HttpFetchOption};
use wox_plugin::{Context, WoxApi};

pub const QUOTE_TTL_SECS: u64 = 60;
const REQUEST_TIMEOUT_MS: i32 = 8000;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderId {
    Eastmoney,
    Tencent,
    Yahoo,
    Binance,
}

impl ProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderId::Eastmoney => "eastmoney",
            ProviderId::Tencent => "tencent",
            ProviderId::Yahoo => "yahoo",
            ProviderId::Binance => "binance",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            ProviderId::Eastmoney => "source_eastmoney",
            ProviderId::Tencent => "source_tencent",
            ProviderId::Yahoo => "source_yahoo",
            ProviderId::Binance => "source_binance",
        }
    }

    pub fn markets(self) -> &'static [Market] {
        match self {
            ProviderId::Eastmoney | ProviderId::Tencent => &[Market::A, Market::Hk, Market::Us],
            ProviderId::Yahoo => &[Market::Us, Market::Hk, Market::A, Market::Crypto],
            ProviderId::Binance => &[Market::Crypto],
        }
    }

    pub fn symbol_for(self, instrument: &Instrument) -> String {
        match self {
            ProviderId::Eastmoney => {
                if !instrument.quote_id.is_empty() {
                    return instrument.quote_id.clone();
                }
                match instrument.market {
                    Market::A => {
                        if instrument.code.starts_with('6') || instrument.code.starts_with('9') {
                            format!("1.{}", instrument.code)
                        } else if instrument.code.starts_with('0')
                            || instrument.code.starts_with('3')
                        {
                            format!("0.{}", instrument.code)
                        } else {
                            String::new()
                        }
                    }
                    Market::Hk => format!("116.{}", instrument.code),
                    Market::Us | Market::Crypto => String::new(),
                }
            }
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
            ProviderId::Eastmoney => match instrument.market {
                Market::Hk => format!("https://quote.eastmoney.com/hk/{}.html", instrument.code),
                Market::Us => format!("https://quote.eastmoney.com/us/{}.html", instrument.code),
                Market::A => {
                    let sym = self.symbol_for(instrument);
                    let prefix = if sym.starts_with("0.") { "sz" } else { "sh" };
                    format!("https://quote.eastmoney.com/{prefix}{}.html", instrument.code)
                }
                Market::Crypto => String::new(),
            },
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
        Market::A | Market::Hk => &[ProviderId::Eastmoney, ProviderId::Tencent],
        Market::Us => &[ProviderId::Eastmoney, ProviderId::Yahoo, ProviderId::Tencent],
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

fn currency_for_eastmoney_market(market_code: Option<f64>) -> &'static str {
    match market_code.map(|v| v as i64) {
        Some(116) => "HKD",
        Some(105 | 106 | 107) => "USD",
        _ => "CNY",
    }
}

pub trait HttpFetcher {
    fn get_text(&self, url: &str) -> Result<String, String>;
    fn get_batch_text(&self, urls: &[String]) -> Vec<Result<String, String>> {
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

    fn get_batch_text(&self, urls: &[String]) -> Vec<Result<String, String>> {
        self.get_batch_text_with_timeout(urls, REQUEST_TIMEOUT_MS)
    }
}

impl WoxHttpFetcher<'_> {
    // Homepage snapshot calls have a shorter deadline than interactive chart requests.
    pub fn get_batch_text_with_timeout(
        &self,
        urls: &[String],
        timeout_ms: i32,
    ) -> Vec<Result<String, String>> {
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

pub fn parse_eastmoney_single(payload: &str) -> Result<Vec<Quote>, String> {
    let body: serde_json::Value =
        serde_json::from_str(payload).map_err(|e| format!("eastmoney json: {e}"))?;
    if body.get("rc").and_then(|v| v.as_i64()) != Some(0) {
        return Err("eastmoney quote failed".to_string());
    }
    let Some(data) = body.get("data").filter(|v| v.is_object()) else {
        return Err("eastmoney quote failed".to_string());
    };
    if let Some(diff) = data.get("diff") {
        let rows: Vec<&serde_json::Value> = if let Some(arr) = diff.as_array() {
            arr.iter().collect()
        } else if let Some(obj) = diff.as_object() {
            obj.values().collect()
        } else {
            Vec::new()
        };
        let mut out = Vec::new();
        for row in rows {
            let Some(price) = finite_number(&row["f2"]).filter(|p| *p > 0.0) else {
                continue;
            };
            let f13 = finite_number(&row["f13"]);
            let f12 = row["f12"].as_str().unwrap_or_default();
            let symbol = format!("{}.{}", f13.map(|v| v as i64).unwrap_or(0), f12);
            if symbol.ends_with('.') {
                continue;
            }
            out.push(Quote {
                provider_id: ProviderId::Eastmoney,
                symbol,
                market: Market::A,
                quote_id: String::new(),
                code: f12.to_string(),
                name: row["f14"].as_str().unwrap_or_default().to_string(),
                price,
                change: finite_number(&row["f4"]),
                change_percent: finite_number(&row["f3"]),
                currency: currency_for_eastmoney_market(f13).to_string(),
                time: finite_number(&row["f124"]).map(|v| v.max(0.0) as u64).unwrap_or(0),
                page_url: String::new(),
                extended: None,
            });
        }
        return Ok(out);
    }

    let Some(price) = finite_number(&data["f43"]).filter(|p| *p > 0.0) else {
        return Ok(Vec::new());
    };
    let code = data["f57"].as_str().unwrap_or_default().to_string();
    let name = data["f58"].as_str().unwrap_or_default().to_string();
    Ok(vec![Quote {
        provider_id: ProviderId::Eastmoney,
        symbol: String::new(),
        market: Market::A,
        quote_id: String::new(),
        code,
        name,
        price,
        change: finite_number(&data["f169"]),
        change_percent: finite_number(&data["f170"]),
        currency: String::new(),
        time: finite_number(&data["f86"]).map(|v| v.max(0.0) as u64).unwrap_or(0),
        page_url: String::new(),
        extended: None,
    }])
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
    let price = finite_number(&meta["regularMarketPrice"])
        .filter(|p| *p > 0.0)
        .ok_or_else(|| "yahoo price missing".to_string())?;
    let is_crypto = meta["instrumentType"].as_str() == Some("CRYPTOCURRENCY");
    let prev_close = finite_number(&meta["chartPreviousClose"])
        .or_else(|| finite_number(&meta["previousClose"]));
    let change = finite_number(&meta["regularMarketChange"])
        .or_else(|| if is_crypto { finite_number(&meta["fulldayChange"]) } else { None })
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
        market: if is_crypto { Market::Crypto } else { Market::Us },
        quote_id: String::new(),
        code,
        name,
        price,
        change,
        change_percent: finite_number(&meta["regularMarketChangePercent"]),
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

fn eastmoney_search_url(text: &str) -> String {
    format!(
        "https://searchadapter.eastmoney.com/api/suggest/get?input={}&type=14&count=30",
        url_encode(text)
    )
}

fn yahoo_search_url(text: &str) -> String {
    format!(
        "https://query1.finance.yahoo.com/v1/finance/search?q={}&quotesCount=10&newsCount=0&enableFuzzyQuery=false",
        url_encode(text)
    )
}

fn parse_eastmoney_search_body(body: &str, text: &str, markets: &[Market]) -> Result<Vec<Instrument>, String> {
    let parsed: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("eastmoney search json: {e}"))?;
    let rows: Vec<EastMoneySuggestRow> =
        serde_json::from_value(parsed["QuotationCodeTable"]["Data"].clone()).unwrap_or_default();
    Ok(select_search_hits(&rows, text, markets, MAX_SEARCH_RESULTS))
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
        ProviderId::Eastmoney => {
            let urls: Vec<String> = items
                .iter()
                .map(|(_, sym)| {
                    format!(
                        "https://push2delay.eastmoney.com/api/qt/stock/get?secid={}&invt=2&fltt=2&fields=f43,f44,f45,f46,f47,f48,f57,f58,f60,f86,f162,f168,f169,f170",
                        url_encode(sym)
                    )
                })
                .collect();
            let responses = fetcher.get_batch_text(&urls);
            let mut quotes = Vec::new();
            let mut first_err: Option<String> = None;
            for ((inst, sym), resp) in items.iter().zip(responses) {
                match resp.and_then(|body| parse_eastmoney_single(&body)) {
                    Ok(mut parsed) => {
                        if let Some(mut q) = parsed.pop() {
                            if q.price > 0.0 {
                                q.symbol = sym.clone();
                                if q.currency.is_empty() {
                                    q.currency = currency_for_market(inst.market).to_string();
                                }
                                quotes.push(q);
                            }
                        }
                    }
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
                Err(first_err.unwrap_or_else(|| "eastmoney quote failed".to_string()))
            }
        }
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
                .filter_map(|(_, sym)| by_sym.get(&sym.to_ascii_lowercase()).cloned())
                .collect())
        }
        ProviderId::Yahoo => {
            let urls: Vec<String> = items
                .iter()
                .map(|(_, sym)| {
                    format!(
                        "https://query1.finance.yahoo.com/v8/finance/chart/{}?interval=1d&range=1d&includePrePost=true",
                        url_encode(sym)
                    )
                })
                .collect();
            let responses = fetcher.get_batch_text(&urls);
            let mut quotes = Vec::new();
            let mut first_err: Option<String> = None;
            for ((_, sym), resp) in items.iter().zip(responses) {
                match resp.and_then(|body| parse_yahoo_chart(&body, sym, now_secs)) {
                    Ok(q) if q.price > 0.0 => quotes.push(q),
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
                Err(first_err.unwrap_or_else(|| "yahoo quote failed".to_string()))
            }
        }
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
            let responses = fetcher.get_batch_text(&urls);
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

    let need_eastmoney = !stock_markets.is_empty() && explicit_crypto.is_none();
    let is_ascii_symbol_like = !trimmed.is_empty()
        && trimmed.is_ascii()
        && !trimmed.bytes().all(|b| b.is_ascii_digit());
    let need_yahoo_for_crypto =
        want_crypto && is_ascii_symbol_like && explicit_crypto.is_none() && !catalog_exact;

    let lower_query = trimmed.to_ascii_lowercase();
    let em_cache_key = if need_eastmoney {
        let stock_key: Vec<&str> = stock_markets.iter().map(|m| m.as_str()).collect();
        Some(format!(
            "search:eastmoney:{}:{}",
            stock_key.join(","),
            lower_query
        ))
    } else {
        None
    };
    let yahoo_cache_key = format!("search:yahoo:all:{lower_query}");

    let mut em_hits: Option<Vec<Instrument>> = em_cache_key
        .as_deref()
        .and_then(|k| cache.get_search(k, now_secs));
    let mut yahoo_all_hits: Option<Vec<Instrument>> = if need_yahoo_for_crypto {
        cache.get_search(&yahoo_cache_key, now_secs)
    } else {
        None
    };

    let mut local_failures = Vec::new();
    let fetch_em = need_eastmoney && em_hits.is_none();
    let fetch_yahoo_now = need_yahoo_for_crypto && yahoo_all_hits.is_none();

    if fetch_em && fetch_yahoo_now {
        let urls = vec![eastmoney_search_url(trimmed), yahoo_search_url(trimmed)];
        let mut resps = fetcher.get_batch_text(&urls).into_iter();
        if let Some(em_resp) = resps.next() {
            match em_resp.and_then(|b| parse_eastmoney_search_body(&b, trimmed, &stock_markets)) {
                Ok(items) => {
                    if let (Some(k), false) = (em_cache_key.as_ref(), items.is_empty()) {
                        cache.set_search(k.clone(), items.clone(), now_secs);
                    }
                    em_hits = Some(items);
                }
                Err(err) => {
                    let msg = format!("eastmoney: {err}");
                    failures.push(msg.clone());
                    local_failures.push(msg);
                }
            }
        }
        if let Some(yh_resp) = resps.next() {
            match yh_resp.and_then(|b| parse_yahoo_search_body(&b)) {
                Ok(items) => {
                    if !items.is_empty() {
                        cache.set_search(yahoo_cache_key.clone(), items.clone(), now_secs);
                    }
                    yahoo_all_hits = Some(items);
                }
                Err(err) => {
                    let msg = format!("yahoo: {err}");
                    failures.push(msg.clone());
                    local_failures.push(msg);
                }
            }
        }
    } else {
        if fetch_em {
            match fetcher
                .get_text(&eastmoney_search_url(trimmed))
                .and_then(|b| parse_eastmoney_search_body(&b, trimmed, &stock_markets))
            {
                Ok(items) => {
                    if let (Some(k), false) = (em_cache_key.as_ref(), items.is_empty()) {
                        cache.set_search(k.clone(), items.clone(), now_secs);
                    }
                    em_hits = Some(items);
                }
                Err(err) => {
                    let msg = format!("eastmoney: {err}");
                    failures.push(msg.clone());
                    local_failures.push(msg);
                }
            }
        }
        if fetch_yahoo_now {
            match fetcher
                .get_text(&yahoo_search_url(trimmed))
                .and_then(|b| parse_yahoo_search_body(&b))
            {
                Ok(items) => {
                    if !items.is_empty() {
                        cache.set_search(yahoo_cache_key.clone(), items.clone(), now_secs);
                    }
                    yahoo_all_hits = Some(items);
                }
                Err(err) => {
                    let msg = format!("yahoo: {err}");
                    failures.push(msg.clone());
                    local_failures.push(msg);
                }
            }
        }
    }

    let mut stock_hits = em_hits.unwrap_or_default();
    let mut stock_provider = if stock_hits.is_empty() {
        None
    } else {
        Some(ProviderId::Eastmoney.as_str())
    };

    if stock_hits.is_empty()
        && !stock_markets.is_empty()
        && explicit_crypto.is_none()
        && is_ascii_symbol_like
    {
        if yahoo_all_hits.is_none() {
            if let Some(cached) = cache.get_search(&yahoo_cache_key, now_secs) {
                yahoo_all_hits = Some(cached);
            } else {
                match fetcher
                    .get_text(&yahoo_search_url(trimmed))
                    .and_then(|b| parse_yahoo_search_body(&b))
                {
                    Ok(items) => {
                        if !items.is_empty() {
                            cache.set_search(yahoo_cache_key.clone(), items.clone(), now_secs);
                        }
                        yahoo_all_hits = Some(items);
                    }
                    Err(err) => {
                        let msg = format!("yahoo: {err}");
                        failures.push(msg.clone());
                        local_failures.push(msg);
                    }
                }
            }
        }
        if let Some(ref all) = yahoo_all_hits {
            let yh_stocks: Vec<Instrument> = all
                .iter()
                .filter(|item| stock_markets.contains(&item.market))
                .cloned()
                .take(MAX_SEARCH_RESULTS)
                .collect();
            if !yh_stocks.is_empty() {
                stock_hits = yh_stocks;
                stock_provider = Some(ProviderId::Yahoo.as_str());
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
    if !local_failures.is_empty() {
        return Err(local_failures.join("; "));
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

    let mut out: Vec<Option<Quote>> = instruments
        .iter()
        .map(|inst| resolved.get(&instrument_key(inst)).cloned())
        .collect();
    attach_extended_hours(instruments, &mut out, now_secs, fetcher);
    out
}

pub fn attach_extended_hours(
    instruments: &[Instrument],
    quotes: &mut [Option<Quote>],
    now_secs: u64,
    fetcher: &dyn HttpFetcher,
) {
    let mut pending_indices = Vec::new();
    let mut urls = Vec::new();
    let mut seen_syms = HashSet::new();
    for (idx, inst) in instruments.iter().enumerate() {
        let Some(q) = quotes[idx].as_ref() else {
            continue;
        };
        if inst.market == Market::Us && q.provider_id != ProviderId::Yahoo && q.extended.is_none() {
            let sym = ProviderId::Yahoo.symbol_for(inst);
            if !sym.is_empty() && seen_syms.insert(sym.clone()) {
                pending_indices.push(idx);
                urls.push(format!(
                    "https://query1.finance.yahoo.com/v8/finance/chart/{}?interval=1d&range=1d&includePrePost=true",
                    url_encode(&sym)
                ));
            }
        }
    }
    if urls.is_empty() {
        return;
    }
    let responses = fetcher.get_batch_text(&urls);
    for (idx, resp) in pending_indices.into_iter().zip(responses) {
        let Ok(body) = resp else {
            continue;
        };
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&body) else {
            continue;
        };
        let Some(meta) = parsed["chart"]["result"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|r| r.get("meta"))
        else {
            continue;
        };
        if let Some(ext) = extended_session(meta, now_secs) {
            if let Some(q) = quotes[idx].as_mut() {
                q.extended = Some(ext);
            }
        }
    }
}
