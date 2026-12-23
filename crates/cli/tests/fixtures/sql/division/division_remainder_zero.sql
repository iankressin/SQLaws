-- check: division.toml => Violated, Proven
--   text: division by zero in order_id % quantity
-- @law safe_division()
-- @law not_null(left_over)
SELECT order_id % quantity AS left_over FROM orders WHERE quantity IS NOT NULL
