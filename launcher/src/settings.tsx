import clsx from "clsx";
import { Check, Folder, FolderOpen, FolderPlus, Pipette, Scale, Trash2, X } from "lucide-react";
import { useCallback, useState } from "react";
import type { PageProps } from "./app";
import { Controller } from "./controller";
import { size } from "./game";
import * as native from "./native";
import { Column, Group, Page, Row } from "./page";
import { Button } from "./ui/button";
import { Slider } from "./ui/slider";
import { Switch } from "./ui/switch";

const accents = [
  ["Blue", "#52a8ff"],
  ["Violet", "#a78bfa"],
  ["Pink", "#f472b6"],
  ["Red", "#ff6b6b"],
  ["Orange", "#ff984a"],
  ["Green", "#5ccb74"],
  ["Teal", "#2dd4bf"],
  ["White", "#ededed"],
] as const;

export function SettingsPage({ prefs, running, change, tell, attempt }: PageProps) {
  const flip = (name: string, about: string, which: "mute" | "fullscreen" | "software" | "parallel" | "strict") => (
    <Row name={name} about={about}>
      <Switch name={name} on={prefs[which]} onChange={(on) => change({ [which]: on })} />
    </Row>
  );
  const [licenses, setLicenses] = useState<string>();
  // It grows while the console is on.
  const known = running === null && prefs.cache > 0;
  if (licenses) {
    return (
      <Page key="licenses" name="Licenses" back={() => setLicenses(undefined)}>
        <pre className="px-6 py-6 font-mono text-[12px] wrap-anywhere whitespace-pre-wrap text-muted select-text">{licenses}</pre>
      </Page>
    );
  }
  return (
    <Page name="Settings">
      <Column>
        {running && <p className="text-[13px] text-muted">The console is on. It takes up what you change here when it starts next.</p>}
        <Group name="Appearance">
          <Row name="Accent colour" about="Here and in the console's window">
            <Accents chosen={prefs.accent} onChoose={(accent) => change({ accent })} />
          </Row>
        </Group>
        <Group name="Sound">
          <Volume value={prefs.volume} mute={prefs.mute} onChange={(volume) => change({ volume })} />
          {flip("Mute", "Start the console without sound", "mute")}
        </Group>
        <Group name="Picture">
          {flip("Full screen", "Fill the screen when the console starts", "fullscreen")}
          {flip("Draw without the graphics card", "Exact, but far too slow to play", "software")}
        </Group>
        <Group name="Controller">
          <Controller tell={tell} />
        </Group>
        <Group name="Library folders">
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
          <Row name="Disc images" about={prefs.folders.length ? undefined : "Folders whose games the library shows"}>
            <Button onClick={() => attempt("The folder was not added", native.addFolder())}>
              <FolderPlus />
              Add folder
            </Button>
          </Row>
        </Group>
        <Group name="Emulation">
          {flip(
            "Use several processor cores",
            "Runs the console's processors side by side. Turn it off if a game misbehaves; it is slower then.",
            "parallel",
          )}
          {flip("Stop at missing hardware", "For work on xbox-eos: stop at the first part of the console that is not emulated.", "strict")}
        </Group>
        <Group name="Your files">
          <Row
            name={<span className="break-all select-text">{prefs.home}</span>}
            about="Your console, hard drives, quick saves and these settings. To carry xbox-eos with you, make a folder called user next to the program and move everything in there."
          >
            <Button onClick={() => native.openHome()}>
              <FolderOpen />
              Open
            </Button>
          </Row>
          <Row name="Cache" about={`Makes games load faster, and fills as you play.${known ? ` Takes ${size(prefs.cache)}.` : ""}`}>
            <Button
              disabled={!known}
              title={running ? "Turn the console off first" : undefined}
              onClick={() => attempt("The cache was not cleared", native.clearCache())}
            >
              <Trash2 />
              Clear
            </Button>
          </Row>
        </Group>
        <Group name="About">
          <Row name="Licenses" about="xbox-eos is free software under the GPL, version 3 or later, and contains the work of many others.">
            <Button onClick={() => native.licenses().then(setLicenses, (e) => tell("The licenses cannot be shown", String(e)))}>
              <Scale />
              Show
            </Button>
          </Row>
        </Group>
      </Column>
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
