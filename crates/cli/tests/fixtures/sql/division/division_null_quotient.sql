-- check: division.toml => Violated, Violated
--   counterexample 0: column(/output, avg_price) = ["Null"]
-- @law not_null(avg_price)
-- @law finite(avg_price)
SELECT customer_id, SUM(unit_price) / NULLIF(SUM(quantity), 0) AS avg_price
FROM orders GROUP BY customer_id
