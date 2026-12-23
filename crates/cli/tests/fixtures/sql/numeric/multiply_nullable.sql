-- check: schema_order_lines.toml => Violated
--   counterexample 0: column(/output, refund) = ["Null"]
-- @law not_null(refund)
SELECT returned * unit_price AS refund FROM order_lines
