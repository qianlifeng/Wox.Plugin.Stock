use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MARKETS: &[Market] = &[Market::A, Market::Hk, Market::Us, Market::Crypto];
pub const MAX_SEARCH_RESULTS: usize = 8;
pub const MAX_WATCHLIST: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Market {
    A,
    Hk,
    Us,
    Crypto,
}

impl Market {
    pub fn as_str(self) -> &'static str {
        match self {
            Market::A => "a",
            Market::Hk => "hk",
            Market::Us => "us",
            Market::Crypto => "crypto",
        }
    }

    pub fn from_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "a" => Some(Market::A),
            "hk" => Some(Market::Hk),
            "us" => Some(Market::Us),
            "crypto" => Some(Market::Crypto),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instrument {
    pub market: Market,
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub quote_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avg_cost: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub shares: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawInstrument {
    #[serde(default)]
    pub market: String,
    #[serde(default)]
    pub code: serde_json::Value,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub quote_id: String,
    #[serde(default)]
    pub avg_cost: serde_json::Value,
    #[serde(default)]
    pub shares: serde_json::Value,
}

fn value_to_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn finite_number(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        serde_json::Value::String(s) => {
            let trimmed = s.trim().replace(',', "");
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok().filter(|f| f.is_finite())
        }
        _ => None,
    }
}

pub fn instrument_key(instrument: &Instrument) -> String {
    if !instrument.quote_id.is_empty() {
        return instrument.quote_id.clone();
    }
    format!("{}:{}", instrument.market.as_str(), instrument.code)
}

pub fn same_instrument(left: &Instrument, right: &Instrument) -> bool {
    if !left.quote_id.is_empty() && !right.quote_id.is_empty() && left.quote_id == right.quote_id {
        return true;
    }
    left.market == right.market && left.code.eq_ignore_ascii_case(&right.code)
}

pub fn normalize_instrument(raw: &RawInstrument) -> Option<Instrument> {
    let market = Market::from_str(&raw.market)?;
    let raw_code = value_to_string(&raw.code).trim().to_string();
    if raw_code.is_empty() {
        return None;
    }
    let code = match market {
        Market::Us => raw_code.to_ascii_uppercase(),
        Market::Hk => {
            let digits: String = raw_code.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                return None;
            }
            if digits.len() >= 5 {
                digits
            } else {
                format!("{:0>5}", digits)
            }
        }
        Market::A => {
            let digits: String = raw_code.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                return None;
            }
            digits
        }
        Market::Crypto => normalize_crypto_code(&raw_code)?,
    };
    let name = raw.name.trim();
    let name = if name.is_empty() {
        code.clone()
    } else {
        name.to_string()
    };
    Some(Instrument {
        market,
        code,
        name,
        quote_id: raw.quote_id.trim().to_string(),
        avg_cost: String::new(),
        shares: String::new(),
    })
}

/// Wox table cells and form values are strings. Empty string clears a position; invalid returns None.
pub fn position_value(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() {
        return Some(String::new());
    }
    let valid_syntax = if let Some((whole, frac)) = value.split_once('.') {
        !frac.is_empty()
            && frac.chars().all(|c| c.is_ascii_digit())
            && whole.chars().all(|c| c.is_ascii_digit())
    } else {
        value.chars().all(|c| c.is_ascii_digit())
    };
    if valid_syntax && value.parse::<f64>().is_ok_and(|n| n.is_finite()) {
        Some(value.to_string())
    } else {
        None
    }
}

pub fn normalize_watchlist(raw: &str) -> Vec<Instrument> {
    let Ok(rows) = serde_json::from_str::<Vec<RawInstrument>>(if raw.trim().is_empty() {
        "[]"
    } else {
        raw
    }) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for row in rows {
        let Some(mut item) = normalize_instrument(&row) else {
            continue;
        };
        let key = instrument_key(&item);
        if !seen.insert(key) {
            continue;
        }
        if let Some(v) = position_value(&value_to_string(&row.avg_cost)) {
            if !v.is_empty() {
                item.avg_cost = v;
            }
        }
        if let Some(v) = position_value(&value_to_string(&row.shares)) {
            if !v.is_empty() {
                item.shares = v;
            }
        }
        items.push(item);
        if items.len() >= MAX_WATCHLIST {
            break;
        }
    }
    items
}

