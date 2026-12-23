-- @law preserves_sum(store_orders.amount + phone_orders.amount -> total)
SELECT
  COALESCE((SELECT SUM(amount) FROM store_orders), 0)
  + COALESCE((SELECT SUM(amount) FROM phone_orders), 0) AS total
