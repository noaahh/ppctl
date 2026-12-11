//! Broker-neutral JSON transaction importer. Skips what the file already contains.

use crate::model::{self, NewTx, Owner, Unit, SHARES};
use crate::util::{check_rate, fmt_shares, money_cents, parse_text};
use crate::xstream::{Doc, ObjId};
use anyhow::{anyhow, bail, Context, Result};
use chrono::NaiveDate;
use serde_json::{Map, Value};
use std::collections::HashSet;

#[derive(Default, Debug)]
pub struct Report {
    pub added: Vec<String>,
    pub skipped: usize,
    pub warnings: Vec<String>,
}

struct Seen {
    notes: HashSet<String>,
    keys: HashSet<(NaiveDate, String, i64)>,
}

impl Seen {
    fn load(doc: &Doc, account: ObjId) -> Self {
        let txs = model::txs_of(doc, Owner::Account(account));
        Self {
            notes: model::all_txs(doc)
                .into_iter()
                .filter_map(|t| t.note)
                .collect(),
            keys: txs
                .iter()
                .map(|t| (t.day(), t.typ.clone(), t.amount))
                .collect(),
        }
    }

    fn has_id(&self, id: &str) -> bool {
        if self.notes.contains(id) {
            return true;
        }
        let tag = format!("[{id}]");
        self.notes.iter().any(|n| n.contains(&tag))
    }

    fn record(&mut self, date: NaiveDate, typ: &str, amount: i64, note: Option<&str>) {
        self.keys.insert((date, typ.to_string(), amount));
        if let Some(n) = note {
            self.notes.insert(n.to_string());
        }
    }
}

/// Portfolio settling into `account`, unless one was given explicitly.
pub fn portfolio_for(doc: &Doc, account: ObjId, explicit: Option<&str>) -> Result<ObjId> {
    if let Some(p) = explicit {
        return model::find_portfolio(doc, p);
    }
    let v: Vec<ObjId> = model::portfolios(doc)
        .into_iter()
        .filter(|&p| model::ref_account(doc, p) == Some(account))
        .collect();
    match v.len() {
        1 => Ok(v[0]),
        0 => bail!(
            "no portfolio uses account {:?} as reference account; pass --portfolio",
            model::name(doc, account)
        ),
        _ => bail!(
            "several portfolios use account {:?}; pass --portfolio",
            model::name(doc, account)
        ),
    }
}

#[derive(Debug)]
struct Payload {
    transactions: Vec<Entry>,
    warnings: Vec<String>,
}

#[derive(Debug)]
struct SecurityRef {
    isin: Option<String>,
    ticker: Option<String>,
    name: Option<String>,
}

impl SecurityRef {
    fn describe(&self) -> String {
        match (&self.isin, &self.ticker, &self.name) {
            (Some(i), _, Some(n)) => format!("{i} ({n})"),
            (Some(i), Some(t), None) => format!("{i} ({t})"),
            (Some(i), None, None) => i.clone(),
            (None, Some(t), Some(n)) => format!("{t} ({n})"),
            (None, Some(t), None) => t.clone(),
            (None, None, Some(n)) => n.clone(),
            (None, None, None) => String::new(),
        }
    }
}

#[derive(Debug)]
struct GrossForex {
    amount: i64,
    currency: String,
}

#[derive(Debug)]
struct Entry {
    date: NaiveDate,
    typ: &'static str,
    amount: i64,
    shares: Option<i64>,
    security: Option<SecurityRef>,
    fee: i64,
    tax: i64,
    exchange_rate: Option<f64>,
    gross_forex: Option<GrossForex>,
    id: Option<String>,
    note: Option<String>,
}

fn parse_tx_type(s: &str) -> Option<&'static str> {
    match s {
        "DEPOSIT" => Some("DEPOSIT"),
        "REMOVAL" => Some("REMOVAL"),
        "BUY" => Some("BUY"),
        "SELL" => Some("SELL"),
        "DIVIDENDS" => Some("DIVIDENDS"),
        "INTEREST" => Some("INTEREST"),
        "INTEREST_CHARGE" => Some("INTEREST_CHARGE"),
        "FEES" => Some("FEES"),
        "FEES_REFUND" => Some("FEES_REFUND"),
        "TAXES" => Some("TAXES"),
        "TAX_REFUND" => Some("TAX_REFUND"),
        _ => None,
    }
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str], ctx: &str) -> Result<()> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            bail!("{ctx}: unknown field {k:?}");
        }
    }
    Ok(())
}

