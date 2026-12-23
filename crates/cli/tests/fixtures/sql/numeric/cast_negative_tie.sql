-- check: schema_casts.toml => Violated
--   counterexample 0: column(/inputs/public.orders, unit_price) = [{"Numeric": "-2.5"}, {"Numeric": "-2.5"}]
--   counterexample 0: column(/output, price) = [{"Int": -3}, {"Int": -3}]
-- @law unique(price)
SELECT order_id, unit_price::int AS price FROM orders WHERE unit_price = -2.5
