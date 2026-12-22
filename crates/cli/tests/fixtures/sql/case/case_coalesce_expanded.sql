-- check: schema_case.toml => Proven
-- @law at_least_once(orders)
SELECT o.order_id,
  CASE WHEN p.amount IS NOT NULL THEN p.amount WHEN o.unit_price <> 0 THEN o.unit_price END AS value
FROM orders o LEFT JOIN payments p ON p.order_id = o.order_id
