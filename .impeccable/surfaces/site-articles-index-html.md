---
version: 1
slug: "site-articles-index-html"
primary_target: "site/articles/index.html"
related_targets: []
---

# Articles

Scope: site/articles/index.html (index with no hash, one article per #slug). Mode: Read.
Audience: developers who write SQL, reading to understand one idea (a gotcha, a guide, how the proof works).
Reader's question: "What does this mean for my query?" Source material: eight drafted articles (site/assets/articles.js), real CLI output from the README.
Wayfinding: index in reading order grouped Basics, Guides, SQL gotchas, Under the hood; inside an article, a rail of section links with the current one marked, and a next-article link at the end.
Constraints: asof family sibling; calm reading column; static, no build step.

## Direction contract

THESIS: An article where each query and its counterexample sit in a working margin beside the sentence that explains them. It refuses the docs template where code blocks break the reading column every few lines.

OWN-WORLD: Same family as the landing page. Frame: pure black, Martian Mono 800 uppercase titles with the violet stop, Space Mono for nav. Column: Geist 18px/1.65 in #d8d8d8 at about 540px (60-70 characters), headings Geist 600. Margin: code in quiet wells, sqlws output re-set as hairline-row tables with the FAIL line in red, notes as small margin notes. No boxes around prose, no tags or chips.

STORY: The reader picks an article from a short ordered index, reads a calm column, finds each query and table beside the paragraph that refers to it, and moves on to the next article at the end.

FIRST VIEWPORT: Article at 1440x900: nav; slim left rail with "Articles" back link and the section links; full-width title at about 64px; below it the reading column and, to its right, the margin with the first query aligned to its paragraph. Index at 1440x900: title "ARTICLES." with one line, then the eight articles as hairline rows in reading order with group names as the only small labels.

FORM: Dealt structure, position 3 of the decision page ("reader with a working margin"), seed:1e8b514b1760cb37.

FINISH: "unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance"
