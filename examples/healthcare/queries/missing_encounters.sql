-- @law at_most_once(appointments, by = appointment_id, filtered = true)
-- @law not_null(medical_record_number)
SELECT
    a.appointment_id,
    a.ends_at,
    a.clinician_id,
    p.medical_record_number,
    a.visit_type
FROM appointments a
JOIN patients p ON p.patient_id = a.patient_id
WHERE a.status = 'checked_in'
  AND a.ends_at <= TIMESTAMPTZ '2026-04-15 17:00'
  AND NOT EXISTS (
      SELECT 1
      FROM encounters e
      WHERE e.appointment_id = a.appointment_id
        AND e.patient_id = a.patient_id
  )
ORDER BY a.ends_at, a.appointment_id;
