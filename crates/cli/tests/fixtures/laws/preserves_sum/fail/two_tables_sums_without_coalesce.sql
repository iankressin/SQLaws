-- @law preserves_sum(store_orders.amount + web_orders.amount -> total)
SELECT
  (SELECT SUM(amount) FROM store_orders)
  + (SELECT SUM(amount) FROM web_orders) AS total
