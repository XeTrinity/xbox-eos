import clsx from "clsx";
import { ChevronDown, ChevronRight, Download, FileInput, Trash2, TriangleAlert, X } from "lucide-react";
import { useState } from "react";
import { Working } from "./drives";
import { size } from "./game";
import * as native from "./native";
import { Group, Row } from "./page";
import { AboutConsole } from "./setup";
import { Button } from "./ui/button";
import type { Updates } from "./use-updates";

const named = (dashboard: number) => `2.0.${dashboard}.0`;

type Props = {
  updates: Updates;
  now: native.Updates;
  gameKey: boolean;
  /** Whether a file hangs over the window. */
  over: boolean;
  /** Why the console cannot be changed now. */
  off?: string;
};

/** Setting up a console from Microsoft's system update. */
export function UpdateSetup({ updates, now, gameKey, over, off }: Props) {
  const [more, setMore] = useState(false);
  const { work, stopping } = updates;
  const here = now.versions.filter((v) => v.here);
  const others = now.versions.filter((v) => !v.here);
  const used = here.find((v) => v.dashboard === now.used);
  const newest = now.versions.find((v) => v.offered);
  const busy = work !== null;
  const Arrow = more ? ChevronDown : ChevronRight;

  const pick = async () => {
    const path = await native.pickUpdate();
    if (path) await updates.add(path);
  };
  const add = (
    <Button disabled={busy} onClick={pick} title="Microsoft's system update for USB sticks, as a ZIP file">
      <FileInput />
      Select a file I have
    </Button>
  );
  return (
    <>
      {used && (
        <AboutConsole
          about={{ board: null, storage: null, dashboard: used.dashboard, region: null, made: null }}
          used
        />
      )}
      {work && (
        <Working work={work}>
          {work.download && (
            <Button look="ghost" disabled={stopping} onClick={updates.stop}>
              <X />
              {stopping ? "Stopping" : "Stop"}
            </Button>
          )}
        </Working>
      )}
      {!busy && (over || here.length === 0) && (
        <div
          className={clsx(
            "flex min-h-36 flex-col items-center justify-center gap-4 rounded-ui border border-dashed px-4 py-6 text-center",
            over ? "border-accent bg-raised" : "border-strong",
          )}
        >
          <h2 className="text-[15px] font-medium">{over ? "Drop the update here" : "Get the Xbox 360 dashboard"}</h2>
          {!over && (
            <div className="flex flex-wrap justify-center gap-2">
              {newest && (
                <Button look="primary" onClick={() => updates.download(newest.dashboard)}>
                  <Download />
                  Download from Microsoft ({size(newest.bytes)})
                </Button>
              )}
              {add}
            </div>
          )}
        </div>
      )}
      {!gameKey && (
        <p className="flex gap-3 px-4 text-[13px] text-pretty">
          <TriangleAlert className="mt-0.5 size-4 shrink-0 text-warn" />
          Games from discs don't start this way yet. They need the files of your own console.
        </p>
      )}
      {here.length > 0 && (
        <>
          <Group name="On this computer">
            {here.map((v) => (
              <Row key={v.dashboard} name={<VersionName version={v} />}>
                {v === used ? (
                  <span className="text-[13px] text-muted">In use</span>
                ) : (
                  <Button disabled={busy || off !== undefined} title={off} onClick={() => updates.use(v.dashboard)}>
                    Use
                  </Button>
                )}
                <Button
                  look="ghost"
                  className="px-2!"
                  disabled={busy || off !== undefined}
                  aria-label={`Delete dashboard ${v.dashboard}`}
                  title={off ?? "Delete this file"}
                  onClick={() => updates.remove(v.dashboard)}
                >
                  <Trash2 />
                </Button>
              </Row>
            ))}
          </Group>
          <div className="flex">{add}</div>
        </>
      )}
      {others.length > 0 && (
        <div className="space-y-2.5">
          <Button look="ghost" className="-ml-2 px-2!" aria-expanded={more} onClick={() => setMore(!more)}>
            <Arrow />
            Other versions
          </Button>
          {more && (
            <Group name="From Microsoft">
              {others.map((v) => (
                <Row key={v.dashboard} name={<VersionName version={v} />}>
                  <Button disabled={busy} aria-label={`Download dashboard ${v.dashboard}`} onClick={() => updates.download(v.dashboard)}>
                    <Download />
                    Download
                  </Button>
                </Row>
              ))}
            </Group>
          )}
        </div>
      )}
    </>
  );
}

function VersionName({ version: { dashboard, bytes, offered } }: { version: native.Version }) {
  return (
    <>
      Dashboard {named(dashboard)}
      <p className="mt-0.5 font-normal text-muted">
        {size(bytes)}
        {!offered && ". Nobody has tried this version yet."}
      </p>
    </>
  );
}
