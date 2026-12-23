-- check: joins.toml => Proven
-- @law same_as("full_join_left.pgsql")
SELECT o.order_id, p.payment_id FROM orders o FULL JOIN payments p ON p.order_id = o.order_id
WHERE o.quantity IS NOT NULL
