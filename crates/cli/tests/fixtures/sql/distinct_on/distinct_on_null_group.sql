-- check: distinct_on_nullable.toml => Proven, Proven
-- @law unique(visitor_id)
-- @law same_as("distinct_on_visitors.sql")
SELECT DISTINCT ON (visitor_id) visitor_id FROM visits ORDER BY visitor_id, seen DESC
