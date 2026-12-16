-- @law unique(clinician_id)
-- @law preserves_count(encounters -> visit_count, by = clinician_id, filtered = true)
-- @law at_most_once(encounters -> patient_count, by = clinician_id, filtered = true)
SELECT
    c.clinician_id,
    c.display_name,
    c.specialty,
    COUNT(*) AS visit_count,
    COUNT(DISTINCT e.patient_id) AS patient_count,
    COUNT(*) - COUNT(e.appointment_id) AS walk_in_count
FROM encounters e
JOIN clinicians c ON c.clinician_id = e.clinician_id
WHERE e.closed_at >= DATE '2026-03-01'
  AND e.closed_at < DATE '2026-04-01'
GROUP BY c.clinician_id, c.display_name, c.specialty
ORDER BY visit_count DESC, c.clinician_id;
