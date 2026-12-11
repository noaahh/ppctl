use super::{out, print_json, Ctx};
use crate::import;
use crate::model::{self, NewTx, Owner, Tx, Unit, AMOUNT, SHARES};
use crate::util::{check_rate, fmt_cents, fmt_shares, table};
use crate::xstream::{Doc, ObjId};
use crate::{AddArgs, EditArgs, Kind, ListArgs, TxCmd};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

const TX_HEAD: &[&str] = &[
    "date", "type", "owner", "security", "shares", "amount", "cur", "costs", "note", "uuid",
];

pub(super) fn tx_json(doc: &Doc, t: &Tx) -> Value {
    let (kind, owner) = match t.owner {
        Owner::Account(a) => ("account", model::name(doc, a)),
        Owner::Portfolio(p) => ("portfolio", model::name(doc, p)),
    };
    json!({
        "uuid": t.uuid,
        "date": t.date,
        "type": t.typ,
        kind: owner,
        "amount": t.amount as f64 / AMOUNT,
        "currency": t.currency,
        "shares": t.shares as f64 / SHARES,
        "security": t.security.map(|s| json!({"name": model::name(doc, s), "isin": doc.txt(s, "isin"), "uuid": model::uuid(doc, s)})),
        "note": t.note,
        "units": t.units.iter().map(|u| json!({
            "type": u.typ, "amount": u.amount as f64 / AMOUNT, "currency": u.currency,
            "forex": u.forex.as_ref().map(|(c, a)| json!({"currency": c, "amount": *a as f64 / AMOUNT})),
            "rate": u.rate,
        })).collect::<Vec<_>>(),
        "counterpart": t.cross.as_ref().map(|c| json!({
            "uuid": model::uuid(doc, c.other_tx),
            "kind": c.class,
            "owner": model::owner_name(doc, c.other_owner),
        })),
    })
}

fn tx_row(doc: &Doc, t: &Tx) -> Vec<String> {
    let units: Vec<String> = t
        .units
        .iter()
        .filter(|u| u.typ != "GROSS_VALUE")
        .map(|u| format!("{} {}", u.typ.to_lowercase(), fmt_cents(u.amount)))
        .collect();
    vec![
        t.date[..10].to_string(),
        t.typ.clone(),
        model::owner_name(doc, t.owner),
        t.security
            .map(|s| model::sec_label(doc, s))
            .unwrap_or_default(),
        if t.shares != 0 {
            fmt_shares(t.shares)
        } else {
            String::new()
        },
        fmt_cents(t.amount),
        t.currency.clone(),
        units.join(", "),
        t.note.clone().unwrap_or_default(),
        t.uuid[..8].to_string(),
    ]
}

pub fn handle_tx(ctx: &mut Ctx, cmd: TxCmd) -> Result<()> {
    match cmd {
        TxCmd::List(a) => list_txs(ctx, a),
        TxCmd::Show { uuid } => show_tx(ctx, &uuid),
        TxCmd::Add(a) => add_tx(ctx, a),
        TxCmd::Edit(e) => edit_tx(ctx, e),
        TxCmd::Delete { uuids } => delete_tx(ctx, uuids),
    }
}

fn list_txs(ctx: &Ctx, a: ListArgs) -> Result<()> {
    let d = &ctx.doc;
    let acc = a
        .account
        .as_deref()
        .map(|q| model::find_account(d, q))
        .transpose()?;
    let pf = a
        .portfolio
        .as_deref()
        .map(|q| model::find_portfolio(d, q))
        .transpose()?;
    let sec = a
        .security
        .as_deref()
        .map(|q| model::find_security(d, q))
        .transpose()?;
    let mut txs: Vec<Tx> = model::all_txs(d)
        .into_iter()
        .filter(|t| match (acc, pf) {
            (None, None) => true,
            _ => {
                acc.is_some_and(|x| t.owner == Owner::Account(x))
                    || pf.is_some_and(|x| t.owner == Owner::Portfolio(x))
            }
        })
        // without an owner filter, show each buy/sell once (from the portfolio side)
        .filter(|t| {
            acc.is_some()
                || pf.is_some()
                || !(matches!(t.owner, Owner::Account(_))
                    && t.cross.as_ref().is_some_and(|c| c.class == "buysell"))
        })
        .filter(|t| a.typ.as_ref().is_none_or(|x| t.typ.eq_ignore_ascii_case(x)))
        .filter(|t| sec.is_none_or(|s| t.security == Some(s)))
        .filter(|t| a.from.is_none_or(|f| t.day() >= f) && a.to.is_none_or(|x| t.day() <= x))
        .filter(|t| {
            a.grep.as_ref().is_none_or(|g| {
                t.note
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&g.to_lowercase())
            })
        })
        .collect();
    txs.sort_by(|x, y| x.date.cmp(&y.date));
    if let Some(n) = a.last {
        txs = txs.split_off(txs.len().saturating_sub(n));
    }
    let v: Vec<Value> = txs.iter().map(|t| tx_json(d, t)).collect();
    out(ctx.json, &json!(v), || {
        table(
            TX_HEAD,
            &txs.iter().map(|t| tx_row(d, t)).collect::<Vec<_>>(),
        )
    });
    Ok(())
}

