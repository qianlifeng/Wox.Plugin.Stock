use crate::instruments::Instrument;
use crate::providers::{url_encode, HttpFetcher, ProviderId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeriodSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub range: &'static str,
    pub interval: &'static str,
}

pub const DEFAULT_PERIOD: PeriodSpec = PeriodSpec {
    key: "year",
    label: "1Y",
    range: "1y",
    interval: "1d",
};

pub const INTRADAY: PeriodSpec = PeriodSpec {
    key: "intraday",
    label: "1D",
    range: "1d",
    interval: "5m",
};

pub const PERIODS: &[PeriodSpec] = &[
    INTRADAY,
    PeriodSpec {
        key: "week",
        label: "1W",
        range: "5d",
        interval: "30m",
    },
    PeriodSpec {
        key: "month",
        label: "1M",
        range: "1mo",
        interval: "1d",
    },
    DEFAULT_PERIOD,
    PeriodSpec {
        key: "fiveYears",
        label: "5Y",
        range: "5y",
        interval: "1wk",
    },
];

pub fn find_period(key: &str) -> Option<PeriodSpec> {
    PERIODS.iter().copied().find(|p| p.key == key)
}

#[derive(Debug, Clone)]
pub struct HistoryPoint {
    pub time: u64,
    pub price: f64,
}

#[derive(Debug, Clone)]
pub struct HistorySeries {
    pub points: Vec<HistoryPoint>,
    pub timezone: String,
}

pub fn get_history(
    instrument: &Instrument,
    period: &str,
    fetcher: &dyn HttpFetcher,
) -> Result<HistorySeries, String> {
    let options = find_period(period).ok_or_else(|| "Unsupported chart request".to_string())?;
    let symbol = ProviderId::Yahoo.symbol_for(instrument);
    if symbol.is_empty() {
        return Err("Unsupported chart request".to_string());
    }
    let raw = fetcher.get_text(&history_url(&symbol, options))?;
    let body: serde_json::Value =
        serde_json::from_str(&raw).map_err(|_| "Historical prices unavailable".to_string())?;
    parse_history_series(&body["chart"]["result"][0])
}

pub fn history_url(symbol: &str, period: PeriodSpec) -> String {
    format!(
        "https://query1.finance.yahoo.com/v8/finance/chart/{}?range={}&interval={}",
        url_encode(symbol),
        period.range,
        period.interval
    )
}

// Keep timestamps paired with valid closes when the exchange reports gaps in a session.
pub fn parse_history_series(result: &serde_json::Value) -> Result<HistorySeries, String> {
    let timestamps = result["timestamp"]
        .as_array()
        .ok_or_else(|| "Historical prices unavailable".to_string())?;
    let closes = result["indicators"]["quote"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|q| q["close"].as_array())
        .ok_or_else(|| "Historical prices unavailable".to_string())?;
    let mut points = Vec::new();
    for (t, c) in timestamps.iter().zip(closes.iter()) {
        let Some(time) = t.as_u64() else {
            continue;
        };
        let Some(price) = c.as_f64().filter(|p| p.is_finite() && *p > 0.0) else {
            continue;
        };
        points.push(HistoryPoint { time, price });
    }
    if points.is_empty() {
        return Err("Historical prices unavailable".to_string());
    }
    let timezone = result["meta"]["exchangeTimezoneName"]
        .as_str()
        .unwrap_or("UTC")
        .to_string();
    Ok(HistorySeries { points, timezone })
}
