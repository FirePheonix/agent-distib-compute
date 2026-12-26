// Isometric drawing kit, the same one the website's and the desktop's 3D
// scenes use (desktop/ui/src/components/iso/kit.tsx), drawn with
// react-native-svg. A point in a small 3D grid (x runs down-right, y
// down-left, z straight up) becomes a 2D point with one projection; a box
// is its three visible faces, in tones mixed from the theme so they follow
// light and dark. Anything that isn't there any more is drawn dashed.
//
// The phone has no CSS: colours come from `useIso()` (mixed from the theme)
// instead of color-mix() and var(), and what the desktop animates with SMIL
// follows the scene's clock (`useIso().t`).
import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { View } from "react-native";
import Svg, { Circle, G, Line, Path, Polygon, Rect, Text as SvgText } from "react-native-svg";
import { BrandArt, type Brand } from "../brandMarks";
import { mix } from "../color";
import { useReducedMotion } from "../Pixel";
import { useTheme } from "../theme";

export const S = 13;
export type V3 = [number, number, number];

export const proj = (x: number, y: number, z: number): [number, number] => [(x - y) * 0.866 * S, (x + y) * 0.5 * S - z * S];
export const pts = (...v: V3[]) => v.map((p) => proj(...p).map((n) => n.toFixed(1)).join(",")).join(" ");

/** Lays a 2D drawing on a plane through `o`, its x along `u` and y along `v`
 *  (one drawing unit is 1/S of a grid unit). */
export function onPlane(o: V3, u: V3, v: V3) {
  const [e, f] = proj(...o);
  const a = (u[0] - u[1]) * 0.866;
  const b = (u[0] + u[1]) * 0.5 - u[2];
  const c = (v[0] - v[1]) * 0.866;
  const d = (v[0] + v[1]) * 0.5 - v[2];
  return `matrix(${a.toFixed(4)} ${b.toFixed(4)} ${c.toFixed(4)} ${d.toFixed(4)} ${e.toFixed(1)} ${f.toFixed(1)})`;
}
export const onTop = (x: number, y: number, z: number) => onPlane([x, y, z], [1, 0, 0], [0, 1, 0]);
export const onFront = (x: number, y: number, z: number) => onPlane([x, y, z], [1, 0, 0], [0, 0, -1]);

export const SCREEN = "#0e0e10";
export const OK = "#34c77b";
export const HOT = "#e2583e";
export const MONO = "monospace";

/* ---------------- colours and clock ---------------- */

export type Iso = {
  hi: string; panel: string; bg: string; mut: string; faint: string; chip2: string;
  line: string; face: { top: string; right: string; front: string };
  /** The scene's clock, in seconds. */
  t: number;
};

const IsoCtx = createContext<Iso | null>(null);

export function useIso(): Iso {
  const c = useContext(IsoCtx);
  if (!c) throw new Error("useIso outside IsoProvider");
  return c;
}

/** The theme's colours for drawings, at clock time `t`. */
export function IsoProvider({ t, children }: { t: number; children: ReactNode }) {
  const th = useTheme();
  const base = useMemo(() => {
    const hi = th.text;
    const panel = th.panel;
    return {
      hi, panel, bg: th.bg, mut: th.muted, faint: th.faint, chip2: th.chip2,
      line: mix(hi, 28, "transparent"),
      face: { top: mix(hi, 3, panel), right: mix(hi, 15, panel), front: mix(hi, 8, panel) },
    };
  }, [th]);
  const value = useMemo(() => ({ ...base, t }), [base, t]);
  return <IsoCtx.Provider value={value}>{children}</IsoCtx.Provider>;
}

