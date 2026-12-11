//! Yahoo Finance daily closes (the same source PP's YAHOO feed uses).

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Duration, NaiveDate};
use serde_json::Value;

pub fn yahoo(symbol: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<(NaiveDate, f64)>> {
    let ts = |d: NaiveDate| {
        d.and_hms_opt(0, 0, 0)
            .expect("00:00:00 is always a valid time")
            .and_utc()
            .timestamp()
    };
    let sym = symbol.replace('^', "%5E").replace('=', "%3D");
    let url = format!(
        "https://query2.finance.yahoo.com/v8/finance/chart/{sym}?period1={}&period2={}&interval=1d&events=history",
        ts(from),
        ts(to + Duration::days(1))
    );
    let v: Value = ureq::get(&url)
        .set("User-Agent", "Mozilla/5.0 (ppctl)")
        .call()
        .with_context(|| format!("fetching {symbol} from Yahoo"))?
        .into_json()?;
    parse_chart(symbol, from, to, &v)
}

fn parse_chart(
    symbol: &str,
    from: NaiveDate,
    to: NaiveDate,
    v: &Value,
) -> Result<Vec<(NaiveDate, f64)>> {
    let r = &v["chart"]["result"][0];
    if r.is_null() {
        return Err(anyhow!(
            "Yahoo returned no data for {symbol}: {}",
            v["chart"]["error"]
        ));
    }
    let off = r["meta"]["gmtoffset"].as_i64().unwrap_or(0);
    let stamps = r["timestamp"].as_array().cloned().unwrap_or_default();
    let closes = &r["indicators"]["quote"][0]["close"];
    let mut out = Vec::new();
    for (i, t) in stamps.iter().enumerate() {
        let (Some(t), Some(c)) = (t.as_i64(), closes[i].as_f64()) else {
            continue;
        };
        let d = t
            .checked_add(off)
            .and_then(|s| DateTime::from_timestamp(s, 0))
            .ok_or_else(|| anyhow!("Yahoo returned out-of-range timestamp {t} for {symbol}"))?
            .date_naive();
        if d >= from && d <= to {
            out.push((d, c));
        }
    }
    out.dedup_by_key(|x| x.0);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn out_of_range_timestamp_returns_error() {
        let from = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let to = NaiveDate::from_ymd_opt(2024, 12, 31).unwrap();
        let body = json!({
            "chart": {
                "result": [{
                    "meta": { "gmtoffset": 0 },
                    "timestamp": [i64::MAX],
                    "indicators": { "quote": [{ "close": [100.0] }] }
                }]
            }
        });
        assert!(parse_chart("TEST", from, to, &body).is_err());
    }
}
