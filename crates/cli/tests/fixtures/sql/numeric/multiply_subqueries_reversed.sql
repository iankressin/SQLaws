-- check: schema_order_lines.toml --bound 2 => Proven
-- @law returns(columns = 2)
SELECT DISTINCT ON (doubled) doubled, returned
FROM (SELECT returned, SUM(quantity) + SUM(quantity) AS doubled FROM order_lines
      GROUP BY returned HAVING SUM(quantity) > 5) AS s
WHERE doubled >= (SELECT MIN(quantity) + MIN(quantity) FROM order_lines)
ORDER BY doubled, returned DESC