export const clamp = (t: number) => Math.min(1, Math.max(0, t));
export const seg = (t: number, a: number, b: number) => clamp((t - a) / (b - a));
export const ease = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
export const outBack = (t: number) => 1 + 2.2 * Math.pow(t - 1, 3) + 1.2 * Math.pow(t - 1, 2);
export const lerp = (a: number, b: number, u: number) => a + (b - a) * u;
/** A hop from `a` to `b`, `h` grid units high at its top. */
export const hop = (a: V3, b: V3, u: number, h: number): V3 => {
  const e = ease(u);
  return [lerp(a[0], b[0], e), lerp(a[1], b[1], e), lerp(a[2], b[2], e) + Math.sin(Math.PI * e) * h];
};

/** A looping clock in seconds while the drawing is mounted and `run` is on;
 *  it rests on `still` when the phone asks for less motion. About 30 frames
 *  a second is plenty for these drawings. */
export function useClock(loop: number, still: number, run = true): number {
  const reduce = useReducedMotion();
  const [t, setT] = useState(still);
  const clock = useRef(still);
  useEffect(() => {
    if (reduce || !run) return;
    let raf = 0;
    let last = 0;
    let shown = 0;
    const frame = (now: number) => {
      if (last) clock.current = (clock.current + Math.min(0.1, (now - last) / 1000)) % loop;
      last = now;
      if (now - shown > 33) { shown = now; setT(clock.current); }
      raf = requestAnimationFrame(frame);
    };
    raf = requestAnimationFrame(frame);
    return () => cancelAnimationFrame(raf);
  }, [loop, reduce, run]);
  return reduce ? still : t;
}

/** A viewBox that holds every point given, plus padding: [x, y, w, h]. */
export function viewOf(points: V3[], pad: [number, number, number, number]): [number, number, number, number] {
  const p = points.map((v) => proj(...v));
  const xs = p.map((q) => q[0]);
  const ys = p.map((q) => q[1]);
  const [top, right, bottom, left] = pad;
  const x0 = Math.min(...xs) - left;
  const y0 = Math.min(...ys) - top;
  return [Math.round(x0), Math.round(y0), Math.round(Math.max(...xs) + right - x0), Math.round(Math.max(...ys) + bottom - y0)];
}

/* ---------------- shapes ---------------- */

export function Box({ from: [x0, y0, z0], to: [x1, y1, z1], top, right, front, stroke, dashed = false }: {
  from: V3; to: V3; top?: string; right?: string; front?: string; stroke?: string; dashed?: boolean;
}) {
  const c = useIso();
  const da = dashed ? "3 3.5" : undefined;
  const sk = stroke ?? c.line;
  return (
    <G>
      <Polygon stroke={sk} strokeLinejoin="round" strokeWidth={1} strokeDasharray={da} fill={dashed ? "none" : right ?? c.face.right} points={pts([x1, y0, z1], [x1, y1, z1], [x1, y1, z0], [x1, y0, z0])} />
      <Polygon stroke={sk} strokeLinejoin="round" strokeWidth={1} strokeDasharray={da} fill={dashed ? "none" : front ?? c.face.front} points={pts([x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0])} />
      <Polygon stroke={sk} strokeLinejoin="round" strokeWidth={1} strokeDasharray={da} fill={dashed ? "none" : top ?? c.face.top} points={pts([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1])} />
    </G>
  );
}

/** A flat rectangle on the plane z. */
export function Flat({ x0, y0, x1, y1, z, fill, stroke, dashed }: { x0: number; y0: number; x1: number; y1: number; z: number; fill?: string; stroke?: string; dashed?: boolean }) {
  return <Polygon points={pts([x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z])} fill={fill ?? "none"} stroke={stroke} strokeDasharray={dashed ? "3 3.5" : undefined} />;
}

export type CubeState = "work" | "idle" | "done" | "ghost";

/** An agent's logo on a cube. */
export type Mark = Brand;
export const MARK: Record<"claudecode" | "codex" | "gemini" | "opencode", Mark> = { claudecode: "claude", codex: "codex", gemini: "gemini", opencode: "opencode" };

