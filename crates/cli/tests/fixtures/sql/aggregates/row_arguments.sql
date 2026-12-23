-- check: nullable_orders.toml => Proven
-- @law same_as("row_arguments_cte.sql")
SELECT SUM(quantity + 1) AS total, MAX(quantity + 1) AS top, MAX(quantity - returned) AS most, MIN(-quantity) AS least,
  SUM(COALESCE(quantity, 0)) AS filled, COUNT(quantity + returned) AS known,
  AVG(COALESCE(unit_price, unit_price)) AS mean, COUNT(*) AS n
FROM orders
