-- @law safe_division()
WITH t AS (SELECT unit_price / 2 AS q, unit_price / 3 AS q FROM orders) SELECT q FROM t
