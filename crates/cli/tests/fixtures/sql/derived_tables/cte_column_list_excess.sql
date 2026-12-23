-- @law not_null(a)
WITH t (a, b) AS (SELECT order_id FROM orders) SELECT a FROM t
