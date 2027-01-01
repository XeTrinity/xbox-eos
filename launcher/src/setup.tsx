import clsx from "clsx";
import { Check, ChevronDown, ChevronRight, FileInput, LoaderCircle, Minus, Replace, TriangleAlert, X } from "lucide-react";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import type { PageProps } from "./app";
import { lacksDrive } from "./drives";
import * as native from "./native";
import { Column, Group, Page, Row } from "./page";
import { Button } from "./ui/button";
import { Choice } from "./ui/choice";
import { Dialog } from "./ui/dialog";
import { Field } from "./ui/field";
import { UpdateSetup } from "./update";
import { useDrop } from "./use-drop";
import type { Updates } from "./use-updates";

const needs = [
  {
    id: "nand",
    name: "NAND backup",
    digits: null,
    how: "A copy of the console's built-in memory, 16 MB or more. It is often called nanddump1.bin or flashdmp.bin. J-Runner can read it. Or start XeLL with a network cable plugged in and open the address it shows in a browser.",
  },
  {
    id: "cpu_key",
    name: "CPU key",
    digits: 32,
    how: "32 digits. XeLL shows them on the TV, and J-Runner saves them as cpukey.txt. The console's fuses in a text file work too.",
  },
  {
    id: "onebl",
    name: "1BL key",
    digits: 32,
    how: "32 digits that are not in the NAND backup, so you have to bring them. If you have a copy of the console's boot ROM (32 KB from address 0x200_0000_0000), drop that and the key is found in it.",
  },
  {
    id: "security_value",
    name: "Security value (for games)",
    digits: 16,
    how: "Start the small program in xbox-eos's folder tools/security-value on your console, from a USB stick through XeLL. It shows 16 digits.",
  },
] as const;

type NeedOf = (typeof needs)[number];

const ways = [
  { value: "update", name: "Microsoft", what: "Downloads the dashboard from Microsoft." },
  { value: "nand", name: "Custom NAND", what: "Uses the NAND files from your own Xbox 360." },
] as const satisfies { value: string; [more: string]: unknown }[];

type Way = (typeof ways)[number]["value"];

const fileName = (path: string) => path.split(/[\\/]/).pop();

