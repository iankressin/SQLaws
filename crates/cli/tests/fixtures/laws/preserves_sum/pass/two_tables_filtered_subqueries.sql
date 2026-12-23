-- @law preserves_sum(store_orders.amount + web_orders.amount -> total, filtered = true)
SELECT
  COALESCE((SELECT SUM(amount) FROM store_orders WHERE placed_on >= DATE '2026-11-01'), 0)
  + COALESCE((SELECT SUM(amount) FROM web_orders WHERE placed_on >= DATE '2026-11-01'), 0) AS total
