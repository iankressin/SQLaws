-- check: joins.toml --bound 2 => Proven, Violated
-- @law same_as("full_join_using_first_payment.pgsql")
-- @law same_as("full_join_using_two_payments.pgsql")
SELECT DISTINCT ON (order_id) order_id, payment_id
FROM orders FULL JOIN payments USING (order_id)
ORDER BY order_id, payment_id