fn show_tx(ctx: &Ctx, uuid: &str) -> Result<()> {
    let t = model::find_tx(&ctx.doc, uuid)?;
    print_json(&tx_json(&ctx.doc, &t));
    Ok(())
}

fn add_tx(ctx: &mut Ctx, a: AddArgs) -> Result<()> {
    let d = &mut ctx.doc;
    let sec = a
        .security
        .as_deref()
        .map(|q| model::find_security(d, q))
        .transpose()?;
    let id = if matches!(a.kind, Kind::Buy | Kind::Sell) {
        add_trade_tx(d, a, sec)?
    } else {
        add_cash_tx(d, a, sec)?
    };
    let t = model::find_tx(d, &id)?;
    out(ctx.json, &tx_json(d, &t), || {
        table(TX_HEAD, &[tx_row(d, &t)])
    });
    ctx.save()
}

fn resolve_trade_owners(
    d: &Doc,
    portfolio: Option<&str>,
    account: Option<&str>,
) -> Result<(ObjId, ObjId)> {
    match (portfolio, account) {
        (Some(p), Some(q)) => Ok((model::find_portfolio(d, p)?, model::find_account(d, q)?)),
        (Some(p), None) => {
            let p = model::find_portfolio(d, p)?;
            let acc = model::require(
                model::ref_account(d, p),
                "portfolio has no reference account; pass --account",
            )?;
            Ok((p, acc))
        }
        (None, Some(q)) => {
            let acc = model::find_account(d, q)?;
            Ok((import::portfolio_for(d, acc, None)?, acc))
        }
        (None, None) => bail!("buy/sell needs --portfolio or --account"),
    }
}

fn add_trade_tx(d: &mut Doc, a: AddArgs, sec: Option<ObjId>) -> Result<String> {
    let typ = a.kind.typ();
    let sec = model::require(sec, "buy/sell needs --security")?;
    let shares = model::require(a.shares, "buy/sell needs --shares")?;
    let (pf, acc) = resolve_trade_owners(d, a.portfolio.as_deref(), a.account.as_deref())?;
    let cur = model::currency(d, acc);
    let sec_cur = model::currency(d, sec);
    let units = build_units(
        typ,
        a.amount,
        a.fee.unwrap_or(0),
        a.tax.unwrap_or(0),
        &cur,
        Some(&sec_cur),
        a.rate,
    )?;
    model::add_buysell(
        d,
        pf,
        acc,
        NewTx {
            date: a.date,
            typ,
            currency: cur,
            amount: a.amount,
            shares,
            security: Some(sec),
            note: a.note,
            units,
        },
    )
}

fn add_cash_tx(d: &mut Doc, a: AddArgs, sec: Option<ObjId>) -> Result<String> {
    let typ = a.kind.typ();
    let acc = model::find_account(
        d,
        model::require(a.account.as_deref(), "--account is required")?,
    )?;
    if a.kind == Kind::Dividend && sec.is_none() {
        bail!("dividend needs --security");
    }
    let cur = model::currency(d, acc);
    let sec_cur = sec.map(|s| model::currency(d, s));
    let fee = a.fee.unwrap_or(0);
    let tax = a.tax.unwrap_or(0);
    // Portfolio Performance records costs on dividends (fee, tax) and interest (tax only)
    let units = match a.kind {
        Kind::Dividend => build_units(typ, a.amount, fee, tax, &cur, sec_cur.as_deref(), a.rate)?,
        Kind::Interest if a.fee.is_none() && a.rate.is_none() => {
            build_units(typ, a.amount, 0, tax, &cur, None, None)?
        }
        _ if a.fee.is_some() || a.tax.is_some() || a.rate.is_some() => {
            bail!("--fee/--tax/--rate apply to buy, sell and dividend (interest takes --tax only)")
        }
        _ => vec![],
    };
    Ok(model::add_account_tx(
        d,
        acc,
        NewTx {
            date: a.date,
            typ,
            currency: cur,
            amount: a.amount,
            shares: a.shares.unwrap_or(0),
            security: sec,
            note: a.note,
            units,
        },
    ))
}

