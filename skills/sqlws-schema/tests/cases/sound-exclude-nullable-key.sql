-- @law no_overlap(starts_at, ends_at, by = room_id)
SELECT room_id, starts_at, ends_at FROM unassigned;
