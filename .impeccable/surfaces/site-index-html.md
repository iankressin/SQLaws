---
version: 1
slug: "site-index-html"
primary_target: "site/index.html"
related_targets: ["site/screen.html"]
---

# Landing page, version 1: The search as a sea

Scope: site/index.html, the sqlws home page, version 1 of two the user is testing side by side (version 2 is site/screen.html). Mode: Persuade.
Audience: developers who write SQL (backend, data, database people), curious and skeptical.
Job: feel in one viewport that some small database breaks their query, try it in the playground (add a law, watch it fail, fix it), then install.
Proof: the in-page playground runs a real bounded search in the browser (engine verified against sqlws 0.6.3 on all 16 example checks) and says plainly that sqlws itself uses Z3 over every value. No testimonials, user counts or benchmarks.
Constraints: inspired by the user's six-panel byōbu painting (not a copy of it); static HTML, CSS and JS with no build step; self-hosted fonts; runs inside a sandboxed iframe; a temporary Tune panel switches version, headline face (6), body face (4) and theme (4); the articles page stays as it is.
Open decisions: sea or folding screen; final headline face, body face and theme; whether the Tune panel ships.

## Direction contract

THESIS: The page is the search. Every wave crest drawn is a database sqlws tried, and one vermilion wave breaks the bridge. It refuses the dev-tool default of a slogan over feature cards, and the literal reading of the painting.

OWN-WORLD: Toasted silk ground with grain; gold leaf laid in squares inside scalloped cloud bands; fine sumi ink-line waves over a verdigris wash; a grey hatched bridge with a snapped plank; vermilion only for what breaks, malachite only for what holds; a carved red sqlws seal; a vertical signature column. Dela Gothic One headlines (switchable), M PLUS 1 body, M PLUS 1 Code data. Rules and space, not cards.

STORY: The visitor reads that a database breaks their query, watches the sea ink crest by crest until database 134 breaks it, opens the playground, adds a law, sees the rows that break it, fixes the query and sees it hold, scans the seven laws as seven lies, and copies the install command.

FIRST VIEWPORT: 1440x900. A gold cloud band across the top carries the nav. The H1 sits at the left on four lines, then the lede and the actions: Break a query (filled ink) and Install (outlined). The sea wraps the headline from the right and the bottom, with the bridge at the lower left, one vermilion crest under the break, a leader to "Database 134 breaks it.", and the signature column at the right edge. Signature motion: the crests ink in search order and the count ticks to the engine's real tried count. The playground's sea strip inks one crest per database during every check.

FORM: The search as a sea, position 6 of the grounded list (the assigned direction), seed:fdbfc6d4d4695b22. Raises kept: planes (gold, sea, bridge and text as layers); state as ink density; the sea is data; copy in tiers; the seven laws as a fixed roster.

FINISH: "unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance"
