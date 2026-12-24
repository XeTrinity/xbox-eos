import { getCurrentWindow } from "@tauri-apps/api/window";
import clsx from "clsx";
import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useState } from "react";

/** The launcher has no title bar of the system's. Its header stands in for it. */
export function WindowButtons() {
  const [large, setLarge] = useState(false);
  useEffect(() => {
    const look = async () => setLarge(await getCurrentWindow().isMaximized());
    void look();
    const off = getCurrentWindow().onResized(look);
    return () => void off.then((stop) => stop());
  }, []);
  const buttons = [
    { name: "Minimize", icon: <Minus />, act: () => getCurrentWindow().minimize() },
    {
      name: large ? "Restore" : "Maximize",
      icon: large ? <Copy className="-scale-x-100" /> : <Square className="scale-85" />,
      act: () => getCurrentWindow().toggleMaximize(),
    },
    { name: "Close", icon: <X />, act: () => getCurrentWindow().close() },
  ];
  return (
    // Above the ground of a dialog, so that the window can be closed then too.
    <div className="relative z-10 ml-1 flex h-full shrink-0">
      {buttons.map(({ name, icon, act }) => (
        <button
          key={name}
          type="button"
          tabIndex={-1}
          aria-label={name}
          onClick={act}
          className={clsx(
            "flex w-11 items-center justify-center text-muted transition-colors [&_svg]:size-3.5 [&_svg]:stroke-[1.5]",
            name === "Close" ? "hover:bg-[#c42b1c] hover:text-[#ffffff]" : "hover:bg-raised hover:text-ink",
          )}
        >
          {icon}
        </button>
      ))}
    </div>
  );
}
