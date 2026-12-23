import { Disc3, FolderPlus, Image, LayoutGrid, LoaderCircle, MonitorPlay, Rows3, Search, TriangleAlert } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { Cards } from "./cards";
import { pickPicture, toCover } from "./cover";
import { Covers } from "./covers";
import type { ViewProps } from "./game";
import { List } from "./list";
import * as native from "./native";
import { Sidebar } from "./sidebar";
import { Button } from "./ui/button";
import { Choice } from "./ui/choice";
import { Dialog } from "./ui/dialog";
import { WindowButtons } from "./window-buttons";

const views = [
  { value: "cards", name: "Cards", icon: LayoutGrid, show: Cards },
  { value: "covers", name: "Covers", icon: Image, show: Covers },
  { value: "list", name: "List", icon: Rows3, show: List },
] as const satisfies { value: native.View; [more: string]: unknown }[];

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
  const attempt = (title: string, work: Promise<unknown>) =>
    work.catch((e) => tell(title, e instanceof Error ? e.message : String(e)));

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

  const show = (view: native.View) => {
    if (!library) return;
    setLibrary({ ...library, view });
    void attempt("The choice was not kept", native.setView(view));
  };
  const choose = async (g: native.Game) => {
    const file = await pickPicture();
    if (file) await native.setCover(g.path, await toCover(file)).then(look);
  };
  const act: ViewProps["act"] = {
    play: (g) => play(g.path),
    explain: (g) => tell(`${g.title} cannot start`, g.trouble ?? "", g.path),
    reveal: (g) => void native.reveal(g.path),
    choose: (g) => attempt("The cover was not changed", choose(g)),
    uncover: (g) => attempt("The cover was not changed", native.setCover(g.path, null).then(look)),
  };

  const games = library?.games ?? [];
  const shown = games.filter((g) => g.title.toLowerCase().includes(sought.trim().toLowerCase()));
  const View = views.find((v) => v.value === library?.view)?.show ?? Cards;
  const busy = running !== null || !library?.ready;

  return (
    <div className="flex h-full">
      <Sidebar
        onOpen={openPage}
        on={running !== null}
        playing={games.find((g) => g.path === running?.disc)?.title ?? null}
      />
      <main className="flex min-w-0 flex-1 flex-col">
        <header data-tauri-drag-region className="flex h-12 shrink-0 items-center gap-2 border-b border-line pl-4">
          <h1 className="pointer-events-none mr-auto font-medium">Library</h1>
          <label className="flex h-8 w-56 min-w-20 items-center gap-2 rounded-ui border border-line px-2.5 focus-within:border-accent">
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
            <kbd className="shrink-0 max-[900px]:hidden font-sans text-[11px] text-muted">Ctrl K</kbd>
          </label>
          <Choice name="How to show the games" value={library?.view ?? "cards"} options={[...views]} onChange={show} />
          <Button onClick={addFolder} aria-label="Add folder" title="Add a folder with disc images">
            <FolderPlus />
            <span className="max-[900px]:hidden">Add folder</span>
          </Button>
          <Button onClick={() => play(null)} disabled={busy} aria-label="Dashboard" title="Start the console without a disc">
            <MonitorPlay />
            <span className="max-[900px]:hidden">Dashboard</span>
          </Button>
          <WindowButtons />
        </header>

        <div className="min-h-0 flex-1 overflow-y-auto">
          {!library && <LoaderCircle className="mx-auto mt-24 size-5 animate-spin text-muted" />}
          {library && !library.ready && (
            <div className="m-4 mb-0 flex items-center gap-3 rounded-ui border border-line bg-panel px-4 py-3">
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

          {shown.length > 0 && <View games={shown} playing={running?.disc ?? null} busy={busy} act={act} />}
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

function Empty({ title, text, children }: { title: string; text?: string; children?: ReactNode }) {
  return (
    <div className="m-4 flex flex-col items-center gap-1 border border-dashed border-line py-20 text-center">
      <Disc3 className="mb-3 size-6 text-strong" />
      <p className="font-medium">{title}</p>
      {text && <p className="mb-4 text-[13px] text-muted">{text}</p>}
      {children}
    </div>
  );
}
