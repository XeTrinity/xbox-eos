import clsx from "clsx";
import { Check, Folder, FolderOpen, FolderPlus, Pipette, RotateCcw, Scale, Trash2, X } from "lucide-react";
import { useCallback, useState } from "react";
import type { PageProps } from "./app";
import { ConsoleOptions } from "./console-options";
import { Controller } from "./controller";
import { size } from "./game";
import * as native from "./native";
import { Column, Group, Page, Row } from "./page";
import { Button } from "./ui/button";
import { Choice } from "./ui/choice";
import { Dialog } from "./ui/dialog";
import { Slider } from "./ui/slider";
import { Switch } from "./ui/switch";

const accents = [
  ["Green", "#5ccb74"],
  ["Blue", "#52a8ff"],
  ["Violet", "#a78bfa"],
  ["Pink", "#f472b6"],
  ["Red", "#ff6b6b"],
  ["Orange", "#ff984a"],
  ["Teal", "#2dd4bf"],
  ["White", "#ededed"],
] as const;

const mice = [
  { value: "off", name: "Off", what: "The mouse only brings up the bar." },
  { value: "pointer", name: "Pointer", what: "What you point at is selected. Click to open it." },
  { value: "stick", name: "Stick", what: "Click the picture, and the mouse is the left stick. Esc gives it back." },
] as const satisfies { value: native.Mouse; [more: string]: unknown }[];

const regions: { value: native.Region; name: string }[] = [
  { value: "free", name: "Region free" },
  { value: "north-america", name: "North America" },
  { value: "europe", name: "Europe" },
  { value: "australia", name: "Australia" },
  { value: "japan", name: "Japan" },
  { value: "korea", name: "Korea" },
];

export function SettingsPage({ prefs, running, change, tell, attempt }: PageProps) {
  const [asking, setAsking] = useState(false);
  const [resets, setResets] = useState(0);
  const reset = async () => {
    setAsking(false);
    await attempt("Your console was not changed", native.resetConsole());
    setResets((n) => n + 1);
  };
  const flip = (name: string, which: "mute" | "fullscreen" | "fast_drives", what?: string) => (
    <Row
      name={
        <>
          {name}
          {what && <p className="mt-0.5 font-normal text-pretty text-muted">{what}</p>}
        </>
      }
    >
      <Switch name={name} on={prefs[which]} onChange={(on) => change({ [which]: on })} />
    </Row>
  );
  // It grows while the console is on.
  const known = running === null && prefs.cache > 0;
  return (
    <Page name="Settings">
      <Column>
        <Group name="Appearance">
          <Row name="Accent colour">
            <Accents chosen={prefs.accent} onChoose={(accent) => change({ accent })} />
          </Row>
        </Group>
        <Group name="Sound">
          <Volume value={prefs.volume} mute={prefs.mute} onChange={(volume) => change({ volume })} />
          {flip("Start muted", "mute")}
        </Group>
        <Group name="Picture">
          {flip("Start in full screen", "fullscreen")}
        </Group>
        <Group name="Loading">
          {flip("Faster drives", "fast_drives", "Experimental. Games load a little sooner, but some may misbehave.")}
        </Group>
        <Group name="Region">
          <Row
            name={
              <>
                Console region
                <p className="mt-0.5 font-normal text-pretty text-muted">
                  {prefs.update === null
                    ? "Only if the source is Microsoft. A custom NAND keeps its own region."
                    : prefs.region === "free"
                      ? "Games from every region start."
                      : "Games made only for other regions say “Wrong Region” and do not start."}
                </p>
              </>
            }
          >
            <Choice name="Console region" value={prefs.region} options={regions} onChange={(region) => change({ region })} />
          </Row>
        </Group>
        <ConsoleOptions prefs={prefs} running={running} tell={tell} resets={resets} />
        <Group name="Controller">
          <Controller tell={tell} />
        </Group>
        <Group name="Mouse">
          <Row
            name={
              <>
                In the dashboard and the Guide
                <p className="mt-0.5 font-normal text-pretty text-muted">{mice.find((m) => m.value === prefs.mouse)?.what}</p>
              </>
            }
          >
            <Choice name="Mouse in the dashboard and the Guide" value={prefs.mouse} options={[...mice]} onChange={(mouse) => change({ mouse })} />
          </Row>
        </Group>
        <Group name="Game folders">
          {prefs.folders.map((f) => (
            <div key={f} className="flex h-11 items-center gap-3 pr-1.5 pl-4 text-[13px]">
              <Folder className="size-3.5 shrink-0 text-muted" />
              <span className="min-w-0 flex-1 truncate" title={f}>
                {f}
              </span>
              <Button
                look="ghost"
                aria-label={`Take ${f} off the list`}
                title="Take it off the list. Nothing is deleted."
                onClick={() => attempt("The folder is still on the list", native.removeFolder(f))}
              >
                <X />
              </Button>
            </div>
          ))}
          <div className="p-1.5">
            <Button look="ghost" onClick={() => attempt("The folder was not added", native.addFolder())}>
              <FolderPlus />
              Add folder
            </Button>
          </div>
        </Group>
        <Group name="Your files">
          <Row name={<span className="break-all select-text">{prefs.home}</span>}>
            <Button onClick={() => native.openHome()}>
              <FolderOpen />
              Open
            </Button>
          </Row>
          <Row name="Cache">
            {known && <span className="text-[13px] text-muted tabular-nums">{size(prefs.cache)}</span>}
            <Button
              disabled={!known}
              title={running ? "Turn the console off first" : undefined}
              onClick={() => attempt("The cache was not cleared", native.clearCache())}
            >
              <Trash2 />
              Clear
            </Button>
          </Row>
          {prefs.own_console && (
            <Row
              name={
                <>
                  Custom NAND
                  <p className="mt-0.5 font-normal text-pretty text-muted">Go back to how it is in your NAND backup.</p>
                </>
              }
            >
              <Button disabled={running !== null} title={running ? "Turn the console off first" : undefined} onClick={() => setAsking(true)}>
                <RotateCcw />
                Go back
              </Button>
            </Row>
          )}
        </Group>
        <Group name="About">
          <Row name="xbox-eos">
            <Button onClick={() => native.openLicenses().catch((e) => tell("The licenses cannot be shown", String(e)))}>
              <Scale />
              Open source licenses
            </Button>
          </Row>
        </Group>
      </Column>
      <Dialog
        open={asking}
        onClose={() => setAsking(false)}
        title="Go back to your NAND backup?"
        close="Cancel"
        actions={
          <Button look="primary" onClick={reset}>
            Go back
          </Button>
        }
      >
        <p className="text-[13px] text-pretty text-muted">
          The system updates your console has installed and the changes to its settings are lost. What is on its drives stays.
        </p>
      </Dialog>
    </Page>
  );
}

