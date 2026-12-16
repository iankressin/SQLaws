---
name: sqlws
description: A static SQL verifier's site, set as the code review sqlws leaves on your query. Dark only, asof family sibling.
colors:
  ground: "#000000"
  ink: "#f5f5f5"
  read: "#d9d9d9"
  dim: "rgba(245,245,245,.64)"
  faint: "rgba(245,245,245,.52)"
  rule: "rgba(245,245,245,.13)"
  rule-strong: "rgba(245,245,245,.5)"
  well: "rgba(245,245,245,.05)"
  violet-stop: "#b9a3ff"
  violet-wash: "rgba(185,163,255,.13)"
  fail-red: "#ff5a67"
  fail-wash: "rgba(255,90,103,.1)"
  pass-green: "#7fe0a1"
typography:
  display:
    fontFamily: "Martian Mono, ui-monospace, monospace"
    fontSize: "clamp(34px, 5vw, 68px)"
    fontWeight: 800
    lineHeight: 0.92
    letterSpacing: "-0.01em"
  wordmark:
    fontFamily: "Martian Mono, ui-monospace, monospace"
    fontSize: "clamp(64px, 15.5vw, 212px)"
    fontWeight: 800
    lineHeight: 0.85
    letterSpacing: "-0.02em"
  brand:
    fontFamily: "Martian Mono, ui-monospace, monospace"
    fontSize: "19px"
    fontWeight: 800
    lineHeight: 1
    letterSpacing: "0.04em"
  title:
    fontFamily: "Martian Mono, ui-monospace, monospace"
    fontSize: "clamp(18px, 1.2vw + 5px, 22px)"
    fontWeight: 700
    lineHeight: 1.3
    letterSpacing: "-0.01em"
  heading:
    fontFamily: "Geist, system-ui, -apple-system, Segoe UI, sans-serif"
    fontSize: "24px"
    fontWeight: 600
    lineHeight: 1.3
    letterSpacing: "-0.01em"
  body:
    fontFamily: "Geist, system-ui, -apple-system, Segoe UI, sans-serif"
    fontSize: "17px"
    fontWeight: 400
    lineHeight: 1.55
    fontFeature: "\"liga\" 0, \"calt\" 0"
  reading:
    fontFamily: "Geist, system-ui, -apple-system, Segoe UI, sans-serif"
    fontSize: "18px"
    fontWeight: 400
    lineHeight: 1.65
  label:
    fontFamily: "Space Mono, ui-monospace, monospace"
    fontSize: "11px"
    fontWeight: 400
    lineHeight: 1.4
    letterSpacing: "0.12em"
  button:
    fontFamily: "Space Mono, ui-monospace, monospace"
    fontSize: "11px"
    fontWeight: 700
    lineHeight: 1
    letterSpacing: "0.12em"
  code:
    fontFamily: "Space Mono, ui-monospace, monospace"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: 1.7
rounded:
  focus: "4px"
  well: "10px"
  container: "16px"
  pill: "999px"
spacing:
  gutter: "clamp(20px, 5vw, 64px)"
  page: "1312px"
  column: "540px"
  margin: "456px"
  section: "clamp(112px, 14vw, 184px)"
  well-pad: "18px 20px"
components:
  pill-primary:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ground}"
    typography: "{typography.button}"
    rounded: "{rounded.pill}"
    padding: "0 22px"
    height: "46px"
  pill-primary-hover:
    backgroundColor: "#ffffff"
    textColor: "{colors.ground}"
  pill-ghost:
    backgroundColor: "transparent"
    textColor: "{colors.ink}"
    typography: "{typography.button}"
    rounded: "{rounded.pill}"
    padding: "0 22px"
    height: "46px"
  pill-copy:
    typography: "{typography.button}"
    rounded: "{rounded.pill}"
    padding: "0 14px"
    height: "32px"
  well:
    backgroundColor: "{colors.well}"
    textColor: "{colors.dim}"
    typography: "{typography.code}"
    rounded: "{rounded.well}"
    padding: "{spacing.well-pad}"
  review-panel:
    backgroundColor: "{colors.ground}"
    rounded: "{rounded.container}"
  nav-link:
    textColor: "{colors.dim}"
    typography: "{typography.label}"
    height: "44px"
  nav-bar:
    backgroundColor: "{colors.ground}"
    height: "64px"
  rows-table:
    textColor: "{colors.dim}"
    typography: "{typography.code}"
  entry-row:
    textColor: "{colors.read}"
    typography: "{typography.title}"
    padding: "22px 0 24px"
