(() => {
  "use strict";

  const SVG_NS = "http://www.w3.org/2000/svg";
  const TAU = Math.PI * 2;
  const SPIRAL_DECAY = Math.log(1 / 0.42) / TAU;
  const DEFAULT_TRIED = 134;
  const MOST_CRESTS = 420;
  const STACK_BELOW = 900;
  const SWEEP_MS = 1000;
  const LEADER_MS = 320;
  const ENGINE_WAIT_MS = 700;

  const GOLD_WIDE = {
    id: "gold-top",
    seed: 31,
    contour: [[0, 98], [0.07, 106], [0.15, 96], [0.24, 86], [0.33, 80], [0.42, 92], [0.5, 116], [0.58, 146], [0.65, 128], [0.72, 98], [0.8, 112], [0.87, 148], [0.93, 164], [1, 150]],
    scallop: 22,
    leaf: 52,
    seamLift: 34,
    seamDash: "160 60 90 400",
  };
  const GOLD_NARROW = {
    id: "gold-top",
    seed: 31,
    contour: [[0, 54], [0.18, 62], [0.38, 56], [0.6, 66], [0.8, 72], [1, 62]],
    scallop: 13,
    leaf: 34,
    seamLift: 18,
    seamDash: "0 9999",
  };
  const GOLD_MID = {
    id: "gold-top",
    seed: 31,
    contour: [[0, 90], [0.2, 98], [0.4, 88], [0.6, 104], [0.8, 116], [1, 100]],
    scallop: 18,
    leaf: 44,
    seamLift: 26,
    seamDash: "120 60 70 300",
  };
  const GOLD_FOOT_WIDE = {
    id: "gold-foot",
    seed: 58,
    contour: [[0, 72], [0.1, 60], [0.22, 66], [0.34, 88], [0.45, 74], [0.56, 58], [0.68, 70], [0.8, 92], [0.9, 78], [1, 66]],
    scallop: 20,
    leaf: 46,
    seamLift: 26,
    seamDash: "120 70 60 300",
  };
  const GOLD_FOOT_NARROW = {
    id: "gold-foot",
    seed: 58,
    contour: [[0, 40], [0.25, 34], [0.5, 46], [0.75, 38], [1, 48]],
    scallop: 12,
    leaf: 30,
    seamLift: 14,
    seamDash: "0 9999",
  };

  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  const root = document.documentElement;

  const hero = document.querySelector("[data-sea-hero]");
  if (!hero) return;
  const layers = {
    sea: hero.querySelector(".layer-sea"),
    bridge: hero.querySelector(".layer-bridge"),
    front: hero.querySelector(".layer-front"),
  };
  const heroGold = hero.querySelector(".gold");
  const heroTitle = hero.querySelector(".hero-title");
  const heroLede = hero.querySelector(".hero-lede");
  const heroActions = hero.querySelector(".hero-actions");
  const signatureText = hero.querySelector(".signature-text");
  const signatureSeals = hero.querySelector(".signature-seals");
  const note = hero.querySelector("[data-sea-note]");
  const room = hero.querySelector("[data-sea-room]");
  const countEl = hero.querySelector("[data-sea-count]");
  const footGold = document.querySelector(".foot-gold .gold");
  const calmSvg = document.querySelector(".calm-band .calm");
  const stripHost = document.querySelector("[data-sea-strip]");

  const heroState = { tried: DEFAULT_TRIED, raf: 0, timers: [], scene: null, started: false };

  function rng(seed) {
    let a = seed >>> 0;
    return () => {
      a = (a + 0x6d2b79f5) >>> 0;
      let t = a;
      t = Math.imul(t ^ (t >>> 15), t | 1);
      t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  function node(name, attrs, parent) {
    const el = document.createElementNS(SVG_NS, name);
    for (const key of Object.keys(attrs)) el.setAttribute(key, attrs[key]);
    if (parent) parent.appendChild(el);
    return el;
  }

  const fixed = (value) => value.toFixed(1);
  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));
  const polyline = (points, close) => "M" + points.map((p) => fixed(p[0]) + " " + fixed(p[1])).join("L") + (close ? "Z" : "");

  function cubicAt(p0, p1, p2, p3, t) {
    const u = 1 - t;
    const a = u * u * u;
    const b = 3 * u * u * t;
    const c = 3 * u * t * t;
    const d = t * t * t;
    return [a * p0[0] + b * p1[0] + c * p2[0] + d * p3[0], a * p0[1] + b * p1[1] + c * p2[1] + d * p3[1]];
  }

  function brush(points, widest, thinnest) {
    const count = points.length;
    const run = [0];
    for (let i = 1; i < count; i += 1) run.push(run[i - 1] + Math.hypot(points[i][0] - points[i - 1][0], points[i][1] - points[i - 1][1]));
    const total = run[count - 1] || 1;
    const left = [];
    const right = [];
    for (let i = 0; i < count; i += 1) {
      const before = points[Math.max(0, i - 1)];
      const after = points[Math.min(count - 1, i + 1)];
      let dx = after[0] - before[0];
      let dy = after[1] - before[1];
      const length = Math.hypot(dx, dy) || 1;
      dx /= length;
      dy /= length;
      const along = run[i] / total;
      const half = (thinnest + (widest - thinnest) * Math.pow(Math.sin(Math.PI * Math.min(1, along * 1.08)), 0.65)) / 2;
      left.push([points[i][0] - dy * half, points[i][1] + dx * half]);
      right.push([points[i][0] + dy * half, points[i][1] - dx * half]);
    }
    return polyline(left.concat(right.reverse()), true);
  }

  function crestShape(radius, seed, lineCount, weight) {
    const rand = rng(seed);
    const lines = lineCount || clamp(Math.round(radius / 6) + 1, 3, 8);
    const outer = clamp(radius * 0.05, 0.95, 2.1) * weight;
    const inner = clamp(radius * 0.032, 0.62, 1.3) * weight;
    let ink = "";
    let body = "";
    for (let k = 0; k < lines; k += 1) {
      const f = lines > 1 ? k / (lines - 1) : 0;
      const rk = radius * (1 - 0.5 * f);
      const turns = 1.04 - 0.5 * f + (rand() - 0.5) * 0.08;
      const reach = radius * (1.9 + 1.1 * rand()) * (1 - 0.36 * f);
      const drop = radius * (0.5 + 0.35 * rand());
      const p0 = [-reach, -rk + drop];
      const p1 = [-reach * 0.62, -rk + drop * 1.02];
      const p2 = [-reach * 0.3, -rk - radius * 0.07];
      const p3 = [0, -rk];
      const tail = [];
      const tailSteps = Math.max(5, Math.round(reach / 3.2));
      for (let i = 0; i < tailSteps; i += 1) tail.push(cubicAt(p0, p1, p2, p3, i / tailSteps));
      const spiral = [];
      const steps = Math.max(16, Math.round(turns * 22 + rk * 0.8));
      for (let i = 0; i <= steps; i += 1) {
        const angle = (turns * TAU * i) / steps;
        const r = rk * Math.exp(-SPIRAL_DECAY * angle);
        spiral.push([r * Math.cos(angle - Math.PI / 2), r * Math.sin(angle - Math.PI / 2), angle]);
      }
      ink += brush(tail.concat(spiral), k === 0 ? outer : inner, 0.12);
      if (k === 0) body = crestBody(tail, spiral, radius, reach, rk, drop);
    }
    return { ink, body };
  }

  function crestBody(tail, spiral, radius, reach, rk, drop) {
    const half = spiral.filter((p) => p[2] <= Math.PI * 1.02);
    const last = half[half.length - 1];
    const from = [last[0], last[1]];
    const to = [-reach, -rk + drop];
    const control = [-reach * 0.45, last[1] + radius * 0.42];
    const back = [];
    for (let i = 1; i < 12; i += 1) {
      const t = i / 12;
      const u = 1 - t;
      back.push([u * u * from[0] + 2 * u * t * control[0] + t * t * to[0], u * u * from[1] + 2 * u * t * control[1] + t * t * to[1]]);
    }
    return polyline(tail.concat(half, back), true);
  }

  function drawCrest(parent, crest) {
    const shape = crestShape(crest.r, crest.seed, crest.lines, crest.weight || 1);
    const place = node("g", { transform: `translate(${fixed(crest.x)} ${fixed(crest.y)}) scale(${crest.dir} 1)` }, parent);
    const group = node("g", { class: "crest" }, place);
    node("path", { class: "crest-body", d: shape.body }, group);
    node("path", { class: "crest-wash", d: shape.body }, group);
    node("circle", { class: "crest-eye", cx: fixed(crest.r * 0.05), cy: fixed(crest.r * 0.05), r: fixed(crest.r * 0.52) }, group);
    node("path", { class: "crest-ink", d: shape.ink }, group);
    crest.el = group;
    return group;
  }

  function smoothContour(width, points) {
    const scaled = points.map((p) => [p[0] * width, p[1]]);
    const out = [];
    for (let i = 0; i < scaled.length - 1; i += 1) {
      const p0 = scaled[Math.max(0, i - 1)];
      const p1 = scaled[i];
      const p2 = scaled[i + 1];
      const p3 = scaled[Math.min(scaled.length - 1, i + 2)];
      for (let s = 0; s < 1; s += 0.05) {
        const s2 = s * s;
        const s3 = s2 * s;
        const spline = (a, b, c, d) => 0.5 * (2 * b + (-a + c) * s + (2 * a - 5 * b + 4 * c - d) * s2 + (-a + 3 * b - 3 * c + d) * s3);
        out.push([spline(p0[0], p1[0], p2[0], p3[0]), spline(p0[1], p1[1], p2[1], p3[1])]);
      }
    }
    out.push(scaled[scaled.length - 1]);
    return out;
  }

  function scallops(contour, width, step, rand) {
    const marks = [contour[0]];
    let walked = 0;
    let next = step * (0.75 + 0.5 * rand());
    for (let i = 1; i < contour.length; i += 1) {
      walked += Math.hypot(contour[i][0] - contour[i - 1][0], contour[i][1] - contour[i - 1][1]);
      if (walked < next) continue;
      marks.push(contour[i]);
      walked = 0;
      next = step * (0.75 + 0.5 * rand());
    }
    marks.push(contour[contour.length - 1]);
    let edge = `M${fixed(marks[0][0])} ${fixed(marks[0][1])}`;
    for (let i = 1; i < marks.length; i += 1) {
      const a = marks[i - 1];
      const b = marks[i];
      const r = Math.hypot(b[0] - a[0], b[1] - a[1]) * (0.56 + 0.1 * rand());
      edge += `A${fixed(r)} ${fixed(r)} 0 0 0 ${fixed(b[0])} ${fixed(b[1])}`;
    }
    const fill = `M0 0L0 ${fixed(marks[0][1])}` + edge.replace(/^M[^A]*/, "") + `L${width} 0Z`;
    return { fill, edge };
  }

  function drawGold(svg, width, plan) {
    if (!svg || width <= 0) return;
    svg.textContent = "";
    const rand = rng(plan.seed);
    const contour = smoothContour(width, plan.contour);
    const depth = Math.ceil(Math.max(...contour.map((p) => p[1])) + 24);
    svg.setAttribute("viewBox", `0 0 ${width} ${depth}`);
    svg.style.height = depth + "px";
    const { fill, edge } = scallops(contour, width, plan.scallop, rand);
    const clipId = plan.id + "-clip";
    const clip = node("clipPath", { id: clipId }, node("defs", {}, svg));
    node("path", { d: fill }, clip);
    const leaves = node("g", { "clip-path": `url(#${clipId})` }, svg);
    const size = plan.leaf;
    const tones = [1, 2, 3, 4, 1, 2, 1, 3];
    for (let y = -size * 0.3; y < depth; y += size) {
      const shift = -rand() * size;
      for (let x = shift; x < width + size; x += size) {
        const jx = (rand() - 0.5) * 2.4;
        const jy = (rand() - 0.5) * 2.4;
        const tone = tones[(rand() * tones.length) | 0];
        node("rect", { class: `leaf leaf-${tone}`, x: fixed(x + jx), y: fixed(y + jy), width: fixed(size + 1.5), height: fixed(size + 1.5) }, leaves);
      }
    }
    node("rect", { class: "leaf-streak", width, height: depth, filter: "url(#leaf-streak)" }, leaves);
    node("rect", { class: "leaf-shine", width, height: depth, filter: "url(#leaf-shine)" }, leaves);
    const seam = scallops(contour.map((p) => [p[0], p[1] - plan.seamLift]), width, plan.scallop * 0.8, rand).edge;
    node("path", { class: "leaf-seam", d: seam, "stroke-dasharray": plan.seamDash }, leaves);
    node("path", { class: "leaf-edge", d: edge }, svg);
  }

  function drawBridge(svg, plan) {
    const s = plan.s;
    const arch = plan.rise / (plan.half * plan.half);
    const deck = (x) => plan.yPeak + arch * (x - plan.xm) * (x - plan.xm);
    const left = plan.xm - plan.half;
    const right = plan.xm + plan.half;
    const gapLeft = plan.gap - 20 * s;
    const gapRight = plan.gap + 20 * s;
    const rand = rng(77);
    const group = node("g", { "stroke-linejoin": "round", "stroke-linecap": "round" }, svg);
    const curve = (x0, x1, offset) => {
      const points = [];
      const count = Math.max(2, Math.ceil((x1 - x0) / 6));
      for (let i = 0; i <= count; i += 1) {
        const x = x0 + ((x1 - x0) * i) / count;
        points.push([x, deck(x) + offset]);
      }
      return points;
    };
    const splinter = (x, top, bottom, side) => {
      const height = bottom - top;
      const teeth = Math.max(2, Math.round(height / (3.2 * s)));
      const reach = Math.min(6 * s, height * 0.6);
      const points = [];
      for (let i = 0; i <= teeth; i += 1) {
        const t = i / teeth;
        const bite = (i % 2 ? 0.9 : -0.3) * reach * (0.5 + rand());
        points.push([x + (bite + (t - 0.5) * height * 0.45) * side, top + height * t]);
      }
      return points;
    };
    const member = (top, bottom, grain) => {
      for (const [x0, x1, side] of [[left, gapLeft, 1], [gapRight, right, -1]]) {
        const upper = curve(x0, x1, top * s);
        const lower = curve(x0, x1, bottom * s).reverse();
        const points = side > 0
          ? upper.concat(splinter(x1, deck(x1) + top * s, deck(x1) + bottom * s, 1), lower)
          : upper.concat(lower, splinter(x0, deck(x0) + top * s, deck(x0) + bottom * s, -1).reverse());
        node("path", { class: "bridge-wood", d: polyline(points, true), "stroke-width": 1.1 }, group);
        for (const offset of grain) {
          const dash = [46, 7, 24, 5, 70, 9].map((v) => fixed(v * s)).join(" ");
          node("path", { class: "bridge-hatch", d: polyline(curve(x0 + (side < 0 ? 8 * s : 0), x1 - (side > 0 ? 8 * s : 0), offset * s)), "stroke-width": 0.7, "stroke-dasharray": dash }, group);
        }
      }
    };
    for (const px of plan.piers) {
      const top = deck(px) + 36 * s;
      const w = 17 * s;
      node("path", { class: "bridge-wood", d: polyline([[px - w / 2, top], [px + w / 2, top], [px + w / 2, plan.bottom], [px - w / 2, plan.bottom]], true), "stroke-width": 1.1 }, group);
      let hatch = "";
      for (let hx = px + w * 0.1; hx < px + w / 2 - 1; hx += 3 * s) hatch += `M${fixed(hx)} ${fixed(top + 3)}L${fixed(hx)} ${fixed(plan.bottom)}`;
      node("path", { class: "bridge-hatch", d: hatch, "stroke-width": 0.6 }, group);
    }
    for (let i = 0; i < plan.piers.length - 1; i += 1) {
      const a = plan.piers[i];
      const b = plan.piers[i + 1];
      if (plan.gap > a && plan.gap < b) continue;
      const ya = deck(a) + 36 * s;
      const yb = deck(b) + 36 * s;
      node("path", { class: "bridge-line", d: `M${fixed(a + 8 * s)} ${fixed(ya + 4)}L${fixed(b - 8 * s)} ${fixed(yb + 70 * s)}M${fixed(b - 8 * s)} ${fixed(yb + 4)}L${fixed(a + 8 * s)} ${fixed(ya + 70 * s)}`, "stroke-width": 0.9 }, group);
    }
    for (let x = left + 28 * s; x < right - 10 * s; x += 60 * s) {
      if (x > gapLeft - 14 * s && x < gapRight + 14 * s) continue;
      const top = deck(x) - 52 * s;
      const bottom = deck(x) - 3 * s;
      const w = 7.5 * s;
      node("path", { class: "bridge-wood", d: polyline([[x - w / 2, top], [x + w / 2, top], [x + w / 2, bottom], [x - w / 2, bottom]], true), "stroke-width": 1 }, group);
      node("path", { class: "bridge-hatch", d: `M${fixed(x + w * 0.15)} ${fixed(top + 3)}L${fixed(x + w * 0.15)} ${fixed(bottom - 2)}`, "stroke-width": 0.6 }, group);
      node("path", { class: "bridge-wood", d: `M${fixed(x - w / 2 - 1)} ${fixed(top)}C${fixed(x - w / 2 - 1)} ${fixed(top - 6 * s)} ${fixed(x - 1)} ${fixed(top - 8 * s)} ${fixed(x)} ${fixed(top - 11 * s)}C${fixed(x + 1)} ${fixed(top - 8 * s)} ${fixed(x + w / 2 + 1)} ${fixed(top - 6 * s)} ${fixed(x + w / 2 + 1)} ${fixed(top)}Z`, "stroke-width": 0.9 }, group);
    }
    member(-47, -41, []);
    member(-27, -23.5, []);
    member(-3, 5, []);
    member(5, 19, [10, 14.5]);
    member(19, 23, []);
    member(23, 36, [27]);
    let ticks = "";
    for (let x = left + 4 * s; x < right; x += 7 * s) {
      if (x > gapLeft - 3 * s && x < gapRight + 3 * s) continue;
      ticks += `M${fixed(x)} ${fixed(deck(x) - 2.5 * s)}L${fixed(x + 0.6)} ${fixed(deck(x) + 4.5 * s)}`;
    }
    node("path", { class: "bridge-hatch", d: ticks, "stroke-width": 0.7 }, group);
    let under = "";
    for (let x = left + 2 * s; x < right; x += 4.5 * s) {
      if (x > gapLeft - 4 * s && x < gapRight + 4 * s) continue;
      under += `M${fixed(x)} ${fixed(deck(x) + 35 * s)}L${fixed(x + 5 * s)} ${fixed(deck(x) + 29 * s)}`;
    }
    node("path", { class: "bridge-hatch", d: under, "stroke-width": 0.6 }, group);
    const plank = (hx, hy, angle, length, thick) => {
      const piece = node("g", { transform: `rotate(${angle} ${fixed(hx)} ${fixed(hy)})` }, group);
      const t2 = thick / 2;
      node("path", { class: "bridge-wood", d: polyline([[hx, hy - t2], [hx + length * 0.88, hy - t2], [hx + length * 0.97, hy - t2 * 0.3], [hx + length * 0.9, hy + t2 * 0.05], [hx + length, hy + t2 * 0.45], [hx + length * 0.84, hy + t2], [hx, hy + t2]], true), "stroke-width": 1 }, piece);
      node("path", { class: "bridge-hatch", d: `M${fixed(hx + 3 * s)} ${fixed(hy - t2 * 0.3)}L${fixed(hx + length * 0.8)} ${fixed(hy - t2 * 0.25)}M${fixed(hx + 6 * s)} ${fixed(hy + t2 * 0.4)}L${fixed(hx + length * 0.7)} ${fixed(hy + t2 * 0.45)}`, "stroke-width": 0.6 }, piece);
    };
    plank(gapLeft + 1 * s, deck(gapLeft) + 2 * s, 66, 46 * s, 8 * s);
    plank(gapRight - 1 * s, deck(gapRight) + 12 * s, 122, 20 * s, 7 * s);
    return deck;
  }

  function calmStroke(parent, y, x0, x1, phase, widest) {
    const points = [];
    for (let x = x0; x < x1; x += 8) points.push([x, y + Math.sin(x / 46 + phase) * 2.2 + Math.sin(x / 13) * 0.5]);
    if (points.length < 3) return;
    node("path", { class: "calm-line", d: brush(points, widest, 0.1) }, parent);
  }

  function drawHeroCalm(parent, plan) {
    const calm = plan.calm;
    if (!calm || calm.count <= 0) return;
    const rand = rng(12);
    for (let i = 0; i < calm.count; i += 1) {
      const y = calm.y0 + (calm.y1 - calm.y0) * (i / calm.count) + (rand() - 0.5) * 8;
      const length = calm.len * (0.5 + 0.8 * rand());
      const x0 = calm.x0 + rand() * Math.max(0, plan.W - calm.x0 - length * 0.4);
      const x1 = Math.min(plan.W + 10, x0 + length);
      const box = { x0, x1, y0: y - 3, y1: y + 3 };
      if (plan.keep.some((k) => overlaps(box, k))) continue;
      calmStroke(parent, y, x0, x1, i, 0.9);
    }
  }

  function crestBox(crest) {
    const tail = crest.r * 2.7;
    const x0 = crest.dir > 0 ? crest.x - tail : crest.x - crest.r * 1.05;
    const x1 = crest.dir > 0 ? crest.x + crest.r * 1.05 : crest.x + tail;
    return { x0, x1, y0: crest.y - crest.r * 1.05, y1: crest.y + crest.r * 0.95 };
  }

  function gapTo(crest, keep) {
    const dx = Math.max(keep.x - crest.x, 0, crest.x - (keep.x + keep.w));
    const dy = Math.max(keep.y - crest.y, 0, crest.y - (keep.y + keep.h));
    return Math.hypot(dx, dy);
  }

  function overlaps(box, keep) {
    return box.x1 > keep.x && box.x0 < keep.x + keep.w && box.y1 > keep.y && box.y0 < keep.y + keep.h;
  }

  function buildField(plan, breaker, scale) {
    const rand = rng(plan.seed);
    const far = plan.rFar * scale;
    const near = plan.rNear * scale;
    const crests = [];
    let y = plan.yTop + far * 1.2;
    let row = 0;
    while (y < plan.yBottom + near * 0.9) {
      const depth = clamp((y - plan.yTop) / (plan.yBottom - plan.yTop), 0, 1);
      const base = far + (near - far) * Math.pow(depth, 1.2);
      let x = -base * 2.2 + rand() * base * 2.4;
      while (x < plan.W + base * 2.6) {
        const swell = 0.2 * Math.sin(x / 150 + row * 0.8) * Math.cos(y / 70 + x / 400);
        const surge = depth > 0.4 && rand() < 0.07 ? plan.surge : 1;
        const crest = { x, y: y + (rand() - 0.5) * base * 0.5, r: base * (0.8 + 0.4 * rand() + swell) * surge, dir: rand() < plan.leftBias ? -1 : 1, seed: (rand() * 1e9) | 0 };
        const nearest = plan.keep.length ? Math.min(...plan.keep.map((k) => gapTo(crest, k))) : Infinity;
        if (nearest < plan.falloff) crest.r *= 0.5 + (0.5 * nearest) / plan.falloff;
        if (crest.r < far * 0.55) {
          x += base * 1.4;
          continue;
        }
        if (fitsField(plan, crest, breaker)) crests.push(crest);
        x += base * (2.25 + 0.8 * rand()) * (surge > 1 ? 1.4 : 1);
      }
      y += base * (0.94 + 0.22 * rand());
      row += 1;
    }
    return crests;
  }

  function fitsField(plan, crest, breaker) {
    const box = crestBox(crest);
    if (box.y0 <= plan.surface(crest.x)) return false;
    if (crest.y - crest.r * 0.2 > plan.yBottom) return false;
    if (crest.x < crest.r * 0.4 || crest.x > plan.W - crest.r * 0.4) return false;
    if (Math.hypot(crest.x - breaker.x, crest.y - breaker.y) < breaker.r * 2.1) return false;
    return !plan.keep.some((k) => overlaps(box, k));
  }

  function fieldOfSize(plan, breaker, wanted) {
    let low = 0.3;
    let high = 4;
    let best = null;
    for (let i = 0; i < 18; i += 1) {
      const mid = (low + high) / 2;
      const field = buildField(plan, breaker, mid);
      if (field.length >= wanted) {
        best = field;
        low = mid;
      } else {
        high = mid;
      }
    }
    const field = best || buildField(plan, breaker, 0.3);
    const farthest = field.slice().sort((a, b) => distance(b, breaker) - distance(a, breaker));
    const dropped = new Set(farthest.slice(0, Math.max(0, field.length - wanted)));
    return field.filter((crest) => !dropped.has(crest));
  }

  function distance(a, b) {
    return Math.hypot(a.x - b.x, a.y - b.y);
  }

  function inkOrder(crests, breaker) {
    const rand = rng(5);
    for (const crest of crests) crest.key = distance(crest, breaker) + (rand() - 0.5) * 90;
    return crests.slice().sort((a, b) => b.key - a.key);
  }

  function heroRect(rect, pad) {
    const box = hero.getBoundingClientRect();
    return { x: rect.left - box.left - pad, y: rect.top - box.top - pad, w: rect.width + pad * 2, h: rect.height + pad * 2 };
  }

  function relRect(el, pad) {
    return heroRect(el.getBoundingClientRect(), pad);
  }

  function lineRects(el, pad) {
    const range = document.createRange();
    range.selectNodeContents(el);
    return [...range.getClientRects()].filter((r) => r.width > 2).map((r) => heroRect(r, pad));
  }

  function planWide(W, H) {
    const k = clamp(Math.min(W / 1440, H / 900), 0.68, 1.15);
    const actions = relRect(heroActions, 0);
    const titleRight = Math.max(...lineRects(heroTitle, 0).map((r) => r.x + r.w), 0);
    const below = actions.y + actions.h + 30;
    const lift = clamp(Math.min(k, (H - below) / 212), Math.min(0.7, k), k);
    const yPeak = Math.max(H - 168 * lift, below + 52 * lift);
    const yTop = Math.max(290 * k, H * 0.37);
    return {
      W,
      H,
      stacked: false,
      seed: 1517,
      surge: 1.25,
      yTop,
      yBottom: H,
      rFar: 13,
      rNear: 27,
      leftBias: 0.8,
      surface: (x) => yTop + 44 * (1 - x / W) - 26 * (x / W) + 20 * Math.sin(x / 190 + 0.6) + 7 * Math.sin(x / 53 + 1),
      bridge: { xm: 400 * k, half: 440 * k, yPeak, rise: 250 * lift, s: lift, gap: 584 * k, piers: [72, 276, 478, 742].map((v) => v * k), bottom: H + 4 },
      breakWeight: 1.35,
      notePlace: (B, noteBox) => ({ left: Math.min(B.x + 136 * k, W - noteBox.w - 96), top: Math.max(below - 70, B.y - 250 * k) }),
      keepPad: 26,
      falloff: 120,
      calm: { count: 16, y0: yTop - 84 * k, y1: yTop - 4, x0: titleRight + 56, len: 460 * k },
      frontFrom: H - 56 * k,
      gold: GOLD_WIDE,
      clip: null,
    };
  }

  function planStacked(W) {
    const band = relRect(room, 0);
    const yTop = band.y;
    const yBottom = band.y + band.h;
    const u = clamp(W / 390, 0.82, 2);
    const s = Math.min(0.48 * u, 0.86);
    return {
      W,
      H: hero.clientHeight,
      stacked: true,
      seed: 909,
      surge: 1.4,
      yTop,
      yBottom,
      rFar: 8,
      rNear: 17,
      leftBias: 0.82,
      surface: (x) => yTop + 8 + Math.sin(x / 50) * 4,
      bridge: { xm: 56 * u, half: 310 * u, yPeak: yTop + 62 * Math.min(u, 1.4), rise: yBottom - yTop + 10, s, gap: 168 * u, piers: [-34, 74, 262, 336].map((v) => v * u), bottom: yBottom + 4 },
      breakWeight: 1.6,
      notePlace: (B, noteBox) => ({ left: clamp(B.x + 30 * u, 16, W - noteBox.w - 16), top: yTop + 8 }),
      keepPad: 10,
      falloff: 36,
      calm: null,
      frontFrom: yBottom - 18,
      gold: goldPlanFor(W),
      clip: { y: yTop - 6, h: yBottom - yTop + 6 },
    };
  }

  function planHero() {
    const W = hero.clientWidth;
    return W < STACK_BELOW ? planStacked(W) : planWide(W, hero.clientHeight);
  }

  function goldPlanFor(width) {
    if (width < 760) return GOLD_NARROW;
    return width < STACK_BELOW ? GOLD_MID : GOLD_WIDE;
  }

  function breakerFor(plan) {
    const bridge = plan.bridge;
    const arch = bridge.rise / (bridge.half * bridge.half);
    const deckAt = (x) => bridge.yPeak + arch * (x - bridge.xm) * (x - bridge.xm);
    const r = Math.max(21, 40 * bridge.s);
    const y = Math.min(deckAt(bridge.gap) + 40 * bridge.s + r * 0.85, plan.yBottom - r * 0.98);
    return { x: bridge.gap + 8 * bridge.s, y, r, dir: -1, seed: 4242, lines: 5, weight: plan.breakWeight };
  }

  function placeNote(plan, breaker) {
    note.style.left = "0px";
    note.style.top = "0px";
    const box = { w: note.offsetWidth, h: note.offsetHeight };
    const at = plan.notePlace(breaker, box);
    note.style.left = Math.round(at.left) + "px";
    note.style.top = Math.round(at.top) + "px";
    return at;
  }

  function keepOuts(plan) {
    const pad = plan.keepPad;
    const keep = [relRect(note, pad * 0.7)];
    if (plan.stacked) return keep;
    const lines = [...lineRects(heroTitle, pad + 8), ...lineRects(heroLede, pad * 0.8)];
    for (const button of heroActions.children) lines.push(relRect(button, pad));
    for (const r of lines) keep.push({ x: 0, y: r.y, w: r.x + r.w, h: r.h });
    keep.push(relRect(signatureText, 14));
    keep.push(relRect(signatureSeals, 12));
    return keep;
  }

  function clipHolders(plan) {
    const holders = {};
    for (const key of Object.keys(layers)) {
      const svg = layers[key];
      const attrs = {};
      if (plan.clip) {
        const clip = node("clipPath", { id: `sea-band-${key}` }, node("defs", {}, svg));
        node("rect", { x: 0, y: fixed(plan.clip.y), width: plan.W, height: fixed(plan.clip.h) }, clip);
        attrs["clip-path"] = `url(#sea-band-${key})`;
      }
      holders[key] = node("g", attrs, svg);
    }
    return holders;
  }

  function stopHeroMotion() {
    cancelAnimationFrame(heroState.raf);
    heroState.raf = 0;
    for (const timer of heroState.timers) clearTimeout(timer);
    heroState.timers = [];
  }

  function renderHero(animate) {
    stopHeroMotion();
    const plan = planHero();
    drawGold(heroGold, plan.W, plan.gold);
    for (const svg of Object.values(layers)) {
      svg.textContent = "";
      svg.setAttribute("viewBox", `0 0 ${plan.W} ${plan.H}`);
    }
    const breaker = breakerFor(plan);
    placeNote(plan, breaker);
    plan.keep = keepOuts(plan);
    const wanted = Math.max(0, heroState.tried - 1);
    const crests = fieldOfSize(plan, breaker, wanted);
    const order = inkOrder(crests, breaker);
    const holders = clipHolders(plan);
    drawHeroCalm(holders.sea, plan);
    const byDepth = crests.slice().sort((a, b) => a.y - b.y);
    for (const crest of byDepth) if (crest.y < plan.frontFrom) drawCrest(holders.sea, crest);
    drawBridge(holders.bridge, plan.bridge);
    for (const crest of byDepth) if (crest.y >= plan.frontFrom) drawCrest(holders.front, crest);
    const ring = node("circle", { class: "flare-ring", cx: fixed(breaker.x), cy: fixed(breaker.y), r: fixed(breaker.r * 1.1) }, holders.front);
    drawCrest(holders.front, breaker);
    const leader = drawLeader(holders.front, breaker);
    hero.dataset.crests = String(crests.length + 1);
    heroState.scene = { order, breaker, ring, leader };
    if (animate && !reducedMotion.matches) playHero(heroState.scene);
    else finishHero(heroState.scene);
  }

  function leaderPath(sx, sy) {
    const left = parseFloat(note.style.left) || 0;
    const top = parseFloat(note.style.top) || 0;
    const below = top + note.offsetHeight + 8;
    const ax = left - 12;
    const ay = top + 10;
    const sideways = sx < ax || sy < below + 16;
    if (sideways) return `M${fixed(sx)} ${fixed(sy)}L${fixed(ax)} ${fixed(ay)}L${fixed(ax + 6)} ${fixed(ay)}`;
    return `M${fixed(sx)} ${fixed(sy)}L${fixed(sx)} ${fixed(below)}L${fixed(Math.max(left, sx - 22))} ${fixed(below)}`;
  }

  function drawLeader(parent, breaker) {
    const sx = breaker.x + breaker.r * 0.15;
    const sy = breaker.y - breaker.r * 1.02;
    const line = node("path", { class: "leader", d: leaderPath(sx, sy) }, parent);
    const dot = node("circle", { class: "leader-dot", cx: fixed(sx), cy: fixed(sy), r: 1.8 }, parent);
    return { line, dot, length: line.getTotalLength() };
  }

  function setCount(value) {
    if (countEl) countEl.textContent = String(value);
  }

  function finishHero(scene) {
    for (const crest of scene.order) {
      crest.el.classList.remove("is-inked");
      crest.el.classList.add("is-settled");
    }
    scene.breaker.el.classList.add("is-break");
    scene.leader.line.style.transition = "none";
    scene.leader.line.style.strokeDasharray = "none";
    scene.leader.line.style.strokeDashoffset = "0";
    scene.leader.dot.style.opacity = "1";
    note.classList.add("is-shown");
    setCount(heroState.tried);
    hero.dataset.inked = String(scene.order.length + 1);
  }

  function playHero(scene) {
    const { order, breaker, ring, leader } = scene;
    setCount(0);
    note.classList.remove("is-shown");
    leader.line.style.strokeDasharray = String(leader.length);
    leader.line.style.strokeDashoffset = String(leader.length);
    leader.dot.style.opacity = "0";
    const start = performance.now();
    let shown = 0;
    const tick = (now) => {
      const t = Math.min(1, (now - start) / SWEEP_MS);
      const target = Math.round(Math.pow(t, 1.3) * order.length);
      while (shown < target) order[shown++].el.classList.add("is-inked");
      setCount(shown);
      hero.dataset.inked = String(shown);
      if (t < 1) {
        heroState.raf = requestAnimationFrame(tick);
        return;
      }
      heroState.raf = 0;
      setCount(heroState.tried);
      hero.dataset.inked = String(order.length + 1);
      breaker.el.classList.add("is-break", "is-flaring");
      ring.classList.add("is-going");
      leader.dot.style.opacity = "1";
      leader.line.style.transition = `stroke-dashoffset ${LEADER_MS}ms cubic-bezier(.2,.8,.25,1)`;
      leader.line.style.strokeDashoffset = "0";
      heroState.timers.push(setTimeout(() => note.classList.add("is-shown"), 140));
    };
    heroState.raf = requestAnimationFrame(tick);
  }

  function applyTried(tried) {
    heroState.tried = tried;
    for (const el of document.querySelectorAll("[data-sea-tried]")) el.textContent = String(tried);
    setCount(tried);
  }

  function defaultExampleTried() {
    const api = window.SQLWS_PLAYGROUND;
    const examples = window.SQLWS_PLAYGROUND_EXAMPLES;
    if (!api || !examples || typeof api.check !== "function") return Promise.resolve(null);
    const scenario = (examples.scenarios || []).find((s) => s.id === "revenue-report");
    const bug = scenario && scenario.bugs.find((b) => b.id === "payments-fan-out");
    if (!bug) return Promise.resolve(null);
    let pending;
    try {
      pending = Promise.resolve(api.check({ catalog: scenario.catalog, sql: api.addLaw(bug.broken, bug.law) }));
    } catch {
      return Promise.resolve(null);
    }
    return pending
      .then((out) => {
        const first = out && out.results && out.results[0];
        if (!first || first.status !== "fail" || !Number.isInteger(first.tried)) return null;
        return first.tried >= 2 && first.tried <= MOST_CRESTS ? first.tried : null;
      })
      .catch(() => null);
  }

  function within(promise, ms) {
    return Promise.race([promise, new Promise((resolve) => setTimeout(() => resolve(null), ms))]);
  }

  const strip = {
    svg: stripHost ? stripHost.querySelector("svg") : null,
    root: stripHost ? stripHost.closest("[data-pg]") : null,
    cells: [],
    ring: null,
    shown: 0,
    target: 0,
    ending: null,
    from: 0,
    startAt: 0,
    duration: 0,
    raf: 0,
    width: 0,
  };

  function buildStrip() {
    if (!strip.svg) return;
    const W = Math.round(stripHost.clientWidth);
    const H = Math.round(stripHost.clientHeight);
    if (W <= 0 || H <= 0) return;
    strip.width = W;
    strip.svg.textContent = "";
    strip.svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
    const rand = rng(64);
    const rows = 4;
    const radius = 8.6;
    const rowY = (r) => radius * 1.25 + (r * (H - radius * 2.4)) / (rows - 1);
    const calm = node("g", {}, strip.svg);
    for (let r = 0; r < rows; r += 1) calmStroke(calm, rowY(r) + radius * 0.6, 0, W, r * 1.7, 0.8);
    const cells = [];
    for (let r = 0; r < rows; r += 1) {
      for (let x = radius * 1.2 + (r % 2) * 7 + rand() * 5; x < W - radius * 3; x += 14.5 * (0.74 + 0.52 * rand())) {
        const y = rowY(r) + 2.6 * Math.sin(x / 40 + r * 1.7) + (rand() - 0.5) * 2.4;
        cells.push({ x, y, r: radius * (0.78 + 0.4 * rand()), dir: -1, seed: (rand() * 1e9) | 0, lines: 3, order: x + (rand() - 0.5) * 30 });
      }
    }
    const crests = node("g", {}, strip.svg);
    for (const cell of cells.slice().sort((a, b) => a.y - b.y)) drawCrest(crests, cell);
    strip.ring = node("circle", { class: "flare-ring", r: 13 }, strip.svg);
    strip.cells = cells.sort((a, b) => a.order - b.order);
    showStripState();
  }

  function stripCell(index) {
    const count = strip.cells.length;
    return count ? strip.cells[((index % count) + count) % count] : null;
  }

  function raiseCell(cell) {
    const place = cell.el.parentNode;
    if (place && place.parentNode) place.parentNode.appendChild(place);
  }

  function clearStripCells() {
    for (const cell of strip.cells) cell.el.classList.remove("is-inked", "is-settled", "is-break", "is-flaring");
    if (strip.ring) strip.ring.classList.remove("is-going");
    if (strip.svg) strip.svg.classList.remove("is-calm");
  }

  function inkStrip(from, to) {
    const count = strip.cells.length;
    if (!count || to <= from) return;
    const start = Math.max(from, to - count);
    const touched = [];
    for (let i = start; i < to; i += 1) {
      const cell = stripCell(i);
      cell.el.classList.remove("is-inked", "is-settled");
      touched.push(cell);
    }
    if (touched.length && strip.svg) strip.svg.getBoundingClientRect();
    for (const cell of touched) cell.el.classList.add("is-inked");
  }

  function settleStrip(upTo) {
    const count = strip.cells.length;
    const reach = Math.min(upTo, count);
    for (let i = 0; i < reach; i += 1) {
      const cell = strip.cells[i];
      cell.el.classList.remove("is-inked");
      cell.el.classList.add("is-settled");
    }
  }

  function endStrip() {
    const ending = strip.ending;
    if (!ending || !strip.cells.length) return;
    if (ending === "fail" && strip.target > 0) {
      const cell = stripCell(strip.target - 1);
      raiseCell(cell);
      cell.el.classList.remove("is-inked", "is-settled");
      cell.el.classList.add("is-break");
      if (!reducedMotion.matches) {
        cell.el.classList.add("is-flaring");
        strip.ring.setAttribute("cx", fixed(cell.x));
        strip.ring.setAttribute("cy", fixed(cell.y));
        strip.ring.classList.remove("is-going");
        strip.ring.getBoundingClientRect();
        strip.ring.classList.add("is-going");
      }
      return;
    }
    if (ending === "pass") {
      settleStrip(strip.target);
      strip.svg.getBoundingClientRect();
      strip.svg.classList.add("is-calm");
    }
  }

  function showStripState() {
    clearStripCells();
    const reached = strip.ending ? strip.target : strip.shown;
    strip.shown = reached;
    settleStrip(reached);
    if (strip.ending === "fail" && reached > 0) {
      const cell = stripCell(reached - 1);
      raiseCell(cell);
      cell.el.classList.remove("is-settled");
      cell.el.classList.add("is-break");
    }
    if (strip.ending === "pass") strip.svg.classList.add("is-calm");
  }

  function resetStrip() {
    cancelAnimationFrame(strip.raf);
    strip.raf = 0;
    strip.shown = 0;
    strip.target = 0;
    strip.ending = null;
    clearStripCells();
  }

  function stripTo(tried, ending) {
    const value = Number.isFinite(tried) ? Math.max(0, Math.floor(tried)) : strip.target;
    strip.target = Math.max(strip.target, value);
    if (ending) strip.ending = ending;
    if (reducedMotion.matches) {
      cancelAnimationFrame(strip.raf);
      strip.raf = 0;
      strip.shown = strip.target;
      showStripState();
      return;
    }
    strip.from = strip.shown;
    strip.startAt = performance.now();
    strip.duration = clamp(260 + (strip.target - strip.from) * 3.2, 320, 760);
    if (!strip.raf) strip.raf = requestAnimationFrame(stripTick);
  }

  function stripTick(now) {
    const t = clamp((now - strip.startAt) / (strip.duration || 1), 0, 1);
    const eased = 1 - Math.pow(1 - t, 2);
    const next = Math.round(strip.from + (strip.target - strip.from) * eased);
    inkStrip(strip.shown, next);
    strip.shown = Math.max(strip.shown, next);
    if (t < 1) {
      strip.raf = requestAnimationFrame(stripTick);
      return;
    }
    strip.raf = 0;
    endStrip();
  }

  function onPlaygroundState(event) {
    const detail = event.detail || {};
    switch (detail.state) {
      case "checking":
        resetStrip();
        break;
      case "fail":
      case "pass":
      case "partial":
        stripTo(detail.tried, detail.state);
        break;
      default:
        resetStrip();
    }
  }

  function onPlaygroundProgress(event) {
    const detail = event.detail || {};
    if (strip.ending) return;
    stripTo(detail.tried, null);
  }

  function drawCalmBand() {
    if (!calmSvg) return;
    const W = Math.round(calmSvg.clientWidth);
    const H = Math.round(calmSvg.clientHeight);
    if (W <= 0 || H <= 0) return;
    calmSvg.textContent = "";
    calmSvg.setAttribute("viewBox", `0 0 ${W} ${H}`);
    const rand = rng(23);
    const lines = Math.max(5, Math.round(H / 11));
    for (let i = 0; i < lines; i += 1) {
      const y = H * 0.18 + ((H * 0.66) * i) / (lines - 1) + (rand() - 0.5) * 4;
      let x = -20 + rand() * 120;
      while (x < W) {
        const length = 140 + rand() * 420;
        calmStroke(calmSvg, y, x, Math.min(W + 10, x + length), i * 1.3 + x / 90, 0.7 + 0.5 * rand());
        x += length + 30 + rand() * 160;
      }
    }
  }

  function drawFootGold() {
    if (!footGold) return;
    const W = Math.round(footGold.parentElement.clientWidth);
    drawGold(footGold, W, W < 760 ? GOLD_FOOT_NARROW : GOLD_FOOT_WIDE);
  }

  function setupCopy() {
    const status = document.querySelector("[data-copy-status]");
    for (const button of document.querySelectorAll("button[data-copy]")) {
      button.addEventListener("click", () => {
        copyText(button.dataset.copy || "").then((copied) => showCopied(button, status, copied));
      });
    }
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

  function legacyCopy(text) {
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
    return copied;
  }

  function showCopied(button, status, copied) {
    const label = button.querySelector(".copy-label");
    const icon = button.querySelector("use");
    if (!copied) {
      const text = button.parentElement.querySelector(".command-text");
      if (text) {
        const range = document.createRange();
        range.selectNodeContents(text);
        const selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
      }
      if (label) label.textContent = "Selected";
      if (status) status.textContent = "Copying is blocked here. The command is selected; press Ctrl+C or Cmd+C.";
    } else {
      if (label) label.textContent = "Copied";
      if (icon) icon.setAttribute("href", "#icon-done");
      button.classList.add("is-done");
      if (status) status.textContent = "Copied to the clipboard.";
    }
    clearTimeout(button.copyTimer);
    button.copyTimer = setTimeout(() => {
      if (label) label.textContent = "Copy";
      if (icon) icon.setAttribute("href", "#icon-copy");
      button.classList.remove("is-done");
      if (status) status.textContent = "";
    }, 1800);
  }

  let lastWidth = 0;
  let lastHeight = 0;
  let resizeTimer = 0;

  function redrawAll() {
    lastWidth = window.innerWidth;
    lastHeight = window.innerHeight;
    drawFootGold();
    drawCalmBand();
    buildStrip();
    if (heroState.started) renderHero(false);
    else drawGold(heroGold, hero.clientWidth, goldPlanFor(hero.clientWidth));
  }

  function onResize() {
    const widthChanged = window.innerWidth !== lastWidth;
    const heightMatters = !widthChanged && window.innerWidth >= STACK_BELOW && window.innerHeight !== lastHeight;
    if (!widthChanged && !heightMatters) return;
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(redrawAll, 160);
  }

  function onTypeChange() {
    const ready = document.fonts ? document.fonts.ready : Promise.resolve();
    requestAnimationFrame(() => {
      ready.then(() => {
        buildStrip();
        if (heroState.started) renderHero(false);
      });
    });
  }

  function start() {
    lastWidth = window.innerWidth;
    lastHeight = window.innerHeight;
    drawGold(heroGold, hero.clientWidth, goldPlanFor(hero.clientWidth));
    drawFootGold();
    drawCalmBand();
    setupCopy();
    if (strip.root) {
      strip.root.addEventListener("pg:state", onPlaygroundState);
      strip.root.addEventListener("pg:progress", onPlaygroundProgress);
    }
    buildStrip();
    const search = defaultExampleTried();
    const fontsReady = document.fonts ? document.fonts.ready : Promise.resolve();
    Promise.all([fontsReady, within(search, ENGINE_WAIT_MS)]).then(([, tried]) => {
      hero.dataset.triedFrom = tried ? "engine" : "fallback";
      if (tried) applyTried(tried);
      heroState.started = true;
      buildStrip();
      renderHero(true);
      search.then((late) => {
        if (!late || late === heroState.tried) return;
        hero.dataset.triedFrom = "engine";
        applyTried(late);
        renderHero(false);
      });
    });
    window.addEventListener("resize", onResize);
    new MutationObserver(onTypeChange).observe(root, { attributes: true, attributeFilter: ["data-font", "data-body"] });
  }

  start();
})();
