//! Portfolio Performance domain view over the XStream object graph.

use crate::xstream::{Content, Doc, Elem, ObjId};
use anyhow::{anyhow, bail, Result};
use chrono::NaiveDate;

pub const TX_ORDER: &[&str] = &[
    "uuid",
    "date",
    "currencyCode",
    "amount",
    "security",
    "crossEntry",
    "shares",
    "note",
    "source",
    "units",
    "updatedAt",
    "type",
];
pub const SEC_ORDER: &[&str] = &[
    "uuid",
    "onlineId",
    "name",
    "currencyCode",
    "targetCurrencyCode",
    "note",
    "isin",
    "tickerSymbol",
    "wkn",
    "calendar",
    "feed",
    "feedURL",
    "prices",
    "latestFeed",
    "latestFeedURL",
    "latest",
    "attributes",
    "events",
    "properties",
    "isRetired",
    "updatedAt",
];

/// Transaction types whose costs come out of the gross value (cash paid = gross + costs).
pub fn costs_reduce_gross(typ: &str) -> bool {
    matches!(typ, "BUY" | "DELIVERY_INBOUND" | "TRANSFER_IN")
}

/// Exchange rate as written to the file: 10 decimals like Portfolio Performance,
/// or the full value when that would round tiny rates away.
pub fn fmt_rate(r: f64) -> String {
    let s = format!("{r:.10}");
    if (s.parse::<f64>().unwrap_or(0.0) - r).abs() <= r * 1e-6 {
        s
    } else {
        format!("{r}")
    }
}

/// Conservative gate: the oldest format version ppctl accepts (the one it was verified against).
pub const MIN_VERSION: u32 = 70;
/// Newest file format version ppctl has been verified against.
pub const TESTED_VERSION: u32 = 70;

pub const AMOUNT: f64 = 100.0;
pub const SHARES: f64 = 1e8;
pub const PRICE: f64 = 1e8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Owner {
    Account(ObjId),
    Portfolio(ObjId),
}

