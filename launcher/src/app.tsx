import { Disc3, FolderOpen, FolderPlus, LoaderCircle, MonitorPlay, Search, TriangleAlert } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { GameCard } from "./game-card";
import * as native from "./native";
import { Sidebar } from "./sidebar";
import { Button } from "./ui/button";
import { ContextMenu } from "./ui/context-menu";
import { Dialog } from "./ui/dialog";

type Told = { title: string; text: string; details?: string };

export function App() {
  const [library, setLibrary] = useState<native.Library>();
  const [running, setRunning] = useState<native.Running | null>(null);
  const [sought, setSought] = useState("");
  const [told, setTold] = useState<Told>();
  const [asked, setAsked] = useState(false);
  const search = useRef<HTMLInputElement>(null);

  const tell = (title: string, text: string, details?: string) => {
    setTold({ title, text, details });
    setAsked(true);
  };
  const attempt = (title: string, work: Promise<unknown>) => work.catch((e) => tell(title, String(e)));

  const look = useCallback(async () => {
    const [found, on] = await Promise.all([native.library(), native.running()]);
    setLibrary(found);
    const { style } = document.documentElement;
    style.setProperty("--color-accent", found.accent);
    style.setProperty("--color-on-accent", found.on_accent);
    setRunning(on);
  }, []);

  useEffect(() => {
    void look();
    // The other windows change what is shown here.
    window.addEventListener("focus", look);
    const closed = native.onPageClosed(look);
    const off = native.onConsole((lastWords) => {
      void look();
      if (lastWords !== null) {
        tell("The console broke down", "This is a fault in xbox-eos, not in your files.", lastWords);
      }
    });
    return () => {
      window.removeEventListener("focus", look);
      void off.then((stop) => stop());
      void closed.then((stop) => stop());
    };
  }, [look]);

  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.key === "k" && e.ctrlKey) {
        e.preventDefault();
        search.current?.focus();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, []);

  const play = (disc: string | null) => attempt("The console did not start", native.play(disc));
  const addFolder = () => attempt("The folder was not added", native.addFolder().then(look));
  const openPage = (page: native.OldPage) => attempt("The window did not open", native.openPage(page));

  const games = library?.games ?? [];
  const shown = games.filter((g) => g.title.toLowerCase().includes(sought.trim().toLowerCase()));
  const playable = shown.filter((g) => g.kind !== "unplayable");
  const blocked = shown.filter((g) => g.kind === "unplayable");
  const blockedFromPlay = running !== null || !library?.ready;

  return (
    <div className="flex h-full">
      <Sidebar
        onOpen={openPage}
        on={running !== null}
        playing={games.find((g) => g.path === running?.disc)?.title ?? null}
      />
      <main className="flex min-w-0 flex-1 flex-col">
        <header className="flex h-12 shrink-0 items-center gap-2 border-b border-line px-4">
          <h1 className="font-medium">Library</h1>
          <label className="ml-auto flex h-8 w-56 min-w-24 items-center gap-2 rounded-ui border border-line px-2.5 focus-within:border-strong">
            <Search className="size-3.5 shrink-0 text-muted" />
            <input
              ref={search}
              value={sought}
              onChange={(e) => setSought(e.target.value)}
              onKeyDown={(e) => e.key === "Escape" && setSought("")}
              placeholder="Search"
              aria-label="Search the library"
              className="min-w-0 flex-1 bg-transparent text-[13px] outline-none placeholder:text-muted"
            />
            <kbd className="shrink-0 font-sans text-[11px] text-muted">Ctrl K</kbd>
          </label>
          <Button onClick={addFolder}>
            <FolderPlus />
            Add folder
          </Button>
          <Button onClick={() => play(null)} disabled={blockedFromPlay} title="Start the console without a disc">
            <MonitorPlay />
            Dashboard
          </Button>
        </header>

        <div className="min-h-0 flex-1 overflow-y-auto p-4">
          {!library && <LoaderCircle className="mx-auto mt-24 size-5 animate-spin text-muted" />}
          {library && !library.ready && (
            <div className="mb-6 flex items-center gap-3 rounded-ui border border-line bg-panel px-4 py-3">
              <TriangleAlert className="size-4 shrink-0 text-warn" />
              <p className="flex-1 text-[13px]">Games need the files of your own console first.</p>
              <Button look="primary" onClick={() => openPage("console")}>
                Set up your console
              </Button>
            </div>
          )}
          {library && games.length === 0 && (
            <Empty title="No games yet" text="Add the folder where you keep your disc images.">
              <Button onClick={addFolder}>
                <FolderPlus />
                Add folder
              </Button>
            </Empty>
          )}
          {games.length > 0 && shown.length === 0 && <Empty title={`Nothing is called “${sought.trim()}”`} />}

          {playable.length > 0 && (
            <Section name="Games" count={playable.length}>
              <div className="grid grid-cols-[repeat(auto-fill,minmax(290px,1fr))] gap-3">
                {playable.map((g) => (
                  <GameCard
                    key={g.path}
                    game={g}
                    playing={running?.disc === g.path}
                    busy={blockedFromPlay}
                    onPlay={() => play(g.path)}
                  />
                ))}
              </div>
            </Section>
          )}
          {blocked.length > 0 && (
            <Section name="Cannot start" count={blocked.length}>
              <ul className="divide-y divide-line rounded-ui border border-line">
                {blocked.map((g) => (
                  <ContextMenu
                    key={g.path}
                    items={[{ icon: <FolderOpen />, text: "Show the file", act: () => void native.reveal(g.path) }]}
                  >
                    <li className="flex h-11 items-center gap-3 pr-1.5 pl-3">
                      <TriangleAlert className="size-3.5 shrink-0 text-warn" />
                      <span className="min-w-0 flex-1 truncate text-[13px]" title={g.title}>
                        {g.title}
                      </span>
                      <Button look="ghost" onClick={() => tell(`${g.title} cannot start`, g.trouble ?? "", g.path)}>
                        See why
                      </Button>
                    </li>
                  </ContextMenu>
                ))}
              </ul>
            </Section>
          )}
        </div>
      </main>

      <Dialog open={asked} onClose={() => setAsked(false)} title={told?.title ?? ""}>
        <p className="text-[13px] text-pretty text-muted">{told?.text}</p>
        {told?.details && (
          <pre className="max-h-40 overflow-auto rounded-ui border border-line bg-ground p-2.5 font-sans text-[12px] break-all whitespace-pre-wrap text-muted select-text">
            {told.details}
          </pre>
        )}
      </Dialog>
    </div>
  );
}

function Section({ name, count, children }: { name: string; count: number; children: ReactNode }) {
  return (
    <section className="mb-8">
      <h2 className="mb-2.5 text-[13px] font-medium">
        {name} <span className="ml-1 font-normal text-muted">{count}</span>
      </h2>
      {children}
    </section>
  );
}

function Empty({ title, text, children }: { title: string; text?: string; children?: ReactNode }) {
  return (
    <div className="flex flex-col items-center gap-1 border border-dashed border-line py-20 text-center">
      <Disc3 className="mb-3 size-6 text-strong" />
      <p className="font-medium">{title}</p>
      {text && <p className="mb-4 text-[13px] text-muted">{text}</p>}
      {children}
    </div>
  );
}