fn edit_tx(ctx: &mut Ctx, e: EditArgs) -> Result<()> {
    let d = &mut ctx.doc;
    let t = model::find_tx(d, &e.uuid)?;
    let stamp = model::now_stamp();
    for o in model::tx_and_partner(&t) {
        if let Some(x) = e.date {
            d.set_txt(o, "date", &format!("{x}T00:00"), model::TX_ORDER);
        }
        if let Some(x) = e.amount {
            d.set_txt(o, "amount", &x.to_string(), model::TX_ORDER);
        }
        match e.note.as_deref() {
            Some("") => d.remove_child(o, "note"),
            Some(n) => d.set_txt(o, "note", n, model::TX_ORDER),
            None => {}
        }
        d.set_txt(o, "updatedAt", &stamp, model::TX_ORDER);
    }
    // shares and costs live on the portfolio side of a trade, or on the transaction itself
    let main = model::portfolio_side(d, &t).unwrap_or(t.obj);
    if let Some(s) = e.shares {
        d.set_txt(main, "shares", &s.to_string(), model::TX_ORDER);
    }
    if e.fee.is_some() || e.tax.is_some() || e.rate.is_some() || e.amount.is_some() {
        let cur = model::read_tx(d, t.owner, main);
        let sec_cur = cur.security.map(|s| model::currency(d, s));
        let units = edit_units(&cur, e.fee, e.tax, e.rate, sec_cur.as_deref())?;
        model::set_units(d, main, &units);
    }
    let t = model::find_tx(d, &t.uuid)?;
    out(ctx.json, &tx_json(d, &t), || {
        table(TX_HEAD, &[tx_row(d, &t)])
    });
    ctx.save()
}

fn delete_tx(ctx: &mut Ctx, uuids: Vec<String>) -> Result<()> {
    if uuids.is_empty() {
        bail!("give at least one uuid");
    }
    let d = &mut ctx.doc;
    for u in uuids {
        let t = model::find_tx(d, &u)?;
        let row = tx_row(d, &t);
        let gone = model::delete_tx(d, &t);
        println!("deleted {} ({})", row[..6].join(" "), gone.join(" + "));
    }
    ctx.save()
}

fn build_units(
    typ: &str,
    amount: i64,
    fee: i64,
    tax: i64,
    tx_cur: &str,
    sec_cur: Option<&str>,
    rate: Option<f64>,
) -> Result<Vec<Unit>> {
    let gross = if model::costs_reduce_gross(typ) {
        amount - fee - tax
    } else {
        amount + fee + tax
    };
    if gross < 0 {
        bail!("fee and tax exceed the amount");
    }
    if let Some(r) = rate {
        check_rate(r)?;
    }
    let mut v = Vec::new();
    for (t, a) in [("FEE", fee), ("TAX", tax)] {
        if a != 0 {
            v.push(Unit {
                typ: t.into(),
                amount: a,
                currency: tx_cur.into(),
                forex: None,
                rate: None,
            });
        }
    }
    match (sec_cur, rate) {
        (Some(sc), _) if sc != tx_cur && matches!(typ, "BUY" | "SELL") && rate.is_none() => {
            bail!("security trades in {sc} but the account is {tx_cur}: pass --rate ({tx_cur} per 1 {sc})")
        }
        (Some(sc), Some(r)) if sc != tx_cur => v.push(Unit {
            typ: "GROSS_VALUE".into(),
            amount: gross,
            currency: tx_cur.into(),
            forex: Some((sc.into(), (gross as f64 / r).round() as i64)),
            rate: Some(model::fmt_rate(r)),
        }),
        _ => {}
    }
    Ok(v)
}

