import clsx from "clsx";
import { Check, ChevronDown, ChevronRight, File, FilePlus, FolderOpen, HardDrive, LoaderCircle, PackagePlus, Plus, X } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import type { PageProps } from "./app";
import { size } from "./game";
import * as native from "./native";
import { Column, Page } from "./page";
import { Button } from "./ui/button";
import { Choice } from "./ui/choice";
import { Dialog } from "./ui/dialog";
import { Field } from "./ui/field";
import { useDrop } from "./use-drop";
import type { Drive, Drives, Work } from "./use-drives";

type Props = PageProps & { drives: Drives };

const isImage = (path: string) => path.toLowerCase().endsWith(".img");

export function DrivesPage({ running, tell, drives }: Props) {
  const { list, look, work, start, note, setNote } = drives;
  const [chosen, setChosen] = useState<string | null>();
  const [making, setMaking] = useState(false);
  const on = running !== null;

  useEffect(() => {
    void look();
    window.addEventListener("focus", look);
    return () => window.removeEventListener("focus", look);
  }, [look, on]);

  const open = chosen === undefined ? list?.find((d) => d.attached)?.path : chosen;
  const attempt = (title: string, work: Promise<unknown>) => work.then(look, (e) => tell(title, String(e)));
  const add = (files: string[] | null) => attempt("The drive was not added", native.addDrives(files));
  const install = (d: native.Drive, files: string[] | null) =>
    start(`Installing on ${d.name}`, (progress) => native.install(d.path, files, progress));

  const over = useDrop((paths) => {
    const images = paths.filter(isImage);
    const packages = paths.filter((p) => !isImage(p));
    if (images.length) void add(images);
    const drive = list?.find((d) => d.path === open);
    if (packages.length && drive) void install(drive, packages);
  });

  const tools = (
    <>
      <Button onClick={() => add(null)} title="A hard drive made by xbox-eos that is somewhere else">
        <FilePlus />
        Add a file
      </Button>
      <Button onClick={() => setMaking(true)}>
        <Plus />
        New drive
      </Button>
    </>
  );
  return (
    <Page name="Hard drives" tools={tools}>
      <Column>
        <p className="text-[13px] text-pretty text-muted">
          Profiles, saved games and installed games live on the console's hard drive. It has one at a time.
        </p>
        <div className={clsx("space-y-3", over && "outline-1 outline-offset-8 outline-accent outline-dashed")}>
          {work && <Working work={work} />}
          {note && (
            <div role="status" className="flex items-center gap-3 rounded-ui border border-line bg-panel py-1.5 pr-1.5 pl-4 text-[13px]">
              <Check className="size-4 shrink-0 text-good" />
              <span className="min-w-0 flex-1 text-pretty">{note}</span>
              <Button look="ghost" aria-label="Put this away" onClick={() => setNote(null)}>
                <X />
              </Button>
            </div>
          )}
          {!list && <LoaderCircle className="mx-auto mt-16 size-5 animate-spin text-muted" />}
          {list?.length === 0 && (
            <div className="flex flex-col items-center gap-1 border border-dashed border-line py-16 text-center">
              <HardDrive className="mb-3 size-6 text-strong" />
              <p className="font-medium">No hard drives yet</p>
              <p className="mb-4 text-[13px] text-muted">Without one the console starts, but keeps nothing.</p>
              <Button onClick={() => setMaking(true)}>
                <Plus />
                New drive
              </Button>
            </div>
          )}
          {list?.map((d) => (
            <DrivePanel
              key={d.path}
              drive={d}
              open={d.path === open}
              onOpen={(open) => setChosen(open ? d.path : null)}
              on={on}
              busy={work !== null}
              onAttach={(path) => attempt("The console keeps its drive", native.attachDrive(path))}
              onForget={() => attempt("The drive is still on the list", native.forgetDrive(d.path))}
              onFormat={() =>
                start(`Formatting ${d.name}`, (progress) => native.formatDrive(d.path, progress).then(() => `${d.name} is ready.`))
              }
              onInstall={() => install(d, null)}
              onCopy={(name, path) =>
                start(`Copying ${name}`, async (progress) => {
                  const to = await native.copyOut(d.path, path, progress);
                  return to && `${name} is in ${to}.`;
                })
              }
            />
          ))}
        </div>
      </Column>
      <NewDrive open={making} taken={list?.map((d) => d.name) ?? []} onClose={() => setMaking(false)} onMade={look} />
    </Page>
  );
}

