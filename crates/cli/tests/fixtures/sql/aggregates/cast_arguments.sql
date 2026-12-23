-- check: nullable_orders.toml --bound 2 => Proven, Violated
-- @law same_as("cast_arguments.pgsql")
-- @law same_as("cast_arguments_outside.pgsql")
SELECT customer_id, SUM(unit_price::int) AS whole, AVG(quantity::numeric(10,2)) AS mean,
  AVG((quantity * unit_price)::numeric(12,2)) FILTER (WHERE returned > 0) AS returned_mean
FROM orders
GROUP BY customer_id
