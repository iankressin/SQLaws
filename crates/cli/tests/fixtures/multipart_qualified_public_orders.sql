-- check: multipart_search_path_orders.toml => Violated
--   text: Input table: public.orders
--   text: <NULL>
--   counterexample 0: /inputs/public.orders/rows/0/cells/0 = "Null"
-- @law not_null(id)
SELECT id, public_code
FROM public.orders
