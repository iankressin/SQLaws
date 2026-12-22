-- check: joins.toml => Proven
-- @law same_as("right_join_mirrored.pgsql")
SELECT o.order_id, p.payment_id FROM orders o FULL JOIN payments p ON p.order_id = o.order_id
WHERE p.payment_id IS NOT NULL