fn req_str<'a>(obj: &'a Map<String, Value>, key: &str, ctx: &str) -> Result<&'a str> {
    match obj.get(key) {
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => bail!("{ctx}.{key}: expected a string"),
        None => bail!("{ctx}: missing required field {key:?}"),
    }
}

fn opt_nonempty_str(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                bail!("{ctx}.{key}: must not be empty");
            }
            Ok(Some(trimmed.to_string()))
        }
        Some(_) => bail!("{ctx}.{key}: expected a string"),
    }
}

fn req_f64(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<f64> {
    match obj.get(key) {
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| anyhow!("{ctx}.{key}: number out of range")),
        Some(_) => bail!("{ctx}.{key}: expected a number"),
        None => bail!("{ctx}: missing required field {key:?}"),
    }
}

fn opt_f64(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<f64>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .map(Some)
            .ok_or_else(|| anyhow!("{ctx}.{key}: number out of range")),
        Some(_) => bail!("{ctx}.{key}: expected a number"),
    }
}

fn parse_strict_date(s: &str, ctx: &str) -> Result<NaiveDate> {
    if s.len() != 10 {
        bail!("{ctx}.date: expected YYYY-MM-DD, got {s:?}");
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|_| anyhow!("{ctx}.date: expected YYYY-MM-DD, got {s:?}"))
}

fn parse_security_ref(val: &Value, ctx: &str) -> Result<SecurityRef> {
    let obj = val
        .as_object()
        .ok_or_else(|| anyhow!("{ctx}.security: expected an object"))?;
    let sec_ctx = format!("{ctx}.security");
    check_allowed_keys(obj, &["isin", "ticker", "name"], &sec_ctx)?;
    let isin = opt_nonempty_str(obj, "isin", &sec_ctx)?;
    let ticker = opt_nonempty_str(obj, "ticker", &sec_ctx)?;
    let name = opt_nonempty_str(obj, "name", &sec_ctx)?;
    if isin.is_none() && ticker.is_none() && name.is_none() {
        bail!("{sec_ctx}: specify at least one of \"isin\", \"ticker\" or \"name\"");
    }
    Ok(SecurityRef { isin, ticker, name })
}

fn parse_gross_forex(val: &Value, ctx: &str) -> Result<GrossForex> {
    let obj = val
        .as_object()
        .ok_or_else(|| anyhow!("{ctx}.gross_forex: expected an object"))?;
    let fx_ctx = format!("{ctx}.gross_forex");
    check_allowed_keys(obj, &["amount", "currency"], &fx_ctx)?;
    let amt = req_f64(obj, "amount", &fx_ctx)?;
    if amt <= 0.0 {
        bail!("{fx_ctx}.amount: must be positive, got {amt}");
    }
    let cents = money_cents(amt);
    if cents <= 0 {
        bail!("{fx_ctx}.amount: rounds to zero ({amt})");
    }
    let cur = req_str(obj, "currency", &fx_ctx)?.trim();
    if cur.is_empty() {
        bail!("{fx_ctx}.currency: must not be empty");
    }
    Ok(GrossForex {
        amount: cents,
        currency: cur.to_uppercase(),
    })
}

