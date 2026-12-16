---
version: 1
slug: "site-screen-html"
primary_target: "site/screen.html"
related_targets: ["site/index.html"]
---

# Landing page, version 2: Folding screen

Scope: site/screen.html, version 2 of two the user is testing side by side (version 1 is site/index.html). Mode: Persuade.
Audience: developers who write SQL (backend, data, database people), curious and skeptical.
Job: read a query's whole story across one screen (the claim, the query breaking at the bridge, the verdict and its rows), try it in the playground, then install.
Proof: the in-page playground runs a real bounded search in the browser (engine verified against sqlws 0.6.3 on all 16 example checks) and says plainly that sqlws itself uses Z3 over every value. No testimonials, user counts or benchmarks.
Constraints: inspired by the user's six-panel byōbu painting (not a copy of it); static HTML, CSS and JS with no build step; self-hosted fonts; runs inside a sandboxed iframe; a temporary Tune panel switches version, headline face (6), body face (4) and theme (4); the articles page stays as it is.
Open decisions: sea or folding screen; final headline face, body face and theme; whether the Tune panel ships.

## Direction contract

THESIS: The first viewport is one six-panel folding screen, and the query's story runs across it from left to right: the claim, the query breaking at the bridge, then the verdict and the rows that break it. It refuses the dev-tool default of a hero over feature cards.

OWN-WORLD: A dark lacquer frame with brass corners; six panels with dark seams and a soft fold shade; gold leaf laid in squares inside scalloped clouds; pasted paper sheets that carry text across seams; ink-line waves over verdigris; a hatched bridge with a snapped vermilion plank and two arrows in flight; a large carved red sqlws seal with a vertical signature. Dela Gothic One headlines (switchable), M PLUS 1 body, M PLUS 1 Code data.

STORY: The visitor reads the claim, follows the query to the snapped plank and the verdict with its two sums and its rows, opens the playground (a quieter three-panel screen), adds a law, sees it break, fixes it and sees it hold, scans the seven laws as seven lies, and copies the install command.

FIRST VIEWPORT: 1440x900, the whole viewport is the screen. The nav sits in the gold. Panels 1 and 2: a pasted sheet with the H1, the lede and the actions, Break a query (filled ink) and Install (outlined). Panels 3 and 4: the bridge over the waves, with the query on a silk scroll and the LEFT JOIN line in vermilion. Panels 5 and 6: Breaks., SUM(revenue) 100 against SUM(orders.amount) 50, the seal and signature, and the orders and payments rows, with payment 2 marked. Signature motion: the panels unfold from a zigzag to flat, then the seal stamps. The text is readable from first paint.

FORM: Folding screen, position 1 of the grounded list (the pick), seed:fdbfc6d4d4695b22. Raises kept: planes; state as ink density; copy in tiers; the seven laws as a fixed roster.

FINISH: "unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance"
