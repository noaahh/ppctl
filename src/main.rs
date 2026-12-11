mod analysis;
mod commands;
mod import;
mod model;
mod quotes;
mod util;
mod xstream;

use anyhow::Result;
use chrono::NaiveDate;
use clap::{Args, Parser, Subcommand, ValueEnum};
use commands::Ctx;
use std::path::PathBuf;
use util::{parse_date, parse_money, parse_rate, parse_shares, parse_text};

/// Read and edit Portfolio Performance XML files.
#[derive(Parser)]
#[command(version, about)]
pub(crate) struct Cli {
    /// Portfolio Performance file (uncompressed, unencrypted XML)
    #[arg(short, long, env = "PP_FILE", global = true)]
    pub(crate) file: Option<PathBuf>,
    /// Print JSON instead of tables
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Show what a write would do without saving
    #[arg(long, global = true)]
    pub(crate) dry_run: bool,
    /// Do not keep a timestamped backup before writing
    #[arg(long, global = true)]
    pub(crate) no_backup: bool,
    #[command(subcommand)]
    pub(crate) cmd: Cmd,
}

#[derive(Subcommand)]
pub(crate) enum Cmd {
    /// File summary
    Info,
    /// List securities
    Securities {
        /// Include retired securities
        #[arg(long)]
        all: bool,
    },
    /// Show, add or edit a security
    #[command(subcommand)]
    Security(SecCmd),
    /// List, set or fetch prices
    #[command(subcommand)]
    Price(PriceCmd),
    /// List accounts with cash balances
    Accounts {
        #[arg(long, value_parser = parse_date)]
        date: Option<NaiveDate>,
    },
    /// List portfolios (securities accounts)
    Portfolios,
    /// List, show, add, edit or delete transactions
    #[command(subcommand)]
    Tx(TxCmd),
    /// Positions per portfolio, valued in the base currency
    Holdings {
        #[arg(long, value_parser = parse_date)]
        date: Option<NaiveDate>,
        #[command(flatten)]
        fx: FxArgs,
    },
    /// Invested, value, gain and money-weighted return (IRR) per account and in total
    Perf {
        /// Start of the period (default: since inception)
        #[arg(long, value_parser = parse_date)]
        from: Option<NaiveDate>,
        /// End of the period (default: today)
        #[arg(long, value_parser = parse_date)]
        to: Option<NaiveDate>,
        #[command(flatten)]
        fx: FxArgs,
    },
    /// Import transactions from a JSON file or stdin, skipping what is already in the file
    Import(ImportArgs),
    /// Everything (securities, accounts, portfolios, transactions, holdings) as one JSON document
    Dump,
    /// Verify the file parses and writes back byte-identical
    Check,
}

#[derive(Args)]
pub(crate) struct FxArgs {
    /// Fixed exchange rate into the base currency, e.g. --fx USD=0.83 (repeatable)
    #[arg(long = "fx")]
    pub(crate) fx: Vec<String>,
    /// Do not fetch FX rates from Yahoo; use rates recorded on transactions
    #[arg(long)]
    pub(crate) offline: bool,
}

#[derive(Subcommand)]
pub(crate) enum SecCmd {
    Show { security: String },
    Add(SecAddArgs),
    Edit(SecEditArgs),
}

#[derive(Args)]
pub(crate) struct SecAddArgs {
    #[arg(long, value_parser = parse_text)]
    pub(crate) name: String,
    #[arg(long)]
    pub(crate) currency: String,
    #[arg(long)]
    pub(crate) isin: Option<String>,
    #[arg(long)]
    pub(crate) ticker: Option<String>,
    #[arg(long)]
    pub(crate) wkn: Option<String>,
    /// Quote feed, e.g. YAHOO
    #[arg(long)]
    pub(crate) feed: Option<String>,
}

#[derive(Args)]
pub(crate) struct SecEditArgs {
    pub(crate) security: String,
    #[arg(long, value_parser = parse_text)]
    pub(crate) name: Option<String>,
    #[arg(long)]
    pub(crate) isin: Option<String>,
    #[arg(long)]
    pub(crate) ticker: Option<String>,
    #[arg(long)]
    pub(crate) wkn: Option<String>,
    #[arg(long)]
    pub(crate) feed: Option<String>,
    #[arg(long, value_parser = parse_text)]
    pub(crate) note: Option<String>,
    #[arg(long, conflicts_with = "unretire")]
    pub(crate) retire: bool,
    #[arg(long)]
    pub(crate) unretire: bool,
}

#[derive(Subcommand)]
pub(crate) enum PriceCmd {
    List {
        security: String,
        #[arg(long, value_parser = parse_date)]
        from: Option<NaiveDate>,
        #[arg(long, value_parser = parse_date)]
        to: Option<NaiveDate>,
        /// Only the last N prices
        #[arg(long, default_value_t = 20)]
        last: usize,
    },
    Set {
        security: String,
        #[arg(value_parser = parse_date)]
        date: NaiveDate,
        price: f64,
    },
    /// Append missing daily closes from Yahoo for securities with the YAHOO feed
    Fetch {
        /// Securities to update (default: all active YAHOO securities)
        securities: Vec<String>,
    },
}