pub struct AddWatchResult {
    pub list: Vec<Instrument>,
    pub item: Option<Instrument>,
    pub added: bool,
    pub reason: &'static str,
}

pub fn add_watch_item(list: &[Instrument], raw: &RawInstrument) -> AddWatchResult {
    let mut next = list.to_vec();
    let Some(item) = normalize_instrument(raw) else {
        return AddWatchResult {
            list: next,
            item: None,
            added: false,
            reason: "invalid",
        };
    };
    if next.iter().any(|row| same_instrument(row, &item)) {
        return AddWatchResult {
            list: next,
            item: Some(item),
            added: false,
            reason: "exists",
        };
    }
    if next.len() >= MAX_WATCHLIST {
        return AddWatchResult {
            list: next,
            item: Some(item),
            added: false,
            reason: "full",
        };
    }
    next.push(item.clone());
    AddWatchResult {
        list: next,
        item: Some(item),
        added: true,
        reason: "added",
    }
}

pub struct RemoveWatchResult {
    pub list: Vec<Instrument>,
    pub removed: bool,
}

pub fn remove_watch_item(
    list: &[Instrument],
    market: Option<Market>,
    code: &str,
    quote_id: &str,
) -> RemoveWatchResult {
    let mut removed = false;
    let filtered: Vec<Instrument> = list
        .iter()
        .filter(|row| {
            let matches_quote =
                !quote_id.is_empty() && !row.quote_id.is_empty() && row.quote_id == quote_id;
            let matches_code = market.is_some_and(|m| m == row.market)
                && row.code.eq_ignore_ascii_case(code.trim());
            let hit = matches_quote || matches_code;
            if hit {
                removed = true;
            }
            !hit
        })
        .cloned()
        .collect();
    RemoveWatchResult {
        list: filtered,
        removed,
    }
}

pub fn is_valid_us_symbol(code: &str) -> bool {
    let bytes = code.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    // ^[A-Z]{1,5}([.-][A-Z])?$
    let (base, suffix_ok) = if bytes.len() >= 3
        && (bytes[bytes.len() - 2] == b'.' || bytes[bytes.len() - 2] == b'-')
        && bytes[bytes.len() - 1].is_ascii_uppercase()
    {
        (&bytes[..bytes.len() - 2], true)
    } else {
        (bytes, true)
    };
    suffix_ok && (1..=5).contains(&base.len()) && base.iter().all(|b| b.is_ascii_uppercase())
}

pub fn is_valid_crypto_symbol(code: &str) -> bool {
    let bytes = code.as_bytes();
    (1..=15).contains(&bytes.len())
        && bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && bytes.iter().any(|b| b.is_ascii_uppercase())
}

pub fn normalize_crypto_code(raw: &str) -> Option<String> {
    let upper = raw.trim().to_ascii_uppercase().replace('/', "-");
    let base = if let Some(b) = upper.strip_suffix("-USDT") {
        b
    } else if let Some(b) = upper.strip_suffix("-USD") {
        b
    } else if upper.len() > 4 && upper.ends_with("USDT") {
        &upper[..upper.len() - 4]
    } else {
        upper.as_str()
    };
    if is_valid_crypto_symbol(base) {
        Some(base.to_string())
    } else {
        None
    }
}

pub fn strip_yahoo_crypto_cmc_suffix(base: &str) -> &str {
    let bytes = base.as_bytes();
    let digit_count = bytes
        .iter()
        .rev()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digit_count >= 4 {
        let prefix = &base[..base.len() - digit_count];
        if prefix.len() >= 2 && prefix.bytes().all(|b| b.is_ascii_uppercase()) {
            return prefix;
        }
    }
    base
}

struct CryptoCatalogEntry {
    code: &'static str,
    name: &'static str,
    yahoo_quote_id: &'static str,
    aliases: &'static [&'static str],
}

