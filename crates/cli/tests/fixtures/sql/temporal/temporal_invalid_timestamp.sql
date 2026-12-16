-- @law unique(event_id)
SELECT event_id, logged_at
FROM events
WHERE logged_at >= TIMESTAMP '2026-02-30 08:00'
