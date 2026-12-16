-- check: multipart_search_path_orders.toml => Violated, Violated
--   text: Input table: billing.orders
--   text: Input table: public.orders
--   counterexample 0: column(/output, public_id) = ["Null"]
--   counterexample 1: len(/output/rows) = 2
-- @law not_null(public_id)
-- @law unique(billing_id)
SELECT billing.orders.id AS billing_id, public.orders.id AS public_id
FROM orders LEFT JOIN public.orders ON billing.orders.id = public.orders.id
