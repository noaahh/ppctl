//! Holdings, cash balances, valuation and money-weighted performance.

use crate::model::{self, Owner, Tx, AMOUNT, SHARES};
use crate::quotes;
use crate::xstream::{Doc, ObjId};
use anyhow::{anyhow, Result};
use chrono::{Duration, Local, NaiveDate};
use std::collections::{BTreeMap, HashMap};

/// Currency conversion into the file's base currency.
pub struct Fx {
    pub base: String,
    overrides: HashMap<String, f64>,
    offline: bool,
    from: NaiveDate,
    series: HashMap<String, Vec<(NaiveDate, f64)>>,
    tx_rates: HashMap<String, Vec<(NaiveDate, f64)>>,
    pub notes: Vec<String>,
}

impl Fx {
    pub fn new(doc: &Doc, overrides: &[String], offline: bool) -> Result<Fx> {
        let mut ov = HashMap::new();
        for o in overrides {
            let (c, r) = o
                .split_once('=')
                .ok_or_else(|| anyhow!("--fx expects CUR=RATE, got {o}"))?;
            ov.insert(c.to_uppercase(), r.parse()?);
        }
        // exchange rates recorded on transactions, as an offline fallback
        let mut tx_rates: HashMap<String, Vec<(NaiveDate, f64)>> = HashMap::new();
        let txs = model::all_txs(doc);
        for t in &txs {
            for u in &t.units {
                if let (Some((c, _)), Some(r)) = (&u.forex, &u.rate) {
                    if let Ok(r) = r.parse::<f64>() {
                        tx_rates.entry(c.clone()).or_default().push((t.day(), r));
                    }
                }
            }
        }
        for v in tx_rates.values_mut() {
            v.sort_by_key(|x| x.0);
        }
        let from = txs
            .iter()
            .map(|t| t.day())
            .min()
            .unwrap_or_else(|| Local::now().date_naive())
            - Duration::days(10);
        Ok(Fx {
            base: model::base_currency(doc),
            overrides: ov,
            offline,
            from,
            series: HashMap::new(),
            tx_rates,
            notes: vec![],
        })
    }

    pub fn rate(&mut self, cur: &str, d: NaiveDate) -> Result<f64> {
        if cur == self.base || cur.is_empty() {
            return Ok(1.0);
        }
        if let Some(r) = self.overrides.get(cur) {
            return Ok(*r);
        }
        if !self.offline && !self.series.contains_key(cur) {
            let sym = format!("{cur}{}=X", self.base);
            match quotes::yahoo(&sym, self.from, Local::now().date_naive()) {
                Ok(s) => {
                    self.series.insert(cur.into(), s);
                }
                Err(e) => {
                    self.notes.push(format!(
                        "FX {sym} unavailable ({e}); using rates from transactions"
                    ));
                    self.series.insert(cur.into(), vec![]);
                }
            }
        }
        let pick = |s: &[(NaiveDate, f64)]| {
            let i = s.partition_point(|x| x.0 <= d);
            (i > 0).then(|| s[i - 1].1)
        };
        if let Some(r) = self.series.get(cur).and_then(|s| pick(s)) {
            return Ok(r);
        }
        if let Some(r) = self.tx_rates.get(cur).and_then(|s| pick(s)) {
            let n = format!(
                "FX {cur}->{} on {d} taken from the last transaction rate",
                self.base
            );
            if !self.notes.contains(&n) {
                self.notes.push(n);
            }
            return Ok(r);
        }
        Err(anyhow!(
            "no {cur}->{} rate for {d}; pass --fx {cur}=RATE",
            self.base
        ))
    }
}

#[derive(Clone, Debug)]
pub struct Holding {
    pub portfolio: ObjId,
    pub security: ObjId,
    pub shares: i64,
    /// Net cash put into the position (buys minus sells), in cents of the transaction currency.
    pub net_invested: i64,
    pub price: Option<(NaiveDate, f64)>,
    pub value: Option<f64>,
}

