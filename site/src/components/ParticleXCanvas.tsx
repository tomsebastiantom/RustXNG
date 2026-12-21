import { useEffect, useRef, useState } from 'react';
import { feature, mesh } from 'topojson-client';
import type { Topology, GeometryCollection } from 'topojson-specification';
import worldAtlas from 'world-atlas/countries-110m.json';

interface Vec3 {
  x: number;
  y: number;
  z: number;
}

interface SourceNode extends Vec3 {
  id: number;
  lat: number;
  lon: number;
  label: string;
}

interface ConvergeArc {
  sourceIdx: number;
  points: Vec3[];
  speed: number;
  phase: number;
  warm: boolean;
}

interface GatherPacket {
  arcIndex: number;
  progress: number;
  speed: number;
}

interface UserGeo {
  lat: number;
  lon: number;
  city: string;
}

const MIN_ZOOM = 0.72;
const MAX_ZOOM = 2.8;

// Right-handed geographic sphere: +X = East, +Y = North, +Z = Prime Meridian (0°E).
function latLonToVec3(latDeg: number, lonDeg: number): Vec3 {
  const lat = (latDeg * Math.PI) / 180;
  const lon = (lonDeg * Math.PI) / 180;
  return {
    x: Math.cos(lat) * Math.sin(lon),
    y: Math.sin(lat),
    z: Math.cos(lat) * Math.cos(lon),
  };
}

function buildGreatCircleArc(a: Vec3, b: Vec3, segments = 32): Vec3[] {
  const dot = Math.max(-1, Math.min(1, a.x * b.x + a.y * b.y + a.z * b.z));
  const omega = Math.acos(dot);
  const sinOmega = Math.sin(omega);
  const pts: Vec3[] = [];
  const archHeight = 0.08 + (omega / Math.PI) * 0.26;

  for (let i = 0; i <= segments; i++) {
    const t = i / segments;
    let x: number;
    let y: number;
    let z: number;
    if (sinOmega < 0.001) {
      x = a.x + (b.x - a.x) * t;
      y = a.y + (b.y - a.y) * t;
      z = a.z + (b.z - a.z) * t;
    } else {
      const s0 = Math.sin((1 - t) * omega) / sinOmega;
      const s1 = Math.sin(t * omega) / sinOmega;
      x = a.x * s0 + b.x * s1;
      y = a.y * s0 + b.y * s1;
      z = a.z * s0 + b.z * s1;
    }
    const lift = 1 + Math.sin(t * Math.PI) * archHeight;
    pts.push({ x: x * lift, y: y * lift, z: z * lift });
  }
  return pts;
}

// Clip a 3D polygon ring to the front hemisphere (z >= 0) to prevent horizon chord artifacts.
function clipRingFront(ring: Vec3[]): Vec3[] {
  const out: Vec3[] = [];
  const n = ring.length;
  if (n < 3) return out;
  for (let i = 0; i < n; i++) {
    const cur = ring[i];
    const next = ring[(i + 1) % n];
    const curIn = cur.z >= 0;
    const nextIn = next.z >= 0;
    if (curIn) out.push(cur);
    if (curIn !== nextIn) {
      const t = cur.z / (cur.z - next.z);
      const ix = cur.x + (next.x - cur.x) * t;
      const iy = cur.y + (next.y - cur.y) * t;
      const len = Math.hypot(ix, iy) || 1;
      out.push({ x: ix / len, y: iy / len, z: 0 });
    }
  }
  return out;
}

function guessGeoFromTimezone(): UserGeo {
  const tz = Intl.DateTimeFormat().resolvedOptions().timeZone || '';
  if (tz.startsWith('Asia/Tokyo')) return { lat: 35.68, lon: 139.76, city: 'Japan' };
  if (tz.startsWith('Asia/Seoul')) return { lat: 37.56, lon: 126.97, city: 'Seoul' };
  if (tz.startsWith('Asia/Singapore')) return { lat: 1.35, lon: 103.82, city: 'Singapore' };
  if (tz.startsWith('Europe/London')) return { lat: 51.5, lon: -0.12, city: 'London' };
  if (tz.startsWith('Europe/')) return { lat: 50.11, lon: 8.68, city: 'Europe' };
  if (tz.startsWith('America/Los_Angeles')) return { lat: 37.77, lon: -122.42, city: 'US West' };
  if (tz.startsWith('America/New_York')) return { lat: 40.71, lon: -74.0, city: 'US East' };
  if (tz.startsWith('Australia/')) return { lat: -33.86, lon: 151.2, city: 'Sydney' };
  return { lat: 35.68, lon: 139.76, city: 'Local' };
}

