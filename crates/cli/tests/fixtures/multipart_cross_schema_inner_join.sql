-- check: multipart_search_path_orders.toml => Proven, Violated
-- @law not_null(public_id)
-- @law unique(billing_id)
SELECT billing.orders.id AS billing_id, public.orders.id AS public_id
FROM orders
JOIN public.orders ON billing.orders.id = public.orders.id
