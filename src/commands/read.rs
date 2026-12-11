use super::security::sec_json;
use super::tx::tx_json;
use super::{out, today, Ctx};
use crate::analysis::{self, Holding, Perf};
use crate::model::{self, Owner, AMOUNT, SHARES};
use crate::util::{fmt_cents, fmt_f, fmt_shares, pct, table};
use crate::xstream::{Doc, ObjId};
use crate::FxArgs;
use anyhow::Result;
use chrono::NaiveDate;
use serde_json::{json, Value};

pub fn info(ctx: &Ctx) {
    let d = &ctx.doc;
    let txs = model::all_txs(d);
    let v = json!({
        "file": ctx.path.display().to_string(),
        "version": d.txt(model::client(d), "version"),
        "base_currency": model::base_currency(d),
        "securities": model::securities(d).len(),
        "accounts": model::accounts(d).iter().map(|&a| model::name(d, a)).collect::<Vec<_>>(),
        "portfolios": model::portfolios(d).iter().map(|&p| model::name(d, p)).collect::<Vec<_>>(),
        "transactions": txs.len(),
        "first_transaction": txs.iter().map(|t| t.day()).min().map(|x| x.to_string()),
        "last_transaction": txs.iter().map(|t| t.day()).max().map(|x| x.to_string()),
    });
    out(ctx.json, &v, || {
        for (k, val) in v.as_object().expect("info payload is a JSON object") {
            println!(
                "{k:<18} {}",
                if let Value::String(s) = val {
                    s.clone()
                } else {
                    val.to_string()
                }
            );
        }
    });
}

pub fn accounts(ctx: &Ctx, date: Option<NaiveDate>) {
    let d = &ctx.doc;
    let date = date.unwrap_or_else(today);
    let rows: Vec<(ObjId, i64)> = model::accounts(d)
        .into_iter()
        .map(|a| (a, analysis::cash(d, a, date)))
        .collect();
    let v: Vec<Value> = rows
        .iter()
        .map(|&(a, bal)| {
            json!({
                "uuid": model::uuid(d, a),
                "name": model::name(d, a),
                "currency": model::currency(d, a),
                "retired": model::retired(d, a),
                "balance": bal as f64 / AMOUNT,
                "date": date.to_string(),
            })
        })
        .collect();
    out(ctx.json, &json!(v), || {
        let r: Vec<Vec<String>> = rows
            .iter()
            .map(|&(a, bal)| {
                vec![
                    model::name(d, a),
                    model::currency(d, a),
                    fmt_cents(bal),
                    if model::retired(d, a) {
                        "retired".into()
                    } else {
                        String::new()
                    },
                    model::uuid(d, a)[..8].into(),
                ]
            })
            .collect();
        table(&["account", "cur", "balance", "", "uuid"], &r);
    });
}

pub fn portfolios(ctx: &Ctx) {
    let d = &ctx.doc;
    let ps = model::portfolios(d);
    let v: Vec<Value> = ps
        .iter()
        .map(|&p| {
            json!({
                "uuid": model::uuid(d, p),
                "name": model::name(d, p),
                "reference_account": model::ref_account(d, p).map(|a| model::name(d, a)),
                "retired": model::retired(d, p),
                "transactions": model::txs_of(d, Owner::Portfolio(p)).len(),
            })
        })
        .collect();
    out(ctx.json, &json!(v), || {
        let r: Vec<Vec<String>> = ps
            .iter()
            .map(|&p| {
                vec![
                    model::name(d, p),
                    model::ref_account(d, p)
                        .map(|a| model::name(d, a))
                        .unwrap_or_default(),
                    model::txs_of(d, Owner::Portfolio(p)).len().to_string(),
                    model::uuid(d, p)[..8].into(),
                ]
            })
            .collect();
        table(
            &["portfolio", "reference account", "transactions", "uuid"],
            &r,
        );
    });
}