function Volume({ value, mute, onChange }: { value: number; mute: boolean; onChange: (value: number) => void }) {
  const [moving, setMoving] = useState<number | null>(null);
  const shown = moving ?? value;
  const settle = (v: number) => {
    setMoving(null);
    onChange(v);
  };
  return (
    <Row name="Volume">
      <Slider name="Volume" value={shown} disabled={mute} onChange={setMoving} onSettle={settle} />
      <span className="w-9 text-right text-[13px] text-muted tabular-nums">{Math.round(shown * 100)}%</span>
    </Row>
  );
}

function Accents({ chosen, onChoose }: { chosen: string; onChoose: (accent: string) => void }) {
  const own = !accents.some(([, a]) => a === chosen);
  const box = "flex size-7 items-center justify-center rounded-ui border";
  // React's `onChange` comes with every move in the picker, the element's own
  // `change` once it closes.
  const picker = useCallback(
    (input: HTMLInputElement) => {
      const done = () => onChoose(input.value);
      input.addEventListener("change", done);
      return () => input.removeEventListener("change", done);
    },
    [onChoose],
  );
  return (
    <div className="flex flex-wrap gap-0.5">
      {accents.map(([name, a]) => (
        <button
          key={a}
          type="button"
          title={name}
          aria-label={name}
          aria-pressed={a === chosen}
          onClick={() => onChoose(a)}
          className={clsx(box, a === chosen ? "border-ink" : "border-transparent hover:border-strong")}
        >
          <span className="flex size-[18px] items-center justify-center" style={{ background: a }}>
            {a === chosen && <Check className="size-3 stroke-3 text-on-accent" />}
          </span>
        </button>
      ))}
      <label title="Your own" className={clsx(box, "relative ml-1.5 focus-within:border-accent", own ? "border-ink" : "border-line hover:border-strong")}>
        {own ? <span className="size-[18px]" style={{ background: chosen }} /> : <Pipette className="size-3.5 text-muted" />}
        <input
          ref={picker}
          key={chosen}
          type="color"
          defaultValue={chosen}
          aria-label="Your own colour"
          onInput={(e) => document.documentElement.style.setProperty("--color-accent", e.currentTarget.value)}
          className="absolute inset-0 size-full opacity-0"
        />
      </label>
    </div>
  );
}
