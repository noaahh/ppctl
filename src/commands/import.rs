use super::{out, Ctx};
use crate::import;
use crate::model;
use crate::ImportArgs;
use anyhow::{Context, Result};
use serde_json::json;
use std::io::Read;

pub fn handle_import(ctx: &mut Ctx, args: ImportArgs) -> Result<()> {
    let raw = if args.path == "-" {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("reading stdin")?;
        buf
    } else {
        std::fs::read_to_string(&args.path).with_context(|| format!("reading {}", args.path))?
    };
    let d = &mut ctx.doc;
    let acc = model::find_account(d, &args.account)?;
    let rep = import::import_json(d, &raw, acc, args.portfolio.as_deref())?;
    let v = json!({
        "added": rep.added,
        "already_present": rep.skipped,
        "warnings": rep.warnings,
    });
    out(ctx.json, &v, || {
        for a in &rep.added {
            println!("added {a}");
        }
        println!("{} added, {} already present", rep.added.len(), rep.skipped);
        for w in &rep.warnings {
            eprintln!("warning: {w}");
        }
    });
    ctx.save()
}
