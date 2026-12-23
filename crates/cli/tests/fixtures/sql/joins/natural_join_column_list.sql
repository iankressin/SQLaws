-- check: joins.toml => Proven, Violated
-- @law same_as("joined_on_true.pgsql")
-- @law same_as("natural_join.pgsql")
SELECT o.order_id, p.payment_id FROM orders o NATURAL JOIN payments AS p (payment_id, paid_order_id)
