-- check: multipart_search_path_orders.toml => Proven, Violated
--   counterexample 1: keys(/inputs) = ["billing.orders", "public.orders"]
--   counterexample 1: column(/output, billing_id) = [{"Int": 0}, {"Int": 0}]
-- @law not_null(public_id)
-- @law unique(billing_id)
SELECT billing.orders.id AS billing_id, public.orders.id AS public_id
FROM orders JOIN public.orders ON billing.orders.id = public.orders.id
