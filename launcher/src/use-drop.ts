import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useEffectEvent, useState } from "react";

/** Takes files the user drops on the window. Returns whether some hang over it. */
export function useDrop(take: (paths: string[]) => void) {
  const [over, setOver] = useState(false);
  const drop = useEffectEvent(take);
  useEffect(() => {
    const off = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type === "over") return;
      setOver(payload.type === "enter");
      if (payload.type === "drop") drop(payload.paths);
    });
    return () => void off.then((stop) => stop());
  }, []);
  return over;
}
