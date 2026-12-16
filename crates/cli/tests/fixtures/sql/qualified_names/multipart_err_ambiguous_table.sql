-- @law not_null(id)
SELECT orders.id
FROM billing.orders
JOIN public.orders ON billing.orders.id = public.orders.id