function Working({ work: { title, done, all } }: { work: Work }) {
  const part = all > 0 ? Math.min(done / all, 1) : null;
  return (
    <div className="rounded-ui border border-line bg-panel px-4 py-3">
      <div className="flex items-center gap-3 text-[13px]" role="status">
        <LoaderCircle className="size-4 shrink-0 animate-spin text-muted" />
        <span className="min-w-0 flex-1 truncate">{title}</span>
        {part !== null && <span className="text-muted tabular-nums">{Math.floor(part * 100)}%</span>}
      </div>
      {part !== null && (
        <div className="mt-2.5 h-1 bg-line">
          <div className="h-full bg-accent" style={{ width: `${part * 100}%` }} />
        </div>
      )}
    </div>
  );
}

type PanelProps = {
  drive: Drive;
  open: boolean;
  onOpen: (open: boolean) => void;
  /** Whether the console is on, which keeps the drives as they are. */
  on: boolean;
  /** Whether a drive is being worked on. */
  busy: boolean;
  onAttach: (path: string | null) => void;
  onForget: () => void;
  onFormat: () => void;
  onInstall: () => void;
  onCopy: (name: string, path: string[]) => void;
};

function DrivePanel(props: PanelProps) {
  const { drive: d, open, onOpen, on, busy, onAttach } = props;
  const inside = d.state === "ready" ? d : d.state === "in_use" ? d.before : undefined;
  const Arrow = open ? ChevronDown : ChevronRight;
  return (
    <section className={clsx("rounded-ui border bg-panel", d.attached ? "border-strong" : "border-line")}>
      <div className="flex items-center gap-3 py-3 pr-3 pl-4">
        <HardDrive className={clsx("size-4 shrink-0", d.attached ? "text-accent" : "text-muted")} />
        <div className="min-w-0 flex-1">
          <h2 className="flex items-center gap-2 text-[14px] font-medium">
            <span className="truncate" title={d.path}>
              {d.name}
            </span>
            {d.attached && (
              <span className="shrink-0 rounded-ui border border-line px-1.5 text-[11px] leading-[18px] font-normal text-muted">In the console</span>
            )}
          </h2>
          <p className={clsx("text-[13px]", d.state === "bad" ? "text-bad" : "text-muted")}>
            {inside && `${size(inside.free)} free of ${size(inside.bytes)}`}
            {d.state === "blank" && `${size(d.bytes)}, not formatted yet`}
            {d.state === "in_use" && !inside && "A console is using it. What is on it can be seen when that is off."}
            {d.state === "bad" && d.why}
            {(inside || d.state === "blank") && d.on_disk !== null && `. Takes ${size(d.on_disk)} on this computer.`}
          </p>
        </div>
        {d.state === "blank" && (
          <Button onClick={props.onFormat} disabled={busy}>
            Format
          </Button>
        )}
        {d.state === "bad" &&
          !d.attached &&
          (d.listed ? (
            <Button onClick={props.onForget}>Take off the list</Button>
          ) : (
            <Button onClick={() => native.reveal(d.path)}>Show the file</Button>
          ))}
        {(d.attached || d.state !== "bad") && (
          <Button
            disabled={on || busy}
            title={on ? "Turn the console off first" : undefined}
            onClick={() => onAttach(d.attached ? null : d.path)}
          >
            {d.attached ? "Take out" : "Put in"}
          </Button>
        )}
        {inside && (
          <Button look="ghost" className="px-2!" aria-expanded={open} aria-label={`What is on ${d.name}`} onClick={() => onOpen(!open)}>
            <Arrow />
          </Button>
        )}
      </div>
      {inside && <Room inside={inside} legend={open} />}
      {inside && open && <Contents {...props} inside={inside} held={d.state === "in_use"} />}
    </section>
  );
}