#[derive(Subcommand)]
pub(crate) enum TxCmd {
    List(ListArgs),
    Show { uuid: String },
    Add(AddArgs),
    Edit(EditArgs),
    Delete { uuids: Vec<String> },
}

#[derive(Args)]
pub(crate) struct ListArgs {
    #[arg(long)]
    pub(crate) account: Option<String>,
    #[arg(long)]
    pub(crate) portfolio: Option<String>,
    /// Transaction type, e.g. BUY, DEPOSIT, DIVIDENDS
    #[arg(long = "type")]
    pub(crate) typ: Option<String>,
    #[arg(long)]
    pub(crate) security: Option<String>,
    #[arg(long, value_parser = parse_date)]
    pub(crate) from: Option<NaiveDate>,
    #[arg(long, value_parser = parse_date)]
    pub(crate) to: Option<NaiveDate>,
    /// Substring match on the note
    #[arg(long)]
    pub(crate) grep: Option<String>,
    /// Only the last N transactions
    #[arg(long)]
    pub(crate) last: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Kind {
    Deposit,
    Removal,
    Interest,
    InterestCharge,
    Fees,
    FeesRefund,
    Taxes,
    TaxRefund,
    Dividend,
    Buy,
    Sell,
}

impl Kind {
    pub(crate) fn typ(self) -> &'static str {
        match self {
            Kind::Deposit => "DEPOSIT",
            Kind::Removal => "REMOVAL",
            Kind::Interest => "INTEREST",
            Kind::InterestCharge => "INTEREST_CHARGE",
            Kind::Fees => "FEES",
            Kind::FeesRefund => "FEES_REFUND",
            Kind::Taxes => "TAXES",
            Kind::TaxRefund => "TAX_REFUND",
            Kind::Dividend => "DIVIDENDS",
            Kind::Buy => "BUY",
            Kind::Sell => "SELL",
        }
    }
}

#[derive(Args)]
pub(crate) struct AddArgs {
    pub(crate) kind: Kind,
    /// Cash account (default for buy/sell: the portfolio's reference account)
    #[arg(long)]
    pub(crate) account: Option<String>,
    /// Securities account, for buy/sell (default: the one settling into --account)
    #[arg(long)]
    pub(crate) portfolio: Option<String>,
    #[arg(long)]
    pub(crate) security: Option<String>,
    #[arg(long, value_parser = parse_date)]
    pub(crate) date: NaiveDate,
    /// Cash amount that hits the account (buy: total paid incl. costs, sell/dividend: net received)
    #[arg(long, value_parser = parse_money)]
    pub(crate) amount: i64,
    #[arg(long, value_parser = parse_shares)]
    pub(crate) shares: Option<i64>,
    #[arg(long, value_parser = parse_money)]
    pub(crate) fee: Option<i64>,
    #[arg(long, value_parser = parse_money)]
    pub(crate) tax: Option<i64>,
    /// Exchange rate (account currency per one unit of security currency); required when they differ
    #[arg(long, value_parser = parse_rate)]
    pub(crate) rate: Option<f64>,
    #[arg(long, value_parser = parse_text)]
    pub(crate) note: Option<String>,
}

#[derive(Args)]
pub(crate) struct EditArgs {
    pub(crate) uuid: String,
    #[arg(long, value_parser = parse_date)]
    pub(crate) date: Option<NaiveDate>,
    #[arg(long, value_parser = parse_money)]
    pub(crate) amount: Option<i64>,
    #[arg(long, value_parser = parse_shares)]
    pub(crate) shares: Option<i64>,
    #[arg(long, value_parser = parse_money)]
    pub(crate) fee: Option<i64>,
    #[arg(long, value_parser = parse_money)]
    pub(crate) tax: Option<i64>,
    #[arg(long, value_parser = parse_rate)]
    pub(crate) rate: Option<f64>,
    /// New note ("" removes it)
    #[arg(long, value_parser = parse_text)]
    pub(crate) note: Option<String>,
}

#[derive(Args)]
pub(crate) struct ImportArgs {
    /// JSON file to import, or - for stdin
    pub(crate) path: String,
    /// Cash account to book transactions into
    #[arg(long)]
    pub(crate) account: String,
    /// Securities account for buys, sells and dividend share lookups
    #[arg(long)]
    pub(crate) portfolio: Option<String>,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let mut ctx = Ctx::load(&cli)?;
    match cli.cmd {
        Cmd::Info => commands::read::info(&ctx),
        Cmd::Securities { all } => commands::security::list_securities(&ctx, all),
        Cmd::Security(cmd) => commands::security::handle_security(&mut ctx, cmd)?,
        Cmd::Price(cmd) => commands::security::handle_price(&mut ctx, cmd)?,
        Cmd::Accounts { date } => commands::read::accounts(&ctx, date),
        Cmd::Portfolios => commands::read::portfolios(&ctx),
        Cmd::Tx(cmd) => commands::tx::handle_tx(&mut ctx, cmd)?,
        Cmd::Holdings { date, fx } => commands::read::holdings(&ctx, date, fx)?,
        Cmd::Perf { from, to, fx } => commands::read::perf(&ctx, from, to, fx)?,
        Cmd::Import(cmd) => commands::import::handle_import(&mut ctx, cmd)?,
        Cmd::Dump => commands::read::dump(&ctx)?,
        Cmd::Check => commands::read::check(&ctx),
    }
    Ok(())
}