---

# Design System: sqlws

## Overview

**Creative North Star: "The Review Left on Your Query"**

The site is the code review sqlws leaves on a query: a file name, a diff, a comment, and the few rows that break the rule. Everything is set on pure black, the way a terminal or a dark editor sits, and the product proves itself in the first viewport instead of describing itself. It is a sibling of asof.sh and blockjuice.asof.sh, sharing their ground, faces and parts, and owning one colour of its own: a soft violet used as a full stop, a law, and a focus ring.

Headlines are heavy uppercase monospace that end in a violet full stop, like a statement closed by the tool. Body text is quiet grey Geist with one clause lifted to full white. Data is never boxed: it is set as hairline rows in a monospace with tabular figures, and the one row that breaks the law turns red. The articles keep the same frame and slow down: a calm reading column with each query and its counterexample in a working margin beside the sentence that explains it.

The system refuses the category default of a slogan over a row of feature cards, the docs template where code blocks break the reading column every few lines, and decoration standing in for proof: no eyebrows, tags, chips, section numbers, nested boxes, testimonials or invented numbers.

**Key Characteristics:**
- Pure black ground, dark only, with greys made from one white at fixed opacities.
- Martian Mono 800 uppercase headlines closed by a violet full stop.
- Space Mono 11px uppercase for every navigation, label and button.
- Geist for reading, grey by default, full white for the one clause that matters.
- Data as hairline rows, red only where a law breaks, green only where a check holds.
- One rounded hairline container per viewport; everything else is separated by space or a single rule.

## Colors

One black, one white at five strengths, one violet, and a red and a green that each mean exactly one thing.

