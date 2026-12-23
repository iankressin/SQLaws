-- @law preserves_sum(store_orders.amount + web_orders.amount -> total)
WITH store AS (
  SELECT COALESCE(SUM(amount), 0) AS amount FROM store_orders
), web AS (
  SELECT COALESCE(SUM(amount), 0) AS amount FROM web_orders
)
SELECT store.amount + web.amount AS total FROM store CROSS JOIN web
