# Finance — equity trading and settlement

A fictional brokerage buys and sells whole shares for client portfolios. An order can fill in several trades or go unfilled, as in [FINRA's overview of the trade lifecycle](https://syndication.finra.org/content/how-online-stock-trading-works-understanding-trade-lifecycle). The broker splits each fill among accounts, confirms the allocations with clients and reconciles them with the shares and cash that actually settle.

From the repository root, check all eight reports against [schema.toml](schema.toml). No database or brokerage account is needed.

```sh
cd examples/finance
cargo run --quiet --locked --bin sqlws -- check --schema schema.toml queries/*.sql
```

Expect 25 passing laws at the default bound of three rows per table.

## Reports at the close of April 15, 2026

The reports use a snapshot taken at the end of the trading day in New York. Each allocation carries its agreed settlement date and net cash amount after fees. Cash leaving the account is negative. Cash received is positive.

| Report | What to look for |
| --- | --- |
| [Order fills](queries/order_fills.sql) | A 1,000-share order filled in lots of 600 and 400 has two fills. An unfilled order has a count of zero and a `NULL` share total. Canceling the remainder keeps earlier fills. |
| [Execution blotter](queries/execution_blotter.sql) | List each fill once with its listing, execution venue, price and total fees in the trading currency. A 1.20 commission and a −0.20 rebate cost 1.00 together. |
| [Allocation breaks](queries/allocation_breaks.sql) | Flag fills with missing, insufficient or excess allocations. A 200-share fill split into 120 and 50 leaves 30 shares unassigned. |
| [Unaffirmed allocations](queries/unaffirmed_allocations.sql) | Find accounts that still need to confirm an allocation due on or before April 16. |
| [Settlement routing](queries/settlement_routing.sql) | Match each affirmed April 16 allocation to the custodian effective on that date. Missing instructions appear first with a `NULL` custodian. |
| [Settlement reconciliation](queries/settlement_reconciliation.sql) | Keep every allocation and show discrepancies first. An affirmed allocation due by April 15 has a break if delivery is missing or the share or cash totals differ, even by one cent. |
| [Cash forecast](queries/cash_forecast.sql) | Sum affirmed cash flows for April 16 and 17 separately by account, currency and settlement date. A USD debit of 8,751 and credit of 5,000 net to −3,751 USD. A 2,500 EUR credit stays separate. |
| [Positions](queries/positions.sql) | Sum signed share postings by account and listing. Include opening balances and transfers without a settlement ID, and retain positions sold down to zero. |

The schema allows discrepancies between fills, allocations and deliveries. The laws check the counts and amounts each report preserves. For example, `at_most_once` catches a repeated fill in the allocation breaks report, but it cannot detect a missing exception.

## When a custodian changes

The broker keeps [standing settlement instructions](https://www.dtcc.com/products-and-services/trade-processing-solutions/alert) by account and currency. The `no_overlap` axiom permits gaps and adjacent date ranges. Each instruction includes its start date and excludes its end date. Use PostgreSQL's `infinity` for an open end.

Suppose the old USD instruction ends on April 16 and its replacement starts that day. Only the new custodian should receive the allocation. Including the end date would match both instructions and repeat the 8,751 USD debit.

Run this from the same directory to try the inclusive end date without editing the file.

```sh
sed 's/< i.valid_until/<= i.valid_until/' queries/settlement_routing.sql |
  cargo run --quiet --locked --bin sqlws -- check --schema schema.toml -
```

Expect exit code `1`. The extra match breaks both the allocation count and the cash total. The verifier can choose different dates and amounts for its counterexamples.