const CRYPTO_CATALOG: &[CryptoCatalogEntry] = &[
    CryptoCatalogEntry { code: "BTC", name: "Bitcoin", yahoo_quote_id: "", aliases: &["btc", "bitcoin", "比特币", "大饼"] },
    CryptoCatalogEntry { code: "ETH", name: "Ethereum", yahoo_quote_id: "", aliases: &["eth", "ethereum", "ether", "以太坊", "以太币", "二饼"] },
    CryptoCatalogEntry { code: "USDT", name: "Tether", yahoo_quote_id: "", aliases: &["usdt", "tether", "泰达币"] },
    CryptoCatalogEntry { code: "BNB", name: "BNB", yahoo_quote_id: "", aliases: &["bnb", "binance coin", "币安币"] },
    CryptoCatalogEntry { code: "SOL", name: "Solana", yahoo_quote_id: "", aliases: &["sol", "solana", "索拉纳"] },
    CryptoCatalogEntry { code: "XRP", name: "XRP", yahoo_quote_id: "", aliases: &["xrp", "ripple", "瑞波币"] },
    CryptoCatalogEntry { code: "USDC", name: "USD Coin", yahoo_quote_id: "", aliases: &["usdc", "usd coin"] },
    CryptoCatalogEntry { code: "DOGE", name: "Dogecoin", yahoo_quote_id: "", aliases: &["doge", "dogecoin", "狗狗币"] },
    CryptoCatalogEntry { code: "ADA", name: "Cardano", yahoo_quote_id: "", aliases: &["ada", "cardano", "艾达币"] },
    CryptoCatalogEntry { code: "TRX", name: "TRON", yahoo_quote_id: "", aliases: &["trx", "tron", "波场"] },
    CryptoCatalogEntry { code: "AVAX", name: "Avalanche", yahoo_quote_id: "", aliases: &["avax", "avalanche", "雪崩"] },
    CryptoCatalogEntry { code: "SHIB", name: "Shiba Inu", yahoo_quote_id: "", aliases: &["shib", "shiba", "shiba inu", "柴犬币"] },
    CryptoCatalogEntry { code: "TON", name: "Toncoin", yahoo_quote_id: "", aliases: &["ton", "toncoin"] },
    CryptoCatalogEntry { code: "LINK", name: "Chainlink", yahoo_quote_id: "", aliases: &["link", "chainlink"] },
    CryptoCatalogEntry { code: "DOT", name: "Polkadot", yahoo_quote_id: "", aliases: &["dot", "polkadot", "波卡"] },
    CryptoCatalogEntry { code: "BCH", name: "Bitcoin Cash", yahoo_quote_id: "", aliases: &["bch", "bitcoin cash", "比特币现金"] },
    CryptoCatalogEntry { code: "LTC", name: "Litecoin", yahoo_quote_id: "", aliases: &["ltc", "litecoin", "莱特币"] },
    CryptoCatalogEntry { code: "SUI", name: "Sui", yahoo_quote_id: "SUI20947-USD", aliases: &["sui"] },
    CryptoCatalogEntry { code: "PEPE", name: "Pepe", yahoo_quote_id: "PEPE24478-USD", aliases: &["pepe"] },
    CryptoCatalogEntry { code: "UNI", name: "Uniswap", yahoo_quote_id: "", aliases: &["uni", "uniswap"] },
    CryptoCatalogEntry { code: "NEAR", name: "NEAR Protocol", yahoo_quote_id: "", aliases: &["near"] },
    CryptoCatalogEntry { code: "APT", name: "Aptos", yahoo_quote_id: "", aliases: &["apt", "aptos"] },
    CryptoCatalogEntry { code: "ARB", name: "Arbitrum", yahoo_quote_id: "", aliases: &["arb", "arbitrum"] },
    CryptoCatalogEntry { code: "OP", name: "Optimism", yahoo_quote_id: "", aliases: &["op", "optimism"] },
    CryptoCatalogEntry { code: "AAVE", name: "Aave", yahoo_quote_id: "", aliases: &["aave"] },
    CryptoCatalogEntry { code: "XLM", name: "Stellar", yahoo_quote_id: "", aliases: &["xlm", "stellar", "恒星币"] },
    CryptoCatalogEntry { code: "ATOM", name: "Cosmos", yahoo_quote_id: "", aliases: &["atom", "cosmos", "阿童木"] },
    CryptoCatalogEntry { code: "FIL", name: "Filecoin", yahoo_quote_id: "", aliases: &["fil", "filecoin"] },
    CryptoCatalogEntry { code: "ETC", name: "Ethereum Classic", yahoo_quote_id: "", aliases: &["etc", "ethereum classic", "以太经典"] },
    CryptoCatalogEntry { code: "XMR", name: "Monero", yahoo_quote_id: "", aliases: &["xmr", "monero", "门罗币"] },
    CryptoCatalogEntry { code: "HBAR", name: "Hedera", yahoo_quote_id: "", aliases: &["hbar", "hedera"] },
    CryptoCatalogEntry { code: "ICP", name: "Internet Computer", yahoo_quote_id: "", aliases: &["icp", "internet computer"] },
    CryptoCatalogEntry { code: "POL", name: "Polygon", yahoo_quote_id: "", aliases: &["pol", "matic", "polygon", "马蹄"] },
    CryptoCatalogEntry { code: "OKB", name: "OKB", yahoo_quote_id: "", aliases: &["okb"] },
    CryptoCatalogEntry { code: "TRUMP", name: "Official Trump", yahoo_quote_id: "", aliases: &["trump"] },
    CryptoCatalogEntry { code: "WLD", name: "Worldcoin", yahoo_quote_id: "", aliases: &["wld", "worldcoin", "世界币"] },
    CryptoCatalogEntry { code: "TAO", name: "Bittensor", yahoo_quote_id: "", aliases: &["tao", "bittensor"] },
    CryptoCatalogEntry { code: "HYPE", name: "Hyperliquid", yahoo_quote_id: "", aliases: &["hype", "hyperliquid"] },
];

