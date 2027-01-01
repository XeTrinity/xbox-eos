import { useCallback, useEffect, useRef, useState } from "react";
import { DrivesPage, lacksDrive, NewDrive } from "./drives";
import { LibraryPage } from "./library";
import * as native from "./native";
import { Power } from "./power";
import { SettingsPage } from "./settings";
import { SetupPage } from "./setup";
import { type PageName, Sidebar } from "./sidebar";
import { Dialog } from "./ui/dialog";
import { useDrives } from "./use-drives";
import { useUpdates } from "./use-updates";

type Told = { title: string; text: string; details?: string };

/** What every page is given. */
export type PageProps = {
  prefs: native.Preferences;
  games: native.Game[] | undefined;
  running: native.Running | null;
  about: native.About | null;
  go: (page: PageName) => void;
  /** Start the console with a disc or without. It asks for a drive first if there is none. */
  play: (disc: string | null) => void;
  addDrive: () => void;
  change: (change: Partial<native.Settings>) => void;
  tell: (title: string, text: string, details?: string) => void;
  /** Wait for something and look again, or tell that it went wrong. Returns
   * whether it went well. */
  attempt: (title: string, work: Promise<unknown>) => Promise<boolean>;
};

export function App() {
  const [prefs, setPrefs] = useState<native.Preferences>();
  const [games, setGames] = useState<native.Game[]>();
  const [running, setRunning] = useState<native.Running | null>(null);
  const [about, setAbout] = useState<native.About | null>(null);
  const [page, setPage] = useState<PageName>("library");
  const [told, setTold] = useState<Told>();
  const [asked, setAsked] = useState(false);
  /** While the user is asked for a hard drive. With `start` the console starts after that. */
  const [asksDrive, setAsksDrive] = useState<{ start?: { disc: string | null } }>();
  const [withoutDrive, setWithoutDrive] = useState(false);

  const tell = useCallback((title: string, text: string, details?: string) => {
    setTold({ title, text, details });
    setAsked(true);
  }, []);

  const lookAtPrefs = useCallback(async () => {
    const p = await native.preferences();
    setPrefs(p);
    if (p.trouble) tell("The settings start afresh", p.trouble);
  }, [tell]);

  // One after the other, so that an older answer never comes last.
  const lastGames = useRef<Promise<unknown>>(Promise.resolve());
  const lookAtGames = useCallback(() => {
    const games = lastGames.current.then(native.library).then(setGames);
    lastGames.current = games.catch(() => {});
    return games;
  }, []);

  const look = useCallback(async () => {
    await Promise.all([
      lookAtPrefs(),
      native.running().then(setRunning),
      native.aboutConsole().then(setAbout),
      lookAtGames(),
    ]);
    const lookInside = async () => {
      while (await native.lookInside()) await lookAtGames();
    };
    lookInside().catch((e) => console.error(e));
  }, [lookAtPrefs, lookAtGames]);

  const attempt = useCallback(
    async (title: string, work: Promise<unknown>) => {
      try {
        await work;
      } catch (e) {
        tell(title, e instanceof Error ? e.message : String(e));
        return false;
      }
      await look();
      return true;
    },
    [look, tell],
  );
  const drives = useDrives(tell);
  const updates = useUpdates(attempt);

  useEffect(() => {
    void look();
    // The console's window changes some of what is shown here.
    window.addEventListener("focus", look);
    const off = native.onConsole((lastWords) => {
      void look();
      if (lastWords !== null) {
        tell("The console broke down", "This is a fault in xbox-eos, not in your files.", lastWords);
      }
    });
    const offState = native.onConsoleState(() => void native.running().then(setRunning));
    return () => {
      window.removeEventListener("focus", look);
      void off.then((stop) => stop());
      void offState.then((stop) => stop());
    };
  }, [look, tell]);

  useEffect(() => {
    if (!prefs) return;
    const { style } = document.documentElement;
    style.setProperty("--color-accent", prefs.accent);
    style.setProperty("--color-on-accent", prefs.on_accent);
  }, [prefs]);

  if (!prefs) return null;
  const change = (change: Partial<native.Settings>) => {
    setPrefs((p) => p && { ...p, ...change });
    native.changeSettings(change).then(lookAtPrefs, (e) => tell("The settings were not kept", String(e)));
  };
  const start = (disc: string | null) => void attempt("The console did not start", native.play(disc));
  const play = (disc: string | null) => (lacksDrive(prefs) && !withoutDrive ? setAsksDrive({ start: { disc } }) : start(disc));
  const startAsked = () => asksDrive?.start && start(asksDrive.start.disc);
  const addDrive = () => setAsksDrive({});
  const props: PageProps = { prefs, games, running, about, go: setPage, play, addDrive, change, tell, attempt };

  return (
    <div className="flex h-full">
      <Sidebar page={page} onGo={setPage}>
        <Power {...props} />
      </Sidebar>
      {page === "library" && <LibraryPage {...props} />}
      {page === "drives" && <DrivesPage {...props} drives={drives} />}
      {page === "console" && <SetupPage {...props} updates={updates} />}
      {page === "settings" && <SettingsPage {...props} />}

      {asksDrive && (
        <NewDrive
          first={{
            onHave: () => setPage("drives"),
            onSkip:
              asksDrive.start &&
              (() => {
                setWithoutDrive(true);
                startAsked();
              }),
          }}
          usual={prefs.drives_folder}
          onClose={() => setAsksDrive(undefined)}
          onMade={() => {
            void look();
            void drives.look();
            startAsked();
          }}
        />
      )}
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
