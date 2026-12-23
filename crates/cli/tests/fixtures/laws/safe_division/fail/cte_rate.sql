-- @law safe_division()
WITH rates AS (SELECT team_id, score / games AS rate FROM players)
SELECT rate FROM rates;
