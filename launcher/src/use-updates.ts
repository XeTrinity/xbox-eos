import { useCallback, useRef, useState } from "react";
import type { PageProps } from "./app";
import * as native from "./native";
import type { Work } from "./use-drives";

export type Updates = ReturnType<typeof useUpdates>;

/** Microsoft's updates and the work on them, which goes on when the page is left. */
export function useUpdates({ attempt, tell }: Pick<PageProps, "attempt" | "tell">) {
  const [now, setNow] = useState<native.Updates>();
  const [work, setWork] = useState<(Work & { download: boolean }) | null>(null);
  const [stopping, setStopping] = useState(false);
  const working = useRef(false);

  const look = useCallback(() => native.updates().then(setNow), []);

  const choose = async (dashboard: number | null) => {
    const trouble = await native.useUpdate(dashboard);
    if (trouble) tell("Your console is set up, but it has no hard drive", trouble);
  };
  /** `run` tells the dashboard of the update that is there now, or null. */
  const start = async (title: string, run: () => Promise<number | null>) => {
    if (working.current) return;
    working.current = true;
    const done = run().then(async (dashboard) => {
      // The first one is put to use. Later the user has something that works.
      if (dashboard !== null && !(await native.updates()).ready) await choose(dashboard);
    });
    await attempt(title, done);
    await look();
    working.current = false;
    setWork(null);
    setStopping(false);
  };
  const change = (title: string, work: Promise<unknown>) => attempt(title, work).then(look);

  return {
    now,
    look,
    work,
    stopping,
    download: (dashboard: number) =>
      start("The download did not work", async () => {
        const title = `Downloading dashboard ${dashboard} from Microsoft`;
        setWork({ title, download: true, done: 0, all: 0 });
        const whole = await native.downloadUpdate(dashboard, (p) => setWork({ title, download: true, ...p }));
        return whole ? dashboard : null;
      }),
    stop: () => {
      setStopping(true);
      void native.stopDownload();
    },
    add: (path: string) =>
      start("The update was not added", () => {
        setWork({ title: "Checking the file", download: false, done: 0, all: 0 });
        return native.addUpdate(path);
      }),
    use: (dashboard: number | null) => change("The console was not changed", choose(dashboard)),
    remove: (dashboard: number) => change("The update was not deleted", native.deleteUpdate(dashboard)),
  };
}
