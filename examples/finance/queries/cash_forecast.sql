-- @law unique(account_id, settlement_currency, settlement_date)
-- @law preserves_count(allocations -> allocation_count,
--     by = (account_id, settlement_currency, settlement_date), filtered = true)
-- @law preserves_sum(allocations.net_cash -> scheduled_cash,
--     by = (account_id, settlement_currency, settlement_date), filtered = true)
-- @law finite(scheduled_cash)
SELECT
    a.account_id,
    a.settlement_currency,
    a.settlement_date,
    COUNT(*) AS allocation_count,
    SUM(a.net_cash) AS scheduled_cash
FROM allocations a
WHERE a.affirmed_at IS NOT NULL
  AND a.settlement_date >= DATE '2026-04-16'
  AND a.settlement_date < DATE '2026-04-18'
GROUP BY a.account_id, a.settlement_currency, a.settlement_date
ORDER BY a.settlement_date, a.account_id, a.settlement_currency;
