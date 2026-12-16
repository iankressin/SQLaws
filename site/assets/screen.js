"use strict";

(function foldingScreen() {
  const WORLD_WIDTH = 1416;
  const WORLD_HEIGHT = 876;
  const ART_SEED = 20261216;

  function seededRandom(seed) {
    let state = seed;
    return function next() {
      state |= 0;
      state = (state + 0x6d2b79f5) | 0;
      let t = Math.imul(state ^ (state >>> 15), 1 | state);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  let random = seededRandom(ART_SEED);
  const between = (low, high) => low + (high - low) * random();
  const num = (value) => (Math.round(value * 10) / 10).toString();
  const point = (p) => `${num(p[0])} ${num(p[1])}`;
  const polyline = (points) => `M${points.map(point).join(" ")}`;

  function brushOutline(points, width, taper) {
    const count = points.length;
    if (count < 2) return "";
    const lengths = [0];
    for (let i = 1; i < count; i += 1) {
      lengths.push(lengths[i - 1] + Math.hypot(points[i][0] - points[i - 1][0], points[i][1] - points[i - 1][1]));
    }
    const total = lengths[count - 1] || 1;
    const head = taper.head;
    const tail = taper.tail;
    const phase = between(0, 6.28);
    const ripple = between(9, 19);
    const left = [];
    const right = [];
    for (let i = 0; i < count; i += 1) {
      const t = lengths[i] / total;
      let w = width * Math.pow(Math.min(1, (t + 0.03) / head), 0.6) * Math.pow(Math.min(1, (1 - t + 0.02) / tail), 0.9);
      w = Math.max(w * (1 + 0.18 * Math.sin(t * ripple + phase)), 0.14);
      const before = points[Math.max(0, i - 1)];
      const after = points[Math.min(count - 1, i + 1)];
      let tx = after[0] - before[0];
      let ty = after[1] - before[1];
      const tl = Math.hypot(tx, ty) || 1;
      tx /= tl;
      ty /= tl;
      left.push([points[i][0] - ty * w / 2, points[i][1] + tx * w / 2]);
      right.push([points[i][0] + ty * w / 2, points[i][1] - tx * w / 2]);
    }
    right.reverse();
    return `M${point(left[0])}L${left.slice(1).map(point).join(" ")} ${right.map(point).join(" ")}Z`;
  }

  function bezier(p0, p1, p2, p3, steps) {
    const out = [];
    for (let s = 0; s <= steps; s += 1) {
      const t = s / steps;
      const u = 1 - t;
      out.push([
        u * u * u * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t * t * t * p3[0],
        u * u * u * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t * t * t * p3[1],
      ]);
    }
    return out;
  }

  function spine(spec) {
    const lead = spec.lead;
    const length = spec.length;
    const startTurn = spec.startTurn;
    const turn = spec.turn;
    const easeIn = 0.0015;
    const power = spec.power;
    const body = length - lead;
    const endCurve = ((turn - easeIn * body) * (power + 1)) / body + easeIn;
    const steps = Math.ceil(length / 2.4);
    const step = length / steps;
    const points = [];
    const angles = [];
    const curves = [];
    let x = spec.x;
    let y = spec.y;
    let angle = 0;
    for (let i = 0; i <= steps; i += 1) {
      const s = i * step;
      const curve = s < lead ? startTurn / lead : easeIn + (endCurve - easeIn) * Math.pow((s - lead) / body, power);
      points.push([x, y]);
      angles.push(angle);
      curves.push(curve);
      x += Math.cos(angle) * step;
      y += Math.sin(angle) * step;
      angle += curve * step;
    }
    return { points, angles, curves, steps };
  }

  function crestGeometry(spec) {
    const inner = spec.inner;
    const outer = spec.outer;
    const spacing = spec.spacing;
    const { points, angles, curves, steps } = spine(spec);
    const offsets = [];
    for (let d = inner; d <= outer; d += spacing * between(0.8, 1.2) + (random() < 0.12 ? spacing * 0.9 : 0)) {
      offsets.push(d);
    }
    const lines = [];
    let innerLine = null;
    let outerLine = null;
    offsets.forEach((d, index) => {
      let end = steps;
      if (d < 0) {
        const curl = curves.findIndex((curve) => curve * -d > 0.62);
        end = Math.max(4, (curl === -1 ? steps : curl) - Math.floor(between(0, 6)));
      } else {
        end = steps - Math.floor(between(0, 0.05) * steps) - Math.floor((d / outer) * 0.06 * steps);
      }
      const start = Math.floor(between(0, 0.1) * steps);
      const line = [];
      for (let i = start; i <= end; i += 1) {
        line.push([points[i][0] + d * Math.sin(angles[i]), points[i][1] - d * Math.cos(angles[i])]);
      }
      lines.push({ line, d });
      if (index === 0) innerLine = line;
      outerLine = line;
    });
    const tip = points[steps];
    const tipAngle = angles[steps];
    const radius = 1 / curves[steps];
    const hub = [tip[0] - Math.sin(tipAngle) * radius, tip[1] + Math.cos(tipAngle) * radius];
    const wash = [];
    for (let i = Math.floor(steps * 0.05); i < Math.floor(steps * 0.78); i += 1) {
      const d = inner * 0.35;
      wash.push([points[i][0] + d * Math.sin(angles[i]), points[i][1] - d * Math.cos(angles[i])]);
    }
    const spray = [];
    for (let i = 0; i < 26; i += 1) {
      const j = Math.floor(between(0.45, 1) * steps);
      const off = outer + between(3, 12);
      spray.push([points[j][0] + off * Math.sin(angles[j]), points[j][1] - off * Math.cos(angles[j]), between(0.6, 2)]);
    }
    const mirror = (p) => (spec.flip ? [2 * spec.x - p[0], p[1]] : p);
    return {
      body: polyline(outerLine.concat(innerLine.slice().reverse()).map(mirror)) + "Z",
      hub: [mirror(hub), radius + Math.abs(inner) * 0.35],
      wash: polyline(wash.map(mirror)),
      strokes: lines.map(({ line, d }) => brushOutline(
        line.map(mirror),
        spec.weight * (0.8 + 0.4 * ((d - inner) / (outer - inner))),
        { head: 0.05 + 0.05 * random(), tail: 0.22 + 0.2 * random() },
      )),
      spray: spray.map(([x, y, r]) => [...mirror([x, y]), r]),
    };
  }

  let crestCount = 0;
  function crestMarkup(spec) {
    const crest = crestGeometry(spec);
    const id = `crest-${crestCount}`;
    crestCount += 1;
    const [hubCenter, hubRadius] = crest.hub;
    const hubCircle = `<circle cx="${num(hubCenter[0])}" cy="${num(hubCenter[1])}" r="${num(hubRadius)}"/>`;
    const washWidth = num(Math.abs(spec.inner) * 1.5);
    let out = `<clipPath id="${id}"><path d="${crest.body}"/>${hubCircle}</clipPath>`;
    out += `<g class="k-crest-body"><path d="${crest.body}"/>${hubCircle}</g>`;
    out += `<g clip-path="url(#${id})"><path class="k-wash" d="${crest.wash}" stroke-width="${washWidth}" filter="url(#art-wash)"/>`;
    if (spec.deep) {
      out += `<path class="k-wash-deep" d="${crest.wash}" stroke-width="${num(Math.abs(spec.inner) * 0.7)}" filter="url(#art-wash)"/>`;
    }
    out += "</g>";
    out += `<path class="k-ink" opacity="${spec.opacity}" d="${crest.strokes.join("")}"/>`;
    out += `<g class="k-foam">${crest.spray.map(([x, y, r]) => `<circle cx="${num(x)}" cy="${num(y)}" r="${num(r)}"/>`).join("")}</g>`;
    return out;
  }

  function crest(x, y, length, lead, turn, power, inner, outer, extra) {
    return Object.assign({ x, y, length, lead, turn, power, inner, outer, startTurn: -0.6, spacing: 3.7, weight: 1, opacity: 0.8, flip: false, deep: false }, extra);
  }

  function lineBundle(spec) {
    const phase = between(0, 6.28);
    const drift = between(0, 6.28);
    const strokes = [];
    for (let i = 0; i < spec.count; i += 1) {
      const start = spec.from + between(0, 60);
      const end = spec.to - between(0, 60);
      const line = [];
      for (let x = start; x <= end; x += 5) {
        const y = spec.y + i * spec.gap
          + spec.swell * Math.sin((2 * Math.PI * (x - spec.from)) / spec.wavelength + phase + i * 0.09)
          + spec.swell * 0.5 * Math.sin((2 * Math.PI * x) / (spec.wavelength * 2.6) + drift);
        line.push([x, y]);
      }
      strokes.push(brushOutline(line, 0.8 * between(0.8, 1.2), { head: 0.15, tail: 0.3 }));
    }
    return `<path class="k-ink" opacity="${spec.opacity}" d="${strokes.join("")}"/>`;
  }

  function bundle(y, from, to, count, swell, wavelength, opacity) {
    return { y, from, to, count, gap: 4.3, swell, wavelength, opacity };
  }

  const BRIDGE = { left: 466, right: 950, middle: 708, apex: 262, foot: 438 };
  const BRIDGE_HALF = (BRIDGE.right - BRIDGE.left) / 2;
  const FASCIA = 18;
  const BREAK = [793, 816];
  const deckY = (x) => BRIDGE.apex + (BRIDGE.foot - BRIDGE.apex) * Math.pow((x - BRIDGE.middle) / BRIDGE_HALF, 2);

  function deckCurve(from, to, dy) {
    const out = [];
    for (let x = from; x < to; x += 3) out.push([x, deckY(x) + dy]);
    out.push([to, deckY(to) + dy]);
    return out;
  }

  function jagged(x, fromY, toY, amplitude, direction) {
    const out = [];
    for (let i = 0; i <= 5; i += 1) {
      const y = fromY + ((toY - fromY) * i) / 5;
      const dx = i === 0 || i === 5 ? 0 : (i % 2 ? amplitude : -amplitude * 0.4) * between(0.6, 1.2);
      out.push([x + direction * dx, y]);
    }
    return out;
  }

  function deckBand(from, to, top, bottom, ends) {
    const rightEdge = ends.right ? jagged(to, deckY(to) + top, deckY(to) + bottom, ends.right, 1) : [];
    const leftEdge = ends.left ? jagged(from, deckY(from) + bottom, deckY(from) + top, ends.left, -1) : [];
    const outline = deckCurve(from, to, top).concat(rightEdge, deckCurve(from, to, bottom).reverse(), leftEdge);
    return { d: `${polyline(outline)}Z`, rightEdge, leftEdge };
  }

  const rect = (cls, x, y, w, h, extra) => `<rect class="${cls}" x="${num(x)}" y="${num(y)}" width="${num(w)}" height="${num(h)}"${extra || ""}/>`;

  function pier(x, bottom) {
    const top = deckY(x) + FASCIA - 2;
    let hatch = "";
    for (let y = top + 4; y < bottom - 4; y += 4.2) hatch += `M${num(x + 0.6)} ${num(y + 3)}l3.6 -3`;
    return rect("k-wood", x - 4.5, top, 9, bottom - top)
      + `<path class="k-hatch" opacity=".75" d="${hatch}"/>`
      + rect("k-wood", x - 7, top - 1, 14, 7);
  }

  function post(x, main) {
    const width = main ? 7 : 5.5;
    const bottom = deckY(x) + 1;
    const top = deckY(x) - (main ? 42 : 38);
    let out = rect("k-wood", x - width / 2, top, width, bottom - top);
    out += `<path class="k-hatch" opacity=".6" d="M${num(x + width / 2 - 1.8)} ${num(top + 3)}V${num(bottom - 2)}"/>`;
    if (main) out += rect("k-wood", x - 6, top - 4, 12, 4.5);
    return out;
  }

  function bridgeMarkup() {
    const bay = (BRIDGE.right - BRIDGE.left) / 5;
    const bounds = [0, 1, 2, 3, 4, 5].map((j) => BRIDGE.left + j * bay);
    const inGap = (x, pad) => x > BREAK[0] - pad && x < BREAK[1] + pad;
    let out = "";
    const ties = [[492, 566, 486], [566, 636, 486], [780, 850, 486], [850, 924, 486], [492, 566, 556], [566, 636, 556], [780, 850, 556], [850, 924, 548]];
    out += ties.map(([a, b, y]) => rect("k-wood", a, y, b - a, 5)).join("");
    out += '<path class="k-brace" d="M566 491L636 556M636 491L566 556M780 491L850 556M850 491L780 556M492 491L566 556M850 491L924 548"/>';
    out += [[492, 640], [566, 640], [636, 640], [780, 640], [850, 640], [924, 578]].map(([x, bottom]) => pier(x, bottom)).join("");

    const fasciaLeft = deckBand(BRIDGE.left, BREAK[0], 0, FASCIA, { right: 6 });
    const fasciaRight = deckBand(BREAK[1], BRIDGE.right, 0, FASCIA, { left: 7 });
    out += `<path class="k-wood k-joint" d="${fasciaLeft.d}${fasciaRight.d}"/>`;
    let hatch = "";
    for (let x = BRIDGE.left + 4; x < BRIDGE.right - 2; x += 5.5) {
      if (!inGap(x, 8)) hatch += `M${num(x)} ${num(deckY(x) + 3)}l1.2 ${FASCIA - 6}`;
    }
    out += `<path class="k-hatch" opacity=".5" d="${hatch}"/>`;
    let under = "";
    for (let x = BRIDGE.left + 8; x < BRIDGE.right - 6; x += 3.2) {
      if (!inGap(x, 10)) under += `M${num(x)} ${num(deckY(x) + FASCIA + 1)}l-3 5`;
    }
    out += `<path class="k-hatch" opacity=".55" d="${under}"/>`;
    const grain = (a, b) => polyline(deckCurve(a, b, 6.5)) + polyline(deckCurve(a, b, 12));
    out += `<path class="k-hatch k-grain-line" opacity=".62" d="${grain(BRIDGE.left + 3, BREAK[0] - 8)}${grain(BREAK[1] + 9, BRIDGE.right - 3)}"/>`;

    const deckLeft = deckBand(BRIDGE.left, BREAK[0] - 2, -3.5, 0, { right: 3 });
    const deckRight = deckBand(BREAK[1] + 3, BRIDGE.right, -3.5, 0, { left: 3 });
    out += `<path class="k-deck" d="${deckLeft.d}${deckRight.d}"/>`;
    let ticks = "";
    for (let x = BRIDGE.left + 3; x < BRIDGE.right; x += 7.5) {
      if (!inGap(x, 5)) ticks += `M${num(x)} ${num(deckY(x) - 3.3)}v3`;
    }
    out += `<path class="k-hatch" opacity=".6" d="${ticks}"/>`;

    const railTopLeft = deckBand(BRIDGE.left, 788, -36, -31, { right: 4 });
    const railMidLeft = deckBand(BRIDGE.left, 791, -20, -16.5, { right: 3 });
    const railTopRight = deckBand(bounds[4], BRIDGE.right, -36, -31, {});
    const railMidRight = deckBand(bounds[4], BRIDGE.right, -20, -16.5, {});
    out += `<path class="k-wood k-joint" d="${railTopLeft.d}${railMidLeft.d}${railTopRight.d}${railMidRight.d}"/>`;

    const hingeX = bounds[4];
    const topY = deckY(hingeX) - 33.5;
    const midY = deckY(hingeX) - 18.2;
    out += `<g transform="rotate(-31 ${num(hingeX)} ${num(topY)})">${rect("k-wood", hingeX - 38, topY - 2.5, 38, 5)}<path class="k-break" d="M${num(hingeX - 38)} ${num(topY - 2.5)}l-3 2 3 1 -2 2 2 0"/></g>`;
    out += `<g transform="rotate(-52 ${num(hingeX)} ${num(midY)})">${rect("k-wood", hingeX - 30, midY - 1.75, 30, 3.5)}<path class="k-break" d="M${num(hingeX - 30)} ${num(midY - 1.75)}l-2.5 1.5 2.5 1 -2 1.5"/></g>`;

    bounds.forEach((x, j) => {
      out += post(x, true);
      if (j === 5) return;
      const mid = x + bay / 2;
      if (!inGap(mid, 4)) out += post(mid, false);
    });

    const breakEdges = [fasciaLeft.rightEdge, fasciaRight.leftEdge, railTopLeft.rightEdge, railMidLeft.rightEdge, deckLeft.rightEdge, deckRight.leftEdge];
    out += `<path class="k-break k-break-edge" d="${breakEdges.map(polyline).join("")}"/>`;
    out += '<g class="k-splinter">';
    out += '<rect x="790" y="372" width="30" height="6" transform="rotate(38 805 375)"/>';
    out += '<rect x="818" y="404" width="5.5" height="24" transform="rotate(-24 821 416)"/>';
    out += '<rect x="806" y="452" width="16" height="4" transform="rotate(12 814 454)"/>';
    out += "</g>";
    out += '<path class="k-break" d="M797 338l-3 9M812 341l2 7M801 352l-1 5"/>';
    return out;
  }

  function cordsMarkup() {
    const top = deckY(530) + FASCIA;
    return `<path class="k-cord" d="M530 ${num(top)}V478M886 ${num(top)}V478"/>`
      + `<g class="k-ink"><circle cx="530" cy="${num(top + 3)}" r="2.2"/><circle cx="886" cy="${num(top + 3)}" r="2.2"/></g>`;
  }

  function arrowMarkup(tailX, tailY, headX, headY) {
    const length = Math.hypot(headX - tailX, headY - tailY);
    const dx = (headX - tailX) / length;
    const dy = (headY - tailY) / length;
    const nx = -dy;
    const ny = dx;
    const head = [[headX, headY], [headX - dx * 12 + nx * 2.8, headY - dy * 12 + ny * 2.8], [headX - dx * 9, headY - dy * 9], [headX - dx * 12 - nx * 2.8, headY - dy * 12 - ny * 2.8]];
    let fletching = "";
    for (let k = 0; k < 4; k += 1) {
      const bx = tailX + dx * (3 + k * 3.2);
      const by = tailY + dy * (3 + k * 3.2);
      fletching += `M${num(bx)} ${num(by)}l${num(-dx * 7 + nx * 5)} ${num(-dy * 7 + ny * 5)}M${num(bx)} ${num(by)}l${num(-dx * 7 - nx * 5)} ${num(-dy * 7 - ny * 5)}`;
    }
    return `<path class="k-shaft" d="M${num(tailX)} ${num(tailY)}L${num(headX - dx * 6)} ${num(headY - dy * 6)}"/>`
      + `<path class="k-ink" d="${polyline(head)}Z"/>`
      + `<path class="k-fletch" d="${fletching}"/>`;
  }

  function dryStroke(fromX, fromY, toX, toY, width) {
    const line = [];
    const steps = Math.ceil(Math.hypot(toX - fromX, toY - fromY) / 4);
    const bow = between(-3, 3);
    for (let i = 0; i <= steps; i += 1) {
      const t = i / steps;
      line.push([fromX + (toX - fromX) * t, fromY + (toY - fromY) * t + bow * Math.sin(Math.PI * t)]);
    }
    return brushOutline(line, width, { head: 0.08, tail: 0.5 });
  }

  function shoreMarkup() {
    const strokes = [
      [884, 600, 1000, 590, 18], [930, 628, 1120, 620, 12], [1004, 486, 1120, 480, 9], [1196, 540, 1350, 532, 14],
      [1230, 610, 1356, 604, 9], [880, 708, 958, 700, 15], [888, 846, 1010, 842, 16], [1090, 652, 1180, 648, 7],
      [1240, 806, 1390, 800, 12], [1010, 760, 1150, 756, 10],
    ];
    return '<path class="k-sand" filter="url(#art-sandwash)" d="M930 300C960 420 900 560 910 700S880 860 870 900L1500 900L1500 380C1300 420 1100 400 930 300Z"/>'
      + `<path class="k-ink" opacity=".26" filter="url(#art-drybrush)" d="${strokes.map((s) => dryStroke(...s)).join("")}"/>`;
  }

  const CLOUD_LOBES = [[150, 112, 70], [330, 80, 28], [560, 118, 84], [772, 92, 46], [905, 66, 20], [1062, 118, 60], [1292, 112, 74], [1404, 36, 8]];
  function cloudEdge(x) {
    let y = 90;
    CLOUD_LOBES.forEach(([center, half, depth]) => {
      const t = (x - center) / half;
      if (Math.abs(t) < 1) y += depth * Math.pow(Math.cos((t * Math.PI) / 2), 2);
    });
    return y + 3.5 * Math.sin(x / 37) + 2.5 * Math.sin(x / 13 + 1.3);
  }

  function cloudOutline() {
    const scallops = [];
    let x = -30;
    while (x < WORLD_WIDTH + 30) {
      scallops.push([x, cloudEdge(x)]);
      const slope = (cloudEdge(x + 1) - cloudEdge(x - 1)) / 2;
      const chord = random() < 0.18 ? between(34, 46) : between(15, 28);
      x += chord / Math.sqrt(1 + slope * slope);
    }
    let d = `M-30 -12L${point(scallops[0])}`;
    for (let i = 1; i < scallops.length; i += 1) {
      const chord = Math.hypot(scallops[i][0] - scallops[i - 1][0], scallops[i][1] - scallops[i - 1][1]);
      const r = (chord / 2) * between(1.0, 1.12);
      d += `A${num(r)} ${num(r)} 0 0 0 ${point(scallops[i])}`;
    }
    return `${d}L${WORLD_WIDTH + 30} -12Z`;
  }

  const LEAF_TONES = ["k-leaf-1", "k-leaf-2", "k-leaf-3", "k-leaf-4"];
  function leafTone() {
    const pick = random();
    if (pick < 0.42) return 0;
    if (pick < 0.72) return 1;
    if (pick < 0.87) return 2;
    return 3;
  }

  function leafSquares(left, top, right, bottom) {
    const byTone = [[], [], [], []];
    let lights = "";
    let seams = "";
    for (let y = top; y < bottom;) {
      const rowHeight = between(47, 53);
      seams += `M${num(left)} ${num(y)}H${num(right)}`;
      for (let x = left - between(0, 30); x < right;) {
        const size = between(46, 54);
        const opacity = between(0.84, 1);
        byTone[leafTone()].push(`<rect x="${num(x)}" y="${num(y)}" width="${num(size + 0.6)}" height="${num(rowHeight + 0.6)}" fill-opacity="${opacity.toFixed(2)}"/>`);
        if (random() < 0.35) lights += `M${num(x + 1.5)} ${num(y + rowHeight)}V${num(y + 1.5)}H${num(x + size)}`;
        seams += `M${num(x)} ${num(y)}v${num(rowHeight)}`;
        x += size;
      }
      y += rowHeight;
    }
    const squares = byTone.map((list, tone) => `<g class="${LEAF_TONES[tone]}">${list.join("")}</g>`).join("");
    return { squares, lights, seams };
  }

  function goldMarkup() {
    const outline = cloudOutline();
    const leaf = leafSquares(-30, -12, WORLD_WIDTH + 30, 232);
    let out = `<clipPath id="art-gold-clip"><path d="${outline}"/></clipPath>`;
    out += '<g clip-path="url(#art-gold-clip)">';
    out += `<rect class="k-leaf-under" x="-30" y="-12" width="${WORLD_WIDTH + 60}" height="262"/>`;
    out += leaf.squares;
    out += `<path class="k-leaf-light" d="${leaf.lights}"/>`;
    out += `<rect x="-30" y="-12" width="${WORLD_WIDTH + 60}" height="262" filter="url(#art-leaf-mottle)"/>`;
    out += `<path class="k-leaf-seam" d="${leaf.seams}"/>`;
    out += `<path class="k-leaf-glow" d="${outline}" filter="url(#art-soft)"/>`;
    out += "</g>";
    out += `<path class="k-leaf-edge" d="${outline}"/>`;
    const dust = [[], [], [], []];
    for (let i = 0; i < 360; i += 1) {
      const x = between(-10, WORLD_WIDTH + 10);
      const drop = Math.pow(random(), 2.2) * 46;
      const r = between(0.35, 1.25) * (1 - drop / 70);
      dust[i % 4].push(`<circle cx="${num(x)}" cy="${num(cloudEdge(x) + 10 + drop)}" r="${num(r)}"/>`);
    }
    for (let i = 0; i < 34; i += 1) {
      const x = between(0, WORLD_WIDTH);
      const y = cloudEdge(x) + 14 + between(0, 40);
      const size = between(2, 5.5);
      dust[i % 4].push(`<rect class="k-flake" x="${num(x)}" y="${num(y)}" width="${num(size)}" height="${num(size * between(0.7, 1.2))}" transform="rotate(${num(between(-40, 40))} ${num(x)} ${num(y)})"/>`);
    }
    out += dust.map((list, tone) => `<g class="${LEAF_TONES[tone]}">${list.join("")}</g>`).join("");
    return out;
  }

  const RIVER = "M-30 716L380 706L452 640L460 310L700 286L960 300L938 520L912 700L886 900L-30 900Z";

  function filterMarkup() {
    return '<filter id="art-mottle" x="0" y="0" width="100%" height="100%"><feTurbulence type="fractalNoise" baseFrequency=".004 .011" numOctaves="3" seed="11"/><feColorMatrix values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 .55 -.2" result="noise"/><feFlood class="k-flood-shade"/><feComposite in2="noise" operator="in"/></filter>'
      + '<filter id="art-mottle-light" x="0" y="0" width="100%" height="100%"><feTurbulence type="fractalNoise" baseFrequency=".006 .02" numOctaves="2" seed="27"/><feColorMatrix values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 .6 -.26" result="noise"/><feFlood class="k-flood-light"/><feComposite in2="noise" operator="in"/></filter>'
      + '<filter id="art-leaf-mottle" x="0" y="0" width="100%" height="100%"><feTurbulence type="fractalNoise" baseFrequency=".014 .03" numOctaves="3" seed="21"/><feColorMatrix values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 .55 -.2" result="noise"/><feFlood class="k-flood-gold"/><feComposite in2="noise" operator="in"/></filter>'
      + '<filter id="art-soft" x="-5%" y="-5%" width="110%" height="110%"><feGaussianBlur stdDeviation="2.2"/></filter>'
      + '<filter id="art-wash" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation="7"/></filter>'
      + '<filter id="art-sandwash" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="26"/></filter>'
      + '<filter id="art-drybrush" x="-5%" y="-40%" width="110%" height="180%"><feTurbulence type="fractalNoise" baseFrequency=".03 .75" numOctaves="2" seed="5" result="noise"/><feColorMatrix in="noise" values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 -2.6 1.75" result="mask"/><feComposite in="SourceGraphic" in2="mask" operator="in"/></filter>'
      + '<filter id="art-river-blur" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="16"/></filter>'
      + `<mask id="art-river-mask" class="k-alpha-mask" maskUnits="userSpaceOnUse" x="-40" y="-40" width="${WORLD_WIDTH + 80}" height="${WORLD_HEIGHT + 80}"><path class="k-ink" d="${RIVER}" filter="url(#art-river-blur)"/></mask>`;
  }

  function silkMarkup() {
    return `<rect x="-20" y="-20" width="${WORLD_WIDTH + 40}" height="${WORLD_HEIGHT + 40}" filter="url(#art-mottle)"/>`
      + `<rect x="-20" y="-20" width="${WORLD_WIDTH + 40}" height="${WORLD_HEIGHT + 40}" filter="url(#art-mottle-light)"/>`;
  }

  function riverWashMarkup() {
    return `<path class="k-river" d="${RIVER}"/>`
      + '<g filter="url(#art-wash)"><ellipse class="k-water" cx="700" cy="520" rx="300" ry="60" opacity=".35"/><ellipse class="k-water" cx="240" cy="820" rx="280" ry="50" opacity=".4"/><ellipse class="k-water-deep" cx="660" cy="840" rx="260" ry="40" opacity=".22"/></g>';
  }

  function riverMarkup() {
    const bundles = [
      bundle(306, 420, 980, 6, 3, 230, 0.26), bundle(346, 450, 970, 9, 4, 180, 0.34), bundle(412, 440, 960, 8, 4.5, 160, 0.36),
      bundle(470, 430, 950, 8, 4, 190, 0.36), bundle(560, 430, 940, 9, 4, 170, 0.38), bundle(640, 430, 930, 8, 4, 160, 0.38),
      bundle(736, -20, 480, 7, 3.5, 180, 0.38), bundle(790, 430, 920, 7, 3.5, 200, 0.36),
    ];
    return '<g mask="url(#art-river-mask)">'
      + riverWashMarkup()
      + bundles.map(lineBundle).join("")
      + crestMarkup(crest(462, 478, 190, 40, 5.3, 2.7, -10, 20, { spacing: 3.4, weight: 0.9 }))
      + crestMarkup(crest(778, 470, 170, 36, 5.4, 2.8, -9, 18, { spacing: 3.4, flip: true, weight: 0.9 }))
      + crestMarkup(crest(812, 452, 150, 34, 5.1, 2.6, -8, 16, { spacing: 3.4, weight: 0.85 }))
      + "</g>";
  }

  function frontMarkup() {
    return '<g mask="url(#art-river-mask)">'
      + crestMarkup(crest(-70, 884, 270, 50, 5.5, 2.8, -14, 26, { deep: true }))
      + crestMarkup(crest(140, 878, 250, 50, 5.6, 2.9, -14, 24, { deep: true }))
      + crestMarkup(crest(600, 722, 210, 44, 5.5, 2.8, -12, 22, {}))
      + crestMarkup(crest(944, 770, 210, 44, 5.5, 2.8, -12, 22, { flip: true }))
      + crestMarkup(crest(452, 852, 440, 80, 5.7, 3.0, -22, 42, { startTurn: -0.72, deep: true, weight: 1.1 }))
      + "</g>"
      + shoreMarkup();
  }

  function bridgeLayerMarkup() {
    return bridgeMarkup()
      + cordsMarkup()
      + `<g class="k-arrows">${arrowMarkup(938, 200, 846, 232)}${arrowMarkup(930, 222, 842, 256)}</g>`;
  }

  function buildArt() {
    random = seededRandom(ART_SEED);
    crestCount = 0;
    const layers = {
      silk: silkMarkup(),
      river: riverMarkup(),
      bridge: bridgeLayerMarkup(),
      front: frontMarkup(),
      gold: goldMarkup(),
    };
    return filterMarkup()
      + `<g id="art-silk">${layers.silk}</g>`
      + `<g id="art-river">${layers.river}</g>`
      + `<g id="art-front">${layers.front}</g>`
      + `<g id="art-bridge">${layers.bridge}</g>`
      + `<g id="art-gold">${layers.gold}</g>`
      + '<g id="art"><use href="#art-silk"/><use href="#art-river"/><use href="#art-front"/><use href="#art-bridge"/><use href="#art-gold"/></g>';
  }

  function flakesMarkup(seed, width, height, count, corner) {
    const roll = seededRandom(seed);
    const fromRight = corner === "top-right";
    let out = "";
    for (let i = 0; i < count; i += 1) {
      const t = Math.pow(roll(), 1.7);
      const x = fromRight ? width - t * width * roll() - 2 : t * width * roll() + 2;
      const y = fromRight ? t * height * roll() + 2 : height - t * height * roll() - 2;
      const tone = LEAF_TONES[i % 4];
      if (roll() < 0.16) {
        out += `<rect class="${tone}" x="${num(x)}" y="${num(y)}" width="${num(8 + roll() * 10)}" height=".9" transform="rotate(${num(roll() * 180)} ${num(x)} ${num(y)})"/>`;
        continue;
      }
      const size = 1 + Math.pow(roll(), 3) * 9;
      out += `<rect class="${tone} k-flake" x="${num(x)}" y="${num(y)}" width="${num(size)}" height="${num(size * (0.75 + roll() * 0.5))}" transform="rotate(${num(roll() * 90)} ${num(x)} ${num(y)})"/>`;
    }
    return out;
  }

  function mountFlakes() {
    const corners = { "top-right": [5, 150, 96, 46], "bottom-left": [9, 170, 90, 40] };
    document.querySelectorAll("[data-flakes]").forEach((svg) => {
      const spec = corners[svg.getAttribute("data-flakes")];
      if (!spec) return;
      const [seed, width, height, count] = spec;
      svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
      svg.innerHTML = flakesMarkup(seed, width, height, count, svg.getAttribute("data-flakes"));
    });
  }

  function mountArt() {
    const defs = document.getElementById("screen-art");
    if (!defs) return;
    defs.innerHTML = buildArt();
    mountFlakes();
    document.documentElement.classList.add("screen-art-ready");
  }

  const COPY_RESET_MS = 1800;
  const COPY_DONE_STATUS = "Copied to the clipboard.";
  const COPY_BLOCKED_STATUS = "Copying is blocked here. The command is selected; press Ctrl+C or Cmd+C.";

  function legacyCopy(text) {
    const returnFocus = document.activeElement;
    const area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.position = "fixed";
    area.style.left = "0";
    area.style.top = "0";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    let copied = false;
    try {
      copied = document.execCommand("copy");
    } catch {
      copied = false;
    }
    area.remove();
    if (returnFocus instanceof HTMLElement) returnFocus.focus({ preventScroll: true });
    return copied;
  }

  function copyText(text) {
    try {
      if (navigator.clipboard && window.isSecureContext) {
        return navigator.clipboard.writeText(text).then(() => true, () => legacyCopy(text));
      }
    } catch {
      return Promise.resolve(legacyCopy(text));
    }
    return Promise.resolve(legacyCopy(text));
  }

  function selectCode(button) {
    const code = button.closest("[data-copy-block]")?.querySelector("code");
    if (!code) return;
    const range = document.createRange();
    range.selectNodeContents(code);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
  }

  function wireCopyButton(button, status) {
    const label = button.querySelector("[data-copy-label]");
    const icon = button.querySelector("use");
    let resetTimer = 0;
    const show = (labelText, iconHref, statusText, done) => {
      if (label) label.textContent = labelText;
      if (icon) icon.setAttribute("href", iconHref);
      button.classList.toggle("is-done", done);
      if (status) status.textContent = statusText;
    };
    button.addEventListener("click", () => {
      copyText(button.getAttribute("data-copy") || "").then((copied) => {
        if (copied) {
          show("Copied", "#icon-done", COPY_DONE_STATUS, true);
        } else {
          selectCode(button);
          show("Selected", "#icon-copy", COPY_BLOCKED_STATUS, false);
        }
        window.clearTimeout(resetTimer);
        resetTimer = window.setTimeout(() => show("Copy", "#icon-copy", "", false), COPY_RESET_MS);
      });
    });
  }

  function wireCopyButtons() {
    const status = document.querySelector("[data-copy-status]");
    document.querySelectorAll("button[data-copy]").forEach((button) => wireCopyButton(button, status));
  }

  mountArt();
  wireCopyButtons();
})();