const kinds: { name: string; kinds: native.Thing["kind"][]; colour: string }[] = [
  { name: "Games", kinds: ["game"], colour: "bg-ink" },
  { name: "Add-ons and updates", kinds: ["add-on", "update"], colour: "bg-accent" },
  { name: "Profiles and saves", kinds: ["save", "profile"], colour: "bg-good" },
];

/** How full the drive is, and of what. */
function Room({ inside, legend }: { inside: native.Inside; legend: boolean }) {
  const shares = kinds.map(({ name, kinds, colour }) => ({
    name,
    colour,
    bytes: inside.contents.filter((c) => kinds.includes(c.kind)).reduce((sum, c) => sum + c.bytes, 0),
  }));
  const known = shares.reduce((sum, s) => sum + s.bytes, 0);
  // Files fill whole clusters, and folders take some as well.
  shares.push({ name: "Everything else", colour: "bg-strong", bytes: Math.max(0, inside.bytes - inside.free - known) });
  const shown = shares.filter((s) => s.bytes > 0);
  return (
    <div className="px-4 pb-4">
      <div className="flex h-1.5 bg-line">
        {shown.map((s) => (
          <div key={s.name} className={clsx("min-w-0.5", s.colour)} style={{ width: `${(s.bytes / inside.bytes) * 100}%` }} />
        ))}
      </div>
      {legend && (
        <ul className="mt-3 flex flex-wrap gap-x-5 gap-y-1 text-[12px] text-muted">
          {shown.map((s) => (
            <li key={s.name} className="flex items-center gap-2">
              <span className={clsx("size-2", s.colour)} />
              {s.name} {size(s.bytes)}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

const views = [
  { value: "things", name: "Contents" },
  { value: "files", name: "All files" },
] as const satisfies { value: string; name: string }[];

const called: Record<native.Thing["kind"], string> = {
  game: "Game",
  "add-on": "Add-on",
  update: "Update",
  save: "Saved game",
  profile: "Profile",
  other: "Other",
};

type ContentsProps = PanelProps & { inside: native.Inside; held: boolean };

function Contents({ drive, inside, held, busy, onInstall, onCopy }: ContentsProps) {
  const [view, setView] = useState<(typeof views)[number]["value"]>("things");
  const free = !held && !busy;
  return (
    <div className="border-t border-line">
      <div className="flex flex-wrap items-center gap-2 px-4 py-3">
        <Choice name="What to show" value={view} options={[...views]} onChange={setView} />
        <span className="mr-auto" />
        <Button look="ghost" onClick={() => native.reveal(drive.path)}>
          <FolderOpen />
          Show the file
        </Button>
        <Button disabled={!free} onClick={onInstall} title="A game, demo or add-on from a console's drive, or an .xcp">
          <PackagePlus />
          Install a package
        </Button>
      </div>
      {held && (
        <p className="px-4 pb-3 text-[13px] text-pretty text-muted">
          This is how it was before the console took it. Turn the console off to change it or to copy from it.
        </p>
      )}
      <div className="max-h-[420px] overflow-y-auto border-t border-line py-1 text-[13px]">
        {view === "files" ? (
          <Files nodes={inside.files} above={[]} things={inside.contents} free={free} onCopy={onCopy} />
        ) : inside.contents.length === 0 ? (
          <p className="px-4 py-6 text-center text-muted">Nothing yet. The console puts profiles and saves here.</p>
        ) : (
          inside.contents.map((c) => (
            <Line key={c.path.join("/")} bytes={c.bytes} free={free} name={c.name} onCopy={() => onCopy(c.name, c.path)}>
              <span className="truncate">{c.name}</span>
              <span className="truncate text-muted">
                {called[c.kind]}
                {c.game && c.game !== c.name && c.kind !== "profile" && `, ${c.game}`}
              </span>
            </Line>
          ))
        )}
      </div>
    </div>
  );
}

type FilesProps = {
  nodes: native.Node[];
  above: string[];
  things: native.Thing[];
  free: boolean;
  onCopy: (name: string, path: string[]) => void;
};

function Files({ nodes, ...rest }: FilesProps) {
  return nodes.map((n) => <Branch key={n.name} node={n} {...rest} />);
}

function Branch({ node, above, things, free, onCopy }: Omit<FilesProps, "nodes"> & { node: native.Node }) {
  const [open, setOpen] = useState(above.length === 0);
  const path = [...above, node.name];
  // The console's own names are numbers; say which game's.
  const game = things.find((t) => t.title === node.name.toUpperCase() && t.game)?.game;
  const indent = { paddingLeft: `${above.length * 18}px` };
  const Arrow = open ? ChevronDown : ChevronRight;
  return (
    <>
      <Line bytes={node.bytes} free={free} name={node.name} onCopy={() => onCopy(node.name, path)}>
        {node.inside ? (
          <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="flex min-w-0 items-center gap-2" style={indent}>
            <Arrow className="size-3.5 shrink-0 text-muted" />
            <span className="truncate">{node.name}</span>
            {game && <span className="truncate text-muted">{game}</span>}
          </button>
        ) : (
          <span className="flex min-w-0 items-center gap-2" style={indent}>
            <File className="size-3.5 shrink-0 text-strong" />
            <span className="truncate">{node.name}</span>
          </span>
        )}
      </Line>
      {open && node.inside && <Files nodes={node.inside} above={path} things={things} free={free} onCopy={onCopy} />}
    </>
  );
}

type LineProps = { bytes: number; free: boolean; name: string; onCopy: () => void; children: React.ReactNode };

function Line({ bytes, free, name, onCopy, children }: LineProps) {
  return (
    <div className="group flex h-9 items-center gap-3 pr-2 pl-4 hover:bg-raised/60">
      <div className="flex min-w-0 flex-1 items-center gap-3">{children}</div>
      <span className="shrink-0 text-muted tabular-nums">{size(bytes)}</span>
      <Button look="ghost" disabled={!free} aria-label={`Copy ${name} out`} className="h-7! hover:bg-line!" onClick={onCopy}>
        Copy out
      </Button>
    </div>
  );
}

/** Sizes the console was sold with, in GB. */
const sizes = ["20", "60", "120", "250", "320", "500"].map((gb) => ({ value: gb, name: gb }));

type NewDriveProps = { open: boolean; taken: string[]; onClose: () => void; onMade: () => void };

function NewDrive({ open, taken, onClose, onMade }: NewDriveProps) {
  const [name, setName] = useState("");
  const [gb, setGb] = useState("120");
  const [trouble, setTrouble] = useState<string | null>(null);

  const fresh = () => {
    const free = (n: string) => !taken.some((t) => t.toLowerCase() === n.toLowerCase());
    for (let i = 1; ; i++) {
      const name = i === 1 ? "Hard drive" : `Hard drive ${i}`;
      if (free(name)) return name;
    }
  };
  const [before, setBefore] = useState(open);
  if (open !== before) {
    setBefore(open);
    if (open) {
      setName(fresh());
      setTrouble(null);
    }
  }
  const make = (e: FormEvent) => {
    e.preventDefault();
    native.makeDrive(name, Number(gb)).then(
      () => {
        onClose();
        onMade();
      },
      (e) => setTrouble(String(e)),
    );
  };
  const actions = (
    <Button look="primary" type="submit" form="new-drive">
      Make it
    </Button>
  );
  return (
    <Dialog open={open} onClose={onClose} title="New hard drive" close="Cancel" actions={actions}>
      <form id="new-drive" onSubmit={make} className="space-y-4 pt-1 text-[13px]">
        <label className="block space-y-1.5">
          <span className="text-muted">Name</span>
          <Field value={name} onChange={(e) => setName(e.target.value)} className="w-full" />
        </label>
        <div className="space-y-1.5">
          <span className="text-muted">Size in GB</span>
          <div className="flex items-center gap-2">
            <Choice name="Usual sizes" value={gb} options={sizes} onChange={setGb} />
            <Field type="number" min={8} max={2000} required value={gb} onChange={(e) => setGb(e.target.value)} aria-label="Size in GB" className="w-20" />
          </div>
        </div>
        <p className="text-pretty text-muted">The console keeps 5 GB for itself. The file starts small and grows with what is on the drive.</p>
        {trouble && (
          <p role="alert" className="text-bad">
            {trouble}
          </p>
        )}
      </form>
    </Dialog>
  );
}