pub fn holdings(doc: &Doc, date: NaiveDate, fx: &mut Fx) -> Result<Vec<Holding>> {
    let mut out = Vec::new();
    for p in model::portfolios(doc) {
        let mut by: BTreeMap<ObjId, (i64, i64)> = BTreeMap::new();
        for t in model::txs_of(doc, Owner::Portfolio(p)) {
            if t.day() > date {
                continue;
            }
            let Some(s) = t.security else { continue };
            let e = by.entry(s).or_default();
            e.0 += t.share_sign() * t.shares;
            e.1 += t.share_sign() * t.amount;
        }
        for (s, (sh, inv)) in by {
            if sh == 0 {
                continue;
            }
            let price = model::price_at(&model::prices(doc, s), date);
            let value = match price {
                Some((_, px)) => {
                    Some(sh as f64 / SHARES * px * fx.rate(&model::currency(doc, s), date)?)
                }
                None => None,
            };
            out.push(Holding {
                portfolio: p,
                security: s,
                shares: sh,
                net_invested: inv,
                price,
                value,
            });
        }
    }
    Ok(out)
}

pub fn cash(doc: &Doc, account: ObjId, date: NaiveDate) -> i64 {
    model::txs_of(doc, Owner::Account(account))
        .iter()
        .filter(|t| t.day() <= date)
        .map(|t| t.cash_sign() * t.amount)
        .sum()
}

/// Value of an account plus the portfolios settling into it, in base currency.
pub fn group_value(
    doc: &Doc,
    account: ObjId,
    date: NaiveDate,
    fx: &mut Fx,
    hold: &[Holding],
) -> Result<f64> {
    let mut v =
        cash(doc, account, date) as f64 / AMOUNT * fx.rate(&model::currency(doc, account), date)?;
    for h in hold {
        if model::ref_account(doc, h.portfolio) == Some(account) {
            v += h.value.ok_or_else(|| {
                anyhow!("no price for {} on {date}", model::name(doc, h.security))
            })?;
        }
    }
    Ok(v)
}

pub fn xirr(flows: &[(NaiveDate, f64)]) -> Option<f64> {
    let t0 = flows.iter().map(|f| f.0).min()?;
    if !(flows.iter().any(|f| f.1 > 0.0) && flows.iter().any(|f| f.1 < 0.0)) {
        return None;
    }
    let f = |r: f64| {
        flows
            .iter()
            .map(|(d, v)| v / (1.0 + r).powf((*d - t0).num_days() as f64 / 365.25))
            .sum::<f64>()
    };
    let (mut lo, mut hi) = (-0.9999, 100.0);
    if f(lo).signum() == f(hi).signum() {
        return None;
    }
    for _ in 0..200 {
        let m = (lo + hi) / 2.0;
        if f(m).signum() == f(lo).signum() {
            lo = m;
        } else {
            hi = m;
        }
    }
    Some((lo + hi) / 2.0)
}

#[derive(Debug, Default)]
pub struct Perf {
    pub name: String,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub start_value: f64,
    pub net_flows: f64,
    pub end_value: f64,
    pub dividends: f64,
    pub interest: f64,
    pub fees: f64,
    pub taxes: f64,
    pub irr: Option<f64>,
}

impl Perf {
    pub fn gain(&self) -> f64 {
        self.end_value - self.start_value - self.net_flows
    }
    pub fn gain_pct(&self) -> Option<f64> {
        let base = self.start_value + self.net_flows;
        (base > 0.0).then(|| self.gain() / base)
    }
}

fn external_flow(t: &Tx, total: bool) -> Option<f64> {
    let a = t.amount as f64 / AMOUNT;
    match (t.owner, t.typ.as_str()) {
        (Owner::Account(_), "DEPOSIT") => Some(a),
        (Owner::Account(_), "REMOVAL") => Some(-a),
        (Owner::Portfolio(_), "DELIVERY_INBOUND") => Some(a),
        (Owner::Portfolio(_), "DELIVERY_OUTBOUND") => Some(-a),
        (_, "TRANSFER_IN") if !total => Some(a),
        (_, "TRANSFER_OUT") if !total => Some(-a),
        _ => None,
    }
}

