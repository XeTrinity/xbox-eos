import { useCallback, useEffect, useRef, useState } from "react";
import type { PageProps } from "./app";
import * as native from "./native";
import { Group, Row } from "./page";
import { Choice } from "./ui/choice";
import { Select } from "./ui/select";
import { Switch } from "./ui/switch";

const numbered = (all: [number, string][]) => all.map(([value, name]) => ({ value, name }));
const plain = (all: string[]) => all.map((name) => ({ value: name, name }));

/** The console's own settings, which its dashboard changes too. They are read again with each new number of `resets`. */
export function ConsoleOptions({ prefs, running, tell, resets }: Pick<PageProps, "prefs" | "running" | "tell"> & { resets: number }) {
  // Undefined until they have been read.
  const [options, setOptions] = useState<native.ConsoleOptions | null>();
  const [trouble, setTrouble] = useState<string>();
  const busy = running !== null;

  // What was read before the last change, or for another console, is of no use.
  const newest = useRef(0);
  const changing = useRef(0);

  const look = useCallback(async () => {
    if (changing.current > 0) return;
    const mine = ++newest.current;
    const show = (options: native.ConsoleOptions | null, trouble?: string) => {
      if (mine !== newest.current) return;
      setOptions(options);
      setTrouble(trouble);
    };
    await native.consoleOptions().then(show, (e) => show(null, String(e)));
  }, []);
  // Not whenever the preferences are new: it reads the whole NAND backup.
  useEffect(() => void look(), [look, prefs.update, prefs.ready, busy, resets]);

  if (options === undefined) return null;
  if (options === null) {
    return (
      <Group name="Console">
        <Row name={<Note>{trouble ?? "Set up a console first."}</Note>} />
      </Group>
    );
  }
  const { now, choices } = options;
  const change = (c: Partial<native.DashboardOptions>) => {
    setOptions({ choices, now: { ...now, ...c } });
    newest.current++;
    changing.current++;
    native
      .changeConsoleOptions(c)
      .catch((e) => tell("The setting was not changed", String(e)))
      .then(() => {
        changing.current--;
        return look();
      });
  };
  const flip = (name: string, which: "daylight_saving" | "first_setup" | "sounds") => (
    <Row name={name}>
      <Switch name={name} on={now[which]} onChange={(on) => change({ [which]: on })} disabled={busy} />
    </Row>
  );
  return (
    <Group name="Console">
      <Row
        name={
          <Note>
            {busy
              ? "Turn the console off to change these here, or change them in its dashboard."
              : "The same settings as in the console's dashboard."}
          </Note>
        }
      />
      <Row name="Language">
        <Select
          name="Language"
          value={now.language}
          options={numbered(choices.languages)}
          onChange={(language) => change({ language })}
          disabled={busy}
        />
      </Row>
      <Row name="Country">
        <Select
          name="Country"
          value={now.country}
          options={numbered(choices.countries)}
          onChange={(country) => change({ country })}
          disabled={busy}
        />
      </Row>
      <Row name="Resolution">
        <Select name="Resolution" value={now.size} options={plain(choices.sizes)} onChange={(size) => change({ size })} disabled={busy} />
      </Row>
      {now.wide !== null && (
        <Row name="Screen format">
          <Choice
            name="Screen format"
            value={now.wide ? "wide" : "normal"}
            options={[
              { value: "normal", name: "Normal" },
              { value: "wide", name: "Widescreen" },
            ]}
            onChange={(format) => change({ wide: format === "wide" })}
            disabled={busy}
          />
        </Row>
      )}
      <Row name="Time zone">
        <Select name="Time zone" value={now.zone} options={plain(choices.zones)} onChange={(zone) => change({ zone })} disabled={busy} />
      </Row>
      {flip("Daylight saving", "daylight_saving")}
      <Row name="Clock">
        <Choice
          name="Clock"
          value={now.day_of_24_hours ? "24" : "12"}
          options={[
            { value: "12", name: "12-hour" },
            { value: "24", name: "24-hour" },
          ]}
          onChange={(hours) => change({ day_of_24_hours: hours === "24" })}
          disabled={busy}
        />
      </Row>
      {flip("Dashboard sounds", "sounds")}
      <Row name="Start with">
        <Choice
          name="Start with"
          value={now.start_disc === null ? null : now.start_disc ? "disc" : "dashboard"}
          options={[
            { value: "dashboard", name: "Dashboard" },
            { value: "disc", name: "Disc" },
          ]}
          onChange={(what) => change({ start_disc: what === "disc" })}
          disabled={busy}
        />
      </Row>
      {flip("First-time setup at the next start", "first_setup")}
    </Group>
  );
}

function Note({ children }: { children: string }) {
  return <p className="font-normal text-pretty text-muted">{children}</p>;
}
