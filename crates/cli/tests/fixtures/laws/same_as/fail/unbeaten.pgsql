SELECT p.team_id, p.score FROM players p
WHERE p.score IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM players q WHERE q.team_id = p.team_id AND q.score > p.score)
