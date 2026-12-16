-- check: schema_int_stock.toml => Proven
-- check: schema_numeric_stock.toml => Violated
--   snapshot: numeric_nan_quantity_text
--   counterexample 0: column(/inputs/public.stock, quantity) = [{"Numeric": "NaN"}]
-- @law preserves_sum(stock.quantity -> quantity)
-- PostgreSQL: NaN + 1 is NaN and NaN > NaN is false, so the filter drops a NaN quantity.
SELECT item_id, quantity FROM stock WHERE quantity + 1 > quantity
