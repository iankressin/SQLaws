-- @law safe_division()
WITH unread AS (SELECT score / games AS rate FROM players)
SELECT team_id FROM players;
