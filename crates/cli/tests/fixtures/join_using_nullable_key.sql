-- check: schema_join_using.toml => Proven, Proven, Violated
-- @law unique(shipment_id)
-- @law preserves_sum(shipments.weight -> weight)
-- @law not_null(tracking_code)
SELECT *
FROM shipments s
LEFT JOIN carriers c USING (tracking_code)
