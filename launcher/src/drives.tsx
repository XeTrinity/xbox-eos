import clsx from "clsx";
import {
  Check,
  ChevronDown,
  ChevronRight,
  File,
  FilePlus,
  FolderOpen,
  HardDrive,
  LoaderCircle,
  PackagePlus,
  Plus,
  Usb,
  X,
} from "lucide-react";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import type { PageProps } from "./app";
import { size } from "./game";
import * as native from "./native";
import { Column, Page } from "./page";
import { Button } from "./ui/button";
import { Choice } from "./ui/choice";
import { Dialog } from "./ui/dialog";
import { Field } from "./ui/field";
import { Warning } from "./ui/warning";
import { useDrop } from "./use-drop";
import type { Drive, Drives, Work } from "./use-drives";

type Props = PageProps & { drives: Drives };

/** How the user gets a drive back from a console that is on. */
const release = (d: Drive) => (d.usb ? "Disconnect it first" : "Turn the console off first");
const isImage = (path: string) => path.toLowerCase().endsWith(".img");

export function DrivesPage({ prefs, running, attempt, drives }: Props) {
  const { list, look, work, start, note, setNote } = drives;
  const [chosen, setChosen] = useState<string | null>();
  const [making, setMaking] = useState(false);
  const [growing, setGrowing] = useState<Drive | null>(null);
  const [changing, setChanging] = useState(false);
  const on = running !== null;

  useEffect(() => {
    void look();
    window.addEventListener("focus", look);
    return () => window.removeEventListener("focus", look);
    // The user can change the drives in the console's window, and that comes with news of it.
  }, [look, running]);

  const open = chosen === undefined ? list?.find((d) => d.attached)?.path : chosen;
  const change = (title: string, work: Promise<unknown>) => attempt(title, work.then(look));
  const add = (files: string[] | null) => change("The drive was not added", native.addDrives(files));
  const connect = async (d: Drive) => {
    // A console that is on takes a moment.
    setChanging(true);
    await change("The drives were not changed", d.attached ? native.disconnectDrive(d.path) : native.connectDrive(d.path));
    setChanging(false);
  };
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
      <Button onClick={() => add(null)} title="A drive made by xbox-eos that is somewhere else">
        <FilePlus />
        Add existing
      </Button>
      <Button onClick={() => setMaking(true)}>
        <Plus />
        New drive
      </Button>
    </>
  );
  return (
    <Page name="Drives" tools={tools}>
      <Column>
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
              <p className="mb-4 font-medium">No drives</p>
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
              busy={work !== null || changing}
              onConnect={() => connect(d)}
              onExpand={() => setGrowing(d)}
              onRemove={() => change("The drive was not removed", native.unlinkDrive(d.path))}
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
      {making && (
        <NewDrive
          usual={prefs.drives_folder}
          onClose={() => setMaking(false)}
          onMade={() => attempt("The drives could not be read", look())}
        />
      )}
      {growing && (
        <Expand
          drive={growing}
          onClose={() => setGrowing(null)}
          onExpand={(gb) => {
            setGrowing(null);
            void start(`Expanding ${growing.name}`, (progress) =>
              native.growDrive(growing.path, gb, progress).then(() => `${growing.name} has ${gb} GB now.`),
            );
          }}
        />
      )}
    </Page>
  );
}

