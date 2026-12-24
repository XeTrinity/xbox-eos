import { useEffect, useEffectEvent, useState } from "react";
import type { Controls } from "./native";
import type { Held } from "./pad";

const STILL: Held = { ids: [], sticks: [0, 0, 0, 0], triggers: [0, 0] };
/** How far a gamepad's trigger or stick has to go to count as held. */
const HELD = 0.12;

/** What a stick's direction does: its axis in `Held.sticks`, and which way. */
const PUSHES: Record<string, [axis: number, to: 1 | -1]> = {
  "left-left": [0, -1],
  "left-right": [0, 1],
  "left-down": [1, -1],
  "left-up": [1, 1],
  "right-left": [2, -1],
  "right-right": [2, 1],
  "right-down": [3, -1],
  "right-up": [3, 1],
};

type Pressed = { key: string } | { button: string };

/** Follows the keyboard and the gamepad as the console would. While `asking`,
 * whatever is pressed goes to `take` and does nothing else on the page. Escape
 * is told as no key. */
export function usePad(controls: Controls | undefined, asking: boolean, take: (pressed: Pressed | null) => void) {
  const [held, setHeld] = useState(STILL);
  const [gamepad, setGamepad] = useState<string | null>(null);
  const pressed = useEffectEvent((p: Pressed | null) => {
    if (asking) take(p);
    return asking;
  });

  const asked = useEffectEvent(() => asking);

  useEffect(() => {
    if (!controls) return;
    const keys = new Set<string>();
    const named = (e: KeyboardEvent) => controls.keys[e.key.length === 1 ? e.key.toUpperCase() : e.key] ?? controls.keys[e.code];
    // The key that was taken last, for as long as it is down: it repeats, and
    // would press the button that has the focus.
    let taken: string | null = null;
    const down = (e: KeyboardEvent) => {
      const key = named(e);
      // The key that chose a control is still down, and is not the answer.
      if (e.repeat && asked()) taken = e.code;
      else if ((key || e.key === "Escape") && pressed(key ? { key } : null)) taken = e.code;
      if (taken === e.code) {
        e.preventDefault();
        e.stopPropagation();
      } else if (key) {
        keys.add(key);
      }
    };
    const up = (e: KeyboardEvent) => {
      if (taken === e.code) taken = null;
      const key = named(e);
      if (key) keys.delete(key);
    };
    const leave = () => {
      taken = null;
      keys.clear();
    };

    let before: boolean[] = [];
    let last = "";
    let frame = requestAnimationFrame(function follow() {
      frame = requestAnimationFrame(follow);
      const pad = navigator.getGamepads().find((p) => p?.mapping === "standard") ?? null;
      const now = pad?.buttons.map((b) => b.pressed) ?? [];
      const fresh = controls.buttons.find((_, i) => now[i] && !before[i]);
      before = now;
      if (fresh) pressed({ button: fresh });

      const next: Held = { ids: [], sticks: [0, 0, 0, 0], triggers: [0, 0] };
      for (const c of controls.controls) {
        const value = c.button ? (pad?.buttons[controls.buttons.indexOf(c.button.name)]?.value ?? 0) : 0;
        const key = c.keys.some((k) => keys.has(k.name));
        const push = PUSHES[c.id];
        if (push && key) next.sticks[push[0]]! += push[1];
        if (c.id === "lt") next.triggers[0] = key ? 1 : value;
        if (c.id === "rt") next.triggers[1] = key ? 1 : value;
        if (key || value > HELD) next.ids.push(c.id);
      }
      pad?.axes.slice(0, 4).forEach((a, i) => {
        if (next.sticks[i] === 0 && Math.abs(a) > HELD) next.sticks[i] = i % 2 ? -a : a;
      });
      const told = JSON.stringify([next, pad?.id]);
      if (told !== last) {
        last = told;
        setHeld(next);
        setGamepad(pad && pad.id.replace(/\s*\(.*\)$/, ""));
      }
    });
    window.addEventListener("keydown", down, true);
    window.addEventListener("keyup", up, true);
    window.addEventListener("blur", leave);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("keydown", down, true);
      window.removeEventListener("keyup", up, true);
      window.removeEventListener("blur", leave);
    };
  }, [controls]);
  return { held, gamepad };
}
