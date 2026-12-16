-- check: schema_int_stock.toml => Proven
-- check: schema_numeric_stock.toml => Violated
--   snapshot: numeric_nan_quantity_text
-- @law preserves_sum(stock.quantity -> quantity)
SELECT item_id, quantity
FROM stock
WHERE quantity + 1 > quantity
