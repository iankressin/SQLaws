-- check: joins.toml --bound 2 => Proven, Proven
-- @law returns(order_id integer, quantity integer, payment_id integer)
-- @law same_as("full_join_using.pgsql")
SELECT * FROM orders NATURAL FULL JOIN payments
