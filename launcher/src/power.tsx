import clsx from "clsx";
import { Pause, Play, Power as PowerIcon, RotateCcw } from "lucide-react";
import { type ReactNode, useState } from "react";
import type { PageProps } from "./app";
import * as native from "./native";
import { Button } from "./ui/button";
import { Dialog } from "./ui/dialog";

const states = {
  starting: ["Starting", "bg-warn"],
  running: ["Running", "bg-good"],
  paused: ["Paused", "bg-warn"],
  stopped: ["Stopped", "bg-bad"],
} as const;

const questions = {
  restart: { title: "Restart the console?", yes: "Restart" },
  off: { title: "Turn the console off?", yes: "Turn off" },
} as const;

export function Power({ prefs, games, running, about, go, attempt }: PageProps) {
  const [asked, setAsked] = useState<keyof typeof questions>("off");
  const [asking, setAsking] = useState(false);
  if (asking && !running) setAsking(false);
  const order = (what: Parameters<typeof native.order>[0]) => attempt("The console did not do that", native.order(what));
  const ask = (what: keyof typeof questions) => {
    setAsked(what);
    setAsking(true);
  };
  const box = "space-y-3 border-t border-line p-3 text-[13px] max-[760px]:p-1.5";

  if (!prefs.ready) {
    return (
      <div className={box}>
        <Words title="Console not set up" />
        <Button className="w-full justify-center px-0!" onClick={() => go("console")} title="Set up your console">
          <PowerIcon className="min-[761px]:hidden" />
          <span className="max-[760px]:hidden">Set it up</span>
        </Button>
      </div>
    );
  }
  if (!running) {
    const dashboard = about?.dashboard && `${about.board ? "dashboard" : "Dashboard"} ${about.dashboard}`;
    const what = [about?.board, dashboard].filter(Boolean).join(", ");
    return (
      <div className={box}>
        <Words mark="bg-strong" title="Console is off" text={what} />
        <Button
          look="primary"
          className="w-full justify-center px-0!"
          onClick={() => attempt("The console did not start", native.play(null))}
          aria-label="Turn on"
          title="Start your Xbox without a game. It opens the dashboard."
        >
          <PowerIcon />
          <span className="max-[760px]:hidden">Turn on</span>
        </Button>
      </div>
    );
  }
  const [word, mark] = states[running.state];
  const paused = running.state === "paused";
  const game = games?.find((g) => g.path === running.disc)?.title;
  return (
    <div className={box}>
      <Words mark={mark} title={game ?? "Dashboard"} text={word} />
      <div className="flex gap-1.5 max-[760px]:flex-col">
        <Control name={paused ? "Resume" : "Pause"} disabled={running.state !== "running" && !paused} onClick={() => order(paused ? "run" : "pause")}>
          {paused ? <Play /> : <Pause />}
        </Control>
        <Control name="Restart" onClick={() => ask("restart")}>
          <RotateCcw />
        </Control>
        <Control name="Turn off" onClick={() => ask("off")}>
          <PowerIcon />
        </Control>
      </div>
      <Dialog
        open={asking}
        onClose={() => setAsking(false)}
        title={questions[asked].title}
        close="Keep playing"
        actions={
          <Button
            look="primary"
            onClick={() => {
              setAsking(false);
              void order(asked);
            }}
          >
            {questions[asked].yes}
          </Button>
        }
      >
        <p className="text-[13px] text-muted">Anything the game hasn't saved is lost.</p>
      </Dialog>
    </div>
  );
}

function Words({ mark, title, text }: { mark?: string; title: string; text?: string }) {
  return (
    <div className="px-1 max-[760px]:hidden" role="status">
      <p className="flex items-center gap-2 font-medium">
        {mark && <span className={clsx("size-[7px] shrink-0", mark)} />}
        <span className="truncate" title={title}>
          {title}
        </span>
      </p>
      {text && <p className="truncate text-muted">{text}</p>}
    </div>
  );
}

function Control({ name, disabled, onClick, children }: { name: string; disabled?: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <Button className="flex-1 justify-center px-0! max-[760px]:flex-none" aria-label={name} title={name} disabled={disabled} onClick={onClick}>
      {children}
    </Button>
  );
}
