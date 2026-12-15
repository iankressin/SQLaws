-- @law not_null(marker)
SELECT NULL AS marker FROM t
WHERE y < (SELECT AVG(y) FROM t) AND y = (SELECT MAX(y) FROM t)
