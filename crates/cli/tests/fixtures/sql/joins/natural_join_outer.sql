-- check: joins.toml => Proven, Proven, Violated
--   counterexample 2: column(/output, payment_id) = ["Null"]
-- @law returns(order_id integer, quantity integer, payment_id integer)
-- @law same_as("natural_join_outer.pgsql")
-- @law not_null(payment_id)
SELECT * FROM orders NATURAL LEFT JOIN payments
