-- @law preserves_sum(store_orders.amount + web_orders.amount -> total, filtered = true)
WITH web AS (
  SELECT amount FROM web_orders WHERE placed_on >= DATE '2026-11-01'
)
SELECT
  COALESCE((SELECT SUM(amount) FROM store_orders), 0)
  + COALESCE((SELECT SUM(amount) FROM web WHERE amount > 0), 0) AS total
