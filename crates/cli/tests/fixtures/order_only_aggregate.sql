-- @law not_null(missing)
SELECT NULL AS missing FROM orders WHERE FALSE ORDER BY COUNT(*)