pub fn holdings(ctx: &Ctx, date: Option<NaiveDate>, fx: FxArgs) -> Result<()> {
    let d = &ctx.doc;
    let date = date.unwrap_or_else(today);
    let mut f = analysis::Fx::new(d, &fx.fx, fx.offline)?;
    let hs = analysis::holdings(d, date, &mut f)?;
    let total: f64 = hs.iter().filter_map(|h| h.value).sum();
    let v = holdings_json(d, date, &f, &hs, total);
    out(ctx.json, &v, || print_holdings(d, &f, &hs, total));
    Ok(())
}

fn holdings_json(d: &Doc, date: NaiveDate, f: &analysis::Fx, hs: &[Holding], total: f64) -> Value {
    json!({
        "date": date.to_string(),
        "base_currency": f.base,
        "total_value": total,
        "positions": hs.iter().map(|h| json!({
            "portfolio": model::name(d, h.portfolio),
            "security": model::name(d, h.security),
            "isin": d.txt(h.security, "isin"),
            "currency": model::currency(d, h.security),
            "shares": h.shares as f64 / SHARES,
            "price": h.price.map(|p| p.1),
            "price_date": h.price.map(|p| p.0.to_string()),
            "value": h.value,
            "net_invested": h.net_invested as f64 / AMOUNT,
            "weight": h.value.map(|v| v / total),
        })).collect::<Vec<_>>(),
        "notes": f.notes,
    })
}

fn print_holdings(d: &Doc, f: &analysis::Fx, hs: &[Holding], total: f64) {
    let rows: Vec<Vec<String>> = hs
        .iter()
        .map(|h| {
            vec![
                model::name(d, h.portfolio),
                model::name(d, h.security).chars().take(40).collect(),
                fmt_shares(h.shares),
                h.price
                    .map(|p| format!("{} {}", fmt_f(p.1, 2), model::currency(d, h.security)))
                    .unwrap_or("-".into()),
                h.price.map(|p| p.0.to_string()).unwrap_or_default(),
                h.value.map(|v| fmt_f(v, 2)).unwrap_or("-".into()),
                fmt_cents(h.net_invested),
                h.value
                    .map(|v| format!("{:.1}%", v / total * 100.0))
                    .unwrap_or_default(),
            ]
        })
        .collect();
    table(
        &[
            "portfolio",
            "security",
            "shares",
            "price",
            "as of",
            &format!("value {}", f.base),
            "net invested",
            "weight",
        ],
        &rows,
    );
    println!("\ntotal securities value {} {}", fmt_f(total, 2), f.base);
    for n in &f.notes {
        eprintln!("note: {n}");
    }
}

pub fn perf(ctx: &Ctx, from: Option<NaiveDate>, to: Option<NaiveDate>, fx: FxArgs) -> Result<()> {
    let d = &ctx.doc;
    let to = to.unwrap_or_else(today);
    let mut f = analysis::Fx::new(d, &fx.fx, fx.offline)?;
    let rows = analysis::performance(d, from, to, &mut f)?;
    let v = perf_json(&f, &rows);
    out(ctx.json, &v, || print_perf(from, to, &f, &rows));
    Ok(())
}

fn perf_json(f: &analysis::Fx, rows: &[Perf]) -> Value {
    json!({
        "base_currency": f.base,
        "rows": rows.iter().map(|p| json!({
            "name": p.name,
            "from": p.from.map(|x| x.to_string()),
            "to": p.to.map(|x| x.to_string()),
            "start_value": p.start_value,
            "net_flows": p.net_flows,
            "end_value": p.end_value,
            "gain": p.gain(),
            "gain_pct": p.gain_pct(),
            "irr": p.irr,
            "dividends": p.dividends,
            "interest": p.interest,
            "fees": p.fees,
            "taxes": p.taxes,
        })).collect::<Vec<_>>(),
        "notes": f.notes,
    })
}

