import clsx from "clsx";
import { Check, ChevronDown, ChevronRight, FileInput, FolderOpen, KeyRound, LoaderCircle, Minus, TriangleAlert, X } from "lucide-react";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import type { PageProps } from "./app";
import * as native from "./native";
import { Column, Group, Page } from "./page";
import { Button } from "./ui/button";
import { Field } from "./ui/field";
import { useDrop } from "./use-drop";

const needs = [
  {
    id: "nand",
    name: "NAND backup",
    what: "The console's built-in memory, with its system software.",
    how: "Tools call it nanddump1.bin or flashdmp.bin; it has 16 MB or more. On a console that starts XeLL, connect a network cable and open the address XeLL shows in a browser: it offers the flash as a download. J-Runner reads it through a NAND programmer.",
  },
  {
    id: "fuses",
    name: "Fuses",
    what: "Twelve rows of digits burned into the processor. The CPU key is worked out from them.",
    how: "XeLL shows them on the television as fuseset 00 to 11, and on the page it serves to a browser. J-Runner saves them as Fuses.txt when it fetches the CPU key. Copied into a text file, or pasted below, they work as well.",
  },
  {
    id: "onebl",
    name: "1BL key",
    what: "The key in the processor's boot ROM, which opens the first bootloader.",
    how: "It is not in the NAND, and xbox-eos does not have it. A program running on the console through XeLL can copy the boot ROM: 32 KB from address 0x200_0000_0000. xbox-eos has no such program yet. Drop the copy here and the key is found in it, or type in its 32 digits below.",
  },
  {
    id: "security_value",
    name: "Security value",
    what: "Only for games: a number the processor works out about itself. The dashboard runs without it.",
    how: "No backup has it. The folder tools/security-value of xbox-eos has a small program that you start on the console from a USB stick, through XeLL. It shows 16 digits; type them in below.",
  },
] as const;

const fileName = (path: string) => path.split(/[\\/]/).pop();

export function SetupPage({ prefs, go, tell, attempt }: PageProps) {
  const [setup, setSetup] = useState<native.Setup>();
  const [looking, setLooking] = useState(true);
  /** Whether the user has brought anything since the page opened. */
  const [changed, setChanged] = useState(false);
  const [saving, setSaving] = useState(false);
  const [note, setNote] = useState<{ good: boolean; text: string } | null>(null);

  const take = async (work: Promise<native.Setup | null>) => {
    setLooking(true);
    setNote(null);
    try {
      const found = await work;
      if (found) {
        setSetup(found);
        setChanged(true);
      }
    } catch (e) {
      setNote({ good: false, text: String(e) });
    }
    setLooking(false);
  };
  useEffect(() => {
    let here = true;
    void native.consoleFiles().then((s) => {
      if (!here) return;
      setSetup(s);
      setLooking(false);
    });
    return () => {
      here = false;
    };
  }, []);
  const over = useDrop((paths) => void (looking || take(native.addFiles(paths))));

  const type = async (text: string) => {
    try {
      const [what, found] = await native.typeKey(text);
      setSetup(found);
      setChanged(true);
      setNote({ good: true, text: `Added: ${what}.` });
      return true;
    } catch (e) {
      setNote({ good: false, text: String(e) });
      return false;
    }
  };
  const use = async () => {
    setSaving(true);
    const work = native.useFiles().then((trouble) => trouble && tell("Your console is set up, but it has no hard drive", trouble));
    if (await attempt("The files were not kept", work)) go("library");
    else setSaving(false);
  };

  return (
    <Page name="Console files">
      <Column>
        <p className="text-[13px] text-pretty text-muted">
          {prefs.ready
            ? "These are the files your console runs from. Add what is missing, or drop those of another console to use it instead."
            : "xbox-eos runs the real system software of an Xbox 360, and that has to come from yours. Drop the folder with your backups here. Every file in it is checked at once, and nothing leaves this computer."}
        </p>

        <div
          className={clsx(
            "flex min-h-24 flex-wrap items-center justify-center gap-3 rounded-ui border border-dashed px-4 py-5 text-[13px]",
            over ? "border-accent bg-raised" : "border-strong",
          )}
        >
          {looking ? (
            <span role="status" className="flex items-center gap-3 text-muted">
              <LoaderCircle className="size-4 animate-spin" />
              Looking through the files…
            </span>
          ) : (
            <>
              <span className="text-muted">{over ? "Let go to have it checked" : "Drop a folder or files here, or"}</span>
              <Button onClick={() => take(native.pickFiles(true))}>
                <FolderOpen />
                Choose a folder
              </Button>
              <Button onClick={() => take(native.pickFiles(false))}>
                <FileInput />
                Choose files
              </Button>
            </>
          )}
        </div>

        {setup && (
          <>
            <Group name="What your console needs">
              {needs.map((n) => (
                <NeedRow key={n.id} {...n} need={setup[n.id]} optional={n.id === "security_value"} />
              ))}
            </Group>
            <div className="space-y-2">
              {setup.warnings.map((w) => (
                <Said key={w} icon={<TriangleAlert className="text-warn" />}>
                  {w}
                </Said>
              ))}
              {!setup.ready &&
                setup.refused
                  .map(([path, why]) => `${fileName(path)}: ${why}`)
                  .filter((said) => setup.nand.state !== "bad" || setup.nand.text !== said)
                  .slice(0, 6)
                  .map((said) => (
                    <Said key={said} icon={<X className="text-bad" />}>
                      {said}
                    </Said>
                  ))}
              <KeyField onType={type} disabled={looking} />
              {note && <Said icon={note.good ? <Check className="text-good" /> : <X className="text-bad" />}>{note.text}</Said>}
              <Found files={setup.found} />
            </div>
            {(changed || !prefs.ready) && (
              <div className="flex items-center gap-4 border-t border-line pt-5">
                <p className="min-w-0 flex-1 text-[13px] text-pretty text-muted">
                  {setup.ready ? `Copies are kept in ${prefs.home}` : "Everything but the security value is needed to start."}
                </p>
                <Button look="primary" disabled={!setup.ready || looking || saving} onClick={use}>
                  {prefs.ready ? "Save" : "Use this console"}
                </Button>
              </div>
            )}
          </>
        )}
      </Column>
    </Page>
  );
}

