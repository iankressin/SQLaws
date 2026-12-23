-- check: division.toml => Proven, Proven, Proven
-- @law safe_division()
-- @law returns(customer_id integer, avg_price numeric)
-- @law unique(customer_id)
WITH totals AS (
  SELECT customer_id, SUM(unit_price) AS price, SUM(quantity) AS units
  FROM orders GROUP BY customer_id
)
SELECT customer_id, price / NULLIF(units, 0) AS avg_price FROM totals
