-- check: schema_casts.toml => Violated, Proven, Proven
--   counterexample 0: column(/output, price) = [{"Int": 3}, {"Int": 3}]
-- check: schema_casts_nullable.toml => Violated, Violated, Proven
--   counterexample 1: len(/inputs/public.orders/rows) = 2
-- @law unique(price)
-- @law unique(order_id)
-- @law not_null(price)
SELECT order_id, unit_price::int AS price FROM orders WHERE unit_price = 2.5 OR unit_price = 3.4
