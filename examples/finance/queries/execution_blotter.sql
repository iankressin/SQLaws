-- @law preserves_count(executions, by = (execution_id, order_id))
-- @law preserves_sum(executions.filled_shares -> filled_shares, by = execution_id)
-- @law preserves_sum(execution_fees.amount -> total_fees, by = execution_id)
WITH fees AS (
    SELECT execution_id, SUM(amount) AS total_fees
    FROM execution_fees
    GROUP BY execution_id
)
SELECT
    e.execution_id,
    o.order_id,
    e.executed_at,
    l.exchange,
    l.symbol,
    e.venue,
    o.side,
    e.filled_shares,
    e.price,
    l.trade_currency,
    f.total_fees
FROM executions e
JOIN orders o ON o.order_id = e.order_id
JOIN listings l ON l.listing_id = o.listing_id
LEFT JOIN fees f ON f.execution_id = e.execution_id
ORDER BY e.executed_at, e.execution_id;
