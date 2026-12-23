-- check: derived_tables.toml => Proven, Violated, Proven
--   counterexample 1: /output/rows/0/cells/0 = "Null"
-- @law same_as("cte_null_keys.sql")
-- @law not_null(coupon)
-- @law not_null(uses)
SELECT coupon, uses
FROM (SELECT coupon_id, COUNT(*) FROM orders GROUP BY coupon_id) AS t (coupon, uses)
