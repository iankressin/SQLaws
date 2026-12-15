-- @law unique(tracking_code)
-- @law not_null(tracking_code)
-- @law preserves_count(shipments)
SELECT tracking_code FROM shipments ORDER BY tracking_code DESC NULLS LAST, shipment_id