/// Performance per account group and in total, between `from` (exclusive start value) and `to`.
pub fn performance(
    doc: &Doc,
    from: Option<NaiveDate>,
    to: NaiveDate,
    fx: &mut Fx,
) -> Result<Vec<Perf>> {
    let hold_end = holdings(doc, to, fx)?;
    let hold_start = match from {
        Some(f) => holdings(doc, f - Duration::days(1), fx)?,
        None => vec![],
    };
    let mut rows = Vec::new();
    let mut total = Perf {
        name: "Total".into(),
        from,
        to: Some(to),
        ..Default::default()
    };
    let mut total_flows: Vec<(NaiveDate, f64)> = Vec::new();
    for acc in model::accounts(doc) {
        let mut p = Perf {
            name: model::name(doc, acc),
            from,
            to: Some(to),
            ..Default::default()
        };
        let mut owners = vec![Owner::Account(acc)];
        owners.extend(
            model::portfolios(doc)
                .into_iter()
                .filter(|&pf| model::ref_account(doc, pf) == Some(acc))
                .map(Owner::Portfolio),
        );
        let mut flows = Vec::new();
        let mut first: Option<NaiveDate> = None;
        for o in owners {
            for t in model::txs_of(doc, o) {
                let d = t.day();
                if d > to || from.is_some_and(|f| d < f) {
                    continue;
                }
                first = Some(first.map_or(d, |x: NaiveDate| x.min(d)));
                let r = fx.rate(&t.currency, d)?;
                let a = t.amount as f64 / AMOUNT * r;
                if let Owner::Account(_) = o {
                    match t.typ.as_str() {
                        "DIVIDENDS" => p.dividends += a,
                        "INTEREST" => p.interest += a,
                        "INTEREST_CHARGE" => p.interest -= a,
                        "FEES" => p.fees += a,
                        "FEES_REFUND" => p.fees -= a,
                        "TAXES" => p.taxes += a,
                        "TAX_REFUND" => p.taxes -= a,
                        _ => {}
                    }
                }
                p.fees += t.unit("FEE") as f64 / AMOUNT * r;
                p.taxes += t.unit("TAX") as f64 / AMOUNT * r;
                if let Some(f) = external_flow(&t, false) {
                    p.net_flows += f * r;
                    flows.push((d, -f * r));
                }
                if let Some(f) = external_flow(&t, true) {
                    total_flows.push((d, -f * r));
                }
            }
        }
        p.end_value = group_value(doc, acc, to, fx, &hold_end)?;
        if let Some(f) = from {
            p.start_value = group_value(doc, acc, f - Duration::days(1), fx, &hold_start)?;
            if p.start_value != 0.0 {
                flows.push((f, -p.start_value));
            }
        }
        if p.start_value == 0.0 && p.net_flows == 0.0 && p.end_value.abs() < 0.005 {
            continue;
        }
        p.from = from.or(first);
        flows.push((to, p.end_value));
        p.irr = xirr(&flows);
        total.start_value += p.start_value;
        total.end_value += p.end_value;
        total.dividends += p.dividends;
        total.interest += p.interest;
        total.fees += p.fees;
        total.taxes += p.taxes;
        total.from = match (total.from, p.from) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        rows.push(p);
    }
    total.net_flows = -total_flows.iter().map(|f| f.1).sum::<f64>();
    if let Some(f) = from {
        if total.start_value != 0.0 {
            total_flows.push((f, -total.start_value));
        }
    }
    total_flows.push((to, total.end_value));
    total.irr = xirr(&total_flows);
    rows.push(total);
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xirr_one_year_ten_percent() {
        let d0 = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let d1 = d0 + Duration::days(365);
        let r = xirr(&[(d0, -100.0), (d1, 110.0)]).unwrap();
        assert!((r - 0.1).abs() < 0.001, "{r}");
    }
}