fn crypto_from_catalog(entry: &CryptoCatalogEntry) -> Instrument {
    Instrument {
        market: Market::Crypto,
        code: entry.code.to_string(),
        name: entry.name.to_string(),
        quote_id: entry.yahoo_quote_id.to_string(),
        avg_cost: String::new(),
        shares: String::new(),
    }
}

pub fn parse_explicit_crypto_pair(text: &str) -> Option<Instrument> {
    let upper = text.trim().to_ascii_uppercase().replace('/', "-");
    let base = if let Some(b) = upper.strip_suffix("-USDT") {
        b
    } else if let Some(b) = upper.strip_suffix("-USD") {
        b
    } else if upper.len() > 4 && upper.ends_with("USDT") {
        &upper[..upper.len() - 4]
    } else {
        return None;
    };
    if !is_valid_crypto_symbol(base) {
        return None;
    }
    if let Some(entry) = CRYPTO_CATALOG.iter().find(|e| e.code == base) {
        return Some(crypto_from_catalog(entry));
    }
    Some(Instrument {
        market: Market::Crypto,
        code: base.to_string(),
        name: base.to_string(),
        quote_id: String::new(),
        avg_cost: String::new(),
        shares: String::new(),
    })
}

pub fn search_crypto_catalog(query: &str) -> (Vec<Instrument>, bool) {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (Vec::new(), false);
    }
    if let Some(inst) = parse_explicit_crypto_pair(trimmed) {
        return (vec![inst], true);
    }
    let needle = trimmed.to_ascii_lowercase();
    let mut exact = Vec::new();
    let mut partial = Vec::new();
    let char_count = needle.chars().count();
    let is_ascii = needle.is_ascii();
    for entry in CRYPTO_CATALOG {
        if entry.code.eq_ignore_ascii_case(&needle)
            || entry
                .aliases
                .iter()
                .any(|a| a.to_ascii_lowercase() == needle)
        {
            exact.push(crypto_from_catalog(entry));
            continue;
        }
        if char_count >= 2 {
            let matched = if !is_ascii {
                entry.aliases.iter().any(|a| a.contains(&needle))
            } else if needle.len() >= 3 {
                entry.name.to_ascii_lowercase().starts_with(&needle)
                    || entry
                        .aliases
                        .iter()
                        .any(|a| a.to_ascii_lowercase().starts_with(&needle))
            } else {
                false
            };
            if matched {
                partial.push(crypto_from_catalog(entry));
            }
        }
    }
    if !exact.is_empty() {
        (exact, true)
    } else {
        (partial, false)
    }
}

