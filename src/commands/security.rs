use super::{out, print_json, today, Ctx};
use crate::model::{self, PRICE};
use crate::quotes;
use crate::util::{fmt_f, table};
use crate::xstream::{self, Content, Doc, ObjId};
use crate::{PriceCmd, SecAddArgs, SecCmd, SecEditArgs};
use anyhow::{bail, Result};
use chrono::{Duration, NaiveDate};
use serde_json::{json, Value};

pub(super) fn sec_json(doc: &Doc, s: ObjId) -> Value {
    let p = model::prices(doc, s);
    json!({
        "uuid": model::uuid(doc, s),
        "name": model::name(doc, s),
        "isin": doc.txt(s, "isin"),
        "ticker": doc.txt(s, "tickerSymbol"),
        "wkn": doc.txt(s, "wkn"),
        "currency": doc.txt(s, "currencyCode"),
        "feed": doc.txt(s, "feed"),
        "note": doc.txt(s, "note"),
        "retired": model::retired(doc, s),
        "prices": p.len(),
        "first_price": p.first().map(|x| x.0.to_string()),
        "latest": p.last().map(|x| json!({"date": x.0.to_string(), "price": x.1 as f64 / PRICE})),
    })
}

pub fn list_securities(ctx: &Ctx, all: bool) {
    let d = &ctx.doc;
    let ss: Vec<ObjId> = model::securities(d)
        .into_iter()
        .filter(|&s| all || !model::retired(d, s))
        .collect();
    let v: Vec<Value> = ss.iter().map(|&s| sec_json(d, s)).collect();
    out(ctx.json, &json!(v), || {
        let rows: Vec<Vec<String>> = ss
            .iter()
            .map(|&s| {
                let p = model::prices(d, s);
                vec![
                    model::name(d, s),
                    d.txt(s, "isin").unwrap_or("").into(),
                    d.txt(s, "tickerSymbol").unwrap_or("").into(),
                    d.txt(s, "currencyCode").unwrap_or("").into(),
                    p.last()
                        .map(|x| fmt_f(x.1 as f64 / PRICE, 2))
                        .unwrap_or_default(),
                    p.last().map(|x| x.0.to_string()).unwrap_or_default(),
                    if model::retired(d, s) {
                        "retired".into()
                    } else {
                        String::new()
                    },
                    model::uuid(d, s)[..8].to_string(),
                ]
            })
            .collect();
        table(
            &["name", "isin", "ticker", "cur", "last", "as of", "", "uuid"],
            &rows,
        );
    });
}

pub fn handle_security(ctx: &mut Ctx, cmd: SecCmd) -> Result<()> {
    match cmd {
        SecCmd::Show { security } => show_security(ctx, &security),
        SecCmd::Add(args) => add_security(ctx, args),
        SecCmd::Edit(args) => edit_security(ctx, args),
    }
}

fn show_security(ctx: &Ctx, security: &str) -> Result<()> {
    let s = model::find_security(&ctx.doc, security)?;
    print_json(&sec_json(&ctx.doc, s));
    Ok(())
}

fn add_security(ctx: &mut Ctx, a: SecAddArgs) -> Result<()> {
    let d = &mut ctx.doc;
    if let Some(i) = &a.isin {
        if model::securities(d)
            .iter()
            .any(|&s| d.txt(s, "isin") == Some(i))
        {
            bail!("a security with ISIN {i} already exists");
        }
    }
    let mut kids = vec![
        d.text_elem("uuid", &model::new_uuid()),
        d.text_elem("name", &a.name),
        d.text_elem("currencyCode", &a.currency.to_uppercase()),
    ];
    for (t, v) in [
        ("isin", &a.isin),
        ("tickerSymbol", &a.ticker),
        ("wkn", &a.wkn),
        ("feed", &a.feed),
    ] {
        if let Some(v) = v {
            kids.push(d.text_elem(t, v));
        }
    }
    kids.push(d.node("prices", &[], vec![]));
    let map = d.node("map", &[], vec![]);
    kids.push(d.node("attributes", &[], vec![map]));
    kids.push(d.node("events", &[], vec![]));
    kids.push(d.text_elem("isRetired", "false"));
    kids.push(d.text_elem("updatedAt", &model::now_stamp()));
    let obj = d.new_obj(Content::Children(kids));
    let secs = model::require(
        d.child(model::client(d), "securities"),
        "file has no <securities> section",
    )?;
    d.kids_mut(secs).push(xstream::Elem {
        tag: "security".into(),
        attrs: vec![],
        obj,
    });
    println!("added security {} ({})", a.name, model::uuid(d, obj));
    ctx.save()
}

fn edit_security(ctx: &mut Ctx, a: SecEditArgs) -> Result<()> {
    let d = &mut ctx.doc;
    let s = model::find_security(d, &a.security)?;
    for (t, v) in [
        ("name", &a.name),
        ("isin", &a.isin),
        ("tickerSymbol", &a.ticker),
        ("wkn", &a.wkn),
        ("feed", &a.feed),
        ("note", &a.note),
    ] {
        if let Some(v) = v {
            d.set_txt(s, t, v, model::SEC_ORDER);
        }
    }
    if a.retire || a.unretire {
        d.set_txt(
            s,
            "isRetired",
            if a.retire { "true" } else { "false" },
            model::SEC_ORDER,
        );
    }
    d.set_txt(s, "updatedAt", &model::now_stamp(), model::SEC_ORDER);
    println!("updated {}", model::name(d, s));
    ctx.save()
}