fn parse_entry(val: &Value, idx: usize) -> Result<Entry> {
    let ctx = format!("transactions[{idx}]");
    let obj = val
        .as_object()
        .ok_or_else(|| anyhow!("{ctx}: expected a JSON object"))?;
    check_allowed_keys(
        obj,
        &[
            "date",
            "type",
            "amount",
            "shares",
            "security",
            "fee",
            "tax",
            "exchange_rate",
            "gross_forex",
            "id",
            "note",
        ],
        &ctx,
    )?;

    let date = parse_strict_date(req_str(obj, "date", &ctx)?, &ctx)?;
    let raw_typ = req_str(obj, "type", &ctx)?;
    let typ = parse_tx_type(raw_typ)
        .ok_or_else(|| anyhow!("{ctx}.type: unsupported transaction type {raw_typ:?}"))?;

    let raw_amt = req_f64(obj, "amount", &ctx)?;
    if raw_amt < 0.0 {
        bail!("{ctx}.amount: must be non-negative, got {raw_amt}");
    }
    let amount = money_cents(raw_amt);

    let security = match obj.get("security") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_security_ref(v, &ctx)?),
    };

    let shares = match opt_f64(obj, "shares", &ctx)? {
        None => None,
        Some(s) => {
            if s <= 0.0 {
                bail!("{ctx}.shares: must be positive, got {s}");
            }
            let scaled = (s * SHARES).round() as i64;
            if scaled <= 0 {
                bail!("{ctx}.shares: rounds to zero ({s})");
            }
            Some(scaled)
        }
    };

    let fee_opt = opt_f64(obj, "fee", &ctx)?;
    let fee = match fee_opt {
        None => 0,
        Some(f) => {
            if f < 0.0 {
                bail!("{ctx}.fee: must be non-negative, got {f}");
            }
            money_cents(f)
        }
    };

    let tax_opt = opt_f64(obj, "tax", &ctx)?;
    let tax = match tax_opt {
        None => 0,
        Some(t) => {
            if t < 0.0 {
                bail!("{ctx}.tax: must be non-negative, got {t}");
            }
            money_cents(t)
        }
    };

    let exchange_rate = match opt_f64(obj, "exchange_rate", &ctx)? {
        None => None,
        Some(r) => Some(check_rate(r).with_context(|| format!("{ctx}.exchange_rate"))?),
    };

    let gross_forex = match obj.get("gross_forex") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_gross_forex(v, &ctx)?),
    };

    let id = match opt_nonempty_str(obj, "id", &ctx)? {
        None => None,
        Some(s) => Some(parse_text(&s).with_context(|| format!("{ctx}.id"))?),
    };

    let note = match obj.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if s.is_empty() {
                None
            } else {
                Some(parse_text(s).with_context(|| format!("{ctx}.note"))?)
            }
        }
        Some(_) => bail!("{ctx}.note: expected a string"),
    };

    let is_trade = matches!(typ, "BUY" | "SELL");
    let is_div = typ == "DIVIDENDS";

    if (is_trade || is_div) && security.is_none() {
        bail!("{ctx}: {typ} requires \"security\"");
    }
    if is_trade && shares.is_none() {
        bail!("{ctx}: {typ} requires \"shares\"");
    }
    if !is_trade && !is_div && shares.is_some() {
        bail!("{ctx}: \"shares\" is only allowed on BUY, SELL and DIVIDENDS");
    }
    if !is_trade && !is_div {
        if fee_opt.is_some() {
            bail!("{ctx}: \"fee\" is only allowed on BUY, SELL and DIVIDENDS");
        }
        if tax_opt.is_some() && typ != "INTEREST" {
            bail!("{ctx}: \"tax\" is only allowed on BUY, SELL, DIVIDENDS and INTEREST");
        }
        if exchange_rate.is_some() || gross_forex.is_some() {
            bail!("{ctx}: \"exchange_rate\" and \"gross_forex\" are only allowed on BUY, SELL and DIVIDENDS");
        }
    }
    if model::costs_reduce_gross(typ) && amount - fee - tax < 0 {
        bail!("{ctx}: fee and tax exceed amount");
    }

    Ok(Entry {
        date,
        typ,
        amount,
        shares,
        security,
        fee,
        tax,
        exchange_rate,
        gross_forex,
        id,
        note,
    })
}

fn parse_payload(raw: &str) -> Result<Payload> {
    let val: Value = serde_json::from_str(raw).context("parsing import JSON")?;
    let (tx_vals, warnings) = match val {
        Value::Array(arr) => (arr, vec![]),
        Value::Object(obj) => {
            check_allowed_keys(&obj, &["transactions", "warnings"], "import")?;
            let tx_vals = match obj.get("transactions") {
                Some(Value::Array(arr)) => arr.clone(),
                Some(_) => bail!("import.transactions: expected an array"),
                None => bail!("import: missing required field \"transactions\""),
            };
            let warnings = match obj.get("warnings") {
                None | Some(Value::Null) => vec![],
                Some(Value::Array(arr)) => arr
                    .iter()
                    .enumerate()
                    .map(|(i, w)| {
                        w.as_str()
                            .map(str::to_string)
                            .ok_or_else(|| anyhow!("warnings[{i}]: expected a string"))
                    })
                    .collect::<Result<Vec<_>>>()?,
                Some(_) => bail!("import.warnings: expected an array of strings"),
            };
            (tx_vals, warnings)
        }
        _ => bail!("import: expected a JSON object or array of transactions"),
    };

    let transactions = tx_vals
        .iter()
        .enumerate()
        .map(|(i, v)| parse_entry(v, i))
        .collect::<Result<Vec<_>>>()?;

    Ok(Payload {
        transactions,
        warnings,
    })
}

