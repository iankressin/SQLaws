-- check: schema_numeric.toml => Proven, Proven, Proven
--   snapshot: numeric_quantity_totals_text
-- @law unique(quantity)
-- @law not_null(total_amount)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.quantity, SUM(o.amount) AS total_amount
FROM orders o
GROUP BY o.quantity
