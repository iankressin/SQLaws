-- @law preserves_count(lab_results, by = (result_id, order_id), filtered = true)
-- @law not_null(medical_record_number)
SELECT
    r.result_id,
    o.order_id,
    o.ordering_clinician_id,
    p.medical_record_number,
    o.test_code,
    r.status,
    r.released_at
FROM lab_results r
JOIN lab_orders o ON o.order_id = r.order_id
JOIN encounters e ON e.encounter_id = o.encounter_id
JOIN patients p ON p.patient_id = e.patient_id
WHERE r.status IN ('final', 'corrected')
  AND r.superseded_at IS NULL
  AND r.reviewed_at IS NULL
ORDER BY o.ordering_clinician_id, r.released_at, r.result_id;
