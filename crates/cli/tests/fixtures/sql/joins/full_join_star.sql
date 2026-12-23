-- check: joins.toml => Proven, Violated, Violated
--   counterexample 1: /output/columns = ["store_id", "payment_id", "order_id"]
--   counterexample 1: column(/output, store_id) = [{"Int": 1}, "Null"]
--   counterexample 2: column(/output, payment_id) = ["Null", {"Int": 0}]
-- @law returns(store_id integer, payment_id integer, order_id integer)
-- @law not_null(store_id)
-- @law not_null(payment_id)
SELECT * FROM stores s FULL JOIN payments p ON s.store_id = p.payment_id
