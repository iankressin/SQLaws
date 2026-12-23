-- check: schema_case.toml => Proven
-- @law at_least_once(orders)
SELECT o.order_id, COALESCE(p.amount, COALESCE(NULLIF(o.unit_price, 0), NULL)) AS value
FROM orders o LEFT JOIN payments p ON p.order_id = o.order_id
