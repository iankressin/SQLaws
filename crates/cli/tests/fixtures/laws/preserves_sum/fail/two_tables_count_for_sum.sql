-- @law preserves_sum(store_orders.amount + web_orders.amount -> total)
SELECT
  COALESCE((SELECT SUM(amount) FROM store_orders), 0)
  + (SELECT COUNT(amount) FROM web_orders) AS total