impl Owner {
    pub fn obj(self) -> ObjId {
        match self {
            Owner::Account(o) | Owner::Portfolio(o) => o,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Unit {
    pub typ: String,
    pub amount: i64,
    pub currency: String,
    pub forex: Option<(String, i64)>,
    pub rate: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Cross {
    pub class: String,
    pub other_tx: ObjId,
    pub other_owner: Owner,
}

#[derive(Clone, Debug)]
pub struct Tx {
    pub obj: ObjId,
    pub owner: Owner,
    pub uuid: String,
    pub date: String,
    pub typ: String,
    pub currency: String,
    pub amount: i64,
    pub shares: i64,
    pub security: Option<ObjId>,
    pub note: Option<String>,
    pub units: Vec<Unit>,
    pub cross: Option<Cross>,
}

impl Tx {
    pub fn day(&self) -> NaiveDate {
        NaiveDate::parse_from_str(&self.date[..10], "%Y-%m-%d").unwrap_or_default()
    }
    pub fn unit(&self, typ: &str) -> i64 {
        self.units
            .iter()
            .filter(|u| u.typ == typ)
            .map(|u| u.amount)
            .sum()
    }
    /// Signed effect on the account's cash balance (account transactions only).
    pub fn cash_sign(&self) -> i64 {
        match self.typ.as_str() {
            "DEPOSIT" | "INTEREST" | "DIVIDENDS" | "FEES_REFUND" | "TAX_REFUND" | "SELL"
            | "TRANSFER_IN" => 1,
            _ => -1,
        }
    }
    /// Signed effect on the share count (portfolio transactions only).
    pub fn share_sign(&self) -> i64 {
        match self.typ.as_str() {
            "BUY" | "TRANSFER_IN" | "DELIVERY_INBOUND" => 1,
            _ => -1,
        }
    }
}

pub fn client(doc: &Doc) -> ObjId {
    doc.root.obj
}

pub fn list(doc: &Doc, section: &str, tag: &str) -> Vec<ObjId> {
    doc.child(client(doc), section)
        .map(|s| doc.kids_tag(s, tag).collect())
        .unwrap_or_default()
}

pub fn securities(doc: &Doc) -> Vec<ObjId> {
    list(doc, "securities", "security")
}
pub fn accounts(doc: &Doc) -> Vec<ObjId> {
    list(doc, "accounts", "account")
}
pub fn portfolios(doc: &Doc) -> Vec<ObjId> {
    list(doc, "portfolios", "portfolio")
}

pub fn name(doc: &Doc, o: ObjId) -> String {
    doc.txt(o, "name").unwrap_or("").to_string()
}
pub fn uuid(doc: &Doc, o: ObjId) -> String {
    doc.txt(o, "uuid").unwrap_or("").to_string()
}
pub fn retired(doc: &Doc, o: ObjId) -> bool {
    doc.txt(o, "isRetired") == Some("true")
}
pub fn ref_account(doc: &Doc, pf: ObjId) -> Option<ObjId> {
    doc.child(pf, "referenceAccount")
}
pub fn currency(doc: &Doc, o: ObjId) -> String {
    doc.txt(o, "currencyCode").unwrap_or("").to_string()
}
pub fn base_currency(doc: &Doc) -> String {
    doc.txt(client(doc), "baseCurrency")
        .unwrap_or("EUR")
        .to_string()
}

/// Security label used in tables.
pub fn sec_label(doc: &Doc, s: ObjId) -> String {
    doc.txt(s, "tickerSymbol")
        .or(doc.txt(s, "isin"))
        .map(str::to_string)
        .unwrap_or_else(|| name(doc, s))
}

pub fn owner_name(doc: &Doc, o: Owner) -> String {
    name(doc, o.obj())
}

fn parse_units(doc: &Doc, tx: ObjId) -> Vec<Unit> {
    let Some(units) = doc.child(tx, "units") else {
        return vec![];
    };
    doc.kids(units)
        .iter()
        .filter(|e| e.tag == "unit")
        .map(|u| {
            let amt = doc.child_elem(u.obj, "amount");
            let fx = doc.child_elem(u.obj, "forex");
            Unit {
                typ: doc.attr(u, "type").unwrap_or("").into(),
                amount: amt
                    .and_then(|a| doc.attr(a, "amount"))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
                currency: amt
                    .and_then(|a| doc.attr(a, "currency"))
                    .unwrap_or("")
                    .into(),
                forex: fx.map(|f| {
                    (
                        doc.attr(f, "currency").unwrap_or("").into(),
                        doc.attr(f, "amount")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0),
                    )
                }),
                rate: doc.txt(u.obj, "exchangeRate").map(str::to_string),
            }
        })
        .collect()
}

fn parse_cross(doc: &Doc, tx: ObjId) -> Option<Cross> {
    let e = doc.child_elem(tx, "crossEntry")?;
    let class = doc.attr(e, "class").unwrap_or("").to_string();
    let ce = e.obj;
    let pick = |a: &str, b: &str| -> Option<(ObjId, ObjId)> {
        Some((doc.child(ce, a)?, doc.child(ce, b)?))
    };
    let (other_tx, other_owner) = match class.as_str() {
        "buysell" => {
            let (ptx, pf) = pick("portfolioTransaction", "portfolio")?;
            let (atx, acc) = pick("accountTransaction", "account")?;
            if ptx == tx {
                (atx, Owner::Account(acc))
            } else {
                (ptx, Owner::Portfolio(pf))
            }
        }
        "account-transfer" => {
            let (from, fa) = pick("transactionFrom", "accountFrom")?;
            let (to, ta) = pick("transactionTo", "accountTo")?;
            if from == tx {
                (to, Owner::Account(ta))
            } else {
                (from, Owner::Account(fa))
            }
        }
        "portfolio-transfer" => {
            let (from, fp) = pick("transactionFrom", "portfolioFrom")?;
            let (to, tp) = pick("transactionTo", "portfolioTo")?;
            if from == tx {
                (to, Owner::Portfolio(tp))
            } else {
                (from, Owner::Portfolio(fp))
            }
        }
        _ => return None,
    };
    Some(Cross {
        class,
        other_tx,
        other_owner,
    })
}

pub fn read_tx(doc: &Doc, owner: Owner, o: ObjId) -> Tx {
    let num = |t: &str| doc.txt(o, t).and_then(|v| v.parse().ok()).unwrap_or(0);
    Tx {
        obj: o,
        owner,
        uuid: uuid(doc, o),
        date: doc.txt(o, "date").unwrap_or("").into(),
        typ: doc.txt(o, "type").unwrap_or("").into(),
        currency: doc.txt(o, "currencyCode").unwrap_or("").into(),
        amount: num("amount"),
        shares: num("shares"),
        security: doc.child(o, "security"),
        note: doc.txt(o, "note").map(str::to_string),
        units: parse_units(doc, o),
        cross: parse_cross(doc, o),
    }
}

pub fn txs_of(doc: &Doc, owner: Owner) -> Vec<Tx> {
    let o = owner.obj();
    doc.child(o, "transactions")
        .map(|t| {
            doc.kids(t)
                .iter()
                .map(|e| read_tx(doc, owner, e.obj))
                .collect()
        })
        .unwrap_or_default()
}

pub fn all_txs(doc: &Doc) -> Vec<Tx> {
    let mut v: Vec<Tx> = accounts(doc)
        .into_iter()
        .flat_map(|a| txs_of(doc, Owner::Account(a)))
        .collect();
    v.extend(
        portfolios(doc)
            .into_iter()
            .flat_map(|p| txs_of(doc, Owner::Portfolio(p))),
    );
    v
}

pub fn find_tx(doc: &Doc, id: &str) -> Result<Tx> {
    let hits: Vec<Tx> = all_txs(doc)
        .into_iter()
        .filter(|t| t.uuid.starts_with(id))
        .collect();
    match hits.len() {
        1 => Ok(hits.into_iter().next().expect("hits has length 1")),
        0 => bail!("no transaction with uuid {id}"),
        n => bail!("{n} transactions match uuid prefix {id}; use more characters"),
    }
}

fn pick_one(
    doc: &Doc,
    kind: &str,
    cands: Vec<ObjId>,
    q: &str,
    extra: &dyn Fn(ObjId) -> Vec<String>,
) -> Result<ObjId> {
    let ql = q.to_lowercase();
    let exact: Vec<ObjId> = cands
        .iter()
        .copied()
        .filter(|&o| {
            let mut keys = vec![uuid(doc, o), name(doc, o)];
            keys.extend(extra(o));
            keys.iter().any(|k| k.to_lowercase() == ql)
                || uuid(doc, o).starts_with(q) && q.len() >= 6
        })
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    let fuzzy: Vec<ObjId> = cands
        .iter()
        .copied()
        .filter(|&o| name(doc, o).to_lowercase().contains(&ql))
        .collect();
    match (exact.len(), fuzzy.len()) {
        (0, 1) => Ok(fuzzy[0]),
        (0, 0) => bail!("no {kind} matches {q:?}"),
        _ => {
            let names: Vec<String> = (if exact.is_empty() { fuzzy } else { exact })
                .iter()
                .map(|&o| name(doc, o))
                .collect();
            bail!("{kind} {q:?} is ambiguous: {}", names.join(", "))
        }
    }
}

pub fn find_security(doc: &Doc, q: &str) -> Result<ObjId> {
    pick_one(doc, "security", securities(doc), q, &|o| {
        ["isin", "tickerSymbol", "wkn"]
            .iter()
            .filter_map(|t| doc.txt(o, t).map(str::to_string))
            .collect()
    })
}
pub fn find_account(doc: &Doc, q: &str) -> Result<ObjId> {
    pick_one(doc, "account", accounts(doc), q, &|_| vec![])
}
pub fn find_portfolio(doc: &Doc, q: &str) -> Result<ObjId> {
    pick_one(doc, "portfolio", portfolios(doc), q, &|_| vec![])
}

/// Sorted (date, value) price series of a security, plus `latest` if newer.
pub fn prices(doc: &Doc, s: ObjId) -> Vec<(NaiveDate, i64)> {
    let mut v: Vec<(NaiveDate, i64)> = doc
        .child(s, "prices")
        .map(|p| {
            doc.kids(p)
                .iter()
                .filter_map(|e| {
                    let d = NaiveDate::parse_from_str(doc.attr(e, "t")?, "%Y-%m-%d").ok()?;
                    Some((d, doc.attr(e, "v")?.parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|x| x.0);
    if let Some(l) = doc.child_elem(s, "latest") {
        if let (Some(t), Some(val)) = (doc.attr(l, "t"), doc.attr(l, "v")) {
            if let (Ok(d), Ok(val)) = (NaiveDate::parse_from_str(t, "%Y-%m-%d"), val.parse::<i64>())
            {
                if v.last().is_none_or(|x| x.0 < d) {
                    v.push((d, val));
                }
            }
        }
    }
    v
}

pub fn price_at(series: &[(NaiveDate, i64)], d: NaiveDate) -> Option<(NaiveDate, f64)> {
    let i = series.partition_point(|x| x.0 <= d);
    (i > 0).then(|| (series[i - 1].0, series[i - 1].1 as f64 / PRICE))
}

// ---- building elements -----------------------------------------------------

pub fn now_stamp() -> String {
    chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.6fZ")
        .to_string()
}

pub fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn units_elem(doc: &mut Doc, units: &[Unit]) -> Elem {
    let us: Vec<Elem> = units
        .iter()
        .map(|u| {
            let amt = u.amount.to_string();
            let mut kids = vec![doc.node(
                "amount",
                &[("currency", &u.currency), ("amount", &amt)],
                vec![],
            )];
            if let Some((c, a)) = &u.forex {
                let a = a.to_string();
                kids.push(doc.node("forex", &[("currency", c), ("amount", &a)], vec![]));
            }
            if let Some(r) = &u.rate {
                kids.push(doc.text_elem("exchangeRate", r));
            }
            doc.node("unit", &[("type", &u.typ)], kids)
        })
        .collect();
    doc.node("units", &[], us)
}

pub fn set_units(doc: &mut Doc, tx: ObjId, units: &[Unit]) {
    doc.remove_child(tx, "units");
    if !units.is_empty() {
        let el = units_elem(doc, units);
        doc.insert_ordered(tx, el, TX_ORDER);
    }
}

pub struct NewTx<'a> {
    pub date: NaiveDate,
    pub typ: &'a str,
    pub currency: String,
    pub amount: i64,
    pub shares: i64,
    pub security: Option<ObjId>,
    pub note: Option<String>,
    pub units: Vec<Unit>,
}

fn tx_body(
    doc: &mut Doc,
    t: &NewTx,
    cross: Option<Elem>,
    shares: i64,
    units: &[Unit],
    stamp: &str,
) -> ObjId {
    let mut kids = vec![
        doc.text_elem("uuid", &new_uuid()),
        doc.text_elem("date", &format!("{}T00:00", t.date)),
        doc.text_elem("currencyCode", &t.currency),
        doc.text_elem("amount", &t.amount.to_string()),
    ];
    if let Some(s) = t.security {
        kids.push(Elem {
            tag: "security".into(),
            attrs: vec![],
            obj: s,
        });
    }
    if let Some(c) = cross {
        kids.push(c);
    }
    kids.push(doc.text_elem("shares", &shares.to_string()));
    if let Some(n) = &t.note {
        kids.push(doc.text_elem("note", n));
    }
    if !units.is_empty() {
        kids.push(units_elem(doc, units));
    }
    kids.push(doc.text_elem("updatedAt", stamp));
    kids.push(doc.text_elem("type", t.typ));
    doc.new_obj(Content::Children(kids))
}

fn append_to(doc: &mut Doc, owner: ObjId, tag: &str, tx: ObjId) {
    let txs = match doc.child(owner, "transactions") {
        Some(t) => t,
        None => {
            let el = doc.node("transactions", &[], vec![]);
            let o = el.obj;
            doc.insert_ordered(
                owner,
                el,
                &[
                    "uuid",
                    "name",
                    "currencyCode",
                    "note",
                    "isRetired",
                    "referenceAccount",
                    "transactions",
                ],
            );
            o
        }
    };
    doc.kids_mut(txs).push(Elem {
        tag: tag.into(),
        attrs: vec![],
        obj: tx,
    });
}

/// Plain account transaction (deposit, dividend, fee, ...). Returns its uuid.
pub fn add_account_tx(doc: &mut Doc, account: ObjId, t: NewTx) -> String {
    let stamp = now_stamp();
    let o = tx_body(doc, &t, None, t.shares, &t.units, &stamp);
    append_to(doc, account, "account-transaction", o);
    uuid(doc, o)
}

/// BUY or SELL: portfolio transaction plus its cash leg in `account`. Returns the portfolio-side uuid.
pub fn add_buysell(doc: &mut Doc, portfolio: ObjId, account: ObjId, t: NewTx) -> Result<String> {
    if !matches!(t.typ, "BUY" | "SELL") {
        bail!("buy/sell only");
    }
    let stamp = now_stamp();
    let ce = doc.new_obj(Content::Empty);
    let cross = || Elem {
        tag: "crossEntry".into(),
        attrs: vec![("class".into(), "buysell".into())],
        obj: ce,
    };
    let atx = tx_body(doc, &t, Some(cross()), 0, &[], &stamp);
    let ptx = tx_body(doc, &t, Some(cross()), t.shares, &t.units, &stamp);
    doc.set_content(
        ce,
        Content::Children(vec![
            Elem {
                tag: "portfolio".into(),
                attrs: vec![],
                obj: portfolio,
            },
            Elem {
                tag: "portfolioTransaction".into(),
                attrs: vec![],
                obj: ptx,
            },
            Elem {
                tag: "account".into(),
                attrs: vec![],
                obj: account,
            },
            Elem {
                tag: "accountTransaction".into(),
                attrs: vec![],
                obj: atx,
            },
        ]),
    );
    append_to(doc, portfolio, "portfolio-transaction", ptx);
    append_to(doc, account, "account-transaction", atx);
    Ok(uuid(doc, ptx))
}

/// Delete a transaction together with its counterpart. Returns the removed uuids.
pub fn delete_tx(doc: &mut Doc, tx: &Tx) -> Vec<String> {
    let mut gone = vec![tx.uuid.clone()];
    doc.unlink(tx.obj);
    if let Some(c) = &tx.cross {
        gone.push(uuid(doc, c.other_tx));
        doc.unlink(c.other_tx);
    }
    gone
}

/// Objects that must change together when editing a transaction (itself plus counterpart).
pub fn tx_and_partner(tx: &Tx) -> Vec<ObjId> {
    let mut v = vec![tx.obj];
    if let Some(c) = &tx.cross {
        v.push(c.other_tx);
    }
    v
}

pub fn portfolio_side(doc: &Doc, tx: &Tx) -> Option<ObjId> {
    match (tx.owner, &tx.cross) {
        (Owner::Portfolio(_), _) => Some(tx.obj),
        (Owner::Account(_), Some(c)) if matches!(c.other_owner, Owner::Portfolio(_)) => {
            Some(c.other_tx)
        }
        _ => {
            let _ = doc;
            None
        }
    }
}

pub fn require<T>(o: Option<T>, what: &str) -> Result<T> {
    o.ok_or_else(|| anyhow!("{what}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_keep_precision() {
        assert_eq!(fmt_rate(0.826877), "0.8268770000");
        assert_eq!(fmt_rate(1e-12).parse::<f64>().unwrap(), 1e-12);
    }

    #[test]
    fn inbound_costs_reduce_gross() {
        assert!(
            costs_reduce_gross("BUY")
                && costs_reduce_gross("DELIVERY_INBOUND")
                && costs_reduce_gross("TRANSFER_IN")
        );
        assert!(!costs_reduce_gross("SELL") && !costs_reduce_gross("DIVIDENDS"));
    }
}