export function SetupPage({ prefs, running, addDrive, attempt, updates }: PageProps & { updates: Updates }) {
  const [setup, setSetup] = useState<native.Setup>();
  const [looked, setLooked] = useState<Way>();
  const lookAtUpdates = updates.look;
  const [looking, setLooking] = useState(false);
  const [another, setAnother] = useState(false);
  const [saved, setSaved] = useState<boolean | null>(null);
  const [asking, setAsking] = useState(false);

  useEffect(() => {
    let here = true;
    void native.consoleFiles(false).then((s) => here && setSetup(s));
    void lookAtUpdates();
    return () => {
      here = false;
    };
  }, [lookAtUpdates]);

  const show = (setup: native.Setup, saved: boolean | null = null) => {
    setSetup(setup);
    setSaved(saved);
    if (saved !== false) setAnother(false);
  };
  const take = async (title: string, work: Promise<native.Taken>) => {
    setLooking(true);
    const good = await attempt(
      title,
      work.then(({ setup, saved }) => show(setup, saved)),
    );
    await lookAtUpdates();
    setLooking(false);
    return good;
  };
  const add = (paths: string[]) => take("The files were not added", native.addFiles(paths));
  const pick = async () => {
    const paths = await native.pickFiles();
    if (paths.length) await add(paths);
  };
  const over = useDrop(async (paths) => {
    const [only, ...more] = paths;
    const update = only && !more.length && (await native.isUpdate(only)) ? only : undefined;
    setLooked(update ? "update" : "nand");
    if (update) void updates.add(update);
    else if (!looking) void add(paths);
  });
  const remove = async () => {
    setAsking(false);
    await attempt("The console was not removed", native.unlinkConsole().then((s) => show(s)));
  };

  const off = running ? "Turn the console off first" : undefined;
  const type = (text: string) => take("The key was not added", native.typeKey(text));
  const drop = { over, looking, off, onPick: pick };
  const files = (setup: native.Setup, begun: boolean) => (
    <Group name="Files">
      {needs.map((n) => (
        <NeedRow key={n.id} of={n} need={setup[n.id]} begun={begun} off={off} onType={type} />
      ))}
    </Group>
  );
  const body = (setup: native.Setup) => {
    const missing = needs.filter((n) => setup[n.id].state !== "good");
    if (setup.ready && setup.in_place) {
      return (
        <>
          <AboutConsole about={setup.about} used={prefs.update === null} off={off} onUse={() => updates.use(null)} />
          {(another || over || looking) && <Drop {...drop} title="Drop or select the other console's NAND files" />}
          <Said setup={setup} saved={saved} />
          {files(setup, true)}
          <div className="flex flex-wrap items-center gap-2">
            <Button onClick={() => setAnother(!another)}>
              <Replace />
              {another ? "Keep this console" : "Use another console"}
            </Button>
            <Button disabled={off !== undefined} title={off} onClick={() => setAsking(true)}>
              <X />
              Remove console
            </Button>
          </div>
          {missing.length > 0 && <Help of={missing} />}
        </>
      );
    }
    const begun = missing.length < needs.length;
    return (
      <>
        {!setup.ready && <Drop {...drop} title={begun ? "Drop or select the rest" : "Drop or select your Xbox NAND files"} />}
        <Said setup={setup} saved={saved} />
        {files(setup, begun)}
        <div className="flex flex-wrap items-center gap-2 empty:hidden">
          {/* The files are in the user's folder already, under names of their own. */}
          {setup.ready && (
            <Button look="primary" disabled={looking || off !== undefined} title={off} onClick={() => add([])}>
              Use this console
            </Button>
          )}
          {setup.unsaved && <Button onClick={() => native.consoleFiles(true).then((s) => show(s))}>Start over</Button>}
        </div>
        {missing.length > 0 && <Help of={missing} />}
      </>
    );
  };

  const { now } = updates;
  const page = (setup: native.Setup, now: native.Updates) => {
    const begun = needs.some((n) => setup[n.id].state !== "missing");
    const inUse = prefs.update === null ? "nand" : "update";
    const way = looked ?? (prefs.ready || begun ? inUse : "update");
    const choose = (way: Way) => {
      setLooked(way);
      const update = now.versions.find((v) => v.here);
      if (off || way === inUse) return;
      if (way === "nand" && setup.ready && setup.in_place) void updates.use(null);
      if (way === "update" && update) void updates.use(update.dashboard);
    };
    return (
      <>
        <Group name="Source">
          <Row name={<p className="font-normal text-pretty text-muted">{ways.find((w) => w.value === way)?.what}</p>}>
            <Choice name="Source" value={way} options={[...ways]} onChange={choose} />
          </Row>
        </Group>
        {prefs.ready && lacksDrive(prefs) && (
          <div className="flex items-center gap-3 rounded-ui border border-line bg-panel px-4 py-3 text-[13px]">
            <TriangleAlert className="size-4 shrink-0 text-warn" />
            <p className="flex-1 text-pretty">Your console needs a hard drive to save games and profiles.</p>
            <Button look="primary" disabled={off !== undefined} title={off} onClick={addDrive}>
              Create one
            </Button>
          </div>
        )}
        {way === "nand" ? body(setup) : <UpdateSetup updates={updates} now={now} over={over} off={off} />}
      </>
    );
  };

  return (
    <Page name="Console setup">
      <Column>{setup && now ? page(setup, now) : <LoaderCircle className="mx-auto mt-16 size-5 animate-spin text-muted" />}</Column>
      <Dialog
        open={asking}
        onClose={() => setAsking(false)}
        title="Remove this console?"
        close="Cancel"
        actions={
          <Button look="primary" onClick={remove}>
            Remove
          </Button>
        }
      >
        <p className="text-[13px] text-muted">Your files won't be deleted.</p>
      </Dialog>
    </Page>
  );
}

type DropProps = {
  title: string;
  over: boolean;
  looking: boolean;
  off?: string;
  onPick: () => void;
};

function Drop({ title, over, looking, off, onPick }: DropProps) {
  return (
    <div
      className={clsx(
        "flex min-h-36 flex-col items-center justify-center gap-4 rounded-ui border border-dashed px-4 py-6 text-center",
        over ? "border-accent bg-raised" : "border-strong",
      )}
    >
      {looking ? (
        <LoaderCircle role="status" aria-label="Looking through the files" className="size-5 animate-spin text-muted" />
      ) : (
        <>
          <h2 className="text-[15px] font-medium">{title}</h2>
          <Button look="primary" disabled={off !== undefined} title={off} onClick={onPick}>
            <FileInput />
            Select files
          </Button>
        </>
      )}
    </div>
  );
}

type AboutProps = {
  about: native.About | null;
  /** Whether the console starts as this one. */
  used: boolean;
  off?: string;
  onUse?: () => void;
};

