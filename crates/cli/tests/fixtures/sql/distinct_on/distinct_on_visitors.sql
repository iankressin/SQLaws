-- check: distinct_on_nullable.toml => Proven
-- @law unique(visitor_id)
SELECT visitor_id FROM visits GROUP BY visitor_id