pub fn handle_price(ctx: &mut Ctx, cmd: PriceCmd) -> Result<()> {
    match cmd {
        PriceCmd::List {
            security,
            from,
            to,
            last,
        } => list_prices(ctx, &security, from, to, last),
        PriceCmd::Set {
            security,
            date,
            price,
        } => set_price(ctx, &security, date, price),
        PriceCmd::Fetch { securities } => fetch_prices(ctx, &securities),
    }
}

fn list_prices(
    ctx: &Ctx,
    security: &str,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    last: usize,
) -> Result<()> {
    let s = model::find_security(&ctx.doc, security)?;
    let p: Vec<(NaiveDate, i64)> = model::prices(&ctx.doc, s)
        .into_iter()
        .filter(|x| from.is_none_or(|f| x.0 >= f) && to.is_none_or(|t| x.0 <= t))
        .collect();
    let p = if from.is_none() && p.len() > last {
        p[p.len() - last..].to_vec()
    } else {
        p
    };
    let v: Vec<Value> = p
        .iter()
        .map(|x| json!({"date": x.0.to_string(), "price": x.1 as f64 / PRICE}))
        .collect();
    out(ctx.json, &json!(v), || {
        let rows: Vec<Vec<String>> = p
            .iter()
            .map(|x| vec![x.0.to_string(), fmt_f(x.1 as f64 / PRICE, 4)])
            .collect();
        table(&["date", "price"], &rows);
    });
    Ok(())
}

fn set_price(ctx: &mut Ctx, security: &str, date: NaiveDate, price: f64) -> Result<()> {
    let d = &mut ctx.doc;
    let s = model::find_security(d, security)?;
    let n = set_prices(d, s, &[(date, price)]);
    println!(
        "{} price on {date} for {}",
        if n == 1 { "added" } else { "replaced" },
        model::name(d, s)
    );
    ctx.save()
}

fn fetch_prices(ctx: &mut Ctx, securities: &[String]) -> Result<()> {
    let d = &mut ctx.doc;
    let targets: Vec<ObjId> = if securities.is_empty() {
        model::securities(d)
            .into_iter()
            .filter(|&s| {
                !model::retired(d, s)
                    && d.txt(s, "feed") == Some("YAHOO")
                    && d.txt(s, "tickerSymbol").is_some()
            })
            .collect()
    } else {
        securities
            .iter()
            .map(|q| model::find_security(d, q))
            .collect::<Result<_>>()?
    };
    for s in targets {
        let Some(tk) = d.txt(s, "tickerSymbol").map(str::to_string) else {
            eprintln!("{}: no ticker, skipped", model::name(d, s));
            continue;
        };
        let last = model::prices(d, s).last().map(|x| x.0);
        let from = last.map_or(today() - Duration::days(365 * 5), |l| l + Duration::days(1));
        if from > today() {
            println!("{tk}: up to date");
            continue;
        }
        match quotes::yahoo(&tk, from, today()) {
            Ok(q) => {
                let added = set_prices(d, s, &q);
                println!(
                    "{tk}: {added} new prices{}",
                    q.last()
                        .map(|x| format!(", last {} on {}", fmt_f(x.1, 2), x.0))
                        .unwrap_or_default()
                );
            }
            Err(e) => eprintln!("{tk}: {e:#}"),
        }
    }
    ctx.save()
}

/// Insert or replace daily prices, keeping the list sorted. Updates `latest`. Returns how many were new.
fn set_prices(d: &mut Doc, s: ObjId, new: &[(NaiveDate, f64)]) -> usize {
    let prices = match d.child(s, "prices") {
        Some(p) => p,
        None => {
            let el = d.node("prices", &[], vec![]);
            let o = el.obj;
            d.insert_ordered(s, el, model::SEC_ORDER);
            o
        }
    };
    let mut cur: Vec<(String, String)> = d
        .kids(prices)
        .iter()
        .filter_map(|e| Some((d.attr(e, "t")?.to_string(), d.attr(e, "v")?.to_string())))
        .collect();
    let mut added = 0;
    for (date, px) in new {
        let t = date.to_string();
        let v = ((px * PRICE).round() as i64).to_string();
        match cur.binary_search_by(|x| x.0.cmp(&t)) {
            Ok(i) => cur[i].1 = v,
            Err(i) => {
                cur.insert(i, (t, v));
                added += 1;
            }
        }
    }
    let elems: Vec<xstream::Elem> = cur
        .iter()
        .map(|(t, v)| d.node("price", &[("t", t), ("v", v)], vec![]))
        .collect();
    *d.kids_mut(prices) = elems;
    if let Some((t, v)) = cur.last().cloned() {
        let latest_newer = d
            .child_elem(s, "latest")
            .and_then(|l| d.attr(l, "t"))
            .is_none_or(|lt| lt <= t.as_str());
        if latest_newer {
            let kids = vec![
                d.text_elem("high", "-1"),
                d.text_elem("low", "-1"),
                d.text_elem("volume", "-1"),
            ];
            let el = d.node("latest", &[("t", &t), ("v", &v)], kids);
            d.remove_child(s, "latest");
            d.insert_ordered(s, el, model::SEC_ORDER);
        }
    }
    d.set_txt(s, "updatedAt", &model::now_stamp(), model::SEC_ORDER);
    added
}