/** An agent: a cube in its own tint with its mark on top. */
export function Cube({ at: [x, y, z], size = 1.8, tint, logo, state = "idle", opacity = 1 }: {
  at: V3; size?: number; tint: string; logo?: Mark; state?: CubeState; opacity?: number;
}) {
  const c = useIso();
  const h = size / 2;
  const L = size * S;
  if (state === "ghost")
    return (
      <G opacity={opacity}>
        <Box from={[x - h, y - h, z]} to={[x + h, y + h, z + size]} dashed stroke={c.line} />
      </G>
    );
  const t = state === "done" ? OK : tint;
  const ink = tint === "ink";
  const top = ink ? mix(c.hi, 88, c.panel) : mix(t, state === "done" ? 34 : 18, c.panel);
  const right = ink ? mix(c.hi, 70, c.panel) : mix(t, 34, mix(c.hi, 12, c.panel));
  const front = ink ? mix(c.hi, 78, c.panel) : mix(t, 25, mix(c.hi, 6, c.panel));
  const edge = ink ? mix(c.hi, 60, "transparent") : mix(t, 50, "transparent");
  // The working ring turns once every 1.1 s.
  const spin = ((c.t / 1.1) % 1) * 360;
  return (
    <G opacity={opacity}>
      <Box from={[x - h, y - h, z]} to={[x + h, y + h, z + size]} top={top} right={right} front={front} stroke={edge} />
      <G transform={onTop(x - h, y - h, z + size)}>
        {state === "done" ? (
          <Path d={`M ${L * 0.3} ${L * 0.52} L ${L * 0.45} ${L * 0.66} L ${L * 0.72} ${L * 0.36}`} stroke={OK} strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" fill="none" />
        ) : logo ? (
          <G transform={`translate(${L * 0.24} ${L * 0.24}) scale(${(L * 0.52) / 24})`}><BrandArt kind={logo} ink={ink ? c.bg : c.hi} /></G>
        ) : null}
        {state === "work" && (
          <Circle cx={L / 2} cy={L / 2} r={L * 0.42} fill="none" stroke={ink ? c.bg : t} strokeWidth={1.4} strokeDasharray={`${L * 0.55} ${L * 2.2}`} strokeLinecap="round" transform={`rotate(${spin.toFixed(1)} ${L / 2} ${L / 2})`} />
        )}
      </G>
    </G>
  );
}

/** A laptop whose lid turns on its hinge: 90 is open, 0 is shut. Lines of
 *  text show on the screen while it faces you. */
export function Laptop({ x, y, w, d, lid = 90, lines = [], hot = false, dim = false }: {
  x: number; y: number; w: number; d: number; lid?: number; lines?: [string, string][]; hot?: boolean; dim?: boolean;
}) {
  const c = useIso();
  const SH = 5.6;
  const B = 0.5;
  const a = (lid * Math.PI) / 180;
  const top = (xx: number): V3 => [xx, y + SH * Math.cos(a), B + SH * Math.sin(a)];
  const hinge = (xx: number): V3 => [xx, y, B];
  const back = ([px_, py, pz]: V3): V3 => [px_, py - 0.3 * Math.sin(a), pz + 0.3 * Math.cos(a)];
  const screenSide = Math.sin(a) - Math.cos(a) > 0;
  const inset = 0.35;
  const sTop = (xx: number): V3 => [xx, y + (SH - inset) * Math.cos(a), B + (SH - inset) * Math.sin(a)];
  const sBot = (xx: number): V3 => [xx, y + 0.35 * Math.cos(a), B + 0.35 * Math.sin(a)];
  return (
    <G opacity={dim ? 0.55 : 1}>
      <Box from={[x, y, 0]} to={[x + w, y + d, B]} stroke={hot ? mix(HOT, 55, "transparent") : c.line} />
      <Flat x0={x + 0.7} y0={y + 0.9} x1={x + w - 0.7} y1={y + 3.7} z={B} fill={c.chip2} />
      <Flat x0={x + w / 2 - 1.3} y0={y + 4.3} x1={x + w / 2 + 1.3} y1={y + d - 0.5} z={B} fill={c.chip2} />
      <Polygon points={pts(top(x), top(x + w), back(top(x + w)), back(top(x)))} fill={c.face.top} stroke={c.line} />
      <Polygon points={pts(hinge(x + w), top(x + w), back(top(x + w)), back(hinge(x + w)))} fill={c.face.right} stroke={c.line} />
      {screenSide ? (
        <Polygon points={pts(hinge(x), hinge(x + w), top(x + w), top(x))} fill={c.face.front} stroke={c.line} />
      ) : (
        <Polygon points={pts(back(hinge(x)), back(hinge(x + w)), back(top(x + w)), back(top(x)))} fill={c.face.top} stroke={c.line} />
      )}
      {screenSide && (
        <>
          <Polygon points={pts(sBot(x + inset), sBot(x + w - inset), sTop(x + w - inset), sTop(x + inset))} fill={SCREEN} />
          <G transform={onPlane(sTop(x + 0.75), [1, 0, 0], [0, -Math.cos(a), -Math.sin(a)])}>
            {lines.map(([text, color], i) => (
              <SvgText key={i} y={12 + i * 12} fill={color} fontFamily={MONO} fontSize={8}>{text}</SvgText>
            ))}
          </G>
        </>
      )}
    </G>
  );
}

