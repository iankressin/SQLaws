-- check: multipart_preserves_sum.toml => Proven
--   text: PASS  preserves_sum(analytics.orders.amount -> total)
-- check: multipart_err_dollar_user_schema.toml => error: "$user"
--   text: tests/fixtures/multipart_err_dollar_user_schema.toml:2:15
--   line:    ·               ───────────────────
-- @law preserves_sum(analytics.orders.amount -> total)
SELECT order_id, SUM(amount) AS total
FROM analytics.orders
GROUP BY order_id
