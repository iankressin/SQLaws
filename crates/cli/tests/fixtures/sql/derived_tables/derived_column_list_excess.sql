-- @law not_null(a)
SELECT t.a FROM (SELECT order_id FROM orders) AS t (a, b)