export function Tower({ x, y, w, d, h, busy = false, dim = false }: { x: number; y: number; w: number; d: number; h: number; busy?: boolean; dim?: boolean }) {
  const c = useIso();
  return (
    <G opacity={dim ? 0.55 : 1}>
      <Box from={[x, y, 0]} to={[x + w, y + d, h]} />
      <G transform={onFront(x, y + d, h)}>
        {[0, 1, 2, 3, 4].map((i) => (
          <Line key={i} x1={S * 0.8} x2={S * (w - 0.8)} y1={S * (1.4 + i * 0.45)} y2={S * (1.4 + i * 0.45)} stroke={c.line} strokeLinecap="round" />
        ))}
        <Circle cx={S * (w - 0.8)} cy={S * 0.65} r={2.2} fill={busy ? OK : c.chip2} />
      </G>
    </G>
  );
}

export function Phone({ x, y, w, d, h, busy = false, dim = false }: { x: number; y: number; w: number; d: number; h: number; busy?: boolean; dim?: boolean }) {
  return (
    <G opacity={dim ? 0.55 : 1}>
      <Box from={[x, y, 0]} to={[x + w, y + d, h]} />
      <Flat x0={x + 0.22} y0={y + 0.3} x1={x + w - 0.22} y1={y + d - 0.3} z={h} fill={busy ? "#16191c" : SCREEN} />
    </G>
  );
}

type RectArea = { x: number; y: number; w: number; d: number };

// Where the segment a→b leaves rectangle r (a inside), as a fraction of it.
function exitAt(a: [number, number], b: [number, number], r: RectArea, pad: number) {
  let u = 1;
  const lo = [r.x - pad, r.y - pad];
  const hi = [r.x + r.w + pad, r.y + r.d + pad];
  for (const i of [0, 1]) {
    const dv = b[i] - a[i];
    if (dv > 0) u = Math.min(u, (hi[i] - a[i]) / dv);
    else if (dv < 0) u = Math.min(u, (lo[i] - a[i]) / dv);
  }
  return Math.max(0, u);
}

/** A thread on the floor between two devices, from the edge of one to the
 *  edge of the other (never under either); marches while `hot`. */
export function Thread({ a, b, from, to, hot = false }: { a: [number, number]; b: [number, number]; from?: RectArea; to?: RectArea; hot?: boolean }) {
  const c = useIso();
  const u0 = from ? exitAt(a, b, from, 0.5) : 0;
  const u1 = to ? 1 - exitAt(b, a, to, 0.5) : 1;
  const at = (u: number) => proj(a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u, 0);
  const [x1, y1] = at(u0);
  const [x2, y2] = at(u1);
  return <Line x1={x1} y1={y1} x2={x2} y2={y2} stroke={hot ? c.hi : c.line} strokeOpacity={hot ? 0.6 : 1} strokeWidth={1.2} strokeDasharray="3 5" strokeDashoffset={hot ? -((c.t * 16) % 8) : 0} />;
}

