-- @law preserves_count(allocations, by = (allocation_id, account_id), filtered = true)
-- @law not_null(account_code)
SELECT
    a.allocation_id,
    a.execution_id,
    c.account_id,
    c.account_code,
    a.allocated_shares,
    a.settlement_date,
    a.settlement_currency,
    a.net_cash
FROM allocations a
JOIN accounts c ON c.account_id = a.account_id
WHERE a.affirmed_at IS NULL
  AND a.settlement_date <= DATE '2026-04-16'
ORDER BY a.settlement_date, c.account_id, a.allocation_id;
