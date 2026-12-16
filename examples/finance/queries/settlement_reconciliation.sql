-- @law preserves_count(allocations, by = allocation_id)
-- @law preserves_count(settlements -> settlement_count, by = allocation_id)
-- @law preserves_sum(allocations.net_cash -> net_cash, by = allocation_id)
-- @law preserves_sum(settlements.settled_shares -> settled_shares, by = allocation_id)
-- @law preserves_sum(settlements.settled_cash -> settled_cash, by = allocation_id)
-- @law not_null(has_break)
WITH deliveries AS (
    SELECT
        a.allocation_id,
        a.account_id,
        a.affirmed_at,
        a.settlement_date,
        COUNT(s.settlement_id) AS settlement_count,
        a.allocated_shares,
        SUM(s.settled_shares) AS settled_shares,
        a.settlement_currency,
        a.net_cash,
        SUM(s.settled_cash) AS settled_cash,
        MAX(s.settled_at) AS last_settlement_at
    FROM allocations a
    LEFT JOIN settlements s ON s.allocation_id = a.allocation_id
    GROUP BY
        a.allocation_id, a.account_id, a.affirmed_at, a.settlement_date,
        a.allocated_shares, a.settlement_currency, a.net_cash
)
SELECT
    d.*,
    d.affirmed_at IS NOT NULL
        AND d.settlement_date <= DATE '2026-04-15'
        AND (d.settlement_count = 0
             OR d.settled_shares <> d.allocated_shares
             OR d.settled_cash <> d.net_cash) AS has_break
FROM deliveries d
ORDER BY has_break DESC, d.settlement_date, d.allocation_id;