### Primary
- **Violet Stop** (#b9a3ff): the family-owned accent. The full stop that ends every display headline and the footer wordmark, the brand square in the nav, the `@law` comment in code, law names in the law list, the join wires, the selection background and the focus outline.
- **Violet Wash** (rgba(185,163,255,.13)): the background of the highlighted diff line under review. Nowhere else.

### Neutral
- **Ground** (#000000): the page, the sticky nav bar and the review panel. There is no second surface colour.
- **Ink** (#f5f5f5): headlines, the emphasised clause in a lede, hovered and current links, primary pill fill.
- **Read** (#d9d9d9): long-form article text and resting article titles in lists, a step under Ink so a column of prose does not glare.
- **Dim** (rgba(245,245,245,.64)): default body and lede text, nav links, code text in wells, table cells.
- **Faint** (rgba(245,245,245,.52)): labels, captions, table headers, comments in code, the shell prompt.
- **Rule** (rgba(245,245,245,.13)): every hairline: nav bottom, table row tops, list separators, the review panel edge, the footer top.
- **Rule Strong** (rgba(245,245,245,.5)): the inset ring of the ghost pill only.
- **Well** (rgba(245,245,245,.05)): the fill behind code blocks, the only tinted surface.

### Verdict colours
- **Fail Red** (#ff5a67): the breaking output row and its rule, a failed sum, the FAIL verdict and violation line in CLI output, the red join wire, the struck diff line's sign.
- **Fail Wash** (rgba(255,90,103,.1)): the background of a diff line removed by the fix.
- **Pass Green** (#7fe0a1): the "Holds." verdict and the PASS line in CLI output.

### Named Rules
**The One White Rule.** Every grey on the page is the same white (#f5f5f5) at a fixed opacity (.64, .52, .13, .5, .05); never introduce a separate grey hex for text or rules.

**The Verdict Colour Rule.** Red appears only on the rows, numbers and lines that break a law, and green only where a check holds; neither is ever decoration, emphasis or a category colour.

**The Violet Stop Rule.** Violet is the one colour the site owns. It closes headlines and marks laws and focus; it never fills a button, a background panel or a block of text.

## Typography

**Display Font:** Martian Mono (self-hosted, variable 100 to 800), with ui-monospace fallback. Heavy, wide and uppercase, it carries every headline and the footer wordmark.
**Body Font:** Geist (self-hosted, variable 100 to 900), with system-ui fallback. The family's reading face, pinned by the brief; ligatures and contextual alternates are switched off on the body.
**Label and Code Font:** Space Mono (self-hosted, 400 and 700), with ui-monospace fallback. Every label, nav link, button and line of code.

### Hierarchy
- **Display** (Martian Mono 800, uppercase, clamp(34px,5vw,68px) for section headlines, clamp(38px,4.1vw,60px) on the landing hero, clamp(34px,5vw,64px) for article titles at line-height 1.22 below 1120px (so Martian Mono's comma tail clears the caps on the next line) and 1.02 from 1120px, clamp(48px,7vw,96px) for the articles index title; line-height .92, tracking -.01em, balanced wrap): one per section, always ending in a violet full stop.
- **Wordmark** (Martian Mono 800, uppercase, clamp(64px,15.5vw,212px), line-height .85, tracking -.02em): the footer's giant "sqlws." only. The same weight sets the big sums on the landing page (clamp(72px,11vw,156px), tracking -.04em, tabular figures).
- **Brand** (Martian Mono 800, uppercase, 19px, tracking .04em; 17px under 600px): the nav wordmark beside its violet square.
- **Title** (Martian Mono 700, sentence case, clamp(18px,1.2vw + 5px,22px), line-height 1.3, tracking -.01em): article titles in the index; the next-article link uses clamp(22px,2vw + 4px,28px) at 1.25.
- **Heading** (Geist 600, 24px, line-height 1.3, tracking -.01em; h3 at 19px/1.4): section headings inside an article column.
- **Body** (Geist 400, 17px, line-height 1.55): ledes and landing copy, held to 40 to 56ch.
- **Reading** (Geist 400, 18px, line-height 1.65, in Read): the article column, 540px wide.
- **Label** (Space Mono 400, 11px, line-height 1.4, tracking .12em, uppercase, in Faint): table captions, group names, article meta, nav and footer links.
- **Button** (Space Mono 700, 11px, line-height 1, tracking .12em, uppercase): pills and the skip link.
- **Code** (Space Mono 400, 13px, line-height 1.7): wells, diffs, hairline tables (at line-height 1.2 with tabular figures), law names.

### Named Rules
**The Full Stop Rule.** Every display headline and the footer wordmark end in a violet full stop set as its own span; no other punctuation is coloured.

**The One Clause Rule.** A lede is grey (Dim) with at most one clause lifted to Ink by `strong` or `em` at weight 400; emphasis is a colour change, never bold or italic.

## Layout

The page container is 1312px wide with a fluid gutter of clamp(20px,5vw,64px). The landing page splits into a five to seven column pair (minmax(0,5fr) minmax(0,7fr), gap clamp(32px,4.5vw,64px)) for the hero and the install section, collapsing to one column at 1080px. Sections are separated by space alone, clamp(112px,14vw,184px) of top padding, never by bands or backgrounds. The footer sits clamp(96px,14vw,180px) below the last section.

The articles reader is a centred grid: a 540px reading column, a 48px gap and a 456px margin from 1120px, where code, CLI output and notes float right beside the paragraph they belong to. From 1280px a sticky section rail of clamp(150px,38.75vw - 346px,212px) joins on the left at top 104px. Below 1120px the margin items fall into the column after their paragraph.

Breakpoints in use: 600px (mobile type and padding), 760px (the join diagram and wires drop; the law list goes single-column), 1080px (landing columns stack), 1120px (reader margin appears), 1280px (reader rail appears). Every interactive target holds a 44px minimum height.

## Elevation & Depth

The system is flat. There are no drop shadows anywhere; depth comes only from the black ground, the 5% white well, and hairlines. The only `box-shadow` in use is a 1px inset ring that draws the ghost pill's outline.

**Shadow Vocabulary**
- **Ghost ring** (`inset 0 0 0 1px rgba(245,245,245,.5)`, hover `inset 0 0 0 1px #f5f5f5`): the outline of the ghost pill, so the outline never changes the pill's size.

**The No Lift Rule.** Nothing floats above the page: no shadows, no glows, no blurred overlays. If a thing needs separating, give it space or one hairline.

## Shapes

Three radii and a pill. Code wells round at 10px, the single review container at 16px, every button is a full 999px pill, and the focus outline rounds at 4px. Tables, lists, the nav and the article column have no corners at all: they are bounded by 1px hairlines in Rule. The one square shape is the small violet mark: 10px beside the nav brand, 8px beside the reviewer's name and margin-note titles.

**The One Container Rule.** At most one rounded hairline container (16px radius, 1px Rule border) per viewport, and nothing nested inside it gets a box of its own; tables inside it are hairline rows.

## Components

### Pills
Rounded, uppercase and small, the family's only button shape.
- **Primary pill:** Ink fill, black text, Space Mono 700 11px uppercase at .12em, 46px high, 22px side padding, 999px radius. Hover lifts the fill to #ffffff.
- **Ghost pill:** transparent, Ink text, drawn by the ghost ring; hover strengthens the ring to Ink.
- **Copy pill:** 32px high, 14px padding, sits absolutely at the top right (8px inset) of a well. In articles it is a ghost pill on #0c0c0c, hidden until the well is hovered or focused, and always visible on touch.
- **States:** disabled at .45 opacity; focus is the global 2px violet outline offset 3px. Colour, ring and opacity transition over .2s on the family ease. On the landing review the primary and ghost roles swap after the fix is applied.

### Navigation
A sticky black bar, 64px high, with a 1px Rule bottom edge. Left, the brand: uppercase Martian Mono 800 with a 10px violet square before it. Right, Space Mono 11px uppercase links in Dim with 14 to 28px gaps; hover and the current page go to Ink. External links carry the line-arrow icon. A skip link (Ink pill, black text) drops in on focus.

### Code well
Quiet code. Space Mono 13px/1.7 in Dim on the 5% white well, 18px by 20px padding, 10px radius, scrolling sideways rather than wrapping on desktop. Keywords in Ink, the `@law` comment in violet, other comments and the `$ ` prompt in Faint.

### Hairline rows table
The way all data is shown. Space Mono 13px with tabular figures, right-aligned numbers, no fills, no outer border; each body row has a 1px Rule top. Caption above in Label style. The breaking row (`tr.bad`) turns its text and top rule Fail Red, and nothing else on the table changes. In article CLI output the caption becomes Ink code text and the first column aligns left.

### Review panel (signature)
The landing page's one container: black, 1px Rule border, 16px radius, clipped. Inside: a file-name line, a numbered diff in code type with the line under review washed violet, then the reviewer's comment indented 56px under a Rule. The comment's byline is a Label line with an 8px violet square and a live count of databases checked. On load the count ticks up, the verdict and the three hairline tables rise in (.6s, staggered 90ms a row) and the breaking row flags red last. Applying the fix strikes the join line through, washes it red, and re-checks to a green "Holds."

### Reading column with working margin (signature)
Geist 18px/1.65 in Read at 540px, Geist 600 headings in Ink, 5px Faint dot bullets, links underlined in Faint that warm to Ink on hover. Beside it, in the 456px margin: code wells with a small caption, CLI output re-set as verdict lines and hairline tables, and margin notes (Geist 15px in Dim, a 600-weight title with an 8px violet square). A blockquote is 22px Dim text indented 28px, with no bar.

### Index rows
Articles listed as hairline rows in reading order under Label group names: Martian Mono 700 title in Read that warms to Ink on hover, a 16px Dim summary under it, 22px/24px vertical padding, the last row closed by a bottom rule. The article ends with a next-article link in the same anatomy, set larger.

### Footer
A 1px Rule top, the giant "sqlws." wordmark with its violet stop, then a meta line: the licence in 15px Dim and Label-style links.

### Icons
Line icons only, drawn inline as SVG on a 16px box: no fill, currentColor stroke at 1.5, round caps and joins, sized 1.15em and spaced .35em from their text.

## Do's and Don'ts

### Do:
- **Do** end every display headline with a violet full stop in its own span (#b9a3ff).
- **Do** set every grey as #f5f5f5 at an opacity from the palette (.64 text, .52 labels, .13 rules, .05 wells).
- **Do** show data as hairline rows in Space Mono 13px with tabular figures, and colour only the breaking row Fail Red (#ff5a67).
- **Do** keep Pass Green (#7fe0a1) for the verdict that a check holds.
- **Do** use the primary pill (Ink fill, 46px, 999px radius) for one action per group and ghost pills for the rest.
- **Do** keep every link and button at least 44px tall, and keep the 2px violet focus outline.
- **Do** put code, output and notes in the article margin beside the paragraph that refers to them, not inline in the column, from 1120px up.
- **Do** honour reduced motion: the landing check shows its result without the count or the rise.

### Don't:
- **Don't** use eyebrows, kickers, tags, chips, section numbers or nested boxes.
- **Don't** add a second rounded container to a viewport, or box anything inside the review panel.
- **Don't** add shadows, glows or a light theme; the site is dark only and flat.
- **Don't** use violet as a fill for buttons, panels or text blocks.
- **Don't** use red or green to decorate, to categorise or to emphasise.
- **Don't** bold or italicise emphasis in a lede; lift the clause to Ink at weight 400.
- **Don't** set code in a system monospace; code is Space Mono.
- **Don't** use glyph or emoji icons; icons are inline 1.5-stroke line SVGs.