/** How far a long piece of work is, with what there is to do about it as `children`. */
export function Working({ work: { title, done, all }, children }: { work: Work; children?: ReactNode }) {
  const part = all > 0 ? Math.min(done / all, 1) : null;
  return (
    <div className="rounded-ui border border-line bg-panel px-4 py-3">
      <div className="flex items-center gap-3 text-[13px]" role="status">
        <LoaderCircle className="size-4 shrink-0 animate-spin text-muted" />
        <span className="min-w-0 flex-1 truncate">{title}</span>
        {part !== null && <span className="text-muted tabular-nums">{Math.floor(part * 100)}%</span>}
        {children}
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
  /** Whether the console is on. It keeps its hard drive then, and nobody else can use its drives. */
  on: boolean;
  /** Whether a drive is being worked on or changed. */
  busy: boolean;
  onConnect: () => void;
  onExpand: () => void;
  onRemove: () => void;
  onFormat: () => void;
  onInstall: () => void;
  onCopy: (name: string, path: string[]) => void;
};

function DrivePanel(props: PanelProps) {
  const { drive: d, open, onOpen, on, busy } = props;
  const inside = d.state === "ready" ? d : d.state === "in_use" ? d.before : undefined;
  const Arrow = open ? ChevronDown : ChevronRight;
  const Icon = d.usb ? Usb : HardDrive;
  const kind = `${d.gb} GB ${d.usb ? "USB drive" : "hard drive"}`;
  const connected = d.attached && d.unread_by === null;
  const held = on && d.attached;
  const fixed = on && !d.usb;
  return (
    <section className={clsx("rounded-ui border bg-panel", connected ? "border-strong" : "border-line")}>
      <div className="flex items-center gap-3 py-3 pr-3 pl-4">
        <Icon className={clsx("size-4 shrink-0", connected ? "text-accent" : "text-muted")} />
        <div className="min-w-0 flex-1">
          <h2 className="flex items-center gap-2 text-[14px] font-medium">
            <span className="truncate" title={[d.path, d.on_disk !== null && `${size(d.on_disk)} on this computer`].filter(Boolean).join("\n")}>
              {d.name}
            </span>
            {d.attached && (
              <span className="shrink-0 rounded-ui border border-line px-1.5 text-[11px] leading-[18px] font-normal text-muted">
                {connected ? "Connected" : "Left out"}
              </span>
            )}
            {d.unread_by !== null && (
              <Warning title={`Dashboard ${d.unread_by} can't read this drive`}>
                It has more than 16 GB of storage. The console would call it unformatted, and formatting it erases what is on it.{" "}
                {d.attached ? "It goes back in by itself with dashboard 16113 or newer." : "You can connect it with dashboard 16113 or newer."}
              </Warning>
            )}
          </h2>
          {d.state === "bad" ? (
            <p className="text-[13px] text-bad">{d.why}</p>
          ) : (
            <p className="text-[13px] text-pretty text-muted">
              {kind}
              {d.state === "in_use" && !inside && ", in use"}
              {d.state === "blank" &&
                d.usb &&
                `. ${d.attached ? "Format" : "Connect it, then format"} it on the console: Settings, System, Storage.`}
              {d.state === "plain" && ". What is on it can only be seen on the console: Settings, System, Storage."}
            </p>
          )}
        </div>
        {d.state === "blank" && !d.usb && (
          <Button onClick={props.onFormat} disabled={busy}>
            Format
          </Button>
        )}
        {inside && !d.usb && d.gb < largest && (
          <Button look="ghost" onClick={props.onExpand} disabled={busy || d.state === "in_use"}>
            Expand
          </Button>
        )}
        <Button
          look="ghost"
          disabled={busy || held}
          title={held ? release(d) : "The file won't be deleted"}
          onClick={props.onRemove}
        >
          Remove
        </Button>
        {(d.attached || d.state !== "bad") && (
          <Button
            disabled={fixed || busy || (!d.attached && d.unread_by !== null)}
            title={fixed ? "The console only looks for a hard drive when it starts. Turn it off first" : undefined}
            onClick={props.onConnect}
          >
            {d.attached ? "Disconnect" : "Connect"}
          </Button>
        )}
        {inside && (
          <Button look="ghost" className="px-2!" aria-expanded={open} aria-label={`What is on ${d.name}`} onClick={() => onOpen(!open)}>
            <Arrow />
          </Button>
        )}
      </div>
      {inside && <Room inside={inside} legend={open} />}
      {inside && open && <Contents {...props} inside={inside} held={held || d.state === "in_use"} />}
    </section>
  );
}

const kinds: { name: string; kinds: native.Thing["kind"][]; colour: string }[] = [
  { name: "Games", kinds: ["game"], colour: "bg-ink" },
  { name: "Add-ons and updates", kinds: ["add-on", "update"], colour: "bg-accent" },
  { name: "Profiles and saves", kinds: ["save", "profile"], colour: "bg-muted" },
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
          <li className="flex items-center gap-2">
            <span className="size-2 bg-line" />
            Free {size(inside.free)}
          </li>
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
        <Button disabled={!free} onClick={onInstall} title={held ? release(drive) : undefined}>
          <PackagePlus />
          Install a package
        </Button>
      </div>
      <div className="max-h-[420px] overflow-y-auto border-t border-line py-1 text-[13px]">
        {view === "files" ? (
          <Files nodes={inside.files} above={[]} things={inside.contents} free={free} onCopy={onCopy} />
        ) : inside.contents.length === 0 ? (
          <p className="px-4 py-6 text-center text-muted">Nothing here yet</p>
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

const sizes = (gb: number[]) => gb.map((gb) => ({ value: String(gb), name: String(gb) }));
/** Sizes the console was sold with, in GB. */
const sold = sizes([20, 60, 120, 250, 320, 500]);
/** The console uses no more than 32 GB of a USB drive. */
const usbSizes = sizes([8, 16, 32]);
const largest = 2000;

type SizeProps = { value: string; options: typeof sold; min: number; max: number; onChange: (gb: string) => void };

function Size({ value, options, min, max, onChange }: SizeProps) {
  return (
    <div className="space-y-1.5">
      <span className="text-muted">Size in GB</span>
      <div className="flex items-center gap-2">
        {options.length > 0 && <Choice name="Usual sizes" value={value} options={options} onChange={onChange} />}
        <Field
          type="number"
          min={min}
          max={max}
          required
          value={value}
          onChange={(e) => onChange(e.target.value)}
          aria-label="Size in GB"
          className="w-20"
        />
      </div>
    </div>
  );
}

type ExpandProps = { drive: Drive; onClose: () => void; onExpand: (gb: number) => void };

function Expand({ drive, onClose, onExpand }: ExpandProps) {
  const options = sizes([250, 500, 1000, largest].filter((gb) => gb > drive.gb));
  const [gb, setGb] = useState(options[0]?.value ?? "");
  const actions = (
    <Button look="primary" type="submit" form="expand-drive">
      Expand
    </Button>
  );
  return (
    <Dialog open onClose={onClose} title={`Expand ${drive.name}`} close="Cancel" actions={actions}>
      <form
        id="expand-drive"
        onSubmit={(e) => {
          e.preventDefault();
          onExpand(Number(gb));
        }}
        className="space-y-4 pt-1 text-[13px]"
      >
        <Size value={gb} options={options} min={drive.gb + 1} max={largest} onChange={setGb} />
        <p className="text-pretty text-muted">
          Everything on it stays. Your computer needs {drive.on_disk === null ? "room" : size(drive.on_disk)} for a copy while this runs. Quick
          saves made with this drive will stop working.
        </p>
      </form>
    </Dialog>
  );
}

const kindsOfDrive = [
  { value: "hard", name: "Hard drive" },
  { value: "usb", name: "USB drive" },
] as const satisfies { value: string; name: string }[];

/** Whether the console has nothing to save on. */
export const lacksDrive = (prefs: native.Preferences) => prefs.drive === null && prefs.usb.length === 0;

type NewDriveProps = {
  usual: string;
  onClose: () => void;
  onMade: () => void;
  /** For a console without a drive: what else the user can do. With `onSkip` it is about to start. */
  first?: { onHave: () => void; onSkip?: () => void };
};

export function NewDrive({ usual, onClose, onMade, first }: NewDriveProps) {
  const [kind, setKind] = useState<(typeof kindsOfDrive)[number]["value"]>("hard");
  /** Null until the user types one. */
  const [typed, setTyped] = useState<string | null>(null);
  const [suggested, setSuggested] = useState("");
  const [gb, setGb] = useState("120");
  const [folder, setFolder] = useState(usual);
  const usb = kind === "usb";
  const name = typed ?? suggested;
  const [trouble, setTrouble] = useState<string | null>(null);
  const [making, setMaking] = useState(false);

  useEffect(() => {
    let stale = false;
    void native.newDriveName(usual, usb).then((name) => stale || setSuggested(name));
    return () => {
      stale = true;
    };
  }, [usual, usb]);
  const make = (e: FormEvent) => {
    e.preventDefault();
    if (making) return;
    setMaking(true);
    native.makeDrive(folder, name, Number(gb), usb).then(
      () => {
        onClose();
        onMade();
      },
      (e) => {
        setMaking(false);
        setTrouble(String(e));
      },
    );
  };
  const leave = (then: () => void) => () => {
    onClose();
    then();
  };
  const choose = async () => {
    const picked = await native.pickDriveFolder();
    if (picked) setFolder(picked);
  };
  const actions = (
    <>
      {first?.onSkip && (
        <Button disabled={making} onClick={leave(first.onSkip)}>
          Start without one
        </Button>
      )}
      <Button look="primary" type="submit" form="new-drive" disabled={making}>
        {first?.onSkip ? "Create and start" : "Create"}
      </Button>
    </>
  );
  return (
    <Dialog open onClose={() => making || onClose()} title={first ? "Your Xbox needs a hard drive" : "New drive"} close="Cancel" actions={actions}>
      <form id="new-drive" onSubmit={make} className="space-y-4 pt-1 text-[13px]">
        {first ? (
          <p className="text-pretty text-muted">
            Games and profiles are saved on it. Choose how big it is and where its file goes. The file starts small and grows as you use it.{" "}
            <button type="button" disabled={making} className="text-ink underline underline-offset-2" onClick={leave(first.onHave)}>
              I already have one
            </button>
          </p>
        ) : (
          <div className="flex">
            <Choice
              name="Kind of drive"
              value={kind}
              options={[...kindsOfDrive]}
              onChange={(kind) => {
                setKind(kind);
                setGb(kind === "usb" ? "32" : "120");
              }}
            />
          </div>
        )}
        {usb && (
          <p className="text-pretty text-muted">
            The console takes two of these besides its hard drive, and uses up to 32 GB of each. Choose 16 GB or less for dashboard 16091 or older. Format it on the console: Settings, System, Storage.
          </p>
        )}
        <label className="block space-y-1.5">
          <span className="text-muted">Name</span>
          <Field value={name} onChange={(e) => setTyped(e.target.value)} className="w-full" />
        </label>
        <Size value={gb} options={usb ? usbSizes : sold} min={8} max={usb ? 32 : largest} onChange={setGb} />
        <div className="space-y-1.5">
          <span className="text-muted">Saved in</span>
          <div className="flex items-center gap-2">
            <span className="min-w-0 flex-1 rounded-ui border border-line px-2.5 py-[5px] break-all select-text">{folder}</span>
            <Button onClick={choose}>
              <FolderOpen />
              Change
            </Button>
          </div>
        </div>
        {trouble && (
          <p role="alert" className="text-bad">
            {trouble}
          </p>
        )}
      </form>
    </Dialog>
  );
}