const GLOBAL_SOURCES: { lat: number; lon: number; label: string }[] = [
  { lat: 37.77, lon: -122.42, label: 'github.com' },
  { lat: 47.61, lon: -122.33, label: 'crates.io' },
  { lat: 42.44, lon: -76.5, label: 'arxiv.org' },
  { lat: 38.9, lon: -77.04, label: 'docs.rs' },
  { lat: 41.88, lon: -87.63, label: 'pypi.org' },
  { lat: 52.37, lon: 4.89, label: 'wikipedia.org' },
  { lat: 50.11, lon: 8.68, label: 'wikidata.org' },
  { lat: 51.51, lon: -0.13, label: 'mdn' },
  { lat: 59.33, lon: 18.07, label: 'codeberg' },
  { lat: 47.37, lon: 8.54, label: 'pubmed' },
  { lat: 1.35, lon: 103.82, label: 'rss / atom' },
  { lat: -33.87, lon: 151.21, label: 'npm' },
  { lat: 22.32, lon: 114.17, label: 'hackernews' },
  { lat: 19.08, lon: 72.88, label: 'openlibrary' },
  { lat: 37.57, lon: 126.98, label: 'osm' },
  { lat: 25.2, lon: 55.27, label: 'archive.org' },
  { lat: -23.55, lon: -46.63, label: 'web / scrape' },
];

interface WorldGeometry {
  countryPolygons: Vec3[][];
  coastlines: Vec3[][];
  borders: Vec3[][];
  gridLines: Vec3[][];
}

function buildWorldGeometry(): WorldGeometry {
  const topo = worldAtlas as unknown as Topology<{
    countries: GeometryCollection;
    land: GeometryCollection;
  }>;

  const countryPolygons: Vec3[][] = [];
  const countriesFeat = feature(topo, topo.objects.countries);

  const pushPolygonCoords = (rings: number[][][]) => {
    const outer = rings[0];
    if (!outer || outer.length < 3) return;
    countryPolygons.push(outer.map(([lon, lat]) => latLonToVec3(lat, lon)));
  };

  if (countriesFeat.type === 'FeatureCollection') {
    for (const f of countriesFeat.features) {
      const g = f.geometry;
      if (!g) continue;
      if (g.type === 'Polygon') {
        pushPolygonCoords(g.coordinates);
      } else if (g.type === 'MultiPolygon') {
        for (const poly of g.coordinates) {
          pushPolygonCoords(poly);
        }
      }
    }
  }

  const landMesh = mesh(topo, topo.objects.land);
  const coastlines: Vec3[][] = landMesh.coordinates.map((line) =>
    line.map(([lon, lat]) => latLonToVec3(lat, lon)),
  );

  const borderMesh = mesh(topo, topo.objects.countries, (a, b) => a !== b);
  const borders: Vec3[][] = borderMesh.coordinates.map((line) =>
    line.map(([lon, lat]) => latLonToVec3(lat, lon)),
  );

  const gridLines: Vec3[][] = [];
  for (const lat of [-60, -30, 0, 30, 60]) {
    const ring: Vec3[] = [];
    for (let lon = -180; lon <= 180; lon += 6) {
      ring.push(latLonToVec3(lat, lon));
    }
    gridLines.push(ring);
  }
  for (let lon = -180; lon < 180; lon += 30) {
    const meridian: Vec3[] = [];
    for (let lat = -84; lat <= 84; lat += 6) {
      meridian.push(latLonToVec3(lat, lon));
    }
    gridLines.push(meridian);
  }

  return { countryPolygons, coastlines, borders, gridLines };
}

function buildConvergenceGraph(target: UserGeo) {
  const targetVec = latLonToVec3(target.lat, target.lon);
  const sources: SourceNode[] = [];

  for (const s of GLOBAL_SOURCES) {
    const vec = latLonToVec3(s.lat, s.lon);
    const dot = vec.x * targetVec.x + vec.y * targetVec.y + vec.z * targetVec.z;
    if (dot > 0.992) continue;
    sources.push({
      ...vec,
      id: sources.length,
      lat: s.lat,
      lon: s.lon,
      label: s.label,
    });
  }

  const arcs: ConvergeArc[] = sources.map((src, idx) => ({
    sourceIdx: idx,
    points: buildGreatCircleArc(src, targetVec),
    speed: 0.16 + ((idx * 37) % 10) * 0.017,
    phase: ((idx * 29) % 100) / 100,
    warm: idx % 3 !== 2,
  }));

  return { targetVec, sources, arcs };
}

