import clsx from "clsx";
import type { ReactNode } from "react";

/** What is held or pushed now. */
export type Held = {
  ids: string[];
  /** From -1 to 1, left x and y, then right; up is 1. */
  sticks: [number, number, number, number];
  /** From 0 to 1. */
  triggers: [number, number];
};

type At = [x: number, y: number];

const CENTRE = 150;
const FACES: At = [222, 72];
const CROSS: At = [114, 112];
const STICKS: { id: string; way: string; at: At; axis: 0 | 2 }[] = [
  { id: "ls", way: "left", at: [78, 72], axis: 0 },
  { id: "rs", way: "right", at: [186, 112], axis: 2 },
];
const WAYS: [way: string, dx: number, dy: number][] = [
  ["up", 0, -1],
  ["down", 0, 1],
  ["left", -1, 0],
  ["right", 1, 0],
];
/** Around the shoulder and the end of each grip. */
const GRIPS = [-1, 1].map((side) => {
  const round: [number, number, number][] = [
    [CENTRE + side * 73, 78, 46],
    [CENTRE + side * 104, 150, 26],
  ];
  return Array.from({ length: 72 }, (_, i) => {
    const [dx, dy] = [Math.cos((i / 36) * Math.PI), Math.sin((i / 36) * Math.PI)];
    const far = ([x, y, r]: [number, number, number]) => x * dx + y * dy + r;
    const [x, y, r] = far(round[0]!) > far(round[1]!) ? round[0]! : round[1]!;
    return `${(x + dx * r).toFixed(1)},${(y + dy * r).toFixed(1)}`;
  }).join(" ");
});

type Props = { held: Held; asking: string | null; onPick: (id: string) => void };

/** A drawing of the controller that moves with the real one, and on which each
 * control can be picked. The list below it is for those without a mouse. */
export function Pad({ held, asking, onPick }: Props) {
  const on = (id: string) => held.ids.includes(id);
  const part = (id: string, shape: ReactNode) => (
    <g
      key={id}
      onClick={() => onPick(id)}
      className={clsx("stroke-transparent hover:stroke-ink", asking === id && "animate-pulse stroke-accent hover:stroke-accent")}
      strokeWidth="1.5"
    >
      {shape}
    </g>
  );
  const fill = (id: string, off: string) => (on(id) ? "fill-accent" : off);
  const mark = (id: string) => clsx("pointer-events-none stroke-none", on(id) ? "fill-on-accent" : "fill-muted");

  return (
    <svg viewBox="0 0 300 182" className="mx-auto w-full max-w-[440px]" aria-hidden>
      {(["lt", "rt"] as const).map((id, i) => {
        const x = i === 0 ? 60 : 202;
        const height = 15 * held.triggers[i]!;
        return part(
          id,
          <>
            <rect x={x} y="2" width="38" height="15" rx="2" className="fill-raised" />
            <rect x={x} y={17 - height} width="38" height={height} rx="2" className="pointer-events-none fill-accent stroke-none" />
          </>,
        );
      })}
      {part("lb", <rect x="52" y="21" width="56" height="9" rx="2" className={fill("lb", "fill-line")} />)}
      {part("rb", <rect x="192" y="21" width="56" height="9" rx="2" className={fill("rb", "fill-line")} />)}
      {GRIPS.map((points) => (
        <polygon key={points} points={points} className="fill-raised" />
      ))}
      <rect x="74" y="32" width="152" height="102" rx="8" className="fill-raised" />

      {STICKS.map(({ id, way, at: [x, y], axis }) => {
        const [dx, dy] = [held.sticks[axis] * 7, -held.sticks[axis + 1]! * 7];
        return (
          <g key={id}>
            <circle cx={x} cy={y} r="21" className="fill-ground" />
            <circle cx={x + dx} cy={y + dy} r="14" className={fill(id, "fill-line")} />
            <circle
              cx={x + dx}
              cy={y + dy}
              r="10"
              strokeWidth="1.2"
              className={clsx("fill-none", Math.hypot(dx, dy) > 1 ? "stroke-accent" : "stroke-strong")}
            />
            {WAYS.map(([to, ax, ay]) =>
              part(`${way}-${to}`, <circle cx={x + ax * 16.5} cy={y + ay * 16.5} r="6" className="fill-transparent" />),
            )}
            {part(id, <circle cx={x} cy={y} r="9" className="fill-transparent" />)}
          </g>
        );
      })}

      <circle cx={CROSS[0]} cy={CROSS[1]} r="20" className="fill-ground" />
      <path d={`M${CROSS[0] - 17} ${CROSS[1]}h34M${CROSS[0]} ${CROSS[1] - 17}v34`} strokeWidth="11" className="stroke-line" />
      {WAYS.map(([id, dx, dy]) =>
        part(
          id,
          <rect
            x={CROSS[0] + dx * 11.5 - 5.5}
            y={CROSS[1] + dy * 11.5 - 5.5}
            width="11"
            height="11"
            className={fill(id, "fill-transparent")}
          />,
        ),
      )}

      {(
        [
          ["a", 0, 1],
          ["b", 1, 0],
          ["x", -1, 0],
          ["y", 0, -1],
        ] as const
      ).map(([id, dx, dy]) => {
        const [x, y] = [FACES[0] + dx * 18, FACES[1] + dy * 18];
        return part(
          id,
          <>
            <circle cx={x} cy={y} r="8.5" className={fill(id, "fill-ground")} />
            <text x={x} y={y + 3.5} textAnchor="middle" className={clsx(mark(id), "text-[10px] font-semibold")}>
              {id.toUpperCase()}
            </text>
          </>,
        );
      })}

      {(
        [
          ["back", 130, -1],
          ["start", 170, 1],
        ] as const
      ).map(([id, x, side]) =>
        part(
          id,
          <>
            <circle cx={x} cy="72" r="6.5" className={fill(id, "fill-ground")} />
            <path d={`M${x + 2.6 * side} 72l${-4.3 * side} -2.4v4.8z`} className={mark(id)} />
          </>,
        ),
      )}
      {part(
        "guide",
        <>
          <circle cx={CENTRE} cy="58" r="11" className={fill("guide", "fill-ground")} />
          <circle cx={CENTRE} cy="58" r="4" className={mark("guide")} />
        </>,
      )}
    </svg>
  );
}