/** A cube's or card's shadow on the floor. */
export function Shadow({ at: [x, y], r, opacity = 1 }: { at: V3; r: number; opacity?: number }) {
  const c = useIso();
  return (
    <G opacity={0.07 * opacity}>
      <Flat x0={x - r} y0={y - r} x1={x + r} y1={y + r} z={0} fill={c.hi} />
    </G>
  );
}

/** A device's name and memory, on the floor in front of it. */
export function Label({ at, name, sub, pct, warn = false }: { at: V3; name: string; sub: string; pct: number; warn?: boolean }) {
  const c = useIso();
  const [cx, cy] = proj(...at);
  return (
    <G transform={`translate(${cx.toFixed(1)} ${(cy + 24).toFixed(1)})`}>
      <SvgText textAnchor="middle" fontSize={12.5} fontWeight="500" fill={c.hi}>{name}</SvgText>
      <SvgText textAnchor="middle" y={16} fontSize={10.5} fontFamily={MONO} fill={warn ? HOT : c.mut}>{sub}</SvgText>
      <Rect x={-28} y={24} width={56} height={3} rx={1.5} fill={c.chip2} />
      <Rect x={-28} y={24} width={56 * clamp(pct)} height={3} rx={1.5} fill={warn ? HOT : c.hi} opacity={warn ? 1 : 0.7} />
    </G>
  );
}

/** A pencilled note: a short dashed leader from a point, then the words. */
export function Callout({ at, dx, dy, children, show = true }: { at: V3; dx: number; dy: number; children: string; show?: boolean }) {
  const c = useIso();
  if (!show) return null;
  const [x, y] = proj(...at);
  const right = dx >= 0;
  return (
    <G>
      <Circle cx={x} cy={y} r={2} fill={c.mut} />
      <Path d={`M ${x} ${y} L ${x + dx * 0.6} ${y + dy} L ${x + dx} ${y + dy}`} stroke={c.mut} strokeOpacity={0.7} strokeDasharray="2 3" fill="none" />
      <SvgText x={x + dx + (right ? 5 : -5)} y={y + dy + 3.5} textAnchor={right ? "start" : "end"} fontFamily={MONO} fontSize={10.5} fill={c.mut}>{children}</SvgText>
    </G>
  );
}

/** Heat coming off something working too hard: three wisps rising in turn. */
export function Heat({ at, show }: { at: V3; show: boolean }) {
  const c = useIso();
  if (!show) return null;
  const [x, y] = proj(...at);
  return (
    <G transform={`translate(${x} ${y})`}>
      {[-22, 0, 22].map((dx, i) => {
        const u = (((c.t - i * 0.35) % 1.3) + 1.3) % 1.3 / 1.3;
        return (
          <Path key={dx} d={`M ${dx} 0 q 5 -6 0 -12 q -5 -6 0 -12`} transform={`translate(0 ${(4 - 14 * u).toFixed(1)})`} opacity={(Math.sin(Math.PI * u) * 0.9).toFixed(2)}
            stroke={HOT} strokeWidth={1.4} strokeLinecap="round" fill="none" />
        );
      })}
    </G>
  );
}

/** A scene's frame: the theme's colours at clock time `t`, scaled to the width it's given. */
export function IsoFrame({ view, t, label, children }: { view: [number, number, number, number]; t: number; label: string; children: ReactNode }) {
  const [x, y, w, h] = view;
  return (
    <IsoProvider t={t}>
      <View style={{ width: "100%", aspectRatio: w / h }} accessible accessibilityRole="image" accessibilityLabel={label}>
        <Svg width="100%" height="100%" viewBox={`${x} ${y} ${w} ${h}`} fill="none">{children}</Svg>
      </View>
    </IsoProvider>
  );
}