function targetAnglesFor(latDeg: number, lonDeg: number) {
  const latRad = (latDeg * Math.PI) / 180;
  const lonRad = (lonDeg * Math.PI) / 180;
  return {
    rotY: lonRad,
    rotX: Math.max(-0.7, Math.min(0.7, latRad * 0.56)),
  };
}

function clampZoom(z: number) {
  return Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, z));
}

export function ParticleXCanvas() {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const targetZoomRef = useRef(1);
  const [zoomUi, setZoomUi] = useState(1);

  const adjustZoom = (factor: number) => {
    const next = clampZoom(targetZoomRef.current * factor);
    targetZoomRef.current = next;
    setZoomUi(Math.round(next * 10) / 10);
  };

  const resetZoom = () => {
    targetZoomRef.current = 1;
    setZoomUi(1);
  };

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const world = buildWorldGeometry();
    const reduced = window.matchMedia(
      '(prefers-reduced-motion: reduce)',
    ).matches;

    // Visitor coordinates come from the local timezone only: the page makes no
    // third-party request, so no IP geolocation service is contacted.
    const userGeo: UserGeo = guessGeoFromTimezone();
    const graph = buildConvergenceGraph(userGeo);
    const gatherWave: GatherPacket[] = [];
    let hubPulse = 0.65;

    const initialAngles = targetAnglesFor(userGeo.lat, userGeo.lon);
    let rotY = initialAngles.rotY;
    let rotX = initialAngles.rotX;

    let zoom = 1;
    let velY = 0;
    let velX = 0;
    let isDragging = false;
    let dragDistance = 0;
    let lastPx = 0;
    let lastPy = 0;
    let hoverPx = -9999;
    let hoverPy = -9999;
    let hoveredSource = -1;

    // Multi-touch pinch state.
    const activePointers = new Map<number, { x: number; y: number }>();
    let lastPinchDist: number | null = null;

    let width = 0;
    let height = 0;
    let dpr = 1;
    let rafId = 0;

    const getCenterAndRadius = (zScale = zoom) => {
      const isCompact = width < 640;
      const cx = width * 0.5;
      const cy = isCompact ? height * 0.28 : height * 0.44;
      const radius = Math.min(width, height) * 0.35 * zScale;
      return { cx, cy, radius };
    };

    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      width = Math.max(1, rect.width);
      height = Math.max(1, rect.height);
      dpr = Math.min(window.devicePixelRatio || 1, 2);
      canvas.width = Math.round(width * dpr);
      canvas.height = Math.round(height * dpr);
    };

    const isInsideGlobe = (px: number, py: number) => {
      const { cx, cy, radius } = getCenterAndRadius();
      return Math.hypot(px - cx, py - cy) <= radius * 1.12;
    };

    const rotatePoint = (
      v: Vec3,
      cosY: number,
      sinY: number,
      cosX: number,
      sinX: number,
    ): Vec3 => {
      const x1 = v.x * cosY - v.z * sinY;
      const z1 = v.x * sinY + v.z * cosY;
      const y2 = v.y * cosX - z1 * sinX;
      const z2 = v.y * sinX + z1 * cosX;
      return { x: x1, y: y2, z: z2 };
    };

    const toScreen = (r: Vec3, cx: number, cy: number, radius: number) => ({
      sx: cx + r.x * radius,
      sy: cy - r.y * radius,
      z: r.z,
    });

    const triggerGatherWave = (specificSource?: number) => {
      graph.arcs.forEach((arc, idx) => {
        if (specificSource !== undefined && arc.sourceIdx !== specificSource) {
          return;
        }
        gatherWave.push({
          arcIndex: idx,
          progress: 0,
          speed: 0.02 + (idx % 4) * 0.003,
        });
      });
    };

    const onWheel = (e: WheelEvent) => {
      const rect = canvas.getBoundingClientRect();
      const px = e.clientX - rect.left;
      const py = e.clientY - rect.top;
      if (!isInsideGlobe(px, py)) return;

      // At minimum zoom, let downward wheel scroll pass through to the page.
      if (e.deltaY > 0 && targetZoomRef.current <= MIN_ZOOM + 0.005) {
        return;
      }

      e.preventDefault();
      const factor = Math.exp(-e.deltaY * 0.0014);
      const next = clampZoom(targetZoomRef.current * factor);
      targetZoomRef.current = next;
      setZoomUi(Math.round(next * 10) / 10);
    };

    const onDblClick = (e: MouseEvent) => {
      const rect = canvas.getBoundingClientRect();
      const px = e.clientX - rect.left;
      const py = e.clientY - rect.top;
      if (!isInsideGlobe(px, py)) return;
      const next = targetZoomRef.current > 1.3 ? 1 : 1.85;
      targetZoomRef.current = next;
      setZoomUi(Math.round(next * 10) / 10);
    };

    const onPointerDown = (e: PointerEvent) => {
      const rect = canvas.getBoundingClientRect();
      const px = e.clientX - rect.left;
      const py = e.clientY - rect.top;
      if (!isInsideGlobe(px, py)) return;

      activePointers.set(e.pointerId, { x: px, y: py });
      canvas.setPointerCapture(e.pointerId);

      if (activePointers.size === 2) {
        const pts = Array.from(activePointers.values());
        lastPinchDist = Math.hypot(pts[0].x - pts[1].x, pts[0].y - pts[1].y);
        isDragging = false;
        return;
      }

      isDragging = true;
      dragDistance = 0;
      lastPx = px;
      lastPy = py;
      velY = 0;
      velX = 0;
    };

    const onPointerMove = (e: PointerEvent) => {
      const rect = canvas.getBoundingClientRect();
      const px = e.clientX - rect.left;
      const py = e.clientY - rect.top;
      hoverPx = px;
      hoverPy = py;

      if (activePointers.has(e.pointerId)) {
        activePointers.set(e.pointerId, { x: px, y: py });
      }

      // Two-finger pinch zoom.
      if (activePointers.size === 2) {
        const pts = Array.from(activePointers.values());
        const dist = Math.hypot(pts[0].x - pts[1].x, pts[0].y - pts[1].y);
        if (lastPinchDist && lastPinchDist > 8) {
          const next = clampZoom(
            targetZoomRef.current * (dist / lastPinchDist),
          );
          targetZoomRef.current = next;
          setZoomUi(Math.round(next * 10) / 10);
        }
        lastPinchDist = dist;
        return;
      }

      if (!isDragging) {
        canvas.style.cursor = isInsideGlobe(px, py) ? 'grab' : 'default';
        return;
      }

      canvas.style.cursor = 'grabbing';
      const dx = px - lastPx;
      const dy = py - lastPy;
      dragDistance += Math.hypot(dx, dy);
      const scale = 1 / Math.max(0.75, zoom);
      rotY -= dx * 0.0062 * scale;
      rotX = Math.max(-1.05, Math.min(1.05, rotX + dy * 0.0052 * scale));
      velY = -dx * 0.004 * scale;
      velX = dy * 0.0032 * scale;
      lastPx = px;
      lastPy = py;
    };

    const onPointerUp = (e: PointerEvent) => {
      activePointers.delete(e.pointerId);
      if (activePointers.size < 2) {
        lastPinchDist = null;
      }
      if (!isDragging) return;
      isDragging = false;
      if (canvas.hasPointerCapture(e.pointerId)) {
        canvas.releasePointerCapture(e.pointerId);
      }
      canvas.style.cursor = isInsideGlobe(lastPx, lastPy) ? 'grab' : 'default';

      if (dragDistance < 6) {
        triggerGatherWave(hoveredSource >= 0 ? hoveredSource : undefined);
      }
    };

    const onPointerLeave = () => {
      if (!isDragging) {
        hoverPx = -9999;
        hoverPy = -9999;
      }
    };

    resize();
    window.addEventListener('resize', resize);
    canvas.addEventListener('wheel', onWheel, { passive: false });
    canvas.addEventListener('dblclick', onDblClick);
    canvas.addEventListener('pointerdown', onPointerDown);
    window.addEventListener('pointermove', onPointerMove, { passive: true });
    window.addEventListener('pointerup', onPointerUp);
    window.addEventListener('pointercancel', onPointerUp);
    canvas.addEventListener('pointerleave', onPointerLeave);

    let lastTime = performance.now();

    const drawPolylineFront = (
      pts: Vec3[],
      cosY: number,
      sinY: number,
      cosX: number,
      sinX: number,
      cx: number,
      cy: number,
      radius: number,
    ) => {
      let penDown = false;
      let prev: Vec3 | null = null;
      for (let i = 0; i < pts.length; i++) {
        const cur = rotatePoint(pts[i], cosY, sinY, cosX, sinX);
        if (cur.z >= 0) {
          if (!penDown && prev && prev.z < 0) {
            const t = prev.z / (prev.z - cur.z);
            const ix = prev.x + (cur.x - prev.x) * t;
            const iy = prev.y + (cur.y - prev.y) * t;
            ctx.moveTo(cx + ix * radius, cy - iy * radius);
            ctx.lineTo(cx + cur.x * radius, cy - cur.y * radius);
            penDown = true;
          } else if (!penDown) {
            ctx.moveTo(cx + cur.x * radius, cy - cur.y * radius);
            penDown = true;
          } else {
            ctx.lineTo(cx + cur.x * radius, cy - cur.y * radius);
          }
        } else {
          if (penDown && prev && prev.z >= 0) {
            const t = prev.z / (prev.z - cur.z);
            const ix = prev.x + (cur.x - prev.x) * t;
            const iy = prev.y + (cur.y - prev.y) * t;
            ctx.lineTo(cx + ix * radius, cy - iy * radius);
          }
          penDown = false;
        }
        prev = cur;
      }
    };

    const render = (now: number) => {
      const dt = Math.min(0.05, (now - lastTime) / 1000);
      lastTime = now;
      const isDark = document.documentElement.dataset.theme !== 'light';

      // Smooth zoom interpolation.
      zoom += (targetZoomRef.current - zoom) * 0.14;

      if (!isDragging) {
        rotY += velY + (reduced ? 0 : (0.032 / Math.max(1, zoom)) * dt);
        rotX = Math.max(-1.05, Math.min(1.05, rotX + velX));
        velY *= 0.94;
        velX *= 0.92;
      }

      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, width, height);

      const { cx, cy, radius } = getCenterAndRadius();
      const cosY = Math.cos(rotY);
      const sinY = Math.sin(rotY);
      const cosX = Math.cos(rotX);
      const sinX = Math.sin(rotX);

      // Subtle atmospheric halo behind the sphere.
      const aura = ctx.createRadialGradient(
        cx,
        cy,
        radius * 0.65,
        cx,
        cy,
        radius * 1.32,
      );
      if (isDark) {
        aura.addColorStop(0, 'rgba(234, 88, 40, 0.07)');
        aura.addColorStop(0.55, 'rgba(90, 120, 185, 0.04)');
        aura.addColorStop(1, 'rgba(0, 0, 0, 0)');
      } else {
        aura.addColorStop(0, 'rgba(217, 72, 28, 0.06)');
        aura.addColorStop(0.6, 'rgba(40, 60, 100, 0.03)');
        aura.addColorStop(1, 'rgba(0, 0, 0, 0)');
      }
      ctx.fillStyle = aura;
      ctx.fillRect(0, 0, width, height);

      // Ocean sphere disc with subtle 3D shading.
      const ocean = ctx.createRadialGradient(
        cx - radius * 0.28,
        cy - radius * 0.28,
        radius * 0.1,
        cx,
        cy,
        radius,
      );
      if (isDark) {
        ocean.addColorStop(0, '#11141d');
        ocean.addColorStop(0.72, '#0a0c12');
        ocean.addColorStop(1, '#06070a');
      } else {
        ocean.addColorStop(0, '#ffffff');
        ocean.addColorStop(0.75, '#f2f4f8');
        ocean.addColorStop(1, '#e6e9f0');
      }
      ctx.beginPath();
      ctx.arc(cx, cy, radius, 0, Math.PI * 2);
      ctx.fillStyle = ocean;
      ctx.fill();

      // Clip graticule and country polygons cleanly to sphere disc.
      ctx.save();
      ctx.beginPath();
      ctx.arc(cx, cy, radius, 0, Math.PI * 2);
      ctx.clip();

      // Faint latitude/longitude graticule.
      ctx.beginPath();
      for (const line of world.gridLines) {
        drawPolylineFront(line, cosY, sinY, cosX, sinX, cx, cy, radius);
      }
      ctx.lineWidth = 0.6;
      ctx.strokeStyle = isDark
        ? 'rgba(255, 255, 255, 0.055)'
        : 'rgba(14, 16, 21, 0.06)';
      ctx.stroke();

      // Real country landmass fills (Natural Earth 110m, clipped at z >= 0).
      ctx.fillStyle = isDark
        ? 'rgba(195, 206, 226, 0.085)'
        : 'rgba(24, 34, 52, 0.09)';
      for (const poly of world.countryPolygons) {
        let anyFront = false;
        const rotated: Vec3[] = new Array(poly.length);
        for (let i = 0; i < poly.length; i++) {
          const r = rotatePoint(poly[i], cosY, sinY, cosX, sinX);
          rotated[i] = r;
          if (r.z > 0) anyFront = true;
        }
        if (!anyFront) continue;
        const clipped = clipRingFront(rotated);
        if (clipped.length < 3) continue;
        ctx.beginPath();
        ctx.moveTo(cx + clipped[0].x * radius, cy - clipped[0].y * radius);
        for (let i = 1; i < clipped.length; i++) {
          ctx.lineTo(cx + clipped[i].x * radius, cy - clipped[i].y * radius);
        }
        ctx.closePath();
        ctx.fill();
      }

      // Internal country borders.
      ctx.beginPath();
      for (const line of world.borders) {
        drawPolylineFront(line, cosY, sinY, cosX, sinX, cx, cy, radius);
      }
      ctx.lineWidth = 0.65;
      ctx.strokeStyle = isDark
        ? 'rgba(210, 220, 238, 0.16)'
        : 'rgba(20, 28, 44, 0.16)';
      ctx.stroke();

      // Crisp world coastlines.
      ctx.beginPath();
      for (const line of world.coastlines) {
        drawPolylineFront(line, cosY, sinY, cosX, sinX, cx, cy, radius);
      }
      ctx.lineWidth = 0.95;
      ctx.strokeStyle = isDark
        ? 'rgba(226, 232, 244, 0.34)'
        : 'rgba(20, 28, 44, 0.36)';
      ctx.stroke();

      ctx.restore();

      // Sphere outer rim outline.
      ctx.beginPath();
      ctx.arc(cx, cy, radius, 0, Math.PI * 2);
      ctx.strokeStyle = isDark
        ? 'rgba(255, 255, 255, 0.14)'
        : 'rgba(14, 16, 21, 0.16)';
      ctx.lineWidth = 1;
      ctx.stroke();

      // Project worldwide sources and visitor's RustXNG hub.
      const projectedSources = graph.sources.map((s) =>
        toScreen(rotatePoint(s, cosY, sinY, cosX, sinX), cx, cy, radius),
      );
      const targetProj = toScreen(
        rotatePoint(graph.targetVec, cosY, sinY, cosX, sinX),
        cx,
        cy,
        radius,
      );

      let nearest = -1;
      let nearestDist = 40;
      for (let i = 0; i < projectedSources.length; i++) {
        const ps = projectedSources[i];
        if (ps.z < 0.02) continue;
        const dist = Math.hypot(ps.sx - hoverPx, ps.sy - hoverPy);
        if (dist < nearestDist) {
          nearestDist = dist;
          nearest = i;
        }
      }
      hoveredSource = nearest;

      // Geodesic arcs & streaming packets from worldwide sources -> RustXNG hub.
      const sec = now * 0.001;
      for (let i = 0; i < graph.arcs.length; i++) {
        const arc = graph.arcs[i];
        const highlighted = hoveredSource === arc.sourceIdx;

        const projArc = arc.points.map((pt) =>
          toScreen(rotatePoint(pt, cosY, sinY, cosX, sinX), cx, cy, radius),
        );

        ctx.beginPath();
        let started = false;
        for (let j = 0; j < projArc.length; j++) {
          const p = projArc[j];
          if (p.z > -0.14) {
            if (!started) {
              ctx.moveTo(p.sx, p.sy);
              started = true;
            } else {
              ctx.lineTo(p.sx, p.sy);
            }
          } else {
            started = false;
          }
        }

        ctx.lineWidth = highlighted ? 1.7 : 0.95;
        ctx.strokeStyle = highlighted
          ? isDark
            ? 'rgba(255, 134, 72, 0.92)'
            : 'rgba(217, 72, 28, 0.85)'
          : arc.warm
            ? isDark
              ? 'rgba(234, 108, 52, 0.34)'
              : 'rgba(217, 72, 28, 0.30)'
            : isDark
              ? 'rgba(210, 222, 240, 0.22)'
              : 'rgba(30, 40, 58, 0.20)';
        ctx.stroke();

        // Ambient inward data packet flowing from global source -> local RustXNG hub.
        if (!reduced) {
          const t = (sec * arc.speed + arc.phase) % 1;
          if (t > 0.96) {
            hubPulse = Math.max(hubPulse, 0.55);
          }
          const idx = Math.min(
            projArc.length - 1,
            Math.floor(t * (projArc.length - 1)),
          );
          const pkt = projArc[idx];
          if (pkt.z > -0.05) {
            ctx.fillStyle = arc.warm
              ? isDark
                ? 'rgba(255, 152, 88, 0.96)'
                : 'rgba(217, 72, 28, 0.92)'
              : isDark
                ? 'rgba(245, 245, 247, 0.9)'
                : 'rgba(20, 24, 34, 0.82)';
            ctx.beginPath();
            ctx.arc(pkt.sx, pkt.sy, highlighted ? 2.6 : 1.9, 0, Math.PI * 2);
            ctx.fill();
          }
        }
      }

      // Click-triggered simultaneous gather wave.
      for (let i = gatherWave.length - 1; i >= 0; i--) {
        const g = gatherWave[i];
        g.progress += g.speed;
        if (g.progress >= 1) {
          hubPulse = 1;
          gatherWave.splice(i, 1);
          continue;
        }
        const pts = graph.arcs[g.arcIndex]?.points;
        if (!pts) continue;
        const idx = Math.min(
          pts.length - 1,
          Math.floor(g.progress * (pts.length - 1)),
        );
        const p = toScreen(
          rotatePoint(pts[idx], cosY, sinY, cosX, sinX),
          cx,
          cy,
          radius,
        );
        if (p.z > -0.08) {
          ctx.fillStyle = '#ff8a4c';
          ctx.beginPath();
          ctx.arc(p.sx, p.sy, 3.1, 0, Math.PI * 2);
          ctx.fill();
        }
      }

      // Render worldwide source dots + crisp non-overlapping source labels.
      const placedBoxes: { x: number; y: number; w: number; h: number }[] = [];
      if (targetProj.z > -0.08) {
        placedBoxes.push({
          x: targetProj.sx - 8,
          y: targetProj.sy - 12,
          w: 150,
          h: 24,
        });
      }

      ctx.font =
        '400 10px "JetBrains Mono", ui-monospace, SFMono-Regular, monospace';

      for (let i = 0; i < projectedSources.length; i++) {
        const ps = projectedSources[i];
        if (ps.z < 0.02) continue;
        const isHover = i === hoveredSource;
        const alpha = Math.max(0.32, Math.min(0.95, (ps.z + 0.35) / 1.15));

        if (isHover) {
          ctx.beginPath();
          ctx.arc(ps.sx, ps.sy, 8, 0, Math.PI * 2);
          ctx.strokeStyle = isDark
            ? 'rgba(255, 134, 72, 0.7)'
            : 'rgba(217, 72, 28, 0.65)';
          ctx.lineWidth = 1.1;
          ctx.stroke();
        }

        ctx.fillStyle = isHover
          ? '#ff8a4c'
          : isDark
            ? `rgba(240, 244, 250, ${alpha.toFixed(3)})`
            : `rgba(18, 24, 38, ${alpha.toFixed(3)})`;
        ctx.beginPath();
        ctx.arc(ps.sx, ps.sy, isHover ? 3 : 2.1, 0, Math.PI * 2);
        ctx.fill();

        if (isHover || ps.z > 0.2) {
          const text = graph.sources[i].label;
          const tw = ctx.measureText(text).width + 6;
          const bx = ps.sx + 7;
          const by = ps.sy - 6;
          const box = { x: bx, y: by, w: tw, h: 14 };
          const overlaps =
            !isHover &&
            placedBoxes.some(
              (b) =>
                box.x < b.x + b.w &&
                box.x + box.w > b.x &&
                box.y < b.y + b.h &&
                box.y + box.h > b.y,
            );
          if (!overlaps) {
            placedBoxes.push(box);
            ctx.fillStyle = isHover
              ? isDark
                ? 'rgba(255, 178, 128, 0.98)'
                : 'rgba(217, 72, 28, 0.95)'
              : isDark
                ? `rgba(210, 218, 232, ${(alpha * 0.72).toFixed(3)})`
                : `rgba(24, 32, 48, ${(alpha * 0.72).toFixed(3)})`;
            ctx.fillText(text, bx, ps.sy + 3.5);
          }
        }
      }

      // Render the visitor's local RustXNG aggregation hub on top.
      if (hubPulse > 0) {
        hubPulse = Math.max(0, hubPulse - dt * 0.9);
      }
      if (targetProj.z > -0.05) {
        const ambientRing = 7 + ((sec * 14) % 16);
        const ambientAlpha = Math.max(0, 1 - (ambientRing - 7) / 16) * 0.5;
        ctx.beginPath();
        ctx.arc(targetProj.sx, targetProj.sy, ambientRing, 0, Math.PI * 2);
        ctx.strokeStyle = isDark
          ? `rgba(255, 122, 64, ${ambientAlpha.toFixed(3)})`
          : `rgba(217, 72, 28, ${ambientAlpha.toFixed(3)})`;
        ctx.lineWidth = 1.1;
        ctx.stroke();

        if (hubPulse > 0.05) {
          const pulseR = 6 + (1 - hubPulse) * 24;
          ctx.beginPath();
          ctx.arc(targetProj.sx, targetProj.sy, pulseR, 0, Math.PI * 2);
          ctx.strokeStyle = `rgba(255, 134, 72, ${(hubPulse * 0.75).toFixed(3)})`;
          ctx.lineWidth = 1.4;
          ctx.stroke();
        }

        ctx.fillStyle = '#ea5828';
        ctx.beginPath();
        ctx.arc(targetProj.sx, targetProj.sy, 5.2, 0, Math.PI * 2);
        ctx.fill();

        ctx.fillStyle = '#ffffff';
        ctx.beginPath();
        ctx.arc(targetProj.sx, targetProj.sy, 2.1, 0, Math.PI * 2);
        ctx.fill();

        const label = `RustXNG · ${userGeo.city}`;
        ctx.font =
          '500 11.5px "JetBrains Mono", ui-monospace, SFMono-Regular, monospace';
        const lx = targetProj.sx + 11;
        const ly = targetProj.sy + 4;
        ctx.fillStyle = isDark
          ? 'rgba(250, 250, 252, 0.96)'
          : 'rgba(14, 16, 21, 0.92)';
        ctx.fillText(label, lx, ly);
      }

      rafId = requestAnimationFrame(render);
    };

    rafId = requestAnimationFrame(render);

    return () => {
      cancelAnimationFrame(rafId);
      window.removeEventListener('resize', resize);
      canvas.removeEventListener('wheel', onWheel);
      canvas.removeEventListener('dblclick', onDblClick);
      canvas.removeEventListener('pointerdown', onPointerDown);
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerup', onPointerUp);
      window.removeEventListener('pointercancel', onPointerUp);
      canvas.removeEventListener('pointerleave', onPointerLeave);
    };
  }, []);

  return (
    <div className="relative h-full w-full">
      <canvas
        ref={canvasRef}
        aria-label="Interactive world globe showing sources converging into local RustXNG"
        className="h-full w-full touch-none select-none"
      />

      {/* Minimal hairline zoom controls */}
      <div className="font-mono-tech pointer-events-auto absolute top-20 right-6 z-20 flex flex-col gap-1 sm:top-24 sm:right-10">
        <button
          type="button"
          onClick={() => adjustZoom(1.25)}
          aria-label="Zoom in globe"
          className="flex h-7 w-7 items-center justify-center rounded-md border hairline bg-[var(--surface)]/80 text-[13px] text-[var(--ink-secondary)] backdrop-blur-sm transition-colors hover:border-[var(--rule-strong)] hover:text-[var(--ink)]"
        >
          +
        </button>
        <button
          type="button"
          onClick={() => adjustZoom(0.8)}
          aria-label="Zoom out globe"
          className="flex h-7 w-7 items-center justify-center rounded-md border hairline bg-[var(--surface)]/80 text-[13px] text-[var(--ink-secondary)] backdrop-blur-sm transition-colors hover:border-[var(--rule-strong)] hover:text-[var(--ink)]"
        >
          −
        </button>
        {zoomUi !== 1 && (
          <button
            type="button"
            onClick={resetZoom}
            aria-label="Reset globe zoom"
            className="flex h-7 w-7 items-center justify-center rounded-md border hairline bg-[var(--surface)]/80 text-[10px] text-[var(--ink-muted)] backdrop-blur-sm transition-colors hover:border-[var(--rule-strong)] hover:text-[var(--ink)]"
          >
            1×
          </button>
        )}
      </div>
    </div>
  );
}
