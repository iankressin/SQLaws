-- @law preserves_count(appointments, by = (appointment_id, patient_id, clinician_id), filtered = true)
-- @law not_null(medical_record_number)
SELECT
    a.appointment_id,
    a.starts_at,
    a.ends_at,
    c.clinician_id,
    c.display_name AS clinician,
    p.patient_id,
    p.medical_record_number,
    p.interpreter_language,
    a.visit_type,
    a.status
FROM appointments a
JOIN patients p ON p.patient_id = a.patient_id
JOIN clinicians c ON c.clinician_id = a.clinician_id
WHERE a.starts_at >= DATE '2026-04-15'
  AND a.starts_at < DATE '2026-04-16'
  AND a.status IN ('booked', 'checked_in')
ORDER BY a.starts_at, a.appointment_id;
