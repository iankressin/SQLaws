-- check: joins.toml => Proven, Proven, Violated
--   counterexample 2: column(/output, quantity) = ["Null"]
-- @law returns(order_id integer, quantity integer, payment_id integer)
-- @law same_as("right_join_using.pgsql")
-- @law not_null(quantity)
SELECT * FROM orders RIGHT JOIN payments USING (order_id)
