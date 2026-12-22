-- check: finite_players.toml => Violated, Violated, Proven, Proven
--   json: /files/0/results/0/violation = "total is NULL"
--   json: /files/0/results/0/outcome/Violated/counterexample = /files/0/results/1/outcome/Violated/counterexample
--   counterexample 0: column(/inputs/public.players, score) = ["Null"]
--   counterexample 0: column(/output, total) = ["Null"]
--   counterexample 0: column(/output, player_count) = [{"Int": 1}]
--   counterexample 0: column(/output, total_or_zero) = [{"Int": 0}]
-- check: finite_players.toml with axioms = [{ kind = "finite", table = "players", column = "score" }] => Proven, Proven, Proven, Proven
-- @law finite(total)
-- @law not_null(total)
-- @law finite(player_count)
-- @law finite(total_or_zero)
SELECT team_id, SUM(score) AS total, COUNT(*) AS player_count,
       COALESCE(SUM(score), 0) AS total_or_zero
FROM players
GROUP BY team_id
