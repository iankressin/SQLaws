-- check: derived_tables.toml => Violated
-- @law not_null(coupon)
WITH t (coupon, uses) AS (SELECT coupon_id, COUNT(*) FROM orders GROUP BY coupon_id)
SELECT coupon, uses FROM t
