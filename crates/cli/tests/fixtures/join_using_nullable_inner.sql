-- check: schema_join_using.toml => Proven, Proven, Proven
-- @law unique(shipment_id)
-- @law not_null(tracking_code)
-- @law not_null(carrier_id)
SELECT *
FROM shipments s
INNER JOIN carriers c USING (tracking_code)