/// Apply a fee/tax/rate/amount change to existing units. Units that are not being
/// replaced stay as they are (including their own foreign amounts and rates); only
/// the gross value is recomputed, using the gross value's own exchange rate.
fn edit_units(
    cur: &Tx,
    fee: Option<i64>,
    tax: Option<i64>,
    rate: Option<f64>,
    sec_cur: Option<&str>,
) -> Result<Vec<Unit>> {
    if let Some(r) = rate {
        check_rate(r)?;
    }
    let mut units = cur.units.clone();
    for (typ, val) in [("FEE", fee), ("TAX", tax)] {
        if let Some(v) = val {
            units.retain(|u| u.typ != typ);
            if v != 0 {
                let at = units
                    .iter()
                    .position(|u| u.typ == "GROSS_VALUE")
                    .unwrap_or(units.len());
                units.insert(
                    at,
                    Unit {
                        typ: typ.into(),
                        amount: v,
                        currency: cur.currency.clone(),
                        forex: None,
                        rate: None,
                    },
                );
            }
        }
    }
    let costs: i64 = units
        .iter()
        .filter(|u| u.typ == "FEE" || u.typ == "TAX")
        .map(|u| u.amount)
        .sum();
    let gross = if model::costs_reduce_gross(&cur.typ) {
        cur.amount - costs
    } else {
        cur.amount + costs
    };
    if gross < 0 {
        bail!("fee and tax exceed the amount");
    }
    match units.iter_mut().find(|u| u.typ == "GROSS_VALUE") {
        Some(g) => {
            g.amount = gross;
            let r = match rate {
                Some(r) => Some(r),
                None => match g.rate.as_deref() {
                    Some(s) => Some(s.parse().ok().and_then(|r| check_rate(r).ok()).ok_or_else(
                        || anyhow!("the recorded exchange rate {s:?} is invalid; pass --rate"),
                    )?),
                    None => None,
                },
            };
            if let (Some((_, fx)), Some(r)) = (g.forex.as_mut(), r) {
                *fx = (gross as f64 / r).round() as i64;
            }
            if let Some(r) = rate {
                g.rate = Some(model::fmt_rate(r));
            }
        }
        None => match (sec_cur, rate) {
            (Some(sc), Some(r)) if sc != cur.currency => units.push(Unit {
                typ: "GROSS_VALUE".into(),
                amount: gross,
                currency: cur.currency.clone(),
                forex: Some((sc.into(), (gross as f64 / r).round() as i64)),
                rate: Some(model::fmt_rate(r)),
            }),
            _ => {}
        },
    }
    Ok(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(typ: &str, amount: i64, forex: Option<(&str, i64)>, rate: Option<&str>) -> Unit {
        Unit {
            typ: typ.into(),
            amount,
            currency: "CHF".into(),
            forex: forex.map(|(c, a)| (c.into(), a)),
            rate: rate.map(Into::into),
        }
    }

    fn buy(units: Vec<Unit>) -> Tx {
        Tx {
            obj: 0,
            owner: Owner::Portfolio(0),
            uuid: "x".into(),
            date: "2026-01-01T00:00".into(),
            typ: "BUY".into(),
            currency: "CHF".into(),
            amount: 10_000,
            shares: 0,
            security: None,
            note: None,
            units,
            cross: None,
        }
    }

    #[test]
    fn editing_the_fee_keeps_other_units_and_uses_the_gross_rate() {
        let tx = buy(vec![
            unit("FEE", 100, Some(("USD", 125)), Some("0.8")),
            unit("FEE", 50, None, None),
            unit("TAX", 30, None, None),
            unit(
                "GROSS_VALUE",
                9_820,
                Some(("USD", 10_000)),
                Some("0.9820000000"),
            ),
        ]);
        // only the tax changes: both fee units stay untouched, gross is recomputed with 0.982
        let u = edit_units(&tx, None, Some(70), None, Some("USD")).unwrap();
        assert_eq!(u.iter().filter(|x| x.typ == "FEE").count(), 2);
        assert_eq!(u[0].forex, Some(("USD".into(), 125)));
        let g = u.iter().find(|x| x.typ == "GROSS_VALUE").unwrap();
        assert_eq!(g.amount, 10_000 - 150 - 70);
        assert_eq!(
            g.forex,
            Some(("USD".into(), (9_780f64 / 0.982).round() as i64))
        );
        assert_eq!(g.rate.as_deref(), Some("0.9820000000"));
    }

    #[test]
    fn invalid_rates_are_rejected() {
        let tx = buy(vec![]);
        assert!(edit_units(&tx, None, None, Some(f64::NAN), Some("USD")).is_err());
        assert!(build_units("BUY", 100, 0, 0, "CHF", Some("USD"), Some(f64::INFINITY)).is_err());
    }
}