pub fn infer_instrument(text: &str) -> Option<Instrument> {
    let raw = text.trim();
    if let Some(crypto) = parse_explicit_crypto_pair(raw) {
        return Some(crypto);
    }
    if raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_digit()) {
        let first = raw.as_bytes()[0];
        let quote_id = if first == b'6' || first == b'9' {
            format!("1.{raw}")
        } else if first == b'0' || first == b'3' {
            format!("0.{raw}")
        } else {
            return None;
        };
        return Some(Instrument {
            market: Market::A,
            code: raw.to_string(),
            name: raw.to_string(),
            quote_id,
            avg_cost: String::new(),
            shares: String::new(),
        });
    }
    if (1..=5).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_digit()) {
        let code = format!("{:0>5}", raw);
        return Some(Instrument {
            market: Market::Hk,
            quote_id: format!("116.{code}"),
            name: code.clone(),
            code,
            avg_cost: String::new(),
            shares: String::new(),
        });
    }
    let upper = raw.to_ascii_uppercase();
    if is_valid_us_symbol(&upper) {
        return Some(Instrument {
            market: Market::Us,
            code: upper.clone(),
            name: upper,
            quote_id: String::new(),
            avg_cost: String::new(),
            shares: String::new(),
        });
    }
    None
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EastMoneySuggestRow {
    #[serde(default)]
    pub classify: String,
    #[serde(default, rename = "QuoteID")]
    pub quote_id: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub pin_yin: String,
    #[serde(default)]
    pub security_type_name: String,
}

fn blocked_security(row: &EastMoneySuggestRow) -> bool {
    let blob = format!("{} {}", row.name, row.security_type_name);
    for kw in ["债", "指数", "基金", "窝轮", "牛熊", "权证", "界内证"] {
        if blob.contains(kw) {
            return true;
        }
    }
    let lower = blob.to_ascii_lowercase();
    for kw in ["notes", "bond", "warrant", "preferred"] {
        if lower.contains(kw) {
            return true;
        }
    }
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "etf")
    {
        return true;
    }
    row.name.ends_with("-R")
}

fn market_of_classify(classify: &str) -> Option<Market> {
    match classify {
        "AStock" => Some(Market::A),
        "HK" => Some(Market::Hk),
        "UsStock" => Some(Market::Us),
        _ => None,
    }
}

fn rank_hit(query: &str, code: &str, name: &str, pinyin: &str, market: Market) -> u8 {
    let needle = query.trim().to_ascii_lowercase();
    if [code, name, pinyin]
        .iter()
        .any(|v| v.to_ascii_lowercase() == needle)
    {
        return 0;
    }
    if market == Market::Hk {
        let bare_code = code.trim_start_matches('0');
        let bare_needle = needle.trim_start_matches('0');
        if !bare_code.is_empty() && bare_code == bare_needle {
            return 0;
        }
    }
    1
}

pub fn select_search_hits(
    rows: &[EastMoneySuggestRow],
    query: &str,
    markets: &[Market],
    limit: usize,
) -> Vec<Instrument> {
    let mut picked: Vec<(u8, usize, Instrument)> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(market) = market_of_classify(&row.classify) else {
            continue;
        };
        if !markets.contains(&market) || blocked_security(row) {
            continue;
        }
        let quote_id = row.quote_id.trim();
        let code_from_id = quote_id
            .split_once('.')
            .map(|(_, rest)| rest)
            .unwrap_or("")
            .trim();
        let raw = RawInstrument {
            market: market.as_str().to_string(),
            code: serde_json::Value::String(if code_from_id.is_empty() {
                row.code.clone()
            } else {
                code_from_id.to_string()
            }),
            name: if row.name.is_empty() {
                row.code.clone()
            } else {
                row.name.clone()
            },
            quote_id: quote_id.to_string(),
            ..Default::default()
        };
        let Some(item) = normalize_instrument(&raw) else {
            continue;
        };
        if item.market == Market::Us && !is_valid_us_symbol(&item.code) {
            continue;
        }
        let rank = rank_hit(query, &item.code, &item.name, &row.pin_yin, item.market);
        picked.push((rank, index, item));
    }
    picked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let exact: Vec<Instrument> = picked
        .iter()
        .filter(|(rank, _, _)| *rank == 0)
        .map(|(_, _, item)| item.clone())
        .collect();
    if !exact.is_empty() {
        exact.into_iter().take(limit).collect()
    } else {
        picked
            .into_iter()
            .take(limit)
            .map(|(_, _, item)| item)
            .collect()
    }
}