fn print_perf(from: Option<NaiveDate>, to: NaiveDate, f: &analysis::Fx, rows: &[Perf]) {
    let r: Vec<Vec<String>> = rows
        .iter()
        .map(|p| {
            let mut row = vec![
                p.name.clone(),
                p.from.map(|x| x.to_string()).unwrap_or_default(),
            ];
            if from.is_some() {
                row.push(fmt_f(p.start_value, 2));
            }
            row.extend([
                fmt_f(p.net_flows, 2),
                fmt_f(p.end_value, 2),
                fmt_f(p.gain(), 2),
                pct(p.gain_pct()),
                pct(p.irr),
                fmt_f(p.dividends, 2),
                fmt_f(p.fees, 2),
                fmt_f(p.taxes, 2),
            ]);
            row
        })
        .collect();
    let mut h = vec!["account", "since"];
    if from.is_some() {
        h.push("start value");
    }
    h.extend([
        "paid in",
        "value",
        "gain",
        "gain %",
        "IRR p.a.",
        "dividends",
        "fees",
        "taxes",
    ]);
    table(&h, &r);
    println!("\nvalues in {} as of {to}; IRR is money-weighted", f.base);
    for n in &f.notes {
        eprintln!("note: {n}");
    }
}

pub fn dump(ctx: &Ctx) -> Result<()> {
    let d = &ctx.doc;
    let mut txs = model::all_txs(d);
    txs.sort_by(|x, y| x.date.cmp(&y.date));
    let v = json!({
        "file": ctx.path.display().to_string(),
        "base_currency": model::base_currency(d),
        "securities": model::securities(d).iter().map(|&s| sec_json(d, s)).collect::<Vec<_>>(),
        "accounts": model::accounts(d).iter().map(|&a| json!({
            "uuid": model::uuid(d, a),
            "name": model::name(d, a),
            "currency": model::currency(d, a),
            "retired": model::retired(d, a),
            "balance": analysis::cash(d, a, today()) as f64 / AMOUNT,
        })).collect::<Vec<_>>(),
        "portfolios": model::portfolios(d).iter().map(|&p| json!({
            "uuid": model::uuid(d, p),
            "name": model::name(d, p),
            "reference_account": model::ref_account(d, p).map(|a| model::name(d, a)),
        })).collect::<Vec<_>>(),
        "transactions": txs.iter().map(|t| tx_json(d, t)).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}

pub fn check(ctx: &Ctx) {
    let d = &ctx.doc;
    let identical = d.to_xml() == ctx.src;
    let txs = model::all_txs(d);
    let mut uuids: Vec<&str> = txs.iter().map(|t| t.uuid.as_str()).collect();
    uuids.sort();
    let dups: Vec<&str> = uuids
        .windows(2)
        .filter(|w| w[0] == w[1])
        .map(|w| w[0])
        .collect();
    let unpaired: Vec<String> = txs
        .iter()
        .filter(|t| {
            matches!(
                t.typ.as_str(),
                "BUY" | "SELL" | "TRANSFER_IN" | "TRANSFER_OUT"
            ) && t.cross.is_none()
        })
        .map(|t| t.uuid.clone())
        .collect();
    let v = json!({
        "roundtrip_identical": identical,
        "objects": d.objs.len(),
        "transactions": txs.len(),
        "duplicate_uuids": dups,
        "trades_without_counterpart": unpaired,
    });
    out(ctx.json, &v, || {
        println!("round trip identical: {identical}");
        println!("transactions: {}", txs.len());
        println!(
            "duplicate uuids: {}",
            if dups.is_empty() {
                "none".into()
            } else {
                dups.join(", ")
            }
        );
        println!(
            "trades without counterpart: {}",
            if unpaired.is_empty() {
                "none".into()
            } else {
                unpaired.join(", ")
            }
        );
    });
    if !identical || !dups.is_empty() || !unpaired.is_empty() {
        std::process::exit(2);
    }
}