fn resolve_security(doc: &Doc, sec_ref: &SecurityRef) -> Result<ObjId> {
    let secs = model::securities(doc);
    let conflicting_isin = |s: ObjId| -> bool {
        let Some(want) = sec_ref.isin.as_deref() else {
            return false;
        };
        doc.txt(s, "isin")
            .is_some_and(|have| !have.is_empty() && !have.eq_ignore_ascii_case(want))
    };

    if let Some(isin) = sec_ref.isin.as_deref() {
        let hits: Vec<ObjId> = secs
            .iter()
            .copied()
            .filter(|&s| {
                doc.txt(s, "isin")
                    .is_some_and(|v| v.eq_ignore_ascii_case(isin))
            })
            .collect();
        match hits.len() {
            1 => return Ok(hits[0]),
            n if n > 1 => bail!("security ISIN {isin:?} matches {n} securities"),
            _ => {}
        }
    }

    if let Some(ticker) = sec_ref.ticker.as_deref() {
        let hits: Vec<ObjId> = secs
            .iter()
            .copied()
            .filter(|&s| {
                !conflicting_isin(s)
                    && doc
                        .txt(s, "tickerSymbol")
                        .is_some_and(|v| v.eq_ignore_ascii_case(ticker))
            })
            .collect();
        match hits.len() {
            1 => return Ok(hits[0]),
            n if n > 1 => bail!("security ticker {ticker:?} matches {n} securities"),
            _ => {}
        }
    }

    if let Some(name) = sec_ref.name.as_deref() {
        let hits: Vec<ObjId> = secs
            .iter()
            .copied()
            .filter(|&s| !conflicting_isin(s) && model::name(doc, s).eq_ignore_ascii_case(name))
            .collect();
        match hits.len() {
            1 => return Ok(hits[0]),
            n if n > 1 => bail!("security name {name:?} matches {n} securities"),
            _ => {}
        }
    }

    bail!(
        "security {} is not in the file; add it first with `ppctl security add`",
        sec_ref.describe()
    )
}

fn shares_held(doc: &Doc, portfolio: ObjId, security: ObjId, before: NaiveDate) -> i64 {
    model::txs_of(doc, Owner::Portfolio(portfolio))
        .iter()
        .filter(|t| t.security == Some(security) && t.day() < before)
        .map(|t| t.share_sign() * t.shares)
        .sum()
}

fn format_note(note: Option<&str>, id: Option<&str>) -> Option<String> {
    match (note, id) {
        (Some(n), Some(k)) if n == k => Some(n.to_string()),
        (Some(n), Some(k)) => Some(format!("{n} [{k}]")),
        (None, Some(k)) => Some(k.to_string()),
        (Some(n), None) => Some(n.to_string()),
        (None, None) => None,
    }
}

fn build_import_units(
    entry: &Entry,
    acc_cur: &str,
    sec_cur: Option<&str>,
    ctx: &str,
) -> Result<Vec<Unit>> {
    let gross = if model::costs_reduce_gross(entry.typ) {
        entry.amount - entry.fee - entry.tax
    } else {
        entry.amount + entry.fee + entry.tax
    };
    if gross < 0 {
        bail!("{ctx}: fee and tax exceed amount");
    }

    let mut units = Vec::new();
    if entry.fee > 0 {
        units.push(Unit {
            typ: "FEE".into(),
            amount: entry.fee,
            currency: acc_cur.into(),
            forex: None,
            rate: None,
        });
    }
    if entry.tax > 0 {
        units.push(Unit {
            typ: "TAX".into(),
            amount: entry.tax,
            currency: acc_cur.into(),
            forex: None,
            rate: None,
        });
    }

    let is_trade = matches!(entry.typ, "BUY" | "SELL");
    let is_div = entry.typ == "DIVIDENDS";
    if !is_trade && !is_div {
        return Ok(units);
    }

    let Some(sc) = sec_cur else {
        return Ok(units);
    };

    if sc == acc_cur {
        if entry.exchange_rate.is_some() || entry.gross_forex.is_some() {
            bail!(
                "{ctx}: security currency ({sc}) matches account currency; omit exchange_rate and gross_forex"
            );
        }
        return Ok(units);
    }

    if let Some(fx) = &entry.gross_forex {
        if !fx.currency.eq_ignore_ascii_case(sc) {
            bail!(
                "{ctx}.gross_forex.currency: {:?} does not match security currency {sc:?}",
                fx.currency
            );
        }
    }

    match (&entry.gross_forex, entry.exchange_rate) {
        (None, None) => {
            if is_trade {
                bail!(
                    "{ctx}: security trades in {sc} but account is {acc_cur}; provide exchange_rate or gross_forex"
                );
            }
        }
        (Some(fx), Some(r)) => {
            units.push(Unit {
                typ: "GROSS_VALUE".into(),
                amount: gross,
                currency: acc_cur.into(),
                forex: Some((sc.into(), fx.amount)),
                rate: Some(model::fmt_rate(r)),
            });
        }
        (Some(fx), None) => {
            let r = check_rate(gross as f64 / fx.amount as f64)
                .with_context(|| format!("{ctx}: cannot derive exchange rate from gross value"))?;
            units.push(Unit {
                typ: "GROSS_VALUE".into(),
                amount: gross,
                currency: acc_cur.into(),
                forex: Some((sc.into(), fx.amount)),
                rate: Some(model::fmt_rate(r)),
            });
        }
        (None, Some(r)) => {
            let fx_amt = (gross as f64 / r).round() as i64;
            units.push(Unit {
                typ: "GROSS_VALUE".into(),
                amount: gross,
                currency: acc_cur.into(),
                forex: Some((sc.into(), fx_amt)),
                rate: Some(model::fmt_rate(r)),
            });
        }
    }

    Ok(units)
}

