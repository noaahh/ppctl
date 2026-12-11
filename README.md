# ppctl

[![CI](https://github.com/noaahh/ppctl/actions/workflows/ci.yml/badge.svg)](https://github.com/noaahh/ppctl/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Read and edit your [Portfolio Performance](https://www.portfolio-performance.info) file from the command line.

- Holdings, cash balances and money-weighted performance in one command each.
- Add, edit and delete transactions, securities and prices without opening the app.
- Import transactions from JSON (file or stdin), skipping what is already booked.
- Every command prints a table, or JSON with `--json`, so it scripts well.
- Edits are lossless: whatever ppctl does not touch is written back byte-identical, and every write keeps a backup.

```console
$ ppctl holdings --offline --date 2026-04-01
portfolio  security           shares  price       as of       value CHF  net invested  weight
---------  -----------------  ------  ----------  ----------  ---------  ------------  ------
Depot      Global Equity ETF       5  140.50 CHF  2026-04-01     702.50        650.40   79.0%
Depot      US Bond ETF             2  110.00 USD  2026-04-01     187.00        200.00   21.0%

total securities value 889.50 CHF
note: FX USD->CHF on 2026-04-01 taken from the last transaction rate

$ ppctl perf --offline --to 2026-04-01
account  since        paid in     value   gain  gain %  IRR p.a.  dividends  fees  taxes
-------  ----------  --------  --------  -----  ------  --------  ---------  ----  -----
Broker   2026-01-15  5,000.00  5,047.60  47.60    1.0%      4.7%       8.50  4.00   2.50
Total    2026-01-15  5,000.00  5,047.60  47.60    1.0%      4.7%       8.50  4.00   2.50

values in CHF as of 2026-04-01; IRR is money-weighted

$ ppctl tx list --last 3
date        type       owner   security  shares  amount  cur  costs               note  uuid
----------  ---------  ------  --------  ------  ------  ---  ------------------  ----  --------
2026-01-16  BUY        Depot   GLEQ.SW        5  650.40  CHF  fee 3.00, tax 1.00        cd67af6e
2026-01-17  BUY        Depot   USBD           2  200.00  CHF  fee 1.00                  7308eb64
2026-03-25  DIVIDENDS  Broker  GLEQ.SW        5    8.50  CHF  tax 1.50                  9cb54c62
```

ppctl works on the uncompressed, unencrypted XML format (`File > Save as > XML` in Portfolio Performance).

## Install

Requires a [Rust toolchain](https://rustup.rs).

```sh
cargo install --git https://github.com/noaahh/ppctl
export PP_FILE=~/path/to/portfolio.xml
```

`--file` overrides `PP_FILE`. Every command accepts `--json` for machine-readable output.

## Quick start

```sh
ppctl check       # confirms the file loads and round-trips unchanged
ppctl info        # accounts, portfolios, counts
ppctl holdings    # positions valued in your base currency
ppctl perf        # paid in, value, gain and IRR
```

## Reading

```sh
ppctl info                          # version, base currency, accounts, portfolios, counts
ppctl securities [--all]            # include retired with --all
ppctl security show VT              # by ISIN, ticker, name, or uuid prefix
ppctl accounts [--date 2026-06-30]  # cash balances
ppctl portfolios
ppctl tx list --account broker --type DIVIDENDS --from 2026-01-01
ppctl tx list --security VT --last 10
ppctl tx show 1a2b3c4d
ppctl price list VT --last 5
ppctl holdings [--date D]           # positions valued in the base currency
ppctl perf [--from D] [--to D]      # paid in, value, gain, IRR per account and total
ppctl dump                          # everything as one JSON document
ppctl check                         # round-trip and consistency check
```

Names match case-insensitively, by exact name or unique substring. `holdings` and `perf` convert foreign currencies with Yahoo FX rates. Pass `--offline` to use the rates recorded on your transactions, or `--fx USD=0.83` to fix a rate.

`perf` reports a money-weighted return (IRR). Deposits and withdrawals count as external cash flows. Dividends, fees and taxes are summed from transactions and their fee/tax units.

## Writing

Every write keeps a timestamped backup next to the file (`portfolio.backup-YYYYMMDD-HHMMSS.xml`), unless you pass `--no-backup`. It writes atomically, and refuses to save if the file changed on disk in the meantime. Use `--dry-run` to see the result without saving.

Close the file in Portfolio Performance before writing. If it is still open there, the next save in Portfolio Performance overwrites ppctl's changes.

```sh
# cash transactions
ppctl tx add deposit --account broker --date 2026-01-15 --amount 1000 --note "monthly deposit"
ppctl tx add fees --account broker --date 2026-01-31 --amount 5

# trades: --amount is the cash that leaves (buy) or arrives (sell), costs included
ppctl tx add buy --account broker --security VT --date 2026-01-16 \
  --shares 5 --amount 650.40 --fee 3.00 --tax 1.00 --rate 0.85

# dividends: --amount is net, --tax is withholding
ppctl tx add dividend --account broker --security VT --date 2026-03-25 \
  --amount 8.50 --tax 1.50 --shares 50 --rate 0.85

ppctl tx edit 1a2b3c4d --fee 3.50 --note "corrected"
ppctl tx delete 1a2b3c4d            # also deletes the other side of a trade

ppctl security add --name "Vanguard FTSE All-World" --currency USD --isin IE00BK5BQT80 --ticker VWRA.L --feed YAHOO
ppctl security edit IE00BK5BQT80 --retire

ppctl price fetch                   # append missing Yahoo closes for active YAHOO securities
ppctl price set VT 2026-10-06 160.50
```

`--rate` is the account currency per unit of the security currency (CHF per USD). It is required for trades where they differ. ppctl then records the gross value in both currencies, the same way Portfolio Performance does.

## Importing transactions

`ppctl import` reads a broker-neutral JSON document from a file or stdin (`-`) and books each transaction into `--account` (and `--portfolio`, or the single portfolio referencing that account):

```sh
ppctl import transactions.json --account "Broker"
converter export.csv | ppctl import - --account "Broker"
```

The input is either an object `{"transactions": [...], "warnings": [...]}` (`warnings` is optional) or a bare JSON array of transactions:

```json
{
  "transactions": [
    {
      "date": "2026-01-15",
      "type": "DEPOSIT",
      "amount": 1000.00,
      "id": "dep-2026-01-15"
    },
    {
      "date": "2026-01-16",
      "type": "BUY",
      "amount": 650.40,
      "shares": 5,
      "fee": 3.00,
      "tax": 1.00,
      "exchange_rate": 0.85,
      "security": { "isin": "IE00BK5BQT80", "ticker": "VWRA.L", "name": "Global Equity ETF" },
      "id": "trade-1001"
    },
    {
      "date": "2026-03-25",
      "type": "DIVIDENDS",
      "amount": 8.50,
      "tax": 1.50,
      "shares": 5,
      "security": { "isin": "IE00BK5BQT80" },
      "gross_forex": { "amount": 11.76, "currency": "USD" },
      "id": "div-2026-q1"
    }
  ]
}
```

Fields per transaction:

- `date` (required): `YYYY-MM-DD`.
- `type` (required): `DEPOSIT`, `REMOVAL`, `BUY`, `SELL`, `DIVIDENDS`, `INTEREST`, `INTEREST_CHARGE`, `FEES`, `FEES_REFUND`, `TAXES`, or `TAX_REFUND`.
- `amount` (required): non-negative cash amount in the account currency (for `BUY`: total paid including costs; for `SELL` and `DIVIDENDS`: net received after costs).
- `security` (required for `BUY`, `SELL`, `DIVIDENDS`): object with at least one of `isin`, `ticker`, `name`. Resolved in that order; a missing security is an error, so add it first with `ppctl security add`.
- `shares`: positive share count. Required for `BUY` and `SELL`, optional for `DIVIDENDS` (if omitted, `ppctl` uses the shares held in the portfolio before `date`).
- `fee`, `tax` (optional): non-negative cost units in the account currency (`fee` on `BUY`/`SELL`/`DIVIDENDS`; `tax` also on `INTEREST`).
- `exchange_rate`, `gross_forex` (optional, foreign-currency securities only): `exchange_rate` is account currency per unit of security currency; `gross_forex` is `{"amount": ..., "currency": "..."}` for the gross value in the security's currency. Either one derives the other; foreign-currency `BUY`/`SELL` require at least one.
- `id` (optional): stable per-transaction key stored in the note for duplicate detection (combined as `<note> [<id>]` when a different `note` is also given).
- `note` (optional): free-text note.

Imports skip anything already in the file: a transaction counts as present if its `id` matches an existing note, or if the account already has a transaction with the same date, type and amount. Top-level `warnings` are echoed in the report alongside added and skipped counts. `--dry-run`, `--no-backup` and `--json` work the same as on other writes.

## How it works

Portfolio Performance saves through XStream, which writes each shared object once. Every later occurrence becomes a relative XPath reference such as `<security reference="../../../../../securities/security[2]"/>`. ppctl parses the file into an object graph in which references point at objects, not positions. On save it recomputes every reference path, just as XStream would. That keeps inserting or deleting transactions safe, even when the deleted element was where a shared object (for example a whole portfolio) was first written out.

## Not supported yet

- Account and portfolio transfers, and security deliveries (they are read, valued and listed, but cannot be created).
- Time-weighted return (TTWROR) and purchase value per position (FIFO).
- Compressed (`.portfolio`) or encrypted files.

## Development

```sh
cargo test
cargo build --release
```

## License

[MIT](LICENSE). ppctl is an independent project and is not affiliated with Portfolio Performance.
