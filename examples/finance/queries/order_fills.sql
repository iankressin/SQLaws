-- @law preserves_count(orders, by = order_id)
-- @law preserves_count(executions -> fill_count, by = order_id)
-- @law preserves_sum(executions.filled_shares -> filled_shares, by = order_id)
SELECT
    o.order_id,
    o.submitted_at,
    o.listing_id,
    o.side,
    o.ordered_shares,
    o.limit_price,
    o.canceled_at,
    COUNT(e.execution_id) AS fill_count,
    SUM(e.filled_shares) AS filled_shares,
    MAX(e.executed_at) AS last_fill_at
FROM orders o
LEFT JOIN executions e ON e.order_id = o.order_id
GROUP BY
    o.order_id, o.submitted_at, o.listing_id, o.side,
    o.ordered_shares, o.limit_price, o.canceled_at
ORDER BY o.submitted_at, o.order_id;
