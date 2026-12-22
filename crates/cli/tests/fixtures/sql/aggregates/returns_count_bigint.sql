-- check: schema.toml => Proven
--   json: /files/0/results/0/label/text = "returns(n integer)"
-- @law returns(n bigint)
SELECT COUNT(*) AS n FROM orders