pub fn import_json(
    doc: &mut Doc,
    raw: &str,
    account: ObjId,
    explicit_portfolio: Option<&str>,
) -> Result<Report> {
    let payload = parse_payload(raw)?;
    let acc_cur = model::currency(doc, account);
    let mut cached_pf = match explicit_portfolio {
        Some(p) => Some(model::find_portfolio(doc, p)?),
        None => None,
    };
    let mut seen = Seen::load(doc, account);
    let mut rep = Report {
        added: Vec::new(),
        skipped: 0,
        warnings: payload.warnings,
    };

    for (idx, entry) in payload.transactions.iter().enumerate() {
        let ctx = format!("transactions[{idx}]");
        let is_dup = entry.id.as_deref().is_some_and(|k| seen.has_id(k))
            || seen
                .keys
                .contains(&(entry.date, entry.typ.to_string(), entry.amount));
        if is_dup {
            rep.skipped += 1;
            continue;
        }

        let sec = match &entry.security {
            Some(sref) => Some(resolve_security(doc, sref).with_context(|| ctx.clone())?),
            None => None,
        };
        let sec_cur = sec.map(|s| model::currency(doc, s));
        let units = build_import_units(entry, &acc_cur, sec_cur.as_deref(), &ctx)?;
        let stored_note = format_note(entry.note.as_deref(), entry.id.as_deref());

        let is_trade = matches!(entry.typ, "BUY" | "SELL");
        let needs_pf = is_trade || (entry.typ == "DIVIDENDS" && entry.shares.is_none());
        let pf = if needs_pf {
            match cached_pf {
                Some(p) => Some(p),
                None => {
                    let p = portfolio_for(doc, account, None)?;
                    cached_pf = Some(p);
                    Some(p)
                }
            }
        } else {
            None
        };

        let sec_tag = |doc: &Doc, s: ObjId| -> String {
            doc.txt(s, "isin")
                .map(str::to_string)
                .unwrap_or_else(|| model::sec_label(doc, s))
        };

        if is_trade {
            let s = sec.expect("validated above");
            let shares = entry.shares.expect("validated above");
            let label = sec_tag(doc, s);
            model::add_buysell(
                doc,
                pf.expect("resolved above"),
                account,
                NewTx {
                    date: entry.date,
                    typ: entry.typ,
                    currency: acc_cur.clone(),
                    amount: entry.amount,
                    shares,
                    security: Some(s),
                    note: stored_note.clone(),
                    units,
                },
            )?;
            rep.added.push(format!(
                "{} {} {} {} {:.2}",
                entry.date,
                entry.typ,
                fmt_shares(shares),
                label,
                entry.amount as f64 / 100.0
            ));
        } else if entry.typ == "DIVIDENDS" {
            let s = sec.expect("validated above");
            let shares = match entry.shares {
                Some(sh) => sh,
                None => shares_held(doc, pf.expect("resolved above"), s, entry.date),
            };
            let label = sec_tag(doc, s);
            model::add_account_tx(
                doc,
                account,
                NewTx {
                    date: entry.date,
                    typ: entry.typ,
                    currency: acc_cur.clone(),
                    amount: entry.amount,
                    shares,
                    security: Some(s),
                    note: stored_note.clone(),
                    units,
                },
            );
            rep.added.push(format!(
                "{} DIVIDENDS {} {:.2}",
                entry.date,
                label,
                entry.amount as f64 / 100.0
            ));
        } else {
            model::add_account_tx(
                doc,
                account,
                NewTx {
                    date: entry.date,
                    typ: entry.typ,
                    currency: acc_cur.clone(),
                    amount: entry.amount,
                    shares: 0,
                    security: sec,
                    note: stored_note.clone(),
                    units,
                },
            );
            rep.added.push(format!(
                "{} {} {:.2}",
                entry.date,
                entry.typ,
                entry.amount as f64 / 100.0
            ));
        }

        seen.record(entry.date, entry.typ, entry.amount, stored_note.as_deref());
    }

    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_XML: &str = r#"<client>
  <version>70</version>
  <baseCurrency>CHF</baseCurrency>
  <securities>
    <security>
      <uuid>10000000-0000-0000-0000-000000000001</uuid>
      <name>Global Equity ETF</name>
      <currencyCode>USD</currencyCode>
      <isin>XX0000000001</isin>
      <tickerSymbol>GLEQ</tickerSymbol>
      <prices/>
      <attributes>
        <map/>
      </attributes>
      <events/>
      <isRetired>false</isRetired>
      <updatedAt>2026-01-01T00:00:00.000000Z</updatedAt>
    </security>
    <security>
      <uuid>10000000-0000-0000-0000-000000000002</uuid>
      <name>Domestic Index Fund</name>
      <currencyCode>CHF</currencyCode>
      <isin>XX0000000002</isin>
      <prices/>
      <attributes>
        <map/>
      </attributes>
      <events/>
      <isRetired>false</isRetired>
      <updatedAt>2026-01-01T00:00:00.000000Z</updatedAt>
    </security>
    <security>
      <uuid>10000000-0000-0000-0000-000000000003</uuid>
      <name>Ticker Only Bond ETF</name>
      <currencyCode>CHF</currencyCode>
      <tickerSymbol>BOND.SW</tickerSymbol>
      <prices/>
      <attributes>
        <map/>
      </attributes>
      <events/>
      <isRetired>false</isRetired>
      <updatedAt>2026-01-01T00:00:00.000000Z</updatedAt>
    </security>
  </securities>
  <watchlists/>
  <accounts>
    <account>
      <uuid>20000000-0000-0000-0000-000000000001</uuid>
      <name>Cash Account</name>
      <currencyCode>CHF</currencyCode>
      <isRetired>false</isRetired>
      <transactions/>
      <attributes>
        <map/>
      </attributes>
      <updatedAt>2026-01-01T00:00:00.000000Z</updatedAt>
    </account>
  </accounts>
  <portfolios>
    <portfolio>
      <uuid>30000000-0000-0000-0000-000000000001</uuid>
      <name>Main Depot</name>
      <referenceAccount reference="../../../accounts/account"/>
      <isRetired>false</isRetired>
      <transactions/>
      <attributes>
        <map/>
      </attributes>
      <updatedAt>2026-01-01T00:00:00.000000Z</updatedAt>
    </portfolio>
  </portfolios>
</client>"#;

    fn setup() -> (Doc, ObjId) {
        let doc = Doc::parse(BASE_XML).unwrap();
        let acc = model::find_account(&doc, "Cash Account").unwrap();
        (doc, acc)
    }

    #[test]
    fn imports_all_transaction_types_and_deduplicates_on_rerun() {
        let (mut doc, acc) = setup();
        let input = r#"{
          "transactions": [
            { "date": "2026-01-10", "type": "DEPOSIT", "amount": 2000.00, "id": "dep-1" },
            { "date": "2026-01-11", "type": "REMOVAL", "amount": 100.00, "note": "cash out" },
            {
              "date": "2026-01-12",
              "type": "BUY",
              "amount": 854.00,
              "shares": 10,
              "fee": 3.00,
              "tax": 1.00,
              "exchange_rate": 0.85,
              "security": { "isin": "XX0000000001" },
              "id": "trade-1"
            },
            {
              "date": "2026-01-15",
              "type": "BUY",
              "amount": 500.00,
              "shares": 2.5,
              "security": { "isin": "XX0000000002" },
              "note": "monthly plan"
            },
            {
              "date": "2026-02-01",
              "type": "SELL",
              "amount": 420.00,
              "shares": 5,
              "fee": 2.50,
              "tax": 0.50,
              "exchange_rate": 0.84,
              "security": { "isin": "XX0000000001" },
              "id": "trade-2"
            },
            {
              "date": "2026-03-10",
              "type": "DIVIDENDS",
              "amount": 8.50,
              "tax": 1.50,
              "shares": 5,
              "security": { "isin": "XX0000000001" },
              "gross_forex": { "amount": 11.76, "currency": "USD" },
              "id": "div-1"
            },
            {
              "date": "2026-03-15",
              "type": "DIVIDENDS",
              "amount": 12.30,
              "security": { "isin": "XX0000000002" },
              "note": "fund distribution"
            },
            { "date": "2026-03-20", "type": "INTEREST", "amount": 4.20, "tax": 1.47 },
            { "date": "2026-03-25", "type": "FEES", "amount": 2.00, "note": "custody" },
            { "date": "2026-03-26", "type": "TAXES", "amount": 1.50, "note": "levy" }
          ],
          "warnings": ["2026-01-05: skipped unsupported row"]
        }"#;

        let rep = import_json(&mut doc, input, acc, None).unwrap();
        assert_eq!(rep.added.len(), 10);
        assert_eq!(rep.skipped, 0);
        assert_eq!(rep.warnings, vec!["2026-01-05: skipped unsupported row"]);

        // Check foreign BUY units
        let pf = model::find_portfolio(&doc, "Main Depot").unwrap();
        let ptxs = model::txs_of(&doc, Owner::Portfolio(pf));
        assert_eq!(ptxs.len(), 3);
        let buy = &ptxs[0];
        assert_eq!(buy.amount, 85_400);
        assert_eq!(buy.unit("FEE"), 300);
        assert_eq!(buy.unit("TAX"), 100);
        let g = buy.units.iter().find(|u| u.typ == "GROSS_VALUE").unwrap();
        assert_eq!(g.amount, 85_000);
        assert_eq!(g.forex, Some(("USD".into(), 100_000)));
        assert_eq!(g.rate.as_deref(), Some("0.8500000000"));

        // Check domestic BUY has no units
        assert!(ptxs[1].units.is_empty());

        // Check foreign SELL gross = amount + fee + tax = 423.00
        let sell = &ptxs[2];
        let sg = sell.units.iter().find(|u| u.typ == "GROSS_VALUE").unwrap();
        assert_eq!(sg.amount, 42_300);
        assert_eq!(
            sg.forex,
            Some(("USD".into(), (42_300f64 / 0.84).round() as i64))
        );

        // Check foreign DIVIDENDS derived rate and units
        let atxs = model::txs_of(&doc, Owner::Account(acc));
        let fdiv = atxs
            .iter()
            .find(|t| t.note.as_deref() == Some("div-1"))
            .unwrap();
        assert_eq!(fdiv.amount, 850);
        assert_eq!(fdiv.shares, 500_000_000);
        assert_eq!(fdiv.unit("TAX"), 150);
        let dg = fdiv.units.iter().find(|u| u.typ == "GROSS_VALUE").unwrap();
        assert_eq!(dg.amount, 1000);
        assert_eq!(dg.forex, Some(("USD".into(), 1176)));
        assert_eq!(dg.rate, Some(model::fmt_rate(1000.0 / 1176.0)));

        // Check domestic DIVIDENDS computed shares held before 2026-03-15 (2.5 shares)
        let ddiv = atxs
            .iter()
            .find(|t| t.note.as_deref() == Some("fund distribution"))
            .unwrap();
        assert_eq!(ddiv.shares, 250_000_000);
        assert!(ddiv.units.is_empty());

        // Check XML round-trips cleanly
        let xml = doc.to_xml();
        assert_eq!(Doc::parse(&xml).unwrap().to_xml(), xml);

        // Second run skips everything
        let rep2 = import_json(&mut doc, input, acc, None).unwrap();
        assert!(rep2.added.is_empty());
        assert_eq!(rep2.skipped, 10);
    }

    #[test]
    fn shared_notes_without_id_do_not_collide_across_dates() {
        let (mut doc, acc) = setup();
        let input = r#"[
          { "date": "2026-01-01", "type": "DEPOSIT", "amount": 500, "note": "monthly deposit" },
          { "date": "2026-02-01", "type": "DEPOSIT", "amount": 500, "note": "monthly deposit" }
        ]"#;
        let rep = import_json(&mut doc, input, acc, None).unwrap();
        assert_eq!(rep.added.len(), 2);
        assert_eq!(rep.skipped, 0);

        let rep2 = import_json(&mut doc, input, acc, None).unwrap();
        assert_eq!(rep2.added.len(), 0);
        assert_eq!(rep2.skipped, 2);
    }

    #[test]
    fn id_combined_with_note_avoids_prefix_collisions() {
        let (mut doc, acc) = setup();
        let first = r#"[
          { "date": "2026-01-01", "type": "DEPOSIT", "amount": 100, "id": "tx-12", "note": "wire" }
        ]"#;
        assert_eq!(
            import_json(&mut doc, first, acc, None).unwrap().added.len(),
            1
        );
        let atxs = model::txs_of(&doc, Owner::Account(acc));
        assert_eq!(atxs[0].note.as_deref(), Some("wire [tx-12]"));

        // Prefix "tx-1" must NOT match "tx-12"
        let second = r#"[
          { "date": "2026-01-02", "type": "DEPOSIT", "amount": 200, "id": "tx-1", "note": "wire" }
        ]"#;
        let rep = import_json(&mut doc, second, acc, None).unwrap();
        assert_eq!(rep.added.len(), 1);
        assert_eq!(rep.skipped, 0);

        // Same id with different amount still skips
        let dup = r#"[
          { "date": "2026-01-05", "type": "DEPOSIT", "amount": 999, "id": "tx-12", "note": "other" }
        ]"#;
        let rep3 = import_json(&mut doc, dup, acc, None).unwrap();
        assert_eq!(rep3.added.len(), 0);
        assert_eq!(rep3.skipped, 1);
    }

    #[test]
    fn security_lookup_falls_back_from_isin_to_ticker_and_name() {
        let (mut doc, acc) = setup();
        let input = r#"[
          {
            "date": "2026-01-10",
            "type": "BUY",
            "amount": 100,
            "shares": 1,
            "security": { "isin": "XX9999999999", "ticker": "BOND.SW" }
          },
          {
            "date": "2026-01-11",
            "type": "BUY",
            "amount": 200,
            "shares": 2,
            "security": { "name": "Domestic Index Fund" }
          }
        ]"#;
        let rep = import_json(&mut doc, input, acc, None).unwrap();
        assert_eq!(rep.added.len(), 2);

        // Missing security tells user to add it first
        let missing = r#"[
          {
            "date": "2026-01-12",
            "type": "BUY",
            "amount": 50,
            "shares": 1,
            "security": { "isin": "XX0000000999", "name": "Unknown Fund" }
          }
        ]"#;
        let err = import_json(&mut doc, missing, acc, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("transactions[0]"), "{err}");
        let chain = format!(
            "{:#}",
            import_json(&mut doc, missing, acc, None).unwrap_err()
        );
        assert!(chain.contains("ppctl security add"), "{chain}");
        assert!(chain.contains("XX0000000999"), "{chain}");
    }

    #[test]
    fn conflicting_isin_does_not_fallback_to_wrong_security_by_name() {
        let (mut doc, acc) = setup();
        let input = r#"[
          {
            "date": "2026-01-12",
            "type": "BUY",
            "amount": 50,
            "shares": 1,
            "security": { "isin": "XX9999999999", "name": "Domestic Index Fund" }
          }
        ]"#;
        assert!(import_json(&mut doc, input, acc, None).is_err());
    }

    #[test]
    fn strict_validation_reports_entry_index() {
        let (mut doc, acc) = setup();
        let cases = [
            (
                r#"[{"date":"2026-01-01","type":"DEPOSIT","amount":10},{"date":"bad","type":"DEPOSIT","amount":10}]"#,
                "transactions[1].date",
            ),
            (
                r#"[{"date":"2026-01-01","type":"UNKNOWN","amount":10}]"#,
                "transactions[0].type",
            ),
            (
                r#"[{"date":"2026-01-01","type":"DEPOSIT","amount":-5}]"#,
                "transactions[0].amount",
            ),
            (
                r#"[{"date":"2026-01-01","type":"DEPOSIT","amount":5,"bogus":1}]"#,
                "transactions[0]: unknown field",
            ),
            (
                r#"[{"date":"2026-01-01","type":"BUY","amount":50,"security":{"isin":"XX0000000002"}}]"#,
                "transactions[0]: BUY requires \"shares\"",
            ),
            (
                r#"[{"date":"2026-01-01","type":"DEPOSIT","amount":50,"shares":1}]"#,
                "transactions[0]: \"shares\" is only allowed",
            ),
            (
                r#"[{"date":"2026-01-01","type":"BUY","amount":10,"shares":1,"fee":8,"tax":5,"security":{"isin":"XX0000000002"}}]"#,
                "transactions[0]: fee and tax exceed amount",
            ),
            (
                r#"[{"date":"2026-01-01","type":"BUY","amount":100,"shares":1,"security":{"isin":"XX0000000001"}}]"#,
                "transactions[0]: security trades in USD",
            ),
            (
                r#"[{"date":"2026-01-01","type":"BUY","amount":100,"shares":1,"exchange_rate":1.0,"security":{"isin":"XX0000000002"}}]"#,
                "transactions[0]: security currency (CHF) matches account currency",
            ),
            (
                r#"[{"date":"2026-01-01","type":"DEPOSIT","amount":10,"id":""}]"#,
                "transactions[0].id",
            ),
            (r#"{"transactions":[],"warnings":[123]}"#, "warnings[0]"),
        ];
        for (raw, needle) in cases {
            let err = format!("{:#}", import_json(&mut doc, raw, acc, None).unwrap_err());
            assert!(err.contains(needle), "expected {needle:?} in {err:?}");
        }
    }
}