export function AboutConsole({ about, used, off, onUse }: AboutProps) {
  const facts = [
    ["Dashboard", about?.dashboard && `2.0.${about.dashboard}.0`],
    ["Storage", about?.storage],
    ["Region", about?.region],
    ["Made", about?.made],
  ].filter((f): f is [string, string] => Boolean(f[1]));
  return (
    <section className="rounded-ui border border-line bg-panel">
      <div className="flex items-center gap-3 px-4 py-3">
        <Check className="size-5 shrink-0 text-good" />
        <h2 className="flex-1 text-[15px] font-medium">Your {about?.board ?? "Xbox 360"} is ready</h2>
        {!used && (
          <Button look="primary" disabled={off !== undefined} title={off} onClick={onUse}>
            Use this console
          </Button>
        )}
      </div>
      {facts.length > 0 && (
        <dl className="flex flex-wrap gap-x-10 gap-y-3 border-t border-line px-4 py-3 text-[13px]">
          {facts.map(([name, value]) => (
            <div key={name}>
              <dt className="text-muted">{name}</dt>
              <dd className="select-text">{value}</dd>
            </div>
          ))}
        </dl>
      )}
    </section>
  );
}

type NeedRowProps = {
  of: NeedOf;
  need: native.Need;
  begun: boolean;
  off?: string;
  onType: (text: string) => Promise<boolean>;
};

function NeedRow({ of: { id, name, digits }, need, begun, off, onType }: NeedRowProps) {
  const [icon, state] = {
    good: [<Check className="text-good" />, "Here"],
    bad: [<X className="text-bad" />, "Cannot be used"],
    missing: [begun && id !== "security_value" ? <TriangleAlert className="text-warn" /> : <Minus className="text-muted" />, "Missing"],
  }[need.state] as [ReactNode, string];
  return (
    <div className="flex min-h-12 flex-wrap items-center gap-x-3 gap-y-2 px-4 py-2 text-[13px]">
      <span role="img" aria-label={state} title={state} className="[&_svg]:size-4">
        {icon}
      </span>
      <div className="min-w-0 flex-1">
        <p className="font-medium">{name}</p>
        {need.state === "bad" && <p className="text-pretty text-bad">{need.text}</p>}
      </div>
      {need.state !== "good" && digits && <KeyField name={name} digits={digits} off={off} onType={onType} />}
    </div>
  );
}

function Said({ setup, saved }: { setup: native.Setup; saved: boolean | null }) {
  const refused = saved
    ? []
    : setup.refused
        .map(([path, why]) => `${fileName(path)}: ${why}`)
        .filter((said) => setup.nand.state !== "bad" || setup.nand.text !== said)
        .slice(0, 6);
  const lines: [ReactNode, string][] = [
    ...(saved === false
      ? ([[<Minus className="text-muted" />, "Nothing changed. To switch, add the other console's NAND and CPU key together."]] as [ReactNode, string][])
      : []),
    ...setup.warnings.map((w): [ReactNode, string] => [<TriangleAlert className="text-warn" />, w]),
    ...refused.map((r): [ReactNode, string] => [<X className="text-bad" />, r]),
  ];
  if (!lines.length) return null;
  return (
    <div className="space-y-2" role="status">
      {lines.map(([icon, text]) => (
        <p key={text} className="flex gap-3 px-4 text-[13px] text-pretty [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0">
          {icon}
          <span className="min-w-0 break-words">{text}</span>
        </p>
      ))}
    </div>
  );
}

/** What is typed is hidden, and gone from the page once it is taken in. */
function KeyField({ name, digits, off, onType }: { name: string; digits: number; off?: string; onType: (text: string) => Promise<boolean> }) {
  const [typed, setTyped] = useState("");
  const add = async (e: FormEvent) => {
    e.preventDefault();
    if (typed.trim() && (await onType(typed))) setTyped("");
  };
  return (
    <form onSubmit={add} className="flex items-center gap-2">
      <Field
        type="password"
        autoComplete="off"
        value={typed}
        onChange={(e) => setTyped(e.target.value)}
        placeholder={`${digits} digits`}
        aria-label={name}
        className="w-52"
      />
      <Button type="submit" disabled={!typed.trim() || off !== undefined} title={off}>
        Add
      </Button>
    </form>
  );
}

function Help({ of }: { of: readonly NeedOf[] }) {
  const [open, setOpen] = useState(false);
  const Arrow = open ? ChevronDown : ChevronRight;
  return (
    <div>
      <Button look="ghost" className="-ml-2 px-2!" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Arrow />
        {of.length === 1 ? "Where do I get this?" : "Where do I get these?"}
      </Button>
      {open && (
        <dl className="mt-2 space-y-3 px-4 text-[13px]">
          {of.map((n) => (
            <div key={n.id}>
              <dt className="font-medium">{n.name}</dt>
              <dd className="text-pretty text-muted">{n.how}</dd>
            </div>
          ))}
        </dl>
      )}
    </div>
  );
}
