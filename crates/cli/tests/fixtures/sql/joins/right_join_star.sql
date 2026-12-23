-- check: joins.toml => Proven, Violated
--   counterexample 1: /output/columns = ["store_id", "payment_id", "order_id"]
--   counterexample 1: column(/output, store_id) = ["Null"]
-- @law returns(store_id integer, payment_id integer, order_id integer)
-- @law not_null(store_id)
SELECT * FROM stores s RIGHT JOIN payments p ON s.store_id = p.payment_id
