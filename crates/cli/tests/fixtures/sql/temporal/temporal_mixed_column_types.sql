-- @law unique(event_id)
SELECT event_id, logged_at, seen_at
FROM events
WHERE logged_at < seen_at
