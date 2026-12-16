-- check: schema_join_using.toml => Proven, Proven, Violated
--   counterexample 2: /output/columns = ["tracking_code", "shipment_id", "weight", "carrier_id"]
--   counterexample 2: /output/rows = [{"cells": ["Null", {"Int": 0}, {"Int": 0}, "Null"]}]
-- @law unique(shipment_id)
-- @law preserves_sum(shipments.weight -> weight)
-- @law not_null(tracking_code)
SELECT * FROM shipments s LEFT JOIN carriers c USING (tracking_code)
