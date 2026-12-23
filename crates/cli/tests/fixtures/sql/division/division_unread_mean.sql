-- check: division.toml => Proven, Violated
--   counterexample 1: /output/columns = ["customer_id", "total"]
--   counterexample 1: column(/output, total) = ["Null"]
-- @law safe_division()
-- @law not_null(total)
SELECT customer_id, SUM(quantity) / COUNT(*) AS mean, SUM(quantity) AS total
FROM orders GROUP BY customer_id
