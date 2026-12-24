-- @law preserves_sum(store_orders.amount + web_orders.amount -> total, filtered = true)
WITH store AS (
  SELECT COALESCE(SUM(amount), 0) AS amount FROM store_orders WHERE placed_on >= DATE '2026-11-01'
), web AS (
  SELECT COALESCE(SUM(amount), 0) AS amount FROM web_orders WHERE amount > 0
)
SELECT store.amount + web.amount AS total FROM store CROSS JOIN web
