pub mod import;
pub mod read;
pub mod security;
pub mod tx;

use crate::model;
use crate::xstream::Doc;
use crate::{Cli, Cmd};
use anyhow::{anyhow, bail, Context, Result};
use chrono::{Local, NaiveDate};
use serde_json::Value;
use std::path::PathBuf;
use std::time::SystemTime;

pub struct Ctx {
    pub path: PathBuf,
    mtime: Option<SystemTime>,
    pub src: String,
    pub doc: Doc,
    pub json: bool,
    dry_run: bool,
    no_backup: bool,
}

impl Ctx {
    pub fn load(cli: &Cli) -> Result<Ctx> {
        let path = cli
            .file
            .clone()
            .ok_or_else(|| anyhow!("no file given: pass --file or set PP_FILE"))?;
        let src = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        if !src.trim_start().starts_with('<') {
            bail!(
                "{} is not plain XML; save it in Portfolio Performance as unencrypted XML",
                path.display()
            );
        }
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let doc = Doc::parse(&src).with_context(|| format!("parsing {}", path.display()))?;
        let version: u32 = doc
            .txt(model::client(&doc), "version")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if version < model::MIN_VERSION {
            bail!(
                "{} has file format version {version}; ppctl needs {} or newer (older formats may store amounts, shares or prices on other scales). Open and save it once in a current Portfolio Performance.",
                path.display(),
                model::MIN_VERSION
            );
        }
        if version > model::TESTED_VERSION && !matches!(cli.cmd, Cmd::Info | Cmd::Check) {
            eprintln!(
                "note: file format version {version} is newer than the tested {}; run `ppctl check` after writing",
                model::TESTED_VERSION
            );
        }
        Ok(Ctx {
            path,
            mtime,
            src,
            doc,
            json: cli.json,
            dry_run: cli.dry_run,
            no_backup: cli.no_backup,
        })
    }

    pub fn save(&self) -> Result<()> {
        let out = self.doc.to_xml();
        if out == self.src {
            eprintln!("no changes");
            return Ok(());
        }
        if let Some((pos, ch)) = Doc::invalid_chars(&out) {
            bail!(
                "refusing to save: character U+{:04X} at byte {pos} is not allowed in XML",
                ch as u32
            );
        }
        let check = Doc::parse(&out).context("internal error: output does not parse")?;
        if check.to_xml() != out {
            bail!("internal error: output is not stable; nothing written");
        }
        if self.dry_run {
            eprintln!("dry run: {} not written", self.path.display());
            return Ok(());
        }
        if std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok()
            != self.mtime
        {
            bail!(
                "{} changed on disk while ppctl was running; nothing written",
                self.path.display()
            );
        }
        if !self.no_backup {
            self.write_backup()?;
        }
        let tmp = self.path.with_extension("ppctl-tmp");
        std::fs::write(&tmp, &out)?;
        std::fs::rename(&tmp, &self.path)?;
        eprintln!("saved {}", self.path.display());
        Ok(())
    }

    fn write_backup(&self) -> Result<()> {
        let stem = self
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("portfolio");
        let ext = self
            .path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("xml");
        let b = self.path.with_file_name(format!(
            "{stem}.backup-{}.{ext}",
            Local::now().format("%Y%m%d-%H%M%S")
        ));
        std::fs::copy(&self.path, &b).with_context(|| format!("backup to {}", b.display()))?;
        eprintln!("backup: {}", b.display());
        Ok(())
    }
}

pub(crate) fn today() -> NaiveDate {
    Local::now().date_naive()
}

pub(crate) fn print_json(v: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(v)
            .expect("serializing serde_json::Value to String cannot fail")
    );
}

pub(crate) fn out(json: bool, v: &Value, human: impl FnOnce()) {
    if json {
        print_json(v);
    } else {
        human();
    }
}
