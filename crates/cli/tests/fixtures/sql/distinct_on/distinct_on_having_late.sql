-- check: distinct_on.toml => Proven
-- @law deterministic()
SELECT firsts.customer_id, firsts.quantity, firsts.n
FROM (
  SELECT DISTINCT ON (customer_id) customer_id, quantity, COUNT(*) AS n
  FROM orders
  GROUP BY customer_id, quantity
  ORDER BY customer_id, quantity
) AS firsts
WHERE firsts.n > 1
