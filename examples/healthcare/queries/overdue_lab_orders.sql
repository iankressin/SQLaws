-- @law at_most_once(lab_orders, by = order_id, filtered = true)
-- @law not_null(collected_at)
-- @law not_null(expected_by)
SELECT
    o.order_id,
    o.ordering_clinician_id,
    e.patient_id,
    o.test_code,
    o.collected_at,
    o.expected_by
FROM lab_orders o
JOIN encounters e ON e.encounter_id = o.encounter_id
WHERE o.collected_at IS NOT NULL
  AND o.canceled_at IS NULL
  AND o.expected_by < TIMESTAMPTZ '2026-04-15 17:00'
  AND NOT EXISTS (
      SELECT 1
      FROM lab_results r
      WHERE r.order_id = o.order_id
        AND r.status IN ('final', 'corrected')
        AND r.superseded_at IS NULL
  )
ORDER BY o.expected_by, o.order_id;
