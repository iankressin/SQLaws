-- check: tied_orders.toml => Violated, Violated, Proven, Inconclusive
--   counterexample 0: column(/output, coupon_id) = ["Null"]
--   counterexample 1: len(/output/rows) = 2
--   counterexample 1: /output/rows/0 = /output/rows/1
-- @law not_null(coupon_id)
-- @law unique(coupon_id, nulls_distinct = false)
-- @law on_empty(no_rows)
-- @law same_as("two_largest_coupons.pgsql")
SELECT coupon_id FROM orders ORDER BY amount DESC LIMIT 2
