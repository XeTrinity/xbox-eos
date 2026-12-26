import clsx from "clsx";
import { ExternalLink, Gamepad2, RotateCcw } from "lucide-react";
import { useEffect, useState } from "react";
import type { PageProps } from "./app";
import * as native from "./native";
import { Pad } from "./pad";
import { Button } from "./ui/button";
import { usePad } from "./use-pad";

const groups: { name: string; ids: string[]; prefix?: string }[] = [
  { name: "Buttons", ids: ["a", "b", "x", "y", "start", "back", "guide"] },
  { name: "Shoulders", ids: ["lb", "rb", "lt", "rt"] },
  { name: "D-pad", ids: ["up", "down", "left", "right"], prefix: "D-pad " },
  { name: "Left stick", ids: ["left-up", "left-down", "left-left", "left-right", "ls"], prefix: "Left stick " },
  { name: "Right stick", ids: ["right-up", "right-down", "right-left", "right-right", "rs"], prefix: "Right stick " },
];

const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** What stands for each control: shown, tried out and changed. */
export function Controller({ tell }: Pick<PageProps, "tell">) {
  const [controls, setControls] = useState<native.Controls>();
  const [asking, setAsking] = useState<string | null>(null);
  const update = (work: Promise<native.Controls>) => {
    setAsking(null);
    work.then(setControls, (e) => tell("The controls were not changed", String(e)));
  };
  useEffect(() => {
    void native.controls().then(setControls);
  }, []);

  const asked = controls?.controls.find((c) => c.id === asking);
  const { held, gamepad } = usePad(controls, asking !== null, (pressed) => {
    if (!asked || !pressed) return setAsking(null);
    if ("key" in pressed) update(native.bindKey(asked.id, pressed.key));
    else if (asked.button) update(native.bindButton(asked.id, pressed.button));
  });
  const pick = (id: string) => setAsking(asking === id ? null : id);

  return (
    <>
      <div className="px-4 pt-5 pb-4">
        <Pad held={held} asking={asking} onPick={pick} />
        <p className="mt-3 min-h-5 text-center text-[13px]" role="status">
          {asked && `Press a key${asked.button ? " or a gamepad button" : ""} for ${asked.name}`}
        </p>
      </div>
      <div className="columns-2 gap-10 px-4 pt-4 max-[900px]:columns-1">
        {groups.map(({ name, ids, prefix = "" }) => (
          <div key={name} className="mb-5 break-inside-avoid">
            <h3 className="mb-1 text-[12px] text-muted">{name}</h3>
            {ids.map((id) => {
              const c = controls?.controls.find((c) => c.id === id);
              if (!c) return null;
              return (
                <button
                  key={id}
                  type="button"
                  onClick={() => pick(id)}
                  className="-mx-2 flex h-8 w-[calc(100%+16px)] items-center gap-1.5 rounded-ui px-2 text-left text-[13px] hover:bg-raised"
                >
                  <span className="mr-auto truncate">{capital(c.name.startsWith(prefix) ? c.name.slice(prefix.length) : c.name)}</span>
                  {asking === id ? (
                    <span className="text-accent">Press…</span>
                  ) : (
                    <>
                      {gamepad && c.button && <span className="truncate text-[12px] text-muted">{c.button.label}</span>}
                      {c.keys.map((k) => (
                        <kbd key={k.name} className="rounded-ui border border-line bg-ground px-1.5 font-sans text-[12px] whitespace-nowrap">
                          {k.name === "Backtick" ? "`" : k.label}
                        </kbd>
                      ))}
                      {c.keys.length === 0 && <span className="text-[12px] text-muted">No key</span>}
                    </>
                  )}
                </button>
              );
            })}
          </div>
        ))}
      </div>
      <div className="flex min-h-13 items-center gap-3 px-4 text-[13px] text-muted">
        <Gamepad2 className={clsx("size-4 shrink-0", gamepad && "text-good")} />
        <span className="mr-auto truncate">{gamepad ?? "No gamepad"}</span>
        {controls?.changed && (
          <Button look="ghost" onClick={() => update(native.resetControls())}>
            <RotateCcw />
            Put all back
          </Button>
        )}
      </div>
      {controls?.game_bar && (
        <div className="flex min-h-13 items-center gap-3 px-4 py-2.5 text-[13px]">
          <p className="mr-auto">If the guide button opens Game Bar, turn that off in Windows settings.</p>
          <Button aria-label="Open Windows settings" onClick={() => native.openGameBarSettings()}>
            <ExternalLink />
            Open
          </Button>
        </div>
      )}
    </>
  );
}
