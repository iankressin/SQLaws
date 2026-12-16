-- check: multipart_search_path_orders.toml => Violated
--   text: Input table: public.orders
--   text: <NULL>
-- @law not_null(id)
SELECT id, public_code
FROM public.orders
