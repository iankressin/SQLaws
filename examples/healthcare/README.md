# Healthcare — outpatient clinic

This fictional clinic sees patients by appointment and accepts walk-ins. An encounter records who actually treated the patient. Each encounter can lead to several lab orders and insurance claims.

From the repository root, check all six queries with the checkout's version of `sqlws`.

```sh
cd examples/healthcare
cargo run --quiet --locked --bin sqlws -- check --schema schema.toml queries/*.sql
```

Expect 17 passing laws at the default bound of three rows per table. The verifier generates inputs from [schema.toml](schema.toml). You don't need a database or patient records.

## Clinic reports

The daily reports use a snapshot taken at 5 p.m. on April 15, 2026, in `America/New_York`. The workload report covers the previous calendar month.

| Query | What the clinic needs |
| --- | --- |
| [Daily schedule](queries/daily_schedule.sql) | Show each booked or checked-in appointment once with the assigned clinician, patient record number and interpreter language. Exclude cancellations and visits starting at midnight the next day. |
| [Missing encounters](queries/missing_encounters.sql) | Flag checked-in appointments whose slot has ended without an encounter for the same patient. A walk-in has a `NULL` appointment ID, so the query uses `NOT EXISTS` to keep unrelated walk-ins from hiding missing visits. |
| [Overdue lab orders](queries/overdue_lab_orders.sql) | Follow up on collected specimens past their expected reporting time. A preliminary result keeps the order on the list. A cancellation or a current final or corrected result removes it. |
| [Unreviewed results](queries/unreviewed_results.sql) | Route each current, unreviewed final or corrected report to the ordering clinician. A correction replaces the superseded report in the queue. |
| [Clinician workload](queries/clinician_workload.sql) | Count closed encounters, distinct patients and walk-ins by treating clinician. Two visits by the same patient count as two encounters and one patient. |
| [Claim reconciliation](queries/claim_reconciliation.sql) | Keep every claim, including drafts and unpaid claims. Count service lines and payment postings and sum their amounts separately for each claim. |

The two `NOT EXISTS` queries use `at_most_once` because they intentionally omit rows. This law catches duplicate entries. It cannot tell whether a filter missed a case that belongs in the queue.

## How a claim gets counted twice

Suppose a claim has two service lines for $150 and $35, and the payer sends two $60 payments. Joining the lines directly to the payments produces four rows. Summing those rows would report $370 billed and $240 paid.

[Claim reconciliation](queries/claim_reconciliation.sql) groups each side by claim before joining. The result is **$185 billed and $120 paid**. With no payments, the payment fields are `NULL`. A payment followed by a full reversal has two postings and a net total of zero.

Try dropping reversals by keeping only positive payments. Run this in the same directory to check a modified copy without changing the file.

```sh
sed 's/FROM claim_payments$/FROM claim_payments WHERE paid_amount > 0/' queries/claim_reconciliation.sql |
  cargo run --quiet --locked --bin sqlws -- check --schema schema.toml -
```

Expect exit code `1`. The payment count and sum laws both fail because a negative posting can disappear from the report.
