-- check: multipart_fk.toml => Violated
--   counterexample 0: column(/inputs/billing.invoices, order_id) = ["Null"]
-- @law not_null(matched_order_id)
SELECT i.invoice_id, o.order_id AS matched_order_id
FROM billing.invoices i LEFT JOIN public.orders o ON i.order_id = o.order_id
