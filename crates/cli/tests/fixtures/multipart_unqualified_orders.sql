-- check: multipart_search_path_orders.toml => Proven
--   text: PASS  not_null(id)
-- @law not_null(id)
SELECT id, billing_code FROM orders
