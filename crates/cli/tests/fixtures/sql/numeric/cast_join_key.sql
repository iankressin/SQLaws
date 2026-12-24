-- check: schema_numeric.toml => Inconclusive
--   text: a rounding cast raises an error on every database found
-- @law not_null(payment_id)
SELECT p.payment_id FROM orders o LEFT JOIN payments p ON o.list_price::int = p.order_id
WHERE o.list_price = 'NaN'::numeric
