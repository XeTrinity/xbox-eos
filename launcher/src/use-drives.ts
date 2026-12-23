import { useCallback, useRef, useState } from "react";
import type { PageProps } from "./app";
import * as native from "./native";

/** A drive that a console has shows what was on it `before`, if that is known. */
export type Drive = native.Drive & { before?: native.Inside };
export type Work = native.Progress & { title: string };
export type Drives = ReturnType<typeof useDrives>;

const insideOf = (d: Drive | undefined) => (d?.state === "ready" ? d : d?.before);

/** The drives and the work on them, which goes on when the page is left. */
export function useDrives(tell: PageProps["tell"]) {
  const [list, setList] = useState<Drive[]>();
  const [work, setWork] = useState<Work | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const working = useRef(false);

  const look = useCallback(async () => {
    // A drive that is worked on cannot be opened.
    if (working.current) return;
    const now = await native.drives();
    setList((old) =>
      now.map((d) => (d.state === "in_use" ? { ...d, before: insideOf(old?.find((o) => o.path === d.path)) } : d)),
    );
  }, []);

  /** `run` tells what came of it, or nothing if the user thought better of it. */
  const start = async (title: string, run: (progress: (p: native.Progress) => void) => Promise<string | null>) => {
    if (working.current) return;
    working.current = true;
    setNote(null);
    try {
      setNote(await run((p) => setWork({ title, ...p })));
    } catch (e) {
      tell(title, String(e));
    }
    working.current = false;
    setWork(null);
    await look();
  };
  return { list, look, work, start, note, setNote };
}