function NeedRow({ name, what, how, need, optional }: { name: string; what: string; how: string; need: native.Need; optional: boolean }) {
  const [open, setOpen] = useState(false);
  const good = need.state === "good";
  const [icon, word] = {
    good: [<Check className="text-good" />, null],
    bad: [<X className="text-bad" />, <span className="text-bad">Cannot be used</span>],
    missing: optional
      ? [<Minus className="text-muted" />, <span className="text-muted">Not here</span>]
      : [<Minus className="text-warn" />, <span className="text-warn">Still missing</span>],
  }[need.state];
  return (
    <div className="flex gap-3 px-4 py-3 text-[13px]">
      <span className="pt-0.5 [&_svg]:size-4">{icon}</span>
      <div className="min-w-0 flex-1">
        <p className="flex gap-2 font-medium">
          {name}
          <span className="font-normal">{word}</span>
        </p>
        <p className="text-pretty text-muted">{need.state === "missing" ? what : need.text}</p>
        {open && !good && <p className="mt-2 text-pretty">{how}</p>}
      </div>
      {!good && (
        <Button look="ghost" className="-mr-2" aria-expanded={open} onClick={() => setOpen(!open)}>
          {open ? "Close" : "How to get it"}
        </Button>
      )}
    </div>
  );
}

function Said({ icon, children }: { icon: ReactNode; children: ReactNode }) {
  return (
    <p role="status" className="flex gap-3 px-4 text-[13px] text-pretty [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0">
      {icon}
      <span className="min-w-0 break-words">{children}</span>
    </p>
  );
}

/** What is typed is hidden, and gone from the page once it is taken in. */
function KeyField({ onType, disabled }: { onType: (text: string) => Promise<boolean>; disabled: boolean }) {
  const [typed, setTyped] = useState("");
  const add = async (e: FormEvent) => {
    e.preventDefault();
    if (typed.trim() && (await onType(typed))) setTyped("");
  };
  return (
    <form onSubmit={add} className="flex items-center gap-2 rounded-ui border border-line bg-panel py-2.5 pr-2.5 pl-4">
      <KeyRound className="size-4 shrink-0 text-muted" />
      <Field
        type="password"
        autoComplete="off"
        value={typed}
        onChange={(e) => setTyped(e.target.value)}
        placeholder="Or type or paste a key: digits only, it is recognised"
        aria-label="A key"
        className="flex-1 border-transparent! bg-transparent!"
      />
      <Button type="submit" disabled={disabled || !typed.trim()}>
        Add
      </Button>
    </form>
  );
}

function Found({ files }: { files: [string, string][] }) {
  const [open, setOpen] = useState(false);
  if (!files.length) return null;
  const Arrow = open ? ChevronDown : ChevronRight;
  return (
    <div className="px-2">
      <Button look="ghost" className="px-2!" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Arrow />
        {files.length === 1 ? "1 useful file" : `${files.length} useful files`}
      </Button>
      {open && (
        <ul className="space-y-1 pt-1 pl-8 text-[13px]">
          {files.map(([path, what]) => (
            <li key={path} className="flex gap-3">
              <span className="shrink-0">{what}</span>
              <span className="truncate text-muted" title={path}>
                {path}
              </span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
