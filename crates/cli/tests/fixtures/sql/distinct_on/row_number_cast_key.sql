-- check: distinct_on.toml => Proven
-- @law deterministic()
WITH rounded AS (SELECT unit_price::int AS whole, order_id FROM orders),
ranked AS (
  SELECT whole, order_id, row_number() OVER (PARTITION BY whole ORDER BY order_id) AS rn
  FROM rounded
)
SELECT whole, order_id FROM ranked WHERE rn = 1
