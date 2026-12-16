-- check: multipart_preserves_sum.toml => Violated
--   text: FAIL  preserves_sum(analytics.orders.amount -> total)
--   text: Input table: analytics.orders
-- @law preserves_sum(analytics.orders.amount -> total)
SELECT order_id, amount AS total
FROM analytics.orders
WHERE amount > 0
