use anyhow::{anyhow, Result};
use chrono::NaiveDate;

pub fn money_cents(x: f64) -> i64 {
    (x * 100.0).round() as i64
}

pub fn parse_money(s: &str) -> Result<i64> {
    let v: f64 = s
        .replace(['\'', '_', ','], "")
        .parse()
        .map_err(|_| anyhow!("not an amount: {s:?}"))?;
    Ok(money_cents(v))
}

pub fn parse_shares(s: &str) -> Result<i64> {
    let v: f64 = s
        .replace(['\'', '_', ','], "")
        .parse()
        .map_err(|_| anyhow!("not a share count: {s:?}"))?;
    Ok((v * 1e8).round() as i64)
}

/// Exchange rates end up as XStream BigDecimals: they must be finite and positive.
pub fn check_rate(r: f64) -> Result<f64> {
    if r.is_finite() && r > 0.0 {
        Ok(r)
    } else {
        Err(anyhow!("exchange rate must be a positive number, got {r}"))
    }
}

pub fn parse_rate(s: &str) -> Result<f64> {
    check_rate(s.parse().map_err(|_| anyhow!("not a rate: {s:?}"))?)
}

/// Free text (names, notes) must only contain characters XML can carry.
pub fn parse_text(s: &str) -> Result<String> {
    match s.chars().find(|c| !crate::xstream::xml_char_ok(*c)) {
        Some(c) => Err(anyhow!(
            "text contains a character XML cannot store: U+{:04X}",
            c as u32
        )),
        None => Ok(s.to_string()),
    }
}

pub fn parse_date(s: &str) -> Result<NaiveDate> {
    if s == "today" {
        return Ok(chrono::Local::now().date_naive());
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| anyhow!("dates are YYYY-MM-DD, got {s:?}"))
}

fn group(int: &str) -> String {
    let (sign, digits) = int.strip_prefix('-').map_or(("", int), |d| ("-", d));
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{sign}{out}")
}

pub fn fmt_f(v: f64, decimals: usize) -> String {
    let s = format!("{:.*}", decimals, v);
    match s.split_once('.') {
        Some((i, f)) => format!("{}.{f}", group(i)),
        None => group(&s),
    }
}

pub fn fmt_cents(c: i64) -> String {
    fmt_f(c as f64 / 100.0, 2)
}

pub fn fmt_shares(s: i64) -> String {
    let v = format!("{:.8}", s as f64 / 1e8);
    v.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn pct(v: Option<f64>) -> String {
    v.map(|x| format!("{:.1}%", x * 100.0))
        .unwrap_or_else(|| "-".into())
}

/// Print an aligned table. Columns whose cells all look numeric are right-aligned.
pub fn table(headers: &[&str], rows: &[Vec<String>]) {
    let n = headers.len();
    let mut w: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate().take(n) {
            w[i] = w[i].max(c.chars().count());
        }
    }
    let numeric: Vec<bool> = (0..n)
        .map(|i| {
            rows.iter().all(|r| {
                let c = r[i].trim_end_matches('%').replace(',', "");
                c.is_empty() || c == "-" || c.parse::<f64>().is_ok()
            }) && !rows.is_empty()
        })
        .collect();
    let line = |cells: Vec<String>| {
        let parts: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if numeric[i] {
                    format!("{:>w$}", c, w = w[i])
                } else {
                    format!("{:<w$}", c, w = w[i])
                }
            })
            .collect();
        println!("{}", parts.join("  ").trim_end());
    };
    line(headers.iter().map(|h| h.to_string()).collect());
    println!(
        "{}",
        w.iter()
            .map(|x| "-".repeat(*x))
            .collect::<Vec<_>>()
            .join("  ")
    );
    for r in rows {
        line(r.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatting() {
        assert_eq!(fmt_cents(123456789), "1,234,567.89");
        assert_eq!(fmt_cents(-5), "-0.05");
        assert_eq!(fmt_shares(61800000), "0.618");
        assert_eq!(parse_money("2'045.75").unwrap(), 204575);
        assert_eq!(money_cents(2045.749047), 204575);
    }
    #[test]
    fn validation() {
        assert!(parse_rate("NaN").is_err());
        assert!(parse_rate("inf").is_err());
        assert!(parse_rate("0").is_err());
        assert!(parse_rate("-1").is_err());
        assert_eq!(parse_rate("0.83").unwrap(), 0.83);
        assert!(parse_text("ok note").is_ok());
        assert!(parse_text("bad\u{b}note").is_err());
    }
}
