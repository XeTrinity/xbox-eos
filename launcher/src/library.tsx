import { Disc3, FolderPlus, Image, LayoutGrid, LoaderCircle, Rows3, Search, TriangleAlert } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import type { PageProps } from "./app";
import { Cards } from "./cards";
import { pickPicture, toCover } from "./cover";
import { Covers } from "./covers";
import type { ViewProps } from "./game";
import { List } from "./list";
import * as native from "./native";
import { Page } from "./page";
import { Button } from "./ui/button";
import { Choice } from "./ui/choice";

const views = [
  { value: "cards", name: "Cards", icon: LayoutGrid, show: Cards },
  { value: "covers", name: "Covers", icon: Image, show: Covers },
  { value: "list", name: "List", icon: Rows3, show: List },
] as const satisfies { value: native.View; [more: string]: unknown }[];

export function LibraryPage({ prefs, games, running, go, change, tell, attempt }: PageProps) {
  const [sought, setSought] = useState("");
  const search = useRef<HTMLInputElement>(null);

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

  const addFolder = () => attempt("The folder was not added", native.addFolder());
  const choose = async (g: native.Game) => {
    const file = await pickPicture();
    if (file) await native.setCover(g.path, await toCover(file));
  };
  const act: ViewProps["act"] = {
    play: (g) => attempt("The console did not start", native.play(g.path)),
    explain: (g) => tell(`${g.title} cannot start`, g.trouble ?? "", g.path),
    reveal: (g) => void native.reveal(g.path),
    choose: (g) => attempt("The cover was not changed", choose(g)),
    uncover: (g) => attempt("The cover was not changed", native.setCover(g.path, null)),
  };

  const shown = games?.filter((g) => g.title.toLowerCase().includes(sought.trim().toLowerCase())) ?? [];
  const View = views.find((v) => v.value === prefs.view)!.show;
  const busy = running !== null || !prefs.ready;

  const tools = (
    <>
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
        <kbd className="shrink-0 font-sans text-[11px] text-muted max-[900px]:hidden">Ctrl K</kbd>
      </label>
      <Choice name="How to show the games" value={prefs.view} options={[...views]} onChange={(view) => change({ view })} />
      <Button onClick={addFolder} aria-label="Add folder" title="Add a folder with your games">
        <FolderPlus />
        <span className="max-[900px]:hidden">Add folder</span>
      </Button>
    </>
  );

  return (
    <Page name="Library" tools={tools}>
      {!prefs.ready && (
        <div className="m-4 mb-0 flex items-center gap-3 rounded-ui border border-line bg-panel px-4 py-3">
          <TriangleAlert className="size-4 shrink-0 text-warn" />
          <p className="flex-1 text-[13px]">Your console isn't set up yet</p>
          <Button look="primary" onClick={() => go("console")}>
            Set up your console
          </Button>
        </div>
      )}
      {prefs.ready && prefs.update !== null && !prefs.game_key && !!games?.length && (
        <div className="m-4 mb-0 flex items-center gap-3 rounded-ui border border-line bg-panel px-4 py-3">
          <TriangleAlert className="size-4 shrink-0 text-warn" />
          <p className="flex-1 text-[13px] text-pretty">
            Games from discs don't start yet with Microsoft's update. They need the files of your own console.
          </p>
          <Button onClick={() => go("console")}>Console setup</Button>
        </div>
      )}
      {!games && <LoaderCircle className="mx-auto mt-24 size-5 animate-spin text-muted" />}
      {games?.length === 0 && (
        <Empty title="No games yet">
          <Button onClick={addFolder}>
            <FolderPlus />
            Add folder
          </Button>
        </Empty>
      )}
      {!!games?.length && shown.length === 0 && <Empty title={`Nothing is called “${sought.trim()}”`} />}
      {shown.length > 0 && <View games={shown} playing={running?.disc ?? null} busy={busy} act={act} />}
    </Page>
  );
}

function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="m-4 flex flex-col items-center gap-4 border border-dashed border-line py-20 text-center">
      <Disc3 className="size-6 text-strong" />
      <p className="font-medium">{title}</p>
      {children}
    </div>
  );
}
